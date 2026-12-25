use std::collections::VecDeque;
use std::env;
use std::fs;
use std::io::{self, IsTerminal, Read, Write};
use std::path::PathBuf;
use std::process::{Command, ExitCode, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread;

use riscvalhalla::decode::Instr;
use riscvalhalla::isa::IsaSubset;
use riscvalhalla::lockstep::Lockstep;
use riscvalhalla::platform::{
    LINUX_DEFAULT_CMDLINE, LINUX_DRAM_SIZE, LinuxLoadConfig, SYSCON_BASE, load_linux,
};
use riscvalhalla::regs::{NUM_REGS, REG_NAMES};
#[cfg(feature = "rtl")]
use riscvalhalla::rtl::{RtlCore, RtlOptions, add_boot_rom};
use riscvalhalla::{Hart, Syscon, SysconAction, Uart16550};

const INPUT_POLL_INTERVAL: u64 = 4096;

const USAGE: &str = "\
Usage: linux [OPTIONS] <opensbi> <kernel> [initrd]

Options:
  --opensbi, --bios <path>  OpenSBI firmware (fw_jump.bin or fw_jump.elf)
  --kernel <path>           Linux kernel Image (loaded at DRAM_BASE + 2 MiB)
  --initrd <path>           Optional initramfs archive (cpio / cpio.gz)
  --dtb <path>              Optional custom DTB (auto-generated if omitted)
  --disk <path>             Optional VirtIO-blk disk image
  --cmdline <text>          Kernel bootargs (default: \"console=ttyS0 earlycon=sbi\")
  --dram-mb <N>             DRAM size in MiB (default: 256)
  --isa <name>              rva22 or rtl, which traps on the rest (default: rva22)
  --zimt                    Add memory tagging for U-mode, a draft that Linux does not
                            know of
  --max-steps <N>           Stop after N instructions (default: unlimited)
  --input <text>            Scripted console input (supports \\n, \\r, \\t escapes; repeatable)
  --until <text>            Exit 0 once UART output contains <text>
  --persist                 Write modified VirtIO disk image back on exit
  --no-reboot               Exit 0 instead of rebooting on SBI/syscon reboot
  --trace                   Print instruction trace to stderr
  --lockstep <reference>    Check each step against spike or self (slow)
  --rtl                     Run on the SystemVerilog core instead, as --isa rtl is
                            (needs --features rtl; `self` is then the simulator)
  --harts <N>               With --rtl, how many cores (default: 1); the kernel has to
                            be one built with SMP=1 to use the others
  --no-caches               Run it without its caches, which a --disk needs
  --latency <cycles>        How long its memory takes to answer (default: 1)
  -h, --help                Show this help message

Interactive controls (when stdin is a TTY):
  Ctrl-A x                  Exit simulator
  Ctrl-A a                  Send literal Ctrl-A (0x01) to guest";

struct Args {
    opensbi: PathBuf,
    kernel: PathBuf,
    initrd: Option<PathBuf>,
    dtb: Option<PathBuf>,
    disk: Option<PathBuf>,
    cmdline: String,
    dram_size: u64,
    isa: Option<IsaSubset>,
    zimt: bool,
    max_steps: Option<u64>,
    input: Vec<u8>,
    until: Option<String>,
    persist: bool,
    no_reboot: bool,
    trace: bool,
    lockstep: Option<String>,
    rtl: bool,
    harts: usize,
    no_caches: bool,
    latency: u64,
}

fn unescape_input(s: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('n') => out.push(b'\n'),
                Some('r') => out.push(b'\r'),
                Some('t') => out.push(b'\t'),
                Some('\\') => out.push(b'\\'),
                Some(other) => {
                    out.push(b'\\');
                    let mut buf = [0u8; 4];
                    out.extend_from_slice(other.encode_utf8(&mut buf).as_bytes());
                }
                None => out.push(b'\\'),
            }
        } else {
            let mut buf = [0u8; 4];
            out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
        }
    }
    out
}

fn parse_args() -> Result<Args, String> {
    let mut opensbi: Option<PathBuf> = None;
    let mut kernel: Option<PathBuf> = None;
    let mut initrd: Option<PathBuf> = None;
    let mut dtb: Option<PathBuf> = None;
    let mut disk: Option<PathBuf> = None;
    let mut cmdline = LINUX_DEFAULT_CMDLINE.to_string();
    let mut dram_size = LINUX_DRAM_SIZE;
    let mut isa = None;
    let mut zimt = false;
    let mut max_steps = None;
    let mut input = Vec::new();
    let mut until = None;
    let mut persist = false;
    let mut no_reboot = false;
    let mut trace = false;
    let mut lockstep = None;
    let mut rtl = false;
    let mut harts = 1;
    let mut no_caches = false;
    let mut latency = 1;

    let mut iter = env::args().skip(1);
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--opensbi" | "--bios" => {
                let raw = iter
                    .next()
                    .ok_or_else(|| format!("{arg} requires a path"))?;
                opensbi = Some(PathBuf::from(raw));
            }
            "--kernel" => {
                let raw = iter
                    .next()
                    .ok_or_else(|| "--kernel requires a path".to_string())?;
                kernel = Some(PathBuf::from(raw));
            }
            "--initrd" => {
                let raw = iter
                    .next()
                    .ok_or_else(|| "--initrd requires a path".to_string())?;
                initrd = Some(PathBuf::from(raw));
            }
            "--dtb" => {
                let raw = iter
                    .next()
                    .ok_or_else(|| "--dtb requires a path".to_string())?;
                dtb = Some(PathBuf::from(raw));
            }
            "--disk" => {
                let raw = iter
                    .next()
                    .ok_or_else(|| "--disk requires a path".to_string())?;
                disk = Some(PathBuf::from(raw));
            }
            "--cmdline" => {
                cmdline = iter
                    .next()
                    .ok_or_else(|| "--cmdline requires a string".to_string())?;
            }
            "--dram-mb" => {
                let raw = iter
                    .next()
                    .ok_or_else(|| "--dram-mb requires a number".to_string())?;
                let mb = raw
                    .parse::<u64>()
                    .map_err(|_| format!("invalid --dram-mb value: {raw}"))?;
                if mb == 0 {
                    return Err("--dram-mb must be greater than 0".to_string());
                }
                dram_size = mb
                    .checked_mul(1024 * 1024)
                    .ok_or_else(|| "--dram-mb overflow".to_string())?;
            }
            "--isa" => {
                let raw = iter
                    .next()
                    .ok_or_else(|| "--isa requires a name".to_string())?;
                isa = IsaSubset::from_name(&raw)?;
            }
            "--max-steps" => {
                let raw = iter
                    .next()
                    .ok_or_else(|| "--max-steps requires a number".to_string())?;
                max_steps = Some(
                    raw.parse::<u64>()
                        .map_err(|_| format!("invalid --max-steps value: {raw}"))?,
                );
            }
            "--input" => {
                let raw = iter
                    .next()
                    .ok_or_else(|| "--input requires a string".to_string())?;
                input.extend(unescape_input(&raw));
            }
            "--until" => {
                let raw = iter
                    .next()
                    .ok_or_else(|| "--until requires a string".to_string())?;
                until = Some(raw);
            }
            "--persist" => persist = true,
            "--no-reboot" => no_reboot = true,
            "--zimt" => zimt = true,
            "--trace" => trace = true,
            "--lockstep" => {
                let raw = iter
                    .next()
                    .ok_or_else(|| "--lockstep requires spike or self".to_string())?;
                lockstep = Some(raw);
            }
            "--rtl" => {
                rtl = true;
                isa = Some(IsaSubset::RTL);
            }
            "--harts" => {
                let raw = iter
                    .next()
                    .ok_or_else(|| "--harts requires a number".to_string())?;
                harts = raw
                    .parse()
                    .ok()
                    .filter(|harts| (1..=3).contains(harts))
                    .ok_or_else(|| format!("invalid --harts: {raw} (expected 1 to 3)"))?;
            }
            "--no-caches" => no_caches = true,
            "--latency" => {
                let raw = iter
                    .next()
                    .ok_or_else(|| "--latency requires a number".to_string())?;
                latency = raw
                    .parse()
                    .map_err(|_| format!("invalid --latency: {raw}"))?;
            }
            "-h" | "--help" => return Err(USAGE.to_string()),
            other if other.starts_with('-') => return Err(format!("unknown option: {other}")),
            path => {
                if opensbi.is_none() {
                    opensbi = Some(PathBuf::from(path));
                } else if kernel.is_none() {
                    kernel = Some(PathBuf::from(path));
                } else if initrd.is_none() {
                    initrd = Some(PathBuf::from(path));
                } else {
                    return Err(format!("unexpected argument: {path}\n\n{USAGE}"));
                }
            }
        }
    }

    let opensbi = opensbi.ok_or_else(|| USAGE.to_string())?;
    let kernel = kernel.ok_or_else(|| USAGE.to_string())?;
    if zimt && rtl {
        return Err("--zimt is only for the simulator: the core does not have it".to_string());
    }
    if harts > 1 && !rtl {
        return Err("--harts needs --rtl: the simulator has one hart".to_string());
    }
    Ok(Args {
        opensbi,
        kernel,
        initrd,
        dtb,
        disk,
        cmdline,
        dram_size,
        isa,
        zimt,
        max_steps,
        input,
        until,
        persist,
        no_reboot,
        trace,
        lockstep,
        rtl,
        harts,
        no_caches,
        latency,
    })
}

/// What runs the guest.
enum Machine {
    Simulator {
        hart: Box<Hart>,
        lockstep: Option<Box<Lockstep>>,
        trace: bool,
        steps: u64,
    },
    #[cfg(feature = "rtl")]
    Rtl { core: Box<RtlCore>, trace: bool },
}

impl Machine {
    fn new(hart: Hart, args: &Args) -> Result<Self, String> {
        if args.rtl {
            return Self::new_rtl(hart, args);
        }
        Ok(Self::Simulator {
            lockstep: Lockstep::from_option(args.lockstep.as_deref(), &hart)?.map(Box::new),
            hart: Box::new(hart),
            trace: args.trace,
            steps: 0,
        })
    }

    #[cfg(not(feature = "rtl"))]
    fn new_rtl(_: Hart, _: &Args) -> Result<Self, String> {
        Err("built without the RTL core: add --features rtl, or use make linux-rtl".into())
    }

    #[cfg(feature = "rtl")]
    fn new_rtl(mut hart: Hart, args: &Args) -> Result<Self, String> {
        let spike = match args.lockstep.as_deref() {
            None | Some("self") => false,
            Some("spike") => true,
            Some(name) => return Err(format!("unknown reference {name:?}")),
        };
        add_boot_rom(&mut hart);
        let options = RtlOptions {
            spike,
            unchecked: args.lockstep.is_none(),
            no_caches: args.no_caches,
            latency: args.latency,
            harts: args.harts,
            ..RtlOptions::default()
        };
        Ok(Self::Rtl {
            core: Box::new(RtlCore::new(hart, &options)?),
            trace: args.trace,
        })
    }

    /// The hart, or for the RTL core one that has only its memory and devices.
    fn system(&mut self) -> &mut Hart {
        match self {
            Self::Simulator { hart, .. } => hart,
            #[cfg(feature = "rtl")]
            Self::Rtl { core, .. } => &mut core.machine.system,
        }
    }

    fn print_summary(&self) {
        #[cfg(feature = "rtl")]
        if let Self::Rtl { core, .. } = self {
            eprintln!(
                "{} steps in {} cycles, and {} asleep",
                core.retired,
                core.cycles() - core.asleep(),
                core.asleep()
            );
            for hart in 0..core.harts() {
                eprintln!("  core {hart}: {} steps", core.retired_by(hart));
            }
        }
    }

    /// Runs one step. Returns false if the machine has slept for a while
    /// instead.
    fn step(&mut self) -> Result<bool, String> {
        match self {
            Self::Simulator {
                hart,
                lockstep,
                trace,
                steps,
            } => {
                *steps += 1;
                let before = trace.then(|| {
                    let raw = hart.fetch_instr(hart.pc).unwrap_or(0);
                    (hart.pc, raw, hart.regs.snapshot())
                });
                if let Some(lockstep) = lockstep {
                    lockstep.step(hart).map_err(|d| d.to_string())?;
                } else {
                    hart.step();
                }
                if let Some((pc, raw, regs)) = before {
                    print_trace_line(hart, *steps, pc, raw, &regs);
                }
                Ok(true)
            }
            #[cfg(feature = "rtl")]
            Self::Rtl { core, trace } => {
                let commit = core.step()?;
                if let Some(commit) = commit.as_ref().filter(|_| *trace) {
                    eprintln!("{commit}");
                }
                Ok(commit.is_some())
            }
        }
    }
}

/// Switches a Unix TTY into unbuffered no-echo mode while preserving output
/// post-processing (`opost`, so guest `\n` renders cleanly) and restores the
/// saved terminal attributes on drop.
struct RawTerminal {
    saved: Option<String>,
}

impl RawTerminal {
    fn enter() -> Self {
        #[cfg(unix)]
        {
            let Ok(output) = Command::new("stty")
                .arg("-g")
                .stdin(Stdio::inherit())
                .output()
            else {
                return Self { saved: None };
            };
            if !output.status.success() {
                return Self { saved: None };
            }
            let saved = String::from_utf8_lossy(&output.stdout).trim().to_string();
            if saved.is_empty() {
                return Self { saved: None };
            }
            let ok = Command::new("stty")
                .args(["-icanon", "-echo", "-isig", "min", "1", "time", "0"])
                .stdin(Stdio::inherit())
                .status()
                .is_ok_and(|s| s.success());
            if ok {
                return Self { saved: Some(saved) };
            }
        }
        Self { saved: None }
    }
}

impl Drop for RawTerminal {
    fn drop(&mut self) {
        #[cfg(unix)]
        if let Some(saved) = self.saved.take() {
            let _ = Command::new("stty")
                .arg(saved)
                .stdin(Stdio::inherit())
                .status();
        }
    }
}

fn spawn_stdin_reader() -> Receiver<u8> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let mut stdin = io::stdin();
        let mut buf = [0u8; 64];
        while let Ok(n) = stdin.read(&mut buf) {
            if n == 0 {
                break;
            }
            for &b in &buf[..n] {
                if tx.send(b).is_err() {
                    return;
                }
            }
        }
    });
    rx
}

fn print_trace_line(hart: &Hart, step: u64, pc: u64, raw: u32, before: &[u64; NUM_REGS]) {
    let mut effect = String::new();
    for i in 1..NUM_REGS {
        let after = hart.regs.get(i);
        if after != before[i] {
            effect.push_str(&format!("{}={after:#x} ", REG_NAMES[i]));
        }
    }

    let instr = Instr(raw);
    if !hart.trapped
        && let Some(st) = instr.store_info()
    {
        let (addr, _) = hart.data_address(before[st.base].wrapping_add(st.offset as u64));
        let mut val = before[st.src];
        if st.len < 8 {
            val &= (1u64 << (8 * st.len)) - 1;
        }
        effect.push_str(&format!("mem[{addr:#x}]={val:#x} "));
    }

    if let Some(trap) = hart.last_trap {
        effect.push_str(&format!("-> trap: {trap} pc={:#x}", hart.pc));
    } else if hart.pc != pc.wrapping_add(instr.byte_len()) {
        effect.push_str(&format!("-> pc={:#x}", hart.pc));
    }

    if instr.is_compressed() {
        eprintln!(
            "{step:>8}  {pc:016x}  {:04x}      {}",
            instr.raw_c(),
            effect.trim_end()
        );
    } else {
        eprintln!("{step:>8}  {pc:016x}  {raw:08x}  {}", effect.trim_end());
    }
}

fn persist_disk(hart: &Hart, disk_path: &Option<PathBuf>) -> Result<(), String> {
    let Some(path) = disk_path else {
        return Ok(());
    };
    let Some(virtio) = hart.bus.virtio() else {
        return Ok(());
    };
    fs::write(path, virtio.disk())
        .map_err(|e| format!("failed to write disk image {}: {e}", path.display()))
}

fn read_file(path: &PathBuf, label: &str) -> Result<Vec<u8>, String> {
    fs::read(path).map_err(|e| format!("failed to read {label} {}: {e}", path.display()))
}

fn main() -> ExitCode {
    let args = match parse_args() {
        Ok(a) => a,
        Err(msg) => {
            eprintln!("{msg}");
            return ExitCode::FAILURE;
        }
    };

    let opensbi = match read_file(&args.opensbi, "OpenSBI firmware") {
        Ok(b) => b,
        Err(e) => {
            eprintln!("ERROR: {e}");
            return ExitCode::FAILURE;
        }
    };
    let kernel = match read_file(&args.kernel, "Linux kernel image") {
        Ok(b) => b,
        Err(e) => {
            eprintln!("ERROR: {e}");
            return ExitCode::FAILURE;
        }
    };
    let initrd = match &args.initrd {
        Some(p) => match read_file(p, "initrd") {
            Ok(b) => Some(b),
            Err(e) => {
                eprintln!("ERROR: {e}");
                return ExitCode::FAILURE;
            }
        },
        None => None,
    };
    let dtb = match &args.dtb {
        Some(p) => match read_file(p, "DTB") {
            Ok(b) => Some(b),
            Err(e) => {
                eprintln!("ERROR: {e}");
                return ExitCode::FAILURE;
            }
        },
        None => None,
    };
    let initial_disk = match &args.disk {
        Some(p) => match read_file(p, "disk image") {
            Ok(b) => Some(b),
            Err(e) => {
                eprintln!("ERROR: {e}");
                return ExitCode::FAILURE;
            }
        },
        None => None,
    };

    let build_hart = |disk_opt: Option<Vec<u8>>| {
        load_linux(LinuxLoadConfig {
            opensbi: &opensbi,
            kernel: &kernel,
            initrd: initrd.as_deref(),
            dtb: dtb.as_deref(),
            disk: disk_opt,
            cmdline: &args.cmdline,
            dram_size: args.dram_size,
            isa: args.isa,
            harts: args.harts,
        })
    };

    let build_machine = |disk: Option<Vec<u8>>| {
        let (mut hart, _dtb_addr) = build_hart(disk)?;
        if args.zimt {
            hart.csrs.enable_zimt();
        }
        Machine::new(hart, &args)
    };

    let mut machine = match build_machine(initial_disk) {
        Ok(machine) => machine,
        Err(err) => {
            eprintln!("ERROR: {err}");
            return ExitCode::FAILURE;
        }
    };

    let is_tty = io::stdin().is_terminal() && args.input.is_empty();
    let _raw_guard = if is_tty {
        Some(RawTerminal::enter())
    } else {
        None
    };

    let stdin_rx = if args.input.is_empty() {
        Some(spawn_stdin_reader())
    } else {
        None
    };
    let mut pending_input: VecDeque<u8> = args.input.iter().copied().collect();
    let mut ctrl_a_armed = false;

    let mut stdout = io::stdout();
    let mut captured = String::new();
    let mut step = 0u64;

    let exit_code = loop {
        if let Some(limit) = args.max_steps
            && step >= limit
        {
            if args.until.is_some() {
                eprintln!(
                    "TIMEOUT after {limit} steps waiting for {:?}",
                    args.until.as_deref().unwrap_or("")
                );
                break ExitCode::FAILURE;
            }
            break ExitCode::SUCCESS;
        }
        step += 1;

        let awake = match machine.step() {
            Ok(awake) => awake,
            Err(message) => {
                eprintln!("\n{message}");
                break ExitCode::FAILURE;
            }
        };
        let hart = machine.system();

        if hart.bus.uart().is_some_and(Uart16550::has_tx)
            && let Some(uart) = hart.bus.uart_mut()
        {
            let bytes = uart.drain_tx();
            let _ = stdout.write_all(&bytes);
            let _ = stdout.flush();
            if let Some(ref target) = args.until {
                captured.push_str(&String::from_utf8_lossy(&bytes));
                if captured.contains(target.as_str()) {
                    break ExitCode::SUCCESS;
                }
            }
        }

        if let Some(action) = hart
            .bus
            .device_mut::<Syscon>(SYSCON_BASE)
            .and_then(Syscon::take_action)
        {
            match action {
                SysconAction::Poweroff(0) => break ExitCode::SUCCESS,
                SysconAction::Poweroff(code) => {
                    eprintln!("guest poweroff with error code {code}");
                    break ExitCode::FAILURE;
                }
                SysconAction::Reboot => {
                    if args.no_reboot {
                        break ExitCode::SUCCESS;
                    }
                    let current_disk = hart.bus.virtio().map(|v| v.disk().to_vec());
                    match build_machine(current_disk) {
                        Ok(new_machine) => {
                            machine = new_machine;
                            continue;
                        }
                        Err(err) => {
                            eprintln!("ERROR: reboot failed: {err}");
                            break ExitCode::FAILURE;
                        }
                    }
                }
            }
        }

        if step.is_multiple_of(INPUT_POLL_INTERVAL) || !awake {
            let mut should_exit = false;
            if let Some(ref rx) = stdin_rx {
                while let Ok(b) = rx.try_recv() {
                    if is_tty {
                        if ctrl_a_armed {
                            ctrl_a_armed = false;
                            match b {
                                b'x' | b'X' => {
                                    should_exit = true;
                                    break;
                                }
                                b'a' | b'A' => pending_input.push_back(0x01),
                                other => pending_input.push_back(other),
                            }
                        } else if b == 0x01 {
                            ctrl_a_armed = true;
                        } else {
                            pending_input.push_back(b);
                        }
                    } else {
                        pending_input.push_back(b);
                    }
                }
            }
            if should_exit {
                break ExitCode::SUCCESS;
            }

            if !pending_input.is_empty()
                && let Some(uart) = hart.bus.uart_mut()
                && uart.rx_enabled()
                && uart.rx_len() == 0
                && let Some(byte) = pending_input.pop_front()
            {
                uart.push_rx(byte);
            }
        }
    };

    drop(_raw_guard);
    machine.print_summary();
    if args.persist
        && let Err(msg) = persist_disk(machine.system(), &args.disk)
    {
        eprintln!("ERROR: {msg}");
        return ExitCode::FAILURE;
    }

    exit_code
}
