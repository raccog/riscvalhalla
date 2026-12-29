//! Runs a machine with its serial line on this terminal. `run` and `linux` differ only in what
//! they load into it, and share the options in `Options`.

use std::collections::VecDeque;
use std::fs;
use std::io::{self, IsTerminal, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread;

use crate::decode::Instr;
use crate::harts::Harts;
use crate::isa::IsaSubset;
use crate::lockstep::Lockstep;
use crate::platform::{LINUX_DRAM_SIZE, SYSCON_BASE, insert_card};
use crate::regs::{NUM_REGS, REG_NAMES};
#[cfg(feature = "rtl")]
use crate::rtl::{RtlCore, RtlOptions, add_boot_rom};
use crate::spi::SdCard;
use crate::{Hart, Syscon, SysconAction, Uart16550};

const INPUT_POLL_INTERVAL: u64 = 4096;

/// What `Options::parse` takes.
pub const OPTIONS_HELP: &str = "\
\x20 --disk <path>             Optional VirtIO-blk disk image
  --persist                 Write modified VirtIO disk image back on exit
  --card <path>             A file that is the SD card in the board's slot; what the guest
                            writes is in it at once
  --dram-mb <N>             DRAM size in MiB (default: 256)
  --isa <name>              rva22 or rtl, which traps on the rest (default: rva22)
  --zimt                    Add memory tagging for U-mode, a draft that Linux does not
                            know of
  --harts <N>               How many harts, up to 3 (default: 1); Linux has to be built
                            with SMP=1 to use the others
  --max-steps <N>           Stop after N instructions (default: unlimited)
  --input <text>            Scripted console input (supports \\n, \\r, \\t escapes; repeatable)
  --until <text>            Exit 0 once UART output contains <text>
  --no-reboot               Exit 0 instead of rebooting on SBI/syscon reboot
  --trace                   Print instruction trace to stderr
  --lockstep <reference>    Check each step against spike or self (slow; needs --rtl if
                            there are several harts)
  --rtl                     Run on the SystemVerilog core instead, as --isa rtl is
                            (needs --features rtl; `self` is then the simulator)
  --no-caches               Run it without its caches, which a --disk needs
  --latency <cycles>        How long its memory takes to answer (default: 1)
  -h, --help                Show this help message

Interactive controls (when stdin is a TTY):
  Ctrl-A x                  Exit simulator
  Ctrl-A a                  Send literal Ctrl-A (0x01) to guest";

#[derive(Debug, Clone)]
pub struct Options {
    pub disk: Option<PathBuf>,
    pub persist: bool,
    pub card: Option<PathBuf>,
    pub dram_size: u64,
    pub isa: Option<IsaSubset>,
    pub zimt: bool,
    pub harts: usize,
    pub max_steps: Option<u64>,
    pub input: Vec<u8>,
    pub until: Option<String>,
    pub no_reboot: bool,
    pub trace: bool,
    pub lockstep: Option<String>,
    pub rtl: bool,
    pub no_caches: bool,
    pub latency: u64,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            disk: None,
            persist: false,
            card: None,
            dram_size: LINUX_DRAM_SIZE,
            isa: None,
            zimt: false,
            harts: 1,
            max_steps: None,
            input: Vec::new(),
            until: None,
            no_reboot: false,
            trace: false,
            lockstep: None,
            rtl: false,
            no_caches: false,
            latency: 1,
        }
    }
}

impl Options {
    /// Takes one argument of the command line, and its value from `rest` if it has one. Returns
    /// false if it is none of these options.
    pub fn parse(
        &mut self,
        arg: &str,
        rest: &mut impl Iterator<Item = String>,
    ) -> Result<bool, String> {
        let mut value = || rest.next().ok_or_else(|| format!("{arg} requires a value"));
        let number = |raw: String| {
            raw.parse::<u64>()
                .map_err(|_| format!("invalid {arg} value: {raw}"))
        };
        match arg {
            "--disk" => self.disk = Some(value()?.into()),
            "--card" => self.card = Some(value()?.into()),
            "--persist" => self.persist = true,
            "--dram-mb" => {
                let mb = number(value()?)?;
                if mb == 0 {
                    return Err("--dram-mb must be greater than 0".to_string());
                }
                self.dram_size = mb
                    .checked_mul(1024 * 1024)
                    .ok_or_else(|| "--dram-mb overflow".to_string())?;
            }
            "--isa" => self.isa = IsaSubset::from_name(&value()?)?,
            "--zimt" => self.zimt = true,
            "--harts" => {
                let harts = number(value()?)?;
                if !(1..=3).contains(&harts) {
                    return Err(format!("invalid --harts: {harts} (expected 1 to 3)"));
                }
                self.harts = harts as usize;
            }
            "--max-steps" => self.max_steps = Some(number(value()?)?),
            "--input" => self.input.extend(unescape_input(&value()?)),
            "--until" => self.until = Some(value()?),
            "--no-reboot" => self.no_reboot = true,
            "--trace" => self.trace = true,
            "--lockstep" => self.lockstep = Some(value()?),
            "--rtl" => {
                self.rtl = true;
                self.isa = Some(IsaSubset::RTL);
            }
            "--no-caches" => self.no_caches = true,
            "--latency" => self.latency = number(value()?)?,
            _ => return Ok(false),
        }
        Ok(true)
    }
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

/// What runs the guest.
enum Machine {
    Simulator {
        harts: Box<Harts>,
        lockstep: Option<Box<Lockstep>>,
        trace: bool,
        steps: u64,
    },
    #[cfg(feature = "rtl")]
    Rtl { core: Box<RtlCore>, trace: bool },
}

impl Machine {
    fn new(hart: Hart, options: &Options) -> Result<Self, String> {
        if options.rtl {
            return Self::new_rtl(hart, options);
        }
        if options.lockstep.is_some() && options.harts > 1 {
            return Err("--lockstep of several harts needs --rtl".into());
        }
        Ok(Self::Simulator {
            lockstep: Lockstep::from_option(options.lockstep.as_deref(), &hart)?.map(Box::new),
            harts: Box::new(Harts::new(hart, options.harts)),
            trace: options.trace,
            steps: 0,
        })
    }

    #[cfg(not(feature = "rtl"))]
    fn new_rtl(_: Hart, _: &Options) -> Result<Self, String> {
        Err("built without the RTL core: add --features rtl".into())
    }

    #[cfg(feature = "rtl")]
    fn new_rtl(mut hart: Hart, options: &Options) -> Result<Self, String> {
        let spike = match options.lockstep.as_deref() {
            None | Some("self") => false,
            Some("spike") => true,
            Some(name) => return Err(format!("unknown reference {name:?}")),
        };
        add_boot_rom(&mut hart);
        let rtl_options = RtlOptions {
            spike,
            unchecked: options.lockstep.is_none(),
            no_caches: options.no_caches,
            latency: options.latency,
            harts: options.harts,
            zimt: options.zimt,
            ..RtlOptions::default()
        };
        Ok(Self::Rtl {
            core: Box::new(RtlCore::new(hart, &rtl_options)?),
            trace: options.trace,
        })
    }

    /// The hart that has the bus, or for the RTL core one that has only its memory and devices.
    fn system(&mut self) -> &mut Hart {
        match self {
            Self::Simulator { harts, .. } => harts.current(),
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
                harts,
                lockstep,
                trace,
                steps,
            } => {
                *steps += 1;
                let before = trace.then(|| {
                    let hart = harts.current();
                    let raw = hart.fetch_instr(hart.pc).unwrap_or(0);
                    (hart.id, hart.pc, raw, hart.regs.snapshot())
                });
                if let Some(lockstep) = lockstep {
                    let step = lockstep.step(harts.current());
                    step.map_err(|d| d.to_string())?;
                } else {
                    harts.step();
                }
                if let Some((id, pc, raw, regs)) = before {
                    if harts.count() > 1 {
                        eprint!("hart {id} ");
                    }
                    print_trace_line(harts.hart(id), *steps, pc, raw, &regs);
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

fn persist_disk(hart: &Hart, disk_path: Option<&Path>) -> Result<(), String> {
    let Some(path) = disk_path else {
        return Ok(());
    };
    let Some(virtio) = hart.bus.virtio() else {
        return Ok(());
    };
    fs::write(path, virtio.disk())
        .map_err(|e| format!("failed to write disk image {}: {e}", path.display()))
}

pub fn read_file(path: &Path, label: &str) -> Result<Vec<u8>, String> {
    fs::read(path).map_err(|e| format!("failed to read {label} {}: {e}", path.display()))
}

/// Runs what `load` puts into a hart, given the disk, until it powers off or the user ends it. A
/// reboot loads it again.
pub fn run(
    options: &Options,
    load: impl Fn(Option<Vec<u8>>) -> Result<Hart, String>,
) -> Result<ExitCode, String> {
    let build = |disk| {
        let mut hart = load(disk)?;
        if let Some(path) = &options.card {
            let card = SdCard::open(path);
            let card = card.map_err(|e| format!("SD card {}: {e}", path.display()))?;
            insert_card(&mut hart, Some(card));
        }
        if options.zimt {
            hart.csrs.enable_zimt();
        }
        Machine::new(hart, options)
    };
    let disk = options.disk.as_deref();
    let mut machine = build(disk.map(|path| read_file(path, "disk image")).transpose()?)?;

    let is_tty = io::stdin().is_terminal() && options.input.is_empty();
    let raw_guard = if is_tty {
        eprintln!("[Ctrl-A x quits]");
        Some(RawTerminal::enter())
    } else {
        None
    };

    let stdin_rx = if options.input.is_empty() {
        Some(spawn_stdin_reader())
    } else {
        None
    };
    let mut pending_input: VecDeque<u8> = options.input.iter().copied().collect();
    let mut ctrl_a_armed = false;

    let mut stdout = io::stdout();
    let mut captured = String::new();
    let mut step = 0u64;

    let exit_code = loop {
        if let Some(limit) = options.max_steps
            && step >= limit
        {
            if options.until.is_some() {
                eprintln!(
                    "TIMEOUT after {limit} steps waiting for {:?}",
                    options.until.as_deref().unwrap_or("")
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
            if let Some(ref target) = options.until {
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
                    if options.no_reboot {
                        break ExitCode::SUCCESS;
                    }
                    let current_disk = hart.bus.virtio().map(|v| v.disk().to_vec());
                    match build(current_disk) {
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

    drop(raw_guard);
    machine.print_summary();
    if options.persist {
        persist_disk(machine.system(), disk)?;
    }
    Ok(exit_code)
}
