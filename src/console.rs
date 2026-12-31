//! Runs a machine with its serial line on this terminal. `run` and `linux` differ only in what
//! they load into it, and share the options in `Options`.

mod machine;

use machine::Machine;

use std::collections::VecDeque;
use std::fs;
use std::io::{self, IsTerminal, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

use crate::decode::Instr;
use crate::harts::Harts;
use crate::isa::IsaSubset;
use crate::lockstep::Lockstep;
use crate::platform::{
    ENTROPY_BASE, ENTROPY_SIZE, ETHERNET_BASE, ETHERNET_IRQ, ETHERNET_SIZE, LINUX_DRAM_SIZE,
    MAX_HARTS, SECRET_BASE, SECRET_SIZE, SYSCON_BASE, insert_card,
};
use crate::regs::{NUM_REGS, REG_NAMES};
#[cfg(feature = "rtl")]
use crate::rtl::{RtlCore, RtlOptions, add_boot_rom};
use crate::spi::SdCard;
use crate::{
    BoardSecret, Clint, Entropy, Ethernet, RingModel, SingleHart, Syscon, SysconAction, Uart16550,
};

const INPUT_POLL_INTERVAL: u64 = 4096;
const NET_POLL_INTERVAL: u64 = 512;
/// Board `mtime` frequency when pacing idle WFI loops with an external network attached (12 MHz).
const IDLE_TICKS_PER_US: u64 = 12;

/// What `Options::parse` takes.
pub const OPTIONS_HELP: &str = "\
\x20 --disk <path>             Optional VirtIO-blk disk image
  --persist                 Write modified VirtIO disk image back on exit
  --card <path>             A file that is the SD card in the board's slot; what the guest
                            writes is in it at once
  --dram-mb <N>             DRAM size in MiB (default: 256)
  --isa <name>              rva22 or rtl, which traps on the rest (default: rva22)
  --no-zimt                 Disable memory tagging for U-mode (needed for --lockstep spike)
  --zimt                    Enable memory tagging for U-mode (the default)
  --harts <N>               How many harts, up to 4 (default: 1); Linux has to be built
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
  --net <name>              Attach Ethernet (and entropy/secret) on Unix sockets <name>.{board,host}
  --seed <N>                Seed for the simulated ring oscillators (attaches entropy device)
  --ring <spec>             Ring pattern RING=PATTERN[@MS] (repeatable; attaches entropy device)
  --secret <path>           32-byte board secret file at 0x100b0000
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
    pub net: Option<String>,
    pub seed: Option<u64>,
    pub rings: Vec<String>,
    pub secret: Option<PathBuf>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            disk: None,
            persist: false,
            card: None,
            dram_size: LINUX_DRAM_SIZE,
            isa: None,
            zimt: true,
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
            net: None,
            seed: None,
            rings: Vec::new(),
            secret: None,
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
            "--no-zimt" => self.zimt = false,
            "--zimt" => self.zimt = true,
            "--harts" => {
                let harts = number(value()?)? as usize;
                if !(1..=MAX_HARTS).contains(&harts) {
                    return Err(format!(
                        "invalid --harts: {harts} (expected 1 to {MAX_HARTS})"
                    ));
                }
                self.harts = harts;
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
            "--net" => self.net = Some(value()?),
            "--seed" => self.seed = Some(number(value()?)?),
            "--ring" => self.rings.push(value()?),
            "--secret" => self.secret = Some(value()?.into()),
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

fn print_trace_line(hart: &crate::Hart, step: u64, pc: u64, raw: u32, before: &[u64; NUM_REGS]) {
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

fn persist_disk(bus: &crate::Bus, disk_path: Option<&Path>) -> Result<(), String> {
    let Some(path) = disk_path else {
        return Ok(());
    };
    let Some(virtio) = bus.virtio() else {
        return Ok(());
    };
    fs::write(path, virtio.disk())
        .map_err(|e| format!("failed to write disk image {}: {e}", path.display()))
}

pub fn read_file(path: &Path, label: &str) -> Result<Vec<u8>, String> {
    fs::read(path).map_err(|e| format!("failed to read {label} {}: {e}", path.display()))
}

fn attach_board_devices(hart: &mut SingleHart, options: &Options) -> Result<(), String> {
    let want_board = options.net.is_some()
        || options.seed.is_some()
        || !options.rings.is_empty()
        || options.secret.is_some();
    if !want_board {
        return Ok(());
    }
    if options.rtl {
        return Err("--net/--seed/--ring/--secret are for the simulator (use Vsoc for RTL)".into());
    }
    let mut rings = RingModel::new(options.seed.unwrap_or(0));
    for spec in &options.rings {
        rings.set_pattern(spec)?;
    }
    hart.bus
        .attach(ENTROPY_BASE, ENTROPY_SIZE, Box::new(Entropy::new(rings)));

    let mut secret_bytes = [0u8; 32];
    if let Some(ref path) = options.secret {
        let raw = read_file(path, "board secret")?;
        if raw.len() < 32 {
            return Err(format!("{} has fewer than 32 bytes", path.display()));
        }
        secret_bytes.copy_from_slice(&raw[..32]);
    }
    hart.bus.attach(
        SECRET_BASE,
        SECRET_SIZE,
        Box::new(BoardSecret::new(secret_bytes)),
    );

    if let Some(ref net_name) = options.net {
        let eth = Ethernet::connect(net_name)?;
        hart.bus
            .attach_with_irq(ETHERNET_BASE, ETHERNET_SIZE, ETHERNET_IRQ, Box::new(eth));
    }
    if let Some(clint) = hart.bus.clint_mut() {
        // Match the RTL SoC's effective ~2 instructions per `mtime` tick per core
        // (48 MHz cores / 12 MHz `mtime` at ~2 CPI).
        clint.set_divider(2 * options.harts as u64);
    }
    hart.sync_bus_state();
    Ok(())
}

/// Runs what `load` puts into a hart, given the disk, until it powers off or the user ends it. A
/// reboot loads it again.
pub fn run(
    options: &Options,
    load: impl Fn(Option<Vec<u8>>) -> Result<SingleHart, String>,
) -> Result<ExitCode, String> {
    let build = |disk| {
        let mut hart = load(disk)?;
        if let Some(path) = &options.card {
            let card = SdCard::open(path);
            let card = card.map_err(|e| format!("SD card {}: {e}", path.display()))?;
            insert_card(&mut hart.bus, Some(card));
        }
        if options.zimt {
            hart.csrs.enable_zimt();
        } else {
            hart.csrs.disable_zimt();
        }
        attach_board_devices(&mut hart, options)?;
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
    let has_net = options.net.is_some();
    let mut wfi_anchor: Option<(Instant, u64)> = None;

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
        let bus = machine.bus();

        if bus.uart().is_some_and(Uart16550::has_tx)
            && let Some(uart) = bus.uart_mut()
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

        if let Some(action) = bus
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
                    let current_disk = bus.virtio().map(|v| v.disk().to_vec());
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

        if has_net && (step.is_multiple_of(NET_POLL_INTERVAL) || !awake) {
            let eth_active = bus
                .device_mut::<Ethernet>(ETHERNET_BASE)
                .is_some_and(Ethernet::poll);
            if awake || eth_active {
                wfi_anchor = None;
            }
        } else if awake {
            wfi_anchor = None;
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

            let mut pushed_uart = false;
            if !pending_input.is_empty()
                && let Some(uart) = bus.uart_mut()
                && uart.rx_enabled()
                && uart.rx_len() == 0
                && let Some(byte) = pending_input.pop_front()
            {
                uart.push_rx(byte);
                pushed_uart = true;
            }

            if has_net
                && !awake
                && !pushed_uart
                && let Some(mtime) = bus.clint().map(Clint::mtime)
            {
                let (start, start_mtime) = *wfi_anchor.get_or_insert((Instant::now(), mtime));
                let elapsed_us = start.elapsed().as_micros() as u64;
                let target_us = mtime.saturating_sub(start_mtime) / IDLE_TICKS_PER_US;
                if target_us > elapsed_us {
                    let sleep_us = (target_us - elapsed_us).min(500);
                    if sleep_us >= 100 {
                        thread::sleep(Duration::from_micros(sleep_us));
                    }
                }
            }
        }
    };

    drop(raw_guard);
    machine.print_summary();
    if options.persist {
        persist_disk(machine.bus(), disk)?;
    }
    Ok(exit_code)
}
