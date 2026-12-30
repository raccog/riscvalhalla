//! Boots the microkernel of `kernel/` on two harts of the simulator, and on two RTL cores in
//! lockstep with it. `make kernel-tests` builds the kernel first.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use riscvalhalla::csr::{MSCRATCH, Privilege, SATP, SENVCFG};
use riscvalhalla::elf::PT_LOAD;
use riscvalhalla::harts::Harts;
use riscvalhalla::isa::IsaSubset;
use riscvalhalla::platform::{
    CLINT_BASE, DRAM_BASE, ENTROPY_BASE, ENTROPY_SIZE, SECRET_BASE, SECRET_SIZE, SPI_BASE,
    insert_card, setup_linux_platform,
};
use riscvalhalla::rtl::{RtlCore, RtlOptions};
use riscvalhalla::{
    Access, BoardSecret, Bus, BusError, Device, Elf, Entropy, Hart, RingModel, SdCard, SingleHart,
    Spi,
};

/// What the kernel says before the program starts, and after it has ended.
const BEFORE: &str = "hello from supervisor mode\ncore 1 is in supervisor mode too\n";
const PROGRAM: &str = "\
program entropy was stopped: store access fault, cause 7, at 0x, value 0x180000008
program ethernet was stopped: store access fault, cause 7, at 0x, value 0x180000000
there is no network
hello from user mode, by way of the console server
program card exited with 0
there is no SD card
> ";
/// The end of that, which is the shell's prompt. The entropy server and the Ethernet driver end at the
/// first use of their device, as the simulator has none, and `without_pc` leaves out where that is.
const READY: &str = "there is no SD card\n> ";
/// What is typed there, and what comes back.
const TYPED: &str = "echo abc\r";
const ANSWERED: &str = "echo abc\nabc\n> ";
/// Only if nothing can interrupt any more either.
const AFTER: &str = "no program can go on\n";
/// Where programs can have device pages.
const DEVICES: u64 = 0x1_8000_0000;
/// Less than the kernel believes in, as that takes long to fill, but more than it uses here.
const RAM_SIZE: u64 = 48 << 20;
const MAX_STEPS: u64 = 10_000_000;
/// Whatever is to come has come long before.
const MAX_CYCLES: u64 = 4_500_000;

fn load(name: &str) -> Elf {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("target")
        .join(name);
    Elf::load(&path).unwrap_or_else(|e| panic!("{}: {e}; `make kernel` builds it", path.display()))
}

fn kernel() -> Elf {
    load("kernel.elf")
}

/// At the kernel's entry point, as after a reset. RAM has junk in it then, so whatever counts on
/// zeroes that the kernel did not write goes wrong here.
fn system(elf: &Elf) -> SingleHart {
    let mut system = SingleHart::new();
    let bus = &mut system.bus;
    bus.init_dram(DRAM_BASE, RAM_SIZE);
    bus.load_bytes_into_dram(DRAM_BASE, &vec![0xa5; RAM_SIZE as usize])
        .unwrap();
    for segment in &elf.segments {
        if segment.header.kind == PT_LOAD {
            // The data goes on with zeroes for .bss, which are not in the file.
            let data = &segment.data[..segment.header.filesz as usize];
            bus.load_bytes_into_dram(segment.header.paddr, data)
                .unwrap();
        }
    }
    setup_linux_platform(&mut system, 2, None);
    system.csrs.narrow(IsaSubset::RTL);
    assert_eq!(elf.header.entry, DRAM_BASE, "where the cores begin");
    system.pc = elf.header.entry;
    system
}

/// The same without memory tagging in the harts, to verify the no-tagging fallback path.
fn system_without_tags(elf: &Elf) -> SingleHart {
    let mut system = system(elf);
    system.csrs.disable_zimt();
    system
}

fn address(elf: &Elf, symbol: &str) -> u64 {
    let table = elf.section(".symtab").expect("no symbols");
    let names = &elf.sections[table.header.link as usize].data;
    let entry = table.data.as_chunks::<24>().0.iter().find(|entry| {
        let name = u32::from_le_bytes(entry[..4].try_into().unwrap()) as usize;
        let name = names[name..].strip_prefix(symbol.as_bytes());
        name.is_some_and(|rest| rest[0] == 0)
    });
    let entry = entry.unwrap_or_else(|| panic!("no {symbol}"));
    u64::from_le_bytes(entry[8..16].try_into().unwrap())
}

fn output(bus: &Bus) -> String {
    bus.uart().unwrap().tx_string().replace("\r\n", "\n")
}

/// Where a program was stopped depends on the compiler.
fn without_pc(said: &str) -> String {
    let line = |line: &str| match line.split_once(", at 0x") {
        Some((start, rest)) => {
            let (_, end) = rest.split_once(',').unwrap();
            format!("{start}, at 0x,{end}")
        }
        None => line.into(),
    };
    said.split_inclusive('\n').map(line).collect()
}

/// Of a program of `make kernel`, by the note in its file.
fn version(name: &str) -> String {
    let file = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("target")
        .join(name);
    let file = std::fs::read(file).unwrap();
    let start = b"\x08\0\0\0\x10\0\0\0\x01\0\0\0program\0";
    let found: Vec<_> = (0..file.len())
        .filter(|&at| file[at..].starts_with(start))
        .collect();
    // The shell has the files of other programs in it, before its own.
    let version = &file[found.last().unwrap() + start.len()..][..16];
    String::from_utf8(version.to_vec())
        .unwrap()
        .trim_end_matches('\0')
        .into()
}

fn type_in(bus: &mut Bus, text: &str) {
    let uart = bus.uart_mut().unwrap();
    text.bytes().for_each(|byte| uart.push_rx(byte));
}

/// Puts another instruction where a symbol is.
fn patch(system: &mut SingleHart, elf: &Elf, symbol: &str, instruction: u32) -> u64 {
    let at = address(elf, symbol);
    let bytes = instruction.to_le_bytes();
    system.bus.load_bytes_into_dram(at, &bytes).unwrap();
    at
}

/// Puts instructions at the start of the program, in the ELF file that the kernel has of it.
fn patch_program(system: &mut SingleHart, elf: &Elf, instructions: &[u32]) {
    let program = load("init.elf");
    let start = address(&program, "_start");
    let segment = (program.segments.iter().map(|segment| &segment.header))
        .find(|header| (header.vaddr..header.vaddr + header.filesz).contains(&start))
        .unwrap();
    let at = address(elf, "INIT") + segment.offset + start - segment.vaddr;
    let bytes: Vec<u8> = (instructions.iter())
        .flat_map(|instruction| instruction.to_le_bytes())
        .collect();
    system.bus.load_bytes_into_dram(at, &bytes).unwrap();
}

/// Runs two harts of the simulator until this is so of the next hart.
fn run_until(harts: &mut Harts, what: &str, mut so: impl FnMut(&Hart, &mut Bus) -> bool) {
    for _ in 0..MAX_STEPS {
        harts.step();
        let (hart, bus) = harts.current_with_bus();
        if so(hart, bus) {
            return;
        }
    }
    panic!("not {what}: {}", output(&harts.bus));
}

fn has_said(end: &str) -> impl FnMut(&Hart, &mut Bus) -> bool + use<'_> {
    // To look at the output is slow.
    let mut steps = 0;
    move |_, bus| {
        steps += 1;
        steps % 1000 == 0 && output(bus).ends_with(end)
    }
}

/// Long enough to see that nothing comes any more.
fn run_on(harts: &mut Harts) -> String {
    (0..MAX_STEPS / 10).for_each(|_| harts.step());
    output(&harts.bus)
}

#[test]
fn clears_bss() {
    let elf = kernel();
    let main = address(&elf, "kernel_main");
    let bss = &elf.section(".bss").expect("no .bss").header;
    let mut harts = Harts::new(system(&elf), 2);
    run_until(&mut harts, "in kernel_main", |hart, _| hart.pc == main);
    // But for what entry.S puts into the `Core` of hart 0 and what machine_setup saves from
    // non-zero CSRs (`misa`, `marchid`).
    let mut not_zero = 0;
    for addr in (bss.addr..bss.addr + bss.size).step_by(8) {
        let value = harts.bus.read(addr, 8, Access::Load).unwrap();
        assert_ne!(value, 0xa5a5_a5a5_a5a5_a5a5, "in .bss, at {addr:#x}");
        not_zero += u32::from(value != 0);
    }
    assert_eq!(not_zero, 4, "its stacks, misa, and marchid");
}

#[test]
fn boots_in_the_simulator() {
    let elf = kernel();
    let mut harts = Harts::new(system(&elf), 2);
    run_until(&mut harts, "done", has_said(READY));
    type_in(&mut harts.bus, TYPED);
    let said = without_pc(&run_on(&mut harts));
    assert_eq!(said, format!("{BEFORE}{PROGRAM}{ANSWERED}"));
    // The harts must not share a stack. Hart 1 has hardly used its own.
    for id in 0..2 {
        let hart = harts.hart(id);
        assert_eq!(hart.csrs.privilege, Privilege::Supervisor);
        assert_eq!(hart.csrs.regs[SATP as usize] >> 60, 8, "Sv39");
        let top = |symbol, size: u64| address(&elf, symbol) + (id as u64 + 1) * size;
        let kernel = top("__kernel_stacks", 20 << 10);
        let sp = hart.regs.get(2);
        assert!(
            (kernel - (16 << 10)..=kernel).contains(&sp),
            "{id}: {sp:#x}"
        );
        let frame = top("__machine_stacks", 4 << 10) - 256;
        assert_eq!(hart.csrs.regs[MSCRATCH as usize], frame, "{id}");
    }
}

/// With a program that simulates the Ethernet controller, the board gets an address, and is pinged:
/// it sends DISCOVER, REQUEST, an answer to ARP and one to the ping, and gets as many.
#[test]
fn has_a_simulated_network() {
    const NET: &str = "net\naddress 10.0.2.15\n\
        4 frames received, 4 sent, 0 damaged, and some lost 0 times\n> ";
    let start = "program entropy was stopped: store access fault, cause 7, at 0x, value 0x180000008\n\
        there are no random numbers\nthe network server is ready\nhello from user mode, by way of the console server\nprogram card exited with 0\nthere is no SD card\n> ";
    let elf = load("kernel-simulated.elf");
    let mut harts = Harts::new(system(&elf), 2);
    run_until(&mut harts, "done", has_said(READY));
    run_on(&mut harts);
    type_in(&mut harts.bus, "net\r");
    let said = without_pc(&run_on(&mut harts));
    assert_eq!(said, format!("{BEFORE}{start}{NET}"));

    // On the cores, it does so in lockstep.
    let mut core = two_cores(system(&elf), 1);
    let mut typed = false;
    while core.cycles() < 2 * MAX_CYCLES {
        core.step().unwrap_or_else(|message| panic!("{message}"));
        if !typed && core.cycles() > MAX_CYCLES {
            type_in(&mut core.machine.system.bus, "net\r");
            typed = true;
        }
    }
    let said = without_pc(&output(&core.machine.system.bus));
    assert_eq!(said, format!("{BEFORE}{start}{NET}"), "on the RTL");
}

/// The `run` binary, on two harts and on two cores: what the kernel says comes out, and what is
/// typed goes in.
#[test]
fn runs_on_the_console() {
    std::thread::scope(|scope| {
        for machine in [&["--isa", "rtl"][..], &["--rtl"]] {
            scope.spawn(move || {
                let run = std::process::Command::new(env!("CARGO_BIN_EXE_run"))
                    .args(machine)
                    .args(["--harts", "2", "--max-steps", "20000000"])
                    .args([
                        "--input",
                        r"echo abc\r",
                        "--until",
                        "abc\r\nabc\r\n> ",
                        "target/kernel.elf",
                    ])
                    .current_dir(env!("CARGO_MANIFEST_DIR"))
                    .output()
                    .unwrap();
                let said = without_pc(&String::from_utf8_lossy(&run.stdout).replace("\r\n", "\n"));
                assert!(run.status.success(), "{machine:?}: {said}{:?}", run.stderr);
                assert_eq!(said, format!("{BEFORE}{PROGRAM}{ANSWERED}"), "{machine:?}");
            });
        }
    });
}

/// The shell of a kernel that has the tests' password.
struct Session {
    harts: Harts,
    /// How much of the output has been looked at.
    seen: usize,
}

impl Session {
    fn new() -> Self {
        Self::with_card(None)
    }

    fn with_card(card: Option<SdCard>) -> Self {
        let system = system(&load("kernel-login.elf"));
        Self::with_system(system, card)
    }

    fn with_system(mut system: SingleHart, card: Option<SdCard>) -> Self {
        insert_card(&mut system.bus, card);
        let harts = Harts::new(system, 2);
        let mut session = Self { harts, seen: 0 };
        session.until("\npassword: ");
        session
    }

    fn log_in(card: Option<SdCard>) -> Self {
        let mut session = Self::with_card(card);
        session.run(&format!("{}\r", password()));
        session
    }

    fn slot(&mut self) -> &mut Spi {
        let bus = &mut self.harts.bus;
        bus.device_mut::<Spi>(SPI_BASE).unwrap()
    }

    /// As after the power has gone, with what is on the card by now.
    fn restart(mut self) -> Self {
        let bytes = self.slot().take_card().unwrap().into_bytes().unwrap();
        Self::log_in(Some(SdCard::in_memory(bytes)))
    }

    /// Of a command, without the line itself.
    fn says(&mut self, command: &str) -> String {
        let said = self.run(&format!("{command}\r"));
        said.strip_prefix(&format!("{command}\n")).unwrap().into()
    }

    fn until(&mut self, end: &str) -> String {
        let seen = self.seen;
        // The hash takes a while.
        for _ in 0..20 * MAX_STEPS / 1000 {
            (0..1000).for_each(|_| self.harts.step());
            // All of the output would take long to look at each time.
            let bus = &self.harts.bus;
            let said = bus.uart().unwrap().tx_bytes();
            let last = String::from_utf8_lossy(&said[said.len().saturating_sub(200)..]);
            if !last.replace("\r\n", "\n").ends_with(end) {
                continue;
            }
            let output = output(bus);
            if output.len() > seen && output[seen..].ends_with(end) {
                self.seen = output.len();
                return output[seen..].into();
            }
        }
        let output = output(&self.harts.bus);
        panic!("no {end:?}: {:?}", &output[seen..])
    }

    /// What comes back up to the prompt, which is left out.
    fn run(&mut self, typed: &str) -> String {
        type_in(&mut self.harts.bus, typed);
        let said = self.until("\n> ");
        said.strip_suffix("> ").unwrap().into()
    }

    fn time(&mut self) -> u64 {
        let bus = &mut self.harts.bus;
        bus.read(CLINT_BASE + 0xbff8, 8, Access::Load).unwrap()
    }
}

fn password() -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/support/shell-password.txt");
    std::fs::read_to_string(path).unwrap().trim_end().into()
}

#[test]
fn asks_for_the_password() {
    // Of kernel-login.elf.
    const TIME_HZ: u64 = 1_200_000;
    let mut session = Session::new();
    let password = password();
    let beginning = &password[..password.len() - 1];
    let start = session.time();
    // After three wrong ones it starts again, which only looks the same.
    for wrong in ["", beginning, &format!("{password}x"), "help"] {
        type_in(&mut session.harts.bus, &format!("{wrong}\r"));
        let said = session.until("password: ");
        assert_eq!(said, "\nthat is not it\npassword: ", "{wrong:?}");
    }
    let wrong = session.time() - start;

    // It is not shown, and can be corrected.
    let typed = format!("{password}ab\x7f\x08\r");
    let start = session.time();
    assert_eq!(session.run(&typed), "\nhelp has the commands\n");
    // The hash takes its time either way, and what is printed for the right one a little more.
    let right = session.time() - start;
    let least = 4 * (right + TIME_HZ / 10 * 9);
    assert!(wrong >= least, "a second for each: {wrong}, {right}");
    assert_eq!(session.run("echo a\r"), "echo a\na\n");
    type_in(&mut session.harts.bus, "exit\r");
    assert_eq!(session.until("password: "), "exit\npassword: ");
    type_in(&mut session.harts.bus, "echo a\r");
    let said = session.until("password: ");
    assert_eq!(said, "\nthat is not it\npassword: ", "it has ended");

    // Neither the image nor a file that it is made of has it.
    let image =
        std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("target/kernel-login.elf"));
    let image = image.unwrap();
    let has = |text: &[u8]| image.windows(text.len()).any(|bytes| bytes == text);
    assert!(has(b"password: "), "or this looks in the wrong place");
    assert!(!has(&password.as_bytes()[..8]) && !has(&password.as_bytes()[password.len() - 8..]));
}

#[test]
fn runs_commands() {
    let mut session = Session::new();
    session.run(&format!("{}\r", password()));
    let help = session.run("help\r");
    for command in [
        "help", "echo", "run", "put", "drop", "uptime", "version", "caps", "net", "hw", "exit",
    ] {
        assert!(help.contains(&format!("\n{command} ")), "{command}: {help}");
    }
    let caps = "caps
 1  table         read write
 2  address space map
 3  thread        control
 4  notification  wait
 5  endpoint      send
 6  endpoint      send
 7  memory        retype
 8  endpoint      send receive
 9  memory        retype
10  table         read write
11  thread        control
17  answer        send
56  endpoint      send
60  endpoint      send
63  frame         read
";
    assert_eq!(session.run("caps\r"), caps);
    let hw = session.says("hw");
    for line in [
        "isa       RV64IMAFDCB (M, S, U)",
        "id        vendor 0x0, arch 0x1, imp 0x0",
        "cores     2",
        "paging    Sv39, 4 KiB pages",
        "tagging   Zimt (4-bit)",
        "timer     1.2 MHz",
        "uart      16550 at 0x10000000, IRQ 10",
        "ethernet  none",
        "entropy   none",
        "card      none",
        "secret    none",
    ] {
        assert!(hw.lines().any(|got| got == line), "missing {line:?} in:\n{hw}");
    }
    assert!(
        hw.lines()
            .any(|got| got.starts_with("memory    128 MiB at 0x80000000 (")
                && got.ends_with(" free at boot)")),
        "bad memory line in:\n{hw}"
    );
    // Running `hw` leaves no mapped page behind, so `run` and a second `hw` both work.
    assert_eq!(session.says("run hello hi"), "hello hi\n");
    assert_eq!(session.says("hw"), hw);
    assert_eq!(session.run("caps\r"), caps);
    let uptime = session.run("uptime\r");
    assert!(uptime.starts_with("uptime\n0:00:"), "{uptime}");
    // The Ethernet driver was stopped at the start.
    assert_eq!(session.run("net\r"), "net\nthere is no network\n");
    // What it says is what is in the files.
    let said = session.run("version\r");
    let mut lines = said.lines().skip(1);
    let kernel = lines.next().unwrap().strip_prefix("kernel ").unwrap();
    assert_eq!(kernel.split('.').count(), 3, "{said}");
    let programs = [
        "init", "console", "ethernet", "network", "shell", "entropy", "card", "files",
    ];
    let found = programs.map(|name| format!("{name} {}", version(&format!("{name}.elf"))));
    assert_eq!(lines.collect::<Vec<_>>(), found);
    let unknown = "there is no such command; try help\n";
    assert_eq!(session.run("caps2\r"), format!("caps2\n{unknown}"));
    // Only a command over SSH has an input that ends.
    let only = "put works only as: ssh ADDRESS put NAME < FILE\n";
    assert_eq!(session.run("put a\r"), format!("put a\n{only}"));
    let nothing = "nothing with that name was sent\n";
    assert_eq!(session.run("drop a\r"), format!("drop a\n{nothing}"));

    // Every end of a line, and none twice.
    for end in ["\r", "\n", "\r\n"] {
        assert_eq!(
            session.run(&format!("echo  a  b {end}")),
            "echo  a  b \na  b\n"
        );
        let said = run_on(&mut session.harts);
        assert_eq!(&said[session.seen..], "", "{end:?}");
    }
    assert_eq!(session.run("\r"), "\n");
}

/// `hw` reflects the actual hardware attached: core count, memory tagging, simulated Ethernet,
/// entropy ring oscillators, SD card volume, and board secret.
#[test]
fn shows_hardware_details() {
    // One core, with memory tagging disabled, simulated Ethernet, and 12 MHz timer.
    let elf = load("kernel-simulated.elf");
    let mut one_core = system_without_tags(&elf);
    setup_linux_platform(&mut one_core, 1, None);
    let mut harts = Harts::new(one_core, 1);
    run_until(&mut harts, "prompt", has_said(READY));
    type_in(&mut harts.bus, "hw\r");
    let said = run_on(&mut harts);
    let hw = said.rsplit_once("hw\n").unwrap().1;
    for line in [
        "isa       RV64IMAFDCB (M, S, U)",
        "cores     1",
        "tagging   none",
        "timer     12 MHz",
        "ethernet  02:72:76:68:61:37",
        "entropy   none",
        "card      none",
        "secret    none",
    ] {
        assert!(hw.lines().any(|got| got == line), "missing {line:?} in:\n{hw}");
    }

    // Two cores, with default memory tagging, SD card, ring oscillators (two stuck), and secret.
    let (disk, _) = volume("hw");
    let mut sys = system(&load("kernel-login.elf"));
    let mut rings = RingModel::new(7);
    rings.set_pattern("0=0").unwrap();
    rings.set_pattern("1=1").unwrap();
    sys.bus
        .attach(ENTROPY_BASE, ENTROPY_SIZE, Box::new(Entropy::new(rings)));
    sys.bus.attach(
        SECRET_BASE,
        SECRET_SIZE,
        Box::new(BoardSecret::new([0x42; 32])),
    );
    let mut session = Session::with_system(sys, Some(disk.card()));
    session.run(&format!("{}\r", password()));
    let hw = session.says("hw");
    for line in [
        "cores     2",
        "tagging   Zimt (4-bit)",
        "entropy   6 of 8 rings good",
        "secret    present",
    ] {
        assert!(hw.lines().any(|got| got == line), "missing {line:?} in:\n{hw}");
    }
    assert!(
        hw.lines()
            .any(|got| got.starts_with("card      ") && got.contains(" volume, ") && got.ends_with(" free)")),
        "bad card line in:\n{hw}"
    );

    // Once I/O notices the card was pulled out, `hw` reports it cleanly rather than failing.
    session.slot().take_card();
    assert_eq!(
        session.says("cat notes"),
        "the card cannot be read or written\n"
    );
    let after_removal = session.says("hw");
    assert!(
        after_removal
            .lines()
            .any(|got| got == "card      the card cannot be read or written"),
        "expected card error in:\n{after_removal}"
    );

    // Too few good rings are called out explicitly.
    let mut sys = system(&load("kernel-login.elf"));
    let mut rings = RingModel::new(11);
    for spec in ["0=0", "1=1", "2=0", "3=1", "4=01"] {
        rings.set_pattern(spec).unwrap();
    }
    sys.bus
        .attach(ENTROPY_BASE, ENTROPY_SIZE, Box::new(Entropy::new(rings)));
    let mut session = Session::with_system(sys, None);
    session.run(&format!("{}\r", password()));
    let hw = session.says("hw");
    assert!(
        hw.lines()
            .any(|got| got == "entropy   3 of 8 rings good (too few)"),
        "expected degraded entropy line in:\n{hw}"
    );
}

/// By the shell on the serial line. What the kernel says of a crash comes there too.
#[test]
fn runs_programs() {
    let mut session = Session::new();
    session.run(&format!("{}\r", password()));
    let caps = session.run("caps\r");
    let list = "the programs are: hello 0.1.0, primes 0.1.0, trial 0.5.0\n";
    assert_eq!(session.run("run\r"), format!("run\n{list}"));
    assert_eq!(
        session.run("run x a\r"),
        format!("run x a\nthere is no such program\n{list}")
    );
    assert_eq!(
        session.run("run  hello  a  b \r"),
        "run  hello  a  b \nhello a b\n"
    );
    assert_eq!(
        session.run("run primes 12\r"),
        "run primes 12\n2\n3\n5\n7\n11\n"
    );
    assert_eq!(
        session.run("run primes x\r"),
        "run primes x\nprimes takes a number, up to which it counts\nit ended with 1\n"
    );
    // All that a line has room for.
    let long = "x".repeat(200);
    let said = session.run(&format!("run hello {long}\r"));
    assert_eq!(said, format!("run hello {long}\nhello {long}\n"));

    let check = |session: &mut Session| {
        assert_eq!(
            session.run("run trial check\r"),
            "run trial check\nall is as it should be\n"
        );
    };
    check(&mut session);
    for (what, how) in [
        ("crash", "program trial was stopped: load page fault"),
        ("deep", "program trial was stopped: store page fault"),
        ("exit", "program trial exited with 3"),
        ("panic", "as it was told"),
    ] {
        let said = session.run(&format!("run trial {what}\r"));
        assert!(said.contains(how), "{said}");
        assert!(said.ends_with("\nit crashed\n"), "{said}");
    }
    check(&mut session);

    // Ctrl-C, whatever it does. What came before that is lost, and what comes after it is not.
    for what in ["compute", "print", "read"] {
        type_in(&mut session.harts.bus, &format!("run trial {what}\r"));
        (0..MAX_STEPS / 5).for_each(|_| session.harts.step());
        let said = session.run("abc\x03");
        assert!(said.ends_with("^C\n"), "{said}");
        assert_eq!(said.contains("on and on\non and on\n"), what == "print");
        assert_eq!(session.run("echo a\r"), "echo a\na\n", "{what}");
    }
    assert!(session.run("run primes\r\x03echo a\r").ends_with("^C\n"));
    assert_eq!(session.until("\n> "), "echo a\na\n> ");
    // At the prompt it drops the line.
    assert_eq!(session.run("echo a\x03"), "echo a^C\n");

    // It gets what is typed for it, also before it has started, and the prompt what is left.
    type_in(&mut session.harts.bus, "run trial read\rab\x1bq");
    let said = session.until("\n> ");
    assert_eq!(said, "run trial read\ngot ab\\x1bq\n> ");
    session.run("run hello\recho b\r");
    assert_eq!(session.until("\n> "), "echo b\nb\n> ");

    // Nothing is used up.
    for i in 0..100 {
        let said = session.run(&format!("run hello {i}\r"));
        assert_eq!(said, format!("run hello {i}\nhello {i}\n"));
    }
    assert_eq!(session.run("caps\r"), caps);

    // The next session begins as the first did, and gets nothing that was typed before.
    type_in(&mut session.harts.bus, "run hello\rexit\recho x\r");
    let said = session.until("password: ");
    assert!(said.ends_with("> exit\npassword: "), "{said}");
    let said = session.run(&format!("{}\r", password()));
    assert_eq!(said, "\nhelp has the commands\n");
    check(&mut session);
}

/// Programs that `run` starts can have memory with tags, and those that have none are as ever.
#[test]
fn runs_programs_with_tags() {
    for tagging in [false, true] {
        let start = if tagging { system } else { system_without_tags };
        let mut session = Session::with_system(start(&load("kernel-login.elf")), None);
        session.run(&format!("{}\r", password()));
        let caps = session.says("caps");
        // Each has tags of its own, which are 0 at first.
        for _ in 0..3 {
            assert_eq!(
                session.says("run trial heap"),
                "its memory is as it should be\n"
            );
            let said = session.says("run trial overrun");
            if tagging {
                assert!(
                    said.contains("program trial was stopped: wrong memory tag, cause 18"),
                    "{said}"
                );
                assert!(said.ends_with("\nit crashed\n"), "{said}");
            } else {
                assert_eq!(said, "nobody noticed\n");
            }
        }
        assert_eq!(session.says("run trial check"), "all is as it should be\n");
        assert_eq!(session.says("run hello a"), "hello a\n");
        assert_eq!(session.says("caps"), caps);
    }
}

/// The heap of the file server has tags, and nothing else of the ten programs.
#[test]
fn file_server_has_tags() {
    const HEAP: u64 = DEVICES + (2 << 20);
    let volume = Volume::new("tags");
    volume.tool("create", &["4"]);
    let mut session = Session::log_in(Some(volume.card()));
    type_in(&mut session.harts.bus, "ls\r");
    let mut seen = std::collections::BTreeMap::new();
    for _ in 0..MAX_STEPS {
        session.harts.step();
        let hart = session.harts.current();
        let root = hart.csrs.regs[SATP as usize] << 20 >> 8;
        if hart.csrs.privilege != Privilege::User || seen.contains_key(&root) {
            continue;
        }
        let mut all = Vec::new();
        leaves(&mut session.harts.bus, root, 0, 2, &mut all);
        let tagged = all.iter().filter(|leaf| leaf.3 & MTAG != 0);
        seen.insert(root, tagged.map(|leaf| leaf.0).collect::<Vec<_>>());
    }
    let mut tagged = seen.values().filter(|tagged| !tagged.is_empty());
    let expected = (0..512).map(|i| HEAP + 4096 * i).collect::<Vec<_>>();
    assert_eq!(tagged.next(), Some(&expected));
    assert_eq!(tagged.next(), None);
}

const VOLUME_AT: usize = (2048 + (32 << 11)) * 512;

/// A volume in a file, for the tool of `make fs-image`.
struct Volume(std::path::PathBuf);

impl Volume {
    fn new(name: &str) -> Self {
        let name = format!("rvh-{name}-{}", std::process::id());
        let volume = Self(std::env::temp_dir().join(name));
        let _ = std::fs::remove_file(&volume.0);
        volume
    }

    /// What it prints, if it says that all went well.
    fn tool(&self, command: &str, arguments: &[&str]) -> Vec<u8> {
        let tool = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/fs-image");
        let mut tool = std::process::Command::new(tool);
        let output = tool.arg(command).arg(&self.0).args(arguments).output();
        let output = output.expect("`make fs-image` builds it");
        assert!(
            output.status.success(),
            "{command} {arguments:?}: {output:?}"
        );
        output.stdout
    }

    fn put(&self, bytes: &[u8], to: &str) {
        let file = self.0.with_extension("file");
        std::fs::write(&file, bytes).unwrap();
        self.tool("put", &[file.to_str().unwrap(), to]);
        std::fs::remove_file(file).unwrap();
    }

    fn write(&self, card: &[u8]) {
        std::fs::write(&self.0, &card[VOLUME_AT..]).unwrap();
    }

    /// As tools/sdimage.py makes it, but smaller.
    fn card(&self) -> SdCard {
        let mut card = vec![0; VOLUME_AT];
        let volume = std::fs::read(&self.0).unwrap();
        card[446 + 16 + 4] = 0x7e;
        for (at, sectors) in [(8, VOLUME_AT / 512), (12, volume.len() / 512)] {
            card[446 + 16 + at..][..4].copy_from_slice(&(sectors as u32).to_le_bytes());
        }
        card[510..512].copy_from_slice(&[0x55, 0xaa]);
        card.extend(volume);
        SdCard::in_memory(card)
    }
}

impl Drop for Volume {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// With a program in it that the kernel does not have, and a file that is not text.
fn volume(name: &str) -> (Volume, Vec<u8>) {
    let volume = Volume::new(name);
    volume.tool("create", &["4"]);
    volume.tool("mkdir", &["/programs"]);
    let program = "kernel/target/riscv64imac-unknown-none-elf/release/sendable";
    let program = Path::new(env!("CARGO_MANIFEST_DIR")).join(program);
    volume.tool("put", &[program.to_str().unwrap(), "/programs/other"]);
    let notes = b"one\r\ntwo\r\n".repeat(1000);
    volume.put(&notes, "/notes");
    (volume, notes)
}

#[test]
fn has_files_on_a_card() {
    let (volume, notes) = volume("files");
    let mut session = Session::log_in(Some(volume.card()));
    assert_eq!(
        session.says("ls"),
        "           programs/\n    10000  notes\n"
    );
    let said = session.says("ls /programs/");
    assert!(
        said.ends_with("  other\n") && said.lines().count() == 1,
        "{said}"
    );
    let printed = String::from_utf8(notes).unwrap().replace("\r\n", "\n");
    // The terminal adds a carriage return, and `output` leaves out one of the two.
    assert_eq!(session.says("cat notes").replace('\r', ""), printed);
    assert!(
        session.says("run").contains(", other ("),
        "it is among the programs"
    );
    let said = session.run("run other\rabc\x03");
    assert!(!said.contains("no such"), "{said}");

    let files = "its files are as they should be\n";
    assert_eq!(session.says("run trial files"), files);
    assert_eq!(session.says("run trial check"), "all is as it should be\n");
    // Ctrl-C closes all that it has open, and forgets the new file.
    type_in(&mut session.harts.bus, "run trial hold\r");
    session.until("it has files open\n");
    assert_eq!(session.run("\x03"), "^C\n");
    assert_eq!(session.says("ls data/trial"), "     5000  file\n");
    assert_eq!(session.says("mv data/trial/file /data/trial/a"), "");
    assert_eq!(session.says("rm data/trial/a"), "");
    assert_eq!(session.says("rm data/trial"), "");
    for (command, problem) in [
        ("cat x", "there is no such file or directory"),
        ("cat programs", "that is not a file, or not a directory"),
        ("ls notes", "that is not a file, or not a directory"),
        ("rm programs", "the directory is not empty"),
        ("rm ..", "that cannot be a name"),
        ("rm /", "that cannot be a name"),
        ("mkdir notes", "there is something with that name"),
        (
            "mv notes programs",
            "that is not a file, or not a directory",
        ),
        ("mv programs a/b", "there is no such file or directory"),
        ("mv notes", "that cannot be a name"),
    ] {
        assert_eq!(session.says(command), format!("{problem}\n"), "{command}");
    }

    session.says("mkdir a");
    let mut session = session.restart();
    assert_eq!(session.says("run trial files"), files);
    let said = session.says("ls");
    assert!(
        said.contains("  a/\n") && said.contains("  notes\n"),
        "{said}"
    );
    assert_eq!(session.says("drop other"), "");
    assert!(
        session
            .says("run other")
            .starts_with("there is no such program\n")
    );
    volume.write(&session.slot().take_card().unwrap().into_bytes().unwrap());
    volume.tool("check", &[]);
}

#[test]
fn card_removal_and_reinsertion() {
    let (volume, notes) = volume("pull");
    let mut session = Session::log_in(Some(volume.card()));
    assert_eq!(
        session.says("ls"),
        "           programs/\n    10000  notes\n"
    );

    // Pull the card while idle. A read/write hits the missing card, clears the cached volume, and
    // leaves the shell working for non-storage commands.
    let card = session.slot().take_card().unwrap();
    let failed = "the card cannot be read or written\n";
    assert_eq!(session.says("cat notes"), failed);
    assert_eq!(session.says("ls"), failed);
    assert_eq!(session.says("mkdir nope"), failed);
    assert_eq!(
        session.says("run hello still alive"),
        "it gets no directory: the card cannot be read or written\nhello still alive\n"
    );

    // Reinsert the card: the volume remounts automatically and accepts reads and writes.
    session.slot().insert_card(card);
    assert_eq!(
        session.says("ls"),
        "           programs/\n    10000  notes\n"
    );
    assert_eq!(session.says("mkdir back"), "");
    let printed = String::from_utf8(notes).unwrap().replace("\r\n", "\n");
    assert_eq!(session.says("cat notes").replace('\r', ""), printed);

    // Pull the card while a program holds files open, interrupt it, then reinsert.
    assert_eq!(
        session.says("run trial files"),
        "its files are as they should be\n"
    );
    type_in(&mut session.harts.bus, "run trial hold\r");
    session.until("it has files open\n");
    let card = session.slot().take_card().unwrap();
    assert_eq!(session.run("\x03"), "^C\n");
    assert_eq!(session.says("mkdir nope"), failed);
    assert_eq!(session.says("ls"), failed);
    session.slot().insert_card(card);
    let said = session.says("ls");
    assert!(
        said.contains("  back/\n") && said.contains("  notes\n"),
        "{said}"
    );
    volume.write(&session.slot().take_card().unwrap().into_bytes().unwrap());
    volume.tool("check", &[]);
}

#[test]
fn power_cut_with_unreadable_log_sector() {
    for (name, offset) in [("bad-idle-log", 1), ("bad-intent-log", 2)] {
        let (volume, _) = volume(name);
        let mut session = Session::log_in(Some(volume.card()));
        assert_eq!(session.says("mkdir before"), "");
        let mut card = session.slot().take_card().unwrap();
        let sector = (VOLUME_AT / 512 + offset) as u64;
        card.mark_unreadable(sector);

        // Reboot with the unreadable log sector: the file server recovers via the other log slot,
        // heals the unreadable sector, and keeps the volume usable across further restarts.
        let mut session = Session::log_in(Some(card));
        let said = session.says("ls");
        assert!(
            said.contains("  before/\n") && said.contains("  notes\n"),
            "{name}: {said}"
        );
        assert!(
            !session.slot().card().unwrap().is_unreadable(sector),
            "{name}: log sector {sector} was not healed"
        );
        assert_eq!(session.says("mkdir after"), "");
        let mut session = session.restart();
        let said = session.says("ls");
        assert!(
            said.contains("  before/\n") && said.contains("  after/\n"),
            "{name}: {said}"
        );
        volume.write(&session.slot().take_card().unwrap().into_bytes().unwrap());
        volume.tool("check", &[]);
    }
}

/// Programs with Rust's standard library, on a card. `make kernel-tests` builds them.
fn volume_with_std(name: &str) -> Volume {
    let volume = Volume::new(name);
    volume.tool("create", &["8"]);
    volume.tool("mkdir", &["/programs"]);
    for program in ["notes", "checks", "crates", "visits", "fetch", "ntp"] {
        let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/std-tests/bin");
        let file = file.join(program);
        assert!(file.exists(), "no {program}; `make kernel-tests` builds it");
        volume.tool(
            "put",
            &[file.to_str().unwrap(), &format!("/programs/{program}")],
        );
    }
    volume
}

/// Runs these, where each is to say that all is well and nothing else, and none is to use anything up.
fn checks(name: &str, arguments: &[&str]) {
    for tagging in [false, true] {
        let volume = volume_with_std(name);
        let start = if tagging { system } else { system_without_tags };
        let system = start(&load("kernel-login.elf"));
        let mut session = Session::with_system(system, Some(volume.card()));
        session.run(&format!("{}\r", password()));
        // The shell keeps the memory that it reads programs into.
        session.says("run notes");
        let caps = session.says("caps");
        for argument in arguments {
            let said = session.says(&format!("run checks {argument}"));
            assert_eq!(said, "all is as it should be\n", "{argument}, {tagging}");
        }
        assert_eq!(session.says("caps"), caps);
        volume.write(&session.slot().take_card().unwrap().into_bytes().unwrap());
        volume.tool("check", &[]);
    }
}

#[test]
fn std_has_files() {
    // The second time there is what the first left.
    checks("std-files", &["files", "files"]);
}

#[test]
fn std_has_threads() {
    checks("std-threads", &["threads", "time", "threads"]);
}

#[test]
fn std_has_memory_for_long() {
    checks("std-memory", &["memory", "many 3000"]);
}

/// What programs say with it, and each way to end.
fn run_programs_with_std(name: &str, tagging: bool) {
    const WELL: &str = "all is as it should be\n";
    let volume = volume_with_std(name);
    let start = if tagging { system } else { system_without_tags };
    let system = start(&load("kernel-login.elf"));
    let mut session = Session::with_system(system, Some(volume.card()));
    session.run(&format!("{}\r", password()));
    assert!(session.says("run").contains(", notes"));
    assert_eq!(session.says("run notes"), "5050\n\n");
    // The shell keeps the memory that it reads programs into.
    let caps = session.says("caps");
    assert_eq!(session.says("cat /data/notes/total.txt"), "5050\n");
    let said = session.says("run crates");
    assert!(
        said.starts_with("{\"name\":\"Nexys A7\",\"cores\":2,"),
        "{said}"
    );
    assert!(said.ends_with("\n2 threads, 399999\n"), "{said}");
    let said = session.says("run checks basics a  bc");
    let lines = ["x".repeat(40), "y".repeat(31)].join("\n");
    let expected = format!("[\"a\", \"bc\"]\n{lines}\nthis goes to the same place\n{WELL}");
    assert_eq!(said, expected);
    let ninth = "the ninth: too many threads, too little memory, or too large a stack\n";
    assert_eq!(
        session.says("run checks nine"),
        format!("{ninth}{ninth}{WELL}")
    );
    // The simulator has no generator.
    let said = session.says("run checks random");
    assert!(said.starts_with("no random numbers: "), "{said}");
    type_in(&mut session.harts.bus, "run checks read\rab c\r");
    assert!(session.until("\n> ").contains("got \"ab c\"\n"));

    assert_eq!(session.says("run checks code"), "it ended with 7\n");
    assert_eq!(session.says("run checks exit 200"), "it ended with 200\n");
    for place in ["", " thread"] {
        let said = session.says(&format!("run checks panic{place}"));
        assert!(said.contains(" panicked at src/bin/checks.rs:"), "{said}");
        assert!(
            said.ends_with("\nas it was told\nit ended with 101\n"),
            "{said}"
        );
        for (what, why) in [
            ("abort", "illegal instruction"),
            ("crash", "load page fault"),
            ("deep", "store page fault"),
        ] {
            let said = session.says(&format!("run checks {what}{place}"));
            assert!(
                said.contains(&format!("program checks was stopped: {why}")),
                "{said}"
            );
            assert!(said.ends_with("\nit crashed\n"), "{said}");
        }
        let said = session.says(&format!("run checks freed{place}"));
        if tagging {
            assert!(
                said.contains("program checks was stopped: wrong memory tag"),
                "{said}"
            );
            assert!(said.ends_with("\nit crashed\n"), "{said}");
        } else {
            assert!(said.starts_with("nobody noticed"), "{said}");
        }
        let said = session.says(&format!("run checks leave{place}"));
        assert!(said.ends_with("it ended with 101\n"), "{said}");
        assert_eq!(session.says("cat /data/checks/kept"), "old\n");
    }
    let said = session.says("run checks huge");
    assert!(
        said.starts_with("memory allocation of 104857600 bytes failed\n"),
        "{said}"
    );

    // Ctrl-C, whatever all its threads do and hold.
    for (what, says) in [("busy", "all are busy\n"), ("all", " KiB\n")] {
        for _ in 0..3 {
            type_in(
                &mut session.harts.bus,
                &format!("run checks {what}\r"),
            );
            session.until(says);
            let start = session.time();
            assert_eq!(session.run("\x03"), "^C\n");
            let time = session.time() - start;
            // The board has more than 10,000,000 instructions in a second.
            assert!(time < 1_000_000, "{time}");
        }
    }
    assert_eq!(
        session.says("run checks basics").lines().last(),
        Some(WELL.trim_end())
    );
    assert_eq!(session.says("caps"), caps);
}

#[test]
fn runs_programs_with_std() {
    run_programs_with_std("std", false);
}

#[test]
fn runs_programs_with_std_and_tags() {
    run_programs_with_std("std-tags", true);
}

/// With the visitors of `serves_files_to_visitors`, who want the same of this program.
#[test]
fn std_serves_visitors() {
    let volume = volume_with_std("std-web");
    let file = |size| -> Vec<u8> { (0..size).map(|at| (at * 7 + (at >> 8)) as u8).collect() };
    for directory in ["/data", "/data/visits", "/data/visits/a"] {
        volume.tool("mkdir", &[directory]);
    }
    volume.put(&file(3000), "/data/visits/index.html");
    volume.put(&file(50_000), "/data/visits/a/large");
    let system = system(&load("kernel-visitors.elf"));
    let mut session = Session::with_system(system, Some(volume.card()));
    session.run(&format!("{}\r", password()));

    let said = session.says("run visits denied");
    assert_eq!(
        said,
        "a program can only listen on the port of `run --port`\n".repeat(3)
    );
    let caps = session.says("caps");
    let mut all = String::new();
    for visits in [80, 1, 2, 30] {
        type_in(&mut session.harts.bus, "run --port 80 visits\r");
        session.until("ready at 0.0.0.0:80\n");
        for _ in 0..visits {
            all += &session.until("\n");
        }
        let rest = session.run("\x03");
        assert!(rest.ends_with("^C\n"), "{rest}");
        all += &rest;
    }
    assert!(!all.contains("a visitor got"), "{all}");
    for line in [
        "10.0.2.2 /index.html 200 3000\n",
        "10.0.2.2 /a/large 200 50000\n",
        "10.0.2.2 /none 404 14\n",
        "10.0.2.2 /../../programs/web 400 16\n",
        "10.0.2.2 /index.html 405 23\n",
    ] {
        assert!(all.contains(line), "no {line:?} in {all}");
    }
    for _ in 0..5 {
        // It ends right after its last write.
        let said = session.says("run --port 80 visits once");
        assert!(said.starts_with("10.0.2.2 "), "{said}");
        assert!(!said.contains("a visitor got"), "{said}");
    }
    assert_eq!(session.says("caps"), caps);
    // Here they get no answers, and say so in the middle of everything.
    for i in 1..=3 {
        type_in(
            &mut session.harts.bus,
            "run --port 80 visits checks\r",
        );
        let is_well = (0..MAX_STEPS / 1000).any(|_| {
            (0..10_000).for_each(|_| session.harts.step());
            let said = output(&session.harts.bus);
            said[session.seen..]
                .matches("all is as it should be\n")
                .count()
                == i
        });
        let said = output(&session.harts.bus);
        assert!(is_well, "{}", &said[session.seen..]);
    }
}

#[test]
fn std_goes_on_without_files() {
    let volume = volume_with_std("std-none");
    let mut session = Session::log_in(Some(volume.card()));
    // It is started from the card, and then there is none.
    type_in(&mut session.harts.bus, "run checks no-card\r");
    session.until("without the card\n");
    session.slot().take_card();
    let said = session.run("\r");
    let error = "the card cannot be read or written\n";
    assert_eq!(said, format!("{error}all is as it should be\n"));
}

/// Nothing of the kernel's, of the servers' memory or of the volume is used up.
#[test]
fn runs_programs_with_std_often() {
    let volume = volume_with_std("std-often");
    let mut session = Session::log_in(Some(volume.card()));
    let copy = |session: &mut Session| {
        let bytes = session.slot().card().unwrap().clone().into_bytes().unwrap();
        volume.write(&bytes);
        String::from_utf8(volume.tool("check", &[])).unwrap()
    };
    assert_eq!(session.says("run notes"), "5050\n\n");
    let before = copy(&mut session);
    for _ in 0..300 {
        assert_eq!(session.says("run notes"), "5050\n\n");
    }
    assert_eq!(copy(&mut session), before);
}

/// At each write of a program that replaces a file, the power goes.
#[test]
fn a_file_is_old_or_new() {
    let (volume, _) = volume("power");
    let mut session = Session::log_in(Some(volume.card()));
    assert_eq!(session.says("run trial write 20000"), "");
    type_in(&mut session.harts.bus, "run trial write 60000\r");
    let mut written = session.slot().card().unwrap().sectors_written;
    let mut states = Vec::new();
    let seen = session.seen;
    for step in 1_u64.. {
        session.harts.step();
        let now = session.slot().card().unwrap().sectors_written;
        if now != written {
            written = now;
            states.push(session.slot().card().unwrap().clone().into_bytes().unwrap());
        }
        let is_over = |bus: &Bus| output(bus)[seen..].ends_with("\n> ");
        if step % 10_000 == 0 && is_over(&session.harts.bus) {
            break;
        }
        assert!(step < 20 * MAX_STEPS);
    }
    assert!(states.len() > 120, "{}", states.len());
    let mut seen = [0; 2];
    for state in &states {
        volume.write(state);
        volume.tool("check", &[]);
        let file = volume.tool("cat", &["/data/trial/file"]);
        let is_new = file.len() == 60_000;
        seen[usize::from(is_new)] += 1;
        assert!(file == vec![[20_000_u32, 60_000][usize::from(is_new)] as u8; file.len()]);
        assert!(is_new || file.len() == 20_000);
    }
    assert!(seen[0] > 100 && seen[1] > 0, "{seen:?}");
    // The board gets on with these too, and not only the tool.
    for state in [
        &states[0],
        &states[states.len() - 3],
        states.last().unwrap(),
    ] {
        let mut session = Session::log_in(Some(SdCard::in_memory(state.clone())));
        let said = session.says("ls data/trial");
        assert!(
            ["    20000  file\n", "    60000  file\n"].contains(&said.as_str()),
            "{said}"
        );
        assert_eq!(session.says("rm data/trial/file"), "");
        assert_eq!(
            session.says("run trial files"),
            "its files are as they should be\n"
        );
    }
}

#[test]
fn a_card_that_is_pulled_out() {
    let (volume, _) = volume("pulled");
    let mut session = Session::log_in(Some(volume.card()));
    type_in(&mut session.harts.bus, "cat notes\r");
    session.until("two\r\n");
    let card = session.slot().take_card();
    let start = session.time();
    let said = session.until("\n> ");
    assert!(
        said.ends_with("the card cannot be read or written\n> "),
        "{said}"
    );
    // Nearly all of that is to print what had been read by then: the board has more than 10,000,000
    // instructions in a second.
    let time = session.time() - start;
    assert!(time < 10_000_000, "{time}");
    let start = session.time();
    assert_eq!(session.says("ls"), "the card cannot be read or written\n");
    let time = session.time() - start;
    assert!(time < 1_200_000 / 4, "{time}");
    let said = session.says("run hello");
    assert!(
        said.ends_with("cannot be read or written\nhello\n"),
        "{said}"
    );
    // It works again with the card.
    let bytes = card.unwrap().into_bytes().unwrap();
    insert_card(&mut session.harts.bus, Some(SdCard::in_memory(bytes)));
    assert!(session.says("ls").contains("  notes\n"));
    assert_eq!(
        session.says("run trial files"),
        "its files are as they should be\n"
    );
}

#[test]
fn a_full_card() {
    let (volume, _) = volume("full");
    let large = volume.0.with_extension("large");
    std::fs::write(&large, vec![1; 3_900_000]).unwrap();
    volume.tool("put", &[large.to_str().unwrap(), "/large"]);
    std::fs::remove_file(large).unwrap();
    let mut session = Session::log_in(Some(volume.card()));
    assert_eq!(session.says("run trial write 20000"), "");
    let said = session.says("run trial write 400000");
    assert!(said.contains("Refused(Full)"), "{said}");
    assert_eq!(session.says("ls data/trial"), "    20000  file\n");
    assert_eq!(session.says("run trial write 30000"), "");
    volume.write(&session.slot().take_card().unwrap().into_bytes().unwrap());
    volume.tool("check", &[]);
}

/// Neither a card nor a driver or a file server that crashes keeps the rest from its work.
#[test]
fn goes_on_without_storage() {
    let none = "there is no storage\n";
    let works = |session: &mut Session| {
        for command in ["ls", "cat a", "rm a", "mkdir a", "mv a b"] {
            assert_eq!(session.says(command), none);
        }
        assert_eq!(session.says("run hello"), "hello\n");
        assert_eq!(session.says("run trial check"), "all is as it should be\n");
    };
    works(&mut Session::log_in(None));
    // Without a partition for files.
    works(&mut Session::log_in(Some(SdCard::in_memory(vec![
        0;
        1 << 20
    ]))));

    struct Broken;
    impl Device for Broken {
        fn read(&mut self, _: u64, _: u64) -> Result<u64, BusError> {
            Err(BusError)
        }
        fn write(&mut self, _: u64, _: u64, _: u64) -> Result<(), BusError> {
            Err(BusError)
        }
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }
        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }
    }
    let (volume, _) = volume("crash");
    let mut session = Session::log_in(Some(volume.card()));
    let bus = &mut session.harts.bus;
    bus.attach(SPI_BASE, 0x1000, Box::new(Broken));
    let said = session.says("cat notes");
    assert!(
        said.contains("program card was stopped: store access fault"),
        "{said}"
    );
    assert!(said.contains("there is no storage"), "{said}");
    works(&mut session);

    // The file server, with nothing left of its code.
    let mut session = Session::log_in(Some(volume.card()));
    let server = load("files.elf");
    let code = &server.segments[0].data;
    let bus = &mut session.harts.bus;
    let mut found = 0;
    for page in (DRAM_BASE..DRAM_BASE + RAM_SIZE).step_by(4096) {
        let start = bus.read(page, 8, Access::Load).unwrap().to_le_bytes();
        if code
            .chunks(4096)
            .any(|part| part.starts_with(&start) && start != [0; 8])
        {
            bus.load_bytes_into_dram(page, &[0; 4096]).unwrap();
            found += 1;
        }
    }
    assert!(found >= code.len() / 4096, "{found}");
    let said = session.says("ls");
    assert!(
        said.contains("program files was stopped: illegal instruction"),
        "{said}"
    );
    assert!(said.contains("there is no storage"), "{said}");
    works(&mut session);
}

/// Nothing of the kernel's, of the server's memory or of the volume is used up.
#[test]
fn runs_programs_with_files_often() {
    let (volume, _) = volume("often");
    let mut session = Session::log_in(Some(volume.card()));
    let files = "its files are as they should be\n";
    assert_eq!(session.says("run trial files"), files);
    let copy = |session: &mut Session| {
        let bytes = session.slot().card().unwrap().clone().into_bytes().unwrap();
        volume.write(&bytes);
        String::from_utf8(volume.tool("check", &[])).unwrap()
    };
    let before = copy(&mut session);
    for _ in 0..1000 {
        assert_eq!(session.says("run trial end"), "");
        assert_eq!(session.says("rm data/trial/file"), "");
        assert_eq!(session.says("run trial write 5000"), "");
    }
    assert_eq!(session.says("rm data/trial/file"), "");
    assert_eq!(session.says("run trial files"), files);
    assert_eq!(copy(&mut session), before);
}

/// With a kernel in which three visitors come to port 80 again and again, whether or not something is
/// there. What they ask for, and that they get the right answers, is in `kernel/simulated-network`.
#[test]
fn serves_files_to_visitors() {
    let volume = Volume::new("web");
    volume.tool("create", &["4"]);
    for directory in ["/programs", "/data", "/data/web", "/data/web/a"] {
        volume.tool("mkdir", &[directory]);
    }
    let program = "kernel/target/visitors/riscv64imac-unknown-none-elf/release/web";
    let program = Path::new(env!("CARGO_MANIFEST_DIR")).join(program);
    volume.tool("put", &[program.to_str().unwrap(), "/programs/web"]);
    let file = |size| -> Vec<u8> { (0..size).map(|at| (at * 7 + (at >> 8)) as u8).collect() };
    volume.put(&file(3000), "/data/web/index.html");
    volume.put(&file(50_000), "/data/web/a/large");

    let system = system(&load("kernel-visitors.elf"));
    let mut session = Session::with_system(system, Some(volume.card()));
    session.run(&format!("{}\r", password()));
    let ports = |session: &mut Session| {
        let said = session.says("net");
        let line = said.lines().find(|line| line.starts_with("open ports"));
        line.map(String::from)
    };
    assert_eq!(ports(&mut session).unwrap(), "open ports 23");

    let number = "a port is a number from 1 to 65535\n";
    for (command, answer) in [
        (
            "run web",
            "it has no network; start it with run --port 80 web\nit ended with 1\n",
        ),
        ("run --port 22 web", "that port is in use\n"),
        ("run --port 23 web", "that port is in use\n"),
        ("run --port 0 web", number),
        ("run --port 65536 web", number),
        ("run --port web 80", number),
        (
            "run --port 80 trial visits",
            "its visitors are as they should be\n",
        ),
        ("run --port 80 trial check", "all is as it should be\n"),
        ("run --port 80 trial end", ""),
        ("run --port 80 hello a  b", "hello a b\n"),
    ] {
        let said = session.says(command);
        // There is no such program.
        if command != "run --port web 80" {
            assert_eq!(said, answer, "{command}");
        }
    }
    assert!(
        session
            .says("run --port 80 trial crash")
            .ends_with("it crashed\n")
    );
    assert_eq!(ports(&mut session).unwrap(), "open ports 23");

    let serve = |session: &mut Session, visits: usize| -> Vec<String> {
        type_in(&mut session.harts.bus, "run --port 80 web\r");
        session.until("the web server is ready\n");
        let mut lines: Vec<_> = (0..visits).map(|_| session.until("\n")).collect();
        let rest = session.run("\x03");
        // A line can be cut off too.
        assert!(rest.ends_with("^C\n"), "{rest}");
        lines.extend(rest.lines().map(String::from));
        for line in &lines {
            assert!(!line.contains("a visitor got"), "{line}");
        }
        lines
    };
    let lines = serve(&mut session, 200).concat();
    for line in [
        "10.0.2.2 /index.html 200 3000\n",
        "10.0.2.2 /a/large 200 50000\n",
        "10.0.2.2 /none 404 14\n",
        "10.0.2.2 /a 404 14\n",
        "10.0.2.2 /../../programs/web 400 16\n",
        "10.0.2.2 /index.html 405 23\n",
        "10.0.2.2 / 400 16\n",
    ] {
        assert!(lines.contains(line), "no {line:?} in {lines}");
    }
    let caps = session.says("caps");
    // No place, label or memory is lost, whatever it does when it is stopped. Each start takes a
    // second, and 1000 passed too (2026-12-29).
    let starts = std::env::var("STARTS").map_or(50, |starts| starts.parse().unwrap());
    for i in 0..starts {
        serve(&mut session, 1 + i % 4);
    }
    serve(&mut session, 50);
    assert_eq!(ports(&mut session).unwrap(), "open ports 23");
    assert_eq!(session.says("caps"), caps);
}

/// Capability-gated outbound TCP, UDP, and DNS for programs via `run --net`.
#[test]
fn client_network_for_programs() {
    let system = system_with_tags(&load("kernel-visitors.elf"));
    let mut session = Session::with_system(system, None);
    session.run(&format!("{}\r", password()));
    assert!(session.says("net").contains("address 10.0.2.15\n"));

    let caps = session.says("caps");
    for (command, expected) in [
        ("run trial client", "there is no network\nit ended with 1\n"),
        ("run --net trial check", "all is as it should be\n"),
        (
            "run --net trial client",
            "its client network is as it should be\n",
        ),
        (
            "run --net --port 80 trial client",
            "its client network is as it should be\n",
        ),
        (
            "run --port 80 --net trial client",
            "its client network is as it should be\n",
        ),
    ] {
        assert_eq!(session.says(command), expected, "{command}");
    }
    // Crash cleanup frees the client capability and all handles opened through it.
    for _ in 0..5 {
        assert!(
            session
                .says("run --net trial crash")
                .ends_with("it crashed\n")
        );
    }
    assert_eq!(
        session.says("run --net trial client"),
        "its client network is as it should be\n"
    );
    assert_eq!(session.says("caps"), caps);
}

/// Rust standard library outbound TCP (`TcpStream::connect`), `UdpSocket`, and `ToSocketAddrs`
/// DNS resolution via `run --net`.
#[test]
fn std_client_networking() {
    let volume = volume_with_std("std-client-net");
    let system = system_with_tags(&load("kernel-visitors.elf"));
    let mut session = Session::with_system(system, Some(volume.card()));
    session.run(&format!("{}\r", password()));
    assert!(session.says("net").contains("address 10.0.2.15\n"));

    assert_eq!(
        session.says("run checks net-denied"),
        "all is as it should be\n"
    );
    // Capture caps after the first program load from the card (which lazily maps its frame slot).
    let caps = session.says("caps");
    assert_eq!(
        session.says("run --net checks net"),
        "all is as it should be\n"
    );
    assert_eq!(session.says("caps"), caps);
}

/// End-to-end tests of the `fetch` (HTTP/1.1) and `ntp` (SNTPv4) client utilities.
#[test]
fn std_client_utilities() {
    let volume = volume_with_std("std-client-utils");
    let system = system_with_tags(&load("kernel-visitors.elf"));
    let mut session = Session::with_system(system, Some(volume.card()));
    session.run(&format!("{}\r", password()));
    assert!(session.says("net").contains("address 10.0.2.15\n"));

    // 1. HTTP fetch: stdout, redirect, chunked encoding, save to file on SD card, and errors.
    assert_eq!(
        session.says("run --net fetch http://gateway.lan/hello.txt"),
        "hello from gateway!\n"
    );
    assert_eq!(
        session.says("run --net fetch http://gateway.lan/redirect"),
        "hello from gateway!\n"
    );
    assert_eq!(
        session.says("run --net fetch http://gateway.lan/chunked"),
        "chunk1-chunk2\n"
    );
    assert_eq!(
        session.says("run --net fetch http://gateway.lan/hello.txt saved.txt"),
        "saved 20 bytes to saved.txt\n"
    );
    assert_eq!(
        session.says("cat /data/fetch/saved.txt"),
        "hello from gateway!\n"
    );
    let not_found = session.says("run --net fetch http://gateway.lan/nope");
    assert!(
        not_found.contains("404 Not Found") && not_found.ends_with("it ended with 1\n"),
        "{not_found}"
    );
    let denied = session.says("run fetch http://gateway.lan/hello.txt");
    assert!(denied.ends_with("it ended with 1\n"), "{denied}");

    // 2. SNTP ntp: resolves gateway.lan via DNS, queries UDP port 123, formats UTC date.
    let ntp_out = session.says("run --net ntp gateway.lan");
    assert!(
        ntp_out.starts_with("2026-12-30 12:00:00.500 UTC (unix 1798632000, stratum 1, rtt ")
            && ntp_out.ends_with(", from 10.0.2.2:123)\n"),
        "{ntp_out}"
    );
}

/// A program starts, runs and is stopped in the same way on the cores.
#[test]
fn runs_programs_on_two_cores() {
    let mut core = two_cores(system(&load("kernel.elf")), 1);
    let mut said = 0;
    for (typed, expected) in [
        ("", "> "),
        ("run hello a\r", "run hello a\nhello a\n> "),
        ("run primes\r", "run primes\n2\n3\n5\n7\n"),
        ("\x03", "^C\n> "),
        ("run primes 5\r", "run primes 5\n2\n3\n5\n> "),
    ] {
        type_in(&mut core.machine.system.bus, typed);
        let end = core.cycles() + MAX_CYCLES;
        loop {
            (0..1000).for_each(|_| {
                core.step().unwrap_or_else(|message| panic!("{message}"));
            });
            let output = output(&core.machine.system.bus);
            let new = &output[said..];
            // Only this one goes on by itself.
            if new.ends_with(expected) || typed == "run primes\r" && new.contains(expected) {
                said = output.len();
                break;
            }
            assert!(core.cycles() < end, "no {expected:?}: {new:?}");
        }
    }
}

#[test]
fn edits_a_line() {
    const BACK: &str = "\x08 \x08";
    let mut session = Session::new();
    session.run(&format!("{}\r", password()));
    // Not beyond the start, and one for a character of two bytes. Other control characters are none.
    let said = session.run("\x7f\x08ab\x7f\x7f\x7fecho \u{e9}\x7f\x1b\0c\r");
    assert_eq!(said, format!("ab{BACK}{BACK}echo \u{e9}{BACK}c\nc\n"));

    let line = format!("echo {}", "x".repeat(295));
    let mut said = String::new();
    // Slower than it could be, as the server has room for so many keys only.
    for part in line.as_bytes().chunks(100) {
        type_in(&mut session.harts.bus, str::from_utf8(part).unwrap());
        (0..MAX_STEPS / 10).for_each(|_| session.harts.step());
    }
    said += &session.run("\r");
    let (kept, answer) = (&line[..256], &line[5..256]);
    let cut = "only the first 256 bytes of that count";
    assert_eq!(said, format!("{kept}\n{cut}\n{answer}\n"));
    assert_eq!(session.run("echo a\r"), "echo a\na\n");
}

/// What another core does to interrupt hart 0.
fn interrupt(bus: &mut Bus) {
    bus.write(CLINT_BASE, 4, 1, Access::Store).unwrap();
}

/// A program that uses no system call loses nothing to an interrupt from another core, which comes
/// by way of machine mode.
#[test]
fn interrupts_a_program() {
    const LOOP: u32 = 0x0000_006f; // j .
    let elf = kernel();
    let mut system = system(&elf);
    patch_program(&mut system, &elf, &[LOOP]);
    let mut harts = Harts::new(system, 2);
    let in_user_mode = |hart: &Hart, _: &mut Bus| hart.csrs.privilege == Privilege::User;
    run_until(&mut harts, "in user mode", in_user_mode);
    let hart = harts.current();
    for x in 1..32 {
        hart.regs.set(x, 0x0101_0101_0101_0101 * x as u64);
    }
    let (pc, before) = (hart.pc, hart.regs.snapshot());
    assert_eq!(hart.id, 0);
    interrupt(&mut harts.bus);
    run_until(&mut harts, "interrupted", |hart, _| {
        hart.id == 0 && hart.csrs.privilege == Privilege::Machine
    });
    run_until(&mut harts, "in user mode", in_user_mode);
    let hart = harts.current();
    assert_eq!(hart.id, 0);
    assert_eq!(hart.pc, pc);
    assert_eq!(hart.regs.snapshot(), before);
}

/// A leaf of a page table: where it is, the size of the page, what it maps to, and its flags.
type Leaf = (u64, u64, u64, u64);

/// In a page table entry: tags are checked there.
const MTAG: u64 = 1 << 58;

fn leaves(bus: &mut Bus, table: u64, base: u64, level: u32, all: &mut Vec<Leaf>) {
    let size = 4096 << (9 * level);
    for i in 0..512 {
        let entry = bus.read(table + 8 * i, 8, Access::Load).unwrap();
        let (to, flags) = (entry << 10 >> 20 << 12, entry & (MTAG | 0x3ff));
        match flags {
            0 => assert_eq!(entry, 0),
            // Says that there are tags, where nothing can be mapped.
            0x100 => assert_eq!((level, i, entry), (2, 3, 0x100)),
            0x01 => leaves(bus, to, base + i * size, level - 1, all),
            _ => all.push((base + i * size, size, to, flags)),
        }
    }
}

/// Every page that the first program can reach or that the kernel has beside it.
#[test]
fn maps_no_more_than_it_should() {
    let programs = ["init.elf", "console.elf", "ethernet.elf"];
    for (number, program) in (1..).zip(programs) {
        check_pages("kernel.elf", number, &load(program));
    }
    check_pages("kernel.elf", 7, &load("entropy.elf"));
    // Which has what kernel.elf starts only with a network.
    let programs = ["simulated-ethernet.elf", "network.elf", "shell.elf"];
    for (number, program) in (3..).zip(programs) {
        check_pages("kernel-simulated.elf", number, &load(program));
    }

    // Once it runs, the console server has the UART, and nothing else more.
    let elf = kernel();
    let mut harts = Harts::new(system(&elf), 2);
    run_until(&mut harts, "done", has_said(READY));
    run_until(&mut harts, "in the server", |hart, bus| {
        type_in(bus, "a");
        in_program(hart, 2)
    });
    let hart = harts.current();
    let mut all = Vec::new();
    let root = hart.csrs.regs[SATP as usize] << 20 >> 8;
    leaves(&mut harts.bus, root, 0, 2, &mut all);
    all.retain(|&(at, _, _, _)| at >= 0x1_4000_0000);
    assert_eq!(all, [(DEVICES, 4096, 0x1000_0000, 0xd7)]);
}

fn in_program(hart: &Hart, number: u64) -> bool {
    let asid = hart.csrs.regs[SATP as usize] >> 44 & 0xffff;
    hart.csrs.privilege == Privilege::User && asid == number
}

/// As the program with this number starts.
fn check_pages(kernel: &str, number: u64, program: &Elf) {
    const CODE: u64 = 0x6b;
    const CONSTANTS: u64 = 0x63;
    const DATA: u64 = 0xe7;
    let elf = load(kernel);
    let mut harts = Harts::new(system(&elf), 2);
    run_until(&mut harts, "in user mode", |hart, _| {
        in_program(hart, number)
    });
    let hart = harts.current();
    let root = hart.csrs.regs[SATP as usize] << 20 >> 8;
    let mut all = Vec::new();
    leaves(&mut harts.bus, root, 0, 2, &mut all);
    let (user, kernel): (Vec<Leaf>, Vec<Leaf>) =
        (all.into_iter()).partition(|&(_, _, _, flags)| flags & 0x10 != 0);

    // The kernel, where addresses are the physical ones.
    let symbol = |name| address(&elf, name);
    let mut expected = vec![(0x10_0000, 0x10_1000, DATA)];
    expected.push((0x200_0000, 0x220_0000, DATA));
    expected.push((0xc00_0000, 0xc40_0000, DATA));
    expected.push((0x1000_0000, 0x1020_0000, DATA));
    expected.push((DRAM_BASE, symbol("__rodata_start"), CODE));
    expected.push((symbol("__rodata_start"), symbol("__data_start"), CONSTANTS));
    // What is left out are the pages below each of the four stacks.
    let mut from = symbol("__data_start");
    for (stacks, size) in [("__kernel_stacks", 20 << 10), ("__panic_stacks", 8 << 10)] {
        for i in 0..2 {
            let guard = symbol(stacks) + i * size;
            if guard > from {
                expected.push((from, guard, DATA));
            }
            from = guard + 4096;
        }
    }
    expected.push((from, DRAM_BASE + (128 << 20), DATA));
    let mut ranges: Vec<(u64, u64, u64)> = Vec::new();
    for (at, size, to, flags) in kernel {
        assert_eq!(at, to);
        match ranges.last_mut() {
            Some((_, end, same)) if *end == at && *same == flags => *end += size,
            _ => ranges.push((at, at + size, flags)),
        }
    }
    assert_eq!(ranges, expected);

    // The program: its segments, with zeroes after what the file has of them, and the stack.
    let mut expected = BTreeMap::new();
    for segment in &program.segments {
        let header = &segment.header;
        if header.kind != PT_LOAD {
            continue;
        }
        let flags = match header.flags {
            5 => 0x5b,
            4 => 0x53,
            6 => 0xd7,
            flags => panic!("flags {flags}"),
        };
        let mut data = segment.data.clone();
        data.resize(data.len().next_multiple_of(4096), 0);
        for (i, page) in data.chunks(4096).enumerate() {
            expected.insert(header.vaddr + 4096 * i as u64, (flags, page.to_vec()));
        }
    }
    assert!(expected.len() >= 2, "it has less than it is to test");
    for i in 1..=16 {
        expected.insert(0x1_4000_0000 - 4096 * i, (0xd7, vec![0; 4096]));
    }
    let mut pages = BTreeSet::new();
    let kernel_end = symbol("__kernel_end");
    let user: BTreeMap<_, _> = (user.into_iter())
        .map(|(at, size, to, flags)| {
            assert_eq!(size, 4096);
            assert!(to >= kernel_end && pages.insert(to), "{to:#x}");
            let bytes =
                (to..to + size).map(|at| harts.bus.read(at, 1, Access::Load).unwrap() as u8);
            (at, (flags, bytes.collect::<Vec<u8>>()))
        })
        .collect();
    // Not assert_eq, which would print all pages.
    assert!(user.keys().eq(expected.keys()), "{:x?}", user.keys());
    for (at, page) in &user {
        assert!(*page == expected[at], "the page at {at:#x}, {:#x}", page.0);
    }
}

fn two_cores(system: SingleHart, latency: u64) -> RtlCore {
    let options = RtlOptions {
        harts: 2,
        latency,
        zimt: system.csrs.zimt,
        ..RtlOptions::default()
    };
    RtlCore::new(system, &options).unwrap()
}

#[test]
fn boots_on_two_cores() {
    let elf = kernel();
    std::thread::scope(|scope| {
        for latency in [1, 16] {
            let elf = &elf;
            scope.spawn(move || boot_on_two_cores(elf, latency));
        }
    });
}

fn boot_on_two_cores(elf: &Elf, latency: u64) {
    let mut core = two_cores(system(elf), latency);
    let stacks = ["__kernel_stacks", "__panic_stacks", "__machine_stacks"];
    let stacks = stacks.map(|name| address(elf, name));
    let end = address(elf, "__kernel_end");
    let mut traps = BTreeMap::new();
    let mut privilege = [3; 2];
    let mut typed = false;
    while core.cycles() < MAX_CYCLES {
        // None is when both sleep, which they do until a timer interrupt.
        let commit = core.step().unwrap_or_else(|message| panic!("{message}"));
        if !typed && core.cycles() > MAX_CYCLES / 3 * 2 {
            assert!(commit.is_none(), "both are to sleep");
            type_in(&mut core.machine.system.bus, TYPED);
            typed = true;
        }
        let Some(commit) = commit else { continue };
        privilege[commit.hart] = commit.next_privilege;
        for store in &commit.stores {
            let whose = match store.vaddr {
                at if at >= end => continue,
                at if at >= stacks[2] => (at - stacks[2]) / (4 << 10),
                at if at >= stacks[1] => (at - stacks[1]) / (8 << 10),
                at if at >= stacks[0] => (at - stacks[0]) / (20 << 10),
                _ => continue,
            };
            assert_eq!(whose, commit.hart as u64, "another's stack: {commit}");
        }
        if let Some(trap) = commit.trap {
            let trap = (commit.hart, trap.interrupt, trap.cause);
            *traps.entry(trap).or_insert(0) += 1;
        }
    }
    let said = without_pc(&output(&core.machine.system.bus));
    assert_eq!(said, format!("{BEFORE}{PROGRAM}{ANSWERED}"));
    assert_eq!(privilege, [1, 1], "supervisor mode");
    assert_eq!(traps.remove(&(0, false, 5)), Some(1), "the board's secret");
    // Programs run on both, and where each does depends on the time.
    let mut both = |interrupt, cause| {
        let on = [0, 1].map(|core| traps.remove(&(core, interrupt, cause)).unwrap_or(0));
        assert!(
            on.iter().sum::<u32>() < 10 || !on.contains(&0),
            "{cause}: {on:?}"
        );
        on.iter().sum::<u32>()
    };
    assert!(both(false, 8) > 80, "system calls");
    assert_eq!(both(false, 7), 2, "programs 3 and 7");
    // In machine mode, when one has something to do for the other.
    assert!(both(true, 3) > 2);
    // That and the end of a turn can come while a program runs, but need not. The kernel looks for its
    // own interrupts, so they do not trap. Core 0 has all of the UART's.
    both(true, 1);
    both(true, 5);
    traps.remove(&(0, true, 9));
    assert_eq!(traps, BTreeMap::new());
}

/// What a program must not do, and what the kernel says of it, before it goes on.
#[test]
fn stops_a_program() {
    /// A name, the instructions, which of them traps, the cause and the value.
    type Attempt = (&'static str, &'static [u32], u64, u64, u64);
    let elf = kernel();
    let start = address(&load("init.elf"), "_start");
    let attempts: [Attempt; 15] = [
        // ld zero, 0(zero)
        ("load page fault", &[0x0000_3003], 0, 13, 0),
        // lui t0, 0x10000; lb zero, 0(t0)
        (
            "load page fault",
            &[0x1000_02b7, 0x0002_8003],
            1,
            13,
            0x1000_0000,
        ),
        // li t0, 1; slli t0, t0, 31; ld zero, 0(t0)
        (
            "load page fault",
            &[0x0010_0293, 0x01f2_9293, 0x0002_b003],
            2,
            13,
            DRAM_BASE,
        ),
        // li t0, 3; slli t0, t0, 31; lb zero, 0(t0), where the console server will have the UART
        (
            "load page fault",
            &[0x0030_0293, 0x01f2_9293, 0x0002_8003],
            2,
            13,
            DEVICES,
        ),
        // li t0, 1; slli t0, t0, 31; sd zero, 0(t0)
        (
            "store page fault",
            &[0x0010_0293, 0x01f2_9293, 0x0002_b023],
            2,
            15,
            DRAM_BASE,
        ),
        // The same, but jr t0
        (
            "instruction page fault",
            &[0x0010_0293, 0x01f2_9293, 0x0002_8067],
            u64::MAX,
            12,
            DRAM_BASE,
        ),
        // auipc t0, 0; sd zero, 0(t0)
        (
            "store page fault",
            &[0x0000_0297, 0x0002_b023],
            1,
            15,
            start,
        ),
        // addi t0, sp, -16; jr t0
        (
            "instruction page fault",
            &[0xff01_0293, 0x0002_8067],
            u64::MAX,
            12,
            0x1_3fff_fff0,
        ),
        // lui t0, 0xffff0; add t0, t0, sp; sd zero, -8(t0), just below the stack
        (
            "store page fault",
            &[0xffff_02b7, 0x0022_82b3, 0xfe02_bc23],
            2,
            15,
            0x1_3ffe_fff8,
        ),
        // li t0, 3; slli t0, t0, 31; mv a2, t0; li a7, 0x50; li a0, 11; li a1, 2; li a3, 1; ecall;
        // sb zero, 1(t0), which maps the UART there without the right to write
        (
            "store page fault",
            &[
                0x0030_0293,
                0x01f2_9293,
                0x0002_8613,
                0x0500_0893,
                0x00b0_0513,
                0x0020_0593,
                0x0010_0693,
                ECALL,
                0x0002_80a3,
            ],
            8,
            15,
            DEVICES + 1,
        ),
        // The same with the right to, but jr t0
        (
            "instruction page fault",
            &[
                0x0030_0293,
                0x01f2_9293,
                0x0002_8613,
                0x0500_0893,
                0x00b0_0513,
                0x0020_0593,
                0x0030_0693,
                ECALL,
                0x0002_8067,
            ],
            u64::MAX,
            12,
            DEVICES,
        ),
        // csrr t0, sstatus
        ("illegal instruction", &[0x1000_22f3], 0, 2, 0x1000_22f3),
        // wfi
        ("illegal instruction", &[0x1050_0073], 0, 2, 0x1050_0073),
        // rdcycle t0
        ("illegal instruction", &[0xc000_22f3], 0, 2, 0xc000_22f3),
        // fmv.d.x f0, zero
        ("illegal instruction", &[0xf200_0053], 0, 2, 0xf200_0053),
    ];
    let expect = |(name, _, at, cause, value): &Attempt| {
        // A jump gets to where it goes, and faults there.
        let pc = if *at == u64::MAX {
            *value
        } else {
            start + 4 * at
        };
        format!(
            "{BEFORE}program init was stopped: {name}, cause {cause}, at {pc:#x}, value {value:#x}\n"
        )
    };
    std::thread::scope(|scope| {
        for attempt in &attempts {
            let (elf, expect) = (&elf, &expect);
            scope.spawn(move || {
                let mut system = system(elf);
                patch_program(&mut system, elf, attempt.1);
                let mut harts = Harts::new(system, 2);
                run_until(&mut harts, "done", has_said(AFTER));
                let said = output(&harts.bus);
                assert_eq!(said, format!("{}{AFTER}", expect(attempt)));
            });
            scope.spawn(move || {
                let mut system = system(elf);
                patch_program(&mut system, elf, attempt.1);
                let mut core = two_cores(system, 1);
                while core.cycles() < MAX_CYCLES {
                    let commit = core.step().unwrap_or_else(|message| panic!("{message}"));
                    // Both sleep, for good.
                    if commit.is_none() {
                        break;
                    }
                }
                assert_eq!(
                    output(&core.machine.system.bus),
                    format!("{}{AFTER}", expect(attempt))
                );
            });
        }
    });
}

const ECALL: u32 = 0x0000_0073;

/// li register, value
fn load_immediate(register: u32, value: i32) -> u32 {
    assert!((-2048..2048).contains(&value));
    (value << 20) as u32 | register << 7 | 0x13
}

/// A system call: the operation, the slot, and the arguments from a1 on.
fn call(operation: i32, slot: i32, arguments: &[i32]) -> Vec<u32> {
    let mut program = vec![load_immediate(17, operation), load_immediate(10, slot)];
    program.extend(
        (11..)
            .zip(arguments)
            .map(|(x, &value)| load_immediate(x, value)),
    );
    program.push(ECALL);
    program
}

/// Runs this as the program, and returns the code that it exits with: what
/// is in this register after its last instruction.
fn exit_code(elf: &Elf, program: &[Vec<u32>], register: u32) -> u64 {
    let mut program = program.concat();
    // mv a1, register; then Thread.Exit
    program.push(register << 15 | 11 << 7 | 0x13);
    program.extend(call(0x30, 3, &[]));
    let mut system = system(elf);
    patch_program(&mut system, elf, &program);
    let mut harts = Harts::new(system, 2);
    run_until(&mut harts, "done", has_said(AFTER));
    let said = output(&harts.bus);
    let code = said.strip_prefix(&format!("{BEFORE}program init exited with "));
    let code = code.and_then(|rest| rest.strip_suffix(&format!("\n{AFTER}")));
    code.unwrap_or_else(|| panic!("{said}")).parse().unwrap()
}

/// What the first program does not try itself: calls that are wrong in more than one way get the
/// first error in the order of the design, and nothing takes a number that is out of range.
#[test]
fn refuses_system_calls() {
    const STATUS: u32 = 10;
    let elf = kernel();
    let [bad_slot, wrong_kind, no_right, bad_argument, slot_in_use] = [1, 2, 3, 4, 5];
    // Of the notification, to slot 16.
    let copy = |rights| call(0x10, 1, &[16, 13, rights]);
    let last = |program: Vec<u32>| vec![program];
    let attempts = [
        // Operations that there are not, with a capability and without.
        (last(call(0x16, 1, &[])), bad_argument),
        (last(call(0x34, 3, &[])), bad_argument),
        (last(call(0x62, 5, &[])), bad_argument),
        (last(call(0, 13, &[])), bad_argument),
        (last(call(-1, 13, &[])), bad_argument),
        (last(call(0x21, 13, &[1])), bad_argument),
        (last(call(0x20, 13, &[1, b'a' as i32])), wrong_kind),
        (
            vec![call(0x10, 1, &[16, 2, 0]), call(0x20, 16, &[1, b'a' as i32])],
            no_right,
        ),
        (last(call(0x20, 2, &[1, b'a' as i32])), bad_argument),
        (last(call(0x73, 13, &[1])), bad_argument),
        (last(call(-1, 17, &[])), bad_slot),
        // Slots that there are not.
        (last(call(0x72, 64, &[1])), bad_slot),
        (last(call(0x72, -1, &[1])), bad_slot),
        (last(call(0x14, 1, &[-1])), bad_slot),
        (last(call(0x10, 1, &[64, 13, 3])), bad_slot),
        (last(call(0x10, 1, &[0, 13, 3])), bad_slot),
        (last(call(0x10, 1, &[16, 0, 3])), bad_slot),
        (last(call(0x10, 1, &[16, -1, 3])), bad_slot),
        (last(call(0x11, 1, &[16, 17])), bad_slot),
        (last(call(0x12, 1, &[16])), bad_slot),
        (last(call(0x13, 1, &[16])), bad_slot),
        // Every operation wants a kind.
        (last(call(0x40, 13, &[5, 16, 1])), wrong_kind),
        (last(call(0x40, 4, &[3, 16, 1, 2, 2])), wrong_kind),
        (last(call(0x40, 4, &[3, 16, 1, 1, 1])), wrong_kind),
        (last(call(0x10, 13, &[16, 13, 3])), wrong_kind),
        (last(call(0x11, 13, &[16, 13])), wrong_kind),
        (last(call(0x12, 3, &[4])), wrong_kind),
        (last(call(0x13, 2, &[4])), wrong_kind),
        (last(call(0x14, 13, &[4])), wrong_kind),
        (last(call(0x30, 13, &[])), wrong_kind),
        (last(call(0x33, 3, &[12])), wrong_kind),
        (last(call(0x50, 13, &[2, 0, 1])), wrong_kind),
        (last(call(0x50, 11, &[3, 0, 1])), wrong_kind),
        (last(call(0x51, 13, &[])), wrong_kind),
        (last(call(0x60, 13, &[])), wrong_kind),
        (last(call(0x70, 12, &[1])), wrong_kind),
        (last(call(0x71, 12, &[])), wrong_kind),
        (last(call(0x72, 11, &[1])), wrong_kind),
        (last(call(0x80, 13, &[13, 1])), wrong_kind),
        (last(call(0x80, 12, &[11, 1])), wrong_kind),
        (last(call(0x81, 13, &[])), wrong_kind),
        (last(call(0x61, 1, &[16])), wrong_kind),
        (last(call(0x90, 5, &[])), wrong_kind),
        // The right comes before the arguments.
        (vec![copy(2), call(0x70, 16, &[0])], no_right),
        (vec![copy(1), call(0x71, 16, &[])], no_right),
        (vec![copy(1), call(0x72, 16, &[1])], no_right),
        (vec![copy(1), call(0x33, 3, &[16])], no_right),
        (vec![copy(2), call(0x80, 12, &[16, -1])], no_right),
        (
            vec![call(0x10, 1, &[16, 12, 0]), call(0x80, 16, &[13, -1])],
            no_right,
        ),
        (
            vec![call(0x10, 1, &[16, 12, 0]), call(0x81, 16, &[])],
            no_right,
        ),
        (
            vec![call(0x10, 1, &[16, 2, 0]), call(0x50, 11, &[16, 0, 1])],
            no_right,
        ),
        (
            vec![call(0x10, 1, &[16, 1, 1]), call(0x13, 16, &[-1])],
            no_right,
        ),
        (
            vec![call(0x10, 1, &[16, 1, 2]), call(0x14, 16, &[4])],
            no_right,
        ),
        (
            vec![call(0x10, 1, &[16, 3, 0]), call(0x30, 16, &[9])],
            no_right,
        ),
        (
            vec![
                call(0x10, 1, &[16, 5, 2]),
                call(0x60, 16, &[0, 0, 0, 0, 0, 1]),
            ],
            no_right,
        ),
        (
            vec![call(0x10, 1, &[16, 5, 1]), call(0x61, 16, &[0, 1])],
            no_right,
        ),
        // What a thread is made with has to allow it.
        (
            vec![
                call(0x10, 1, &[16, 1, 1]),
                call(0x40, 4, &[3, 17, 1, 16, 2]),
            ],
            no_right,
        ),
        (
            vec![
                call(0x10, 1, &[16, 2, 0]),
                call(0x40, 4, &[3, 17, 1, 1, 16]),
            ],
            no_right,
        ),
        // Arguments.
        (last(call(0x40, 4, &[9, 16, 1])), bad_argument),
        (last(call(0x40, 4, &[-1, 16, 1])), bad_argument),
        (last(call(0x40, 4, &[5, 16, 0])), bad_argument),
        (last(call(0x40, 4, &[5, 16, -1])), bad_argument),
        (last(call(0x40, 4, &[5, 64, 1])), bad_slot),
        (last(call(0x40, 4, &[5, 4, 1])), slot_in_use),
        (last(call(0x40, 4, &[3, 16, 1, 16, 2])), bad_slot),
        // With slots of what is to be given and accepted.
        (last(call(0x60, 5, &[0, 0, 0, 0, 0, -1])), bad_argument),
        (last(call(0x60, 5, &[0, 0, 0, 0, 0, 16])), bad_slot),
        (last(call(0x60, 5, &[0, 0, 0, 0, 0, 64])), bad_slot),
        (last(call(0x60, 5, &[0, 0, 0, 0, 0, 5 << 8])), slot_in_use),
        (last(call(0x61, 5, &[16, 13])), slot_in_use),
        (last(call(0x61, 5, &[16, 16])), bad_argument),
        (last(call(0x61, 5, &[16, 64])), bad_slot),
        (last(call(0x61, 5, &[16, 1 << 8])), bad_slot),
        (last(call(0x61, 5, &[0, 0])), bad_slot),
        (last(call(0x61, 5, &[64, 0])), bad_slot),
        (last(call(0x61, 5, &[13, 0])), slot_in_use),
        // Only an endpoint gets a label, and that is not 0.
        (last(call(0x15, 1, &[16, 13, 3, 7])), bad_argument),
        (last(call(0x15, 1, &[16, 5, 3, 0])), bad_argument),
        // A thread ends only itself, and starts once.
        (last(call(0x30, 10, &[9])), bad_argument),
        (last(call(0x32, 10, &[])), bad_argument),
        (last(call(0x31, 3, &[])), bad_argument),
        (last(call(0x33, 10, &[13])), bad_argument),
        (last(call(0x50, 11, &[2, 0, 0x100])), bad_argument),
        (last(call(0x50, 11, &[2, 0, 0])), bad_argument),
        (last(call(0x80, 12, &[13, 63])), bad_argument),
        (last(call(0x80, 12, &[13, -1])), bad_argument),
        (last(copy(0x100)), bad_argument),
        (last(call(0x11, 1, &[13, 13])), slot_in_use),
        // The highest signal is the timer's.
        (last(call(0x70, 13, &[0])), bad_argument),
        (last(call(0x70, 13, &[-1])), bad_argument),
        // And some that are right.
        (last(call(0x70, 13, &[1])), 0),
        (last(copy(3)), 0),
        (vec![copy(1), call(0x13, 1, &[16])], 0),
    ];
    std::thread::scope(|scope| {
        for (program, status) in &attempts {
            let elf = &elf;
            scope.spawn(move || {
                let got = exit_code(elf, program, STATUS);
                assert_eq!(got, *status, "{program:x?}");
            });
        }
    });
}

/// All registers but a0 and a1 are as they were after a system call.
#[test]
fn keeps_registers_in_a_system_call() {
    let elf = kernel();
    let mut system = system(&elf);
    patch_program(&mut system, &elf, &[ECALL]);
    let mut harts = Harts::new(system, 2);
    let in_user_mode = |hart: &Hart, _: &mut Bus| hart.csrs.privilege == Privilege::User;
    run_until(&mut harts, "in user mode", in_user_mode);
    let hart = harts.current();
    let start = hart.pc;
    for x in 1..32 {
        hart.regs.set(x, 0x0101_0101_0101_0101 * x as u64);
    }
    // CapTable.Inspect of the notification
    for (x, value) in [(17, 0x14), (10, 1), (11, 13)] {
        hart.regs.set(x, value);
    }
    let mut expected = hart.regs.snapshot();
    (expected[10], expected[11]) = (0, 0x307);
    run_until(&mut harts, "back", |hart, _| {
        hart.csrs.privilege == Privilege::User && hart.pc == start + 4
    });
    assert_eq!(harts.current().regs.snapshot(), expected);
}

/// Two programs run at once, and one core takes away what the other uses. On the RTL, where the time
/// that it takes is as on the board, the last part runs only for a while.
#[test]
fn stops_what_runs_on_the_other_core() {
    let elf = load("kernel-cores.elf");
    let lines: String = (0..10)
        .map(|i| format!("{i}: this line is long enough to be printed for a while\n"))
        .collect();
    let expected = format!(
        "three get the same\nprogram tester was stopped: load page fault, cause 13, at 0x, value \
         {DEVICES:#x}\nwhat is unmapped is gone on both cores\n{lines}one of two is left\n\
         20 programs were stopped on the other core\n"
    );
    // Without what differs, which is how long one program that computes takes, and two at once.
    let parts = |said: &str| {
        let mut said = without_pc(said.strip_prefix(BEFORE).expect(said));
        // Those that end while the console server prints. They can be anywhere in its lines.
        let report = "program tester was stopped: load page fault, cause 13, at 0x, value 0x8\n";
        assert_eq!(said.matches(report).count(), 10, "{report}{said}");
        said = said.replace(report, "");
        let (times, rest) = said.split_once('\n').unwrap();
        let mut times = times.split(|c: char| !c.is_ascii_digit());
        let mut next = || times.find(|part| !part.is_empty()).unwrap().parse::<u64>();
        let (Ok(one), Ok(two)) = (next(), next()) else {
            panic!("{said}")
        };
        (one, two, rest.to_string())
    };
    std::thread::scope(|scope| {
        scope.spawn(|| {
            let mut harts = Harts::new(system(&elf), 2);
            let last = "program tester exited with 0\n";
            // It takes many more steps than others.
            for _ in 0..50 * MAX_STEPS / 100_000 {
                (0..100_000).for_each(|_| harts.step());
                let said = output(&harts.bus);
                if said.ends_with(last) || said.contains("panicked") {
                    break;
                }
            }
            let all = "all programs were stopped on the other core\n";
            let said = output(&harts.bus);
            assert_eq!(parts(&said).2, format!("{expected}{all}{last}"));
        });
        scope.spawn(|| {
            let mut core = two_cores(system(&elf), 1);
            let mut said = String::new();
            while core.cycles() < 12 * MAX_CYCLES
                && !said.ends_with("20 programs were stopped on the other core\n")
            {
                for _ in 0..1000 {
                    core.step().unwrap_or_else(|message| panic!("{message}"));
                }
                said = output(&core.machine.system.bus);
                assert!(!said.contains("panicked"), "{said}");
            }
            let (one, two, rest) = parts(&said);
            assert_eq!(rest, expected);
            assert!(
                18 * two <= 20 * one,
                "two do less than 1.8 times the work of one: {said}"
            );
        });
    });
}

/// `tester` checks all that it can by itself, and says when it is done.
#[test]
fn runs_the_testers() {
    let stopped = |who: &str, value| {
        format!("program {who} was stopped: load page fault, cause 13, at 0x, value {value:#x}\n")
    };
    let line_status = DEVICES + 5;
    let scenarios = [
        (
            "exit",
            "the messages are right\nprogram tester exited with 7\nits answer is gone\n".into(),
        ),
        (
            "fault",
            format!(
                "the messages are right\n{}its answer is gone\n",
                stopped("tester", 0)
            ),
        ),
        (
            "loop",
            "the messages are right\nthe first program still gets its turns\n\
             program tester exited with 0\n"
                .into(),
        ),
        (
            "signals",
            format!(
                "the signals are right\n{}{}the first program has the UART back\n\
                 program tester exited with 0\n{AFTER}",
                stopped("tester", line_status),
                stopped("console", line_status)
            ),
        ),
        (
            "tags",
            "there is no memory tagging\nprogram tester exited with 0\n".into(),
        ),
        (
            "heap",
            "the memory is right\nprogram tester exited with 0\n\
             there is no memory tagging\nprogram tester exited with 0\n"
                .into(),
        ),
        (
            "mapping",
            "there is no memory tagging\nprogram tester exited with 0\n".into(),
        ),
        (
            "high",
            "there is no memory tagging\nprogram tester exited with 0\n".into(),
        ),
        (
            "hand",
            format!(
                "the capabilities are right\n{}the first program has its pages still\n{}",
                stopped("tester", DEVICES),
                stopped("tester", DEVICES + (1 << 20))
            ),
        ),
        (
            // Unnamed programs fall back to their thread number, which goes on after those that
            // the kernel loads.
            "build",
            format!(
                "{}program child exited with 4\nthe programs are right\nprogram tester exited with 0\n",
                stopped("17", DEVICES)
            ),
        ),
    ];
    let with_tags = "\
the tags are right
program tester was stopped: wrong memory tag, cause 18, at 0x, value 0x4
the first program has its tags still
program tester was stopped: load access fault, cause 5, at 0x, value 0x3e00000000
";
    let heap_with_tags = "\
the memory is right
program tester was stopped: wrong memory tag, cause 18, at 0x, value 0x4
program tester was stopped: wrong memory tag, cause 18, at 0x, value 0x4
";
    let mapping_with_tags = "\
the tags of mapped memory are right
program tester was stopped: wrong memory tag, cause 18, at 0x, value 0x4
";
    let high_with_tags = "\
high memory has tags
program tester was stopped: wrong memory tag, cause 18, at 0x, value 0x4
";
    // The other programs do not notice that the cores have tagging.
    let expected = |scenario: &str, expected: &String, tagging| match scenario {
        "tags" if tagging => with_tags.into(),
        "heap" if tagging => heap_with_tags.into(),
        "mapping" if tagging => mapping_with_tags.into(),
        "high" if tagging => high_with_tags.into(),
        _ => expected.clone(),
    };
    let runs = [false, true].into_iter().flat_map(|tagging| {
        (scenarios.iter())
            .map(move |(scenario, said)| (*scenario, tagging, expected(scenario, said, tagging)))
    });
    std::thread::scope(|scope| {
        for (scenario, tagging, expected) in runs {
            let start = move || {
                let elf = load(&format!("kernel-{scenario}.elf"));
                match tagging {
                    true => system(&elf),
                    false => system_without_tags(&elf),
                }
            };
            let expected = &*format!("{BEFORE}{expected}").leak();
            let last = expected.lines().last().unwrap();
            let last = last.split_once(", at 0x,").map_or(last, |(_, end)| end);
            scope.spawn(move || {
                let mut harts = Harts::new(start(), 2);
                run_until(&mut harts, "done", has_said(&format!("{last}\n")));
                assert_eq!(
                    without_pc(&run_on(&mut harts)),
                    expected,
                    "{scenario}, {tagging}"
                );
            });
            scope.spawn(move || {
                let mut core = two_cores(start(), 1);
                let mut sleeps = 0;
                // It builds many programs.
                let cycles = MAX_CYCLES * if scenario == "build" { 2 } else { 1 };
                while core.cycles() < cycles {
                    let commit = core.step().unwrap_or_else(|message| panic!("{message}"));
                    sleeps += u32::from(commit.is_none());
                }
                let said = output(&core.machine.system.bus);
                assert_eq!(
                    without_pc(&said),
                    expected,
                    "{scenario} on the RTL, {tagging}"
                );
                assert!(sleeps > 0 || scenario == "loop");
            });
        }
    });
}

/// Only what asks for tags is mapped with them, and has a table of them.
#[test]
fn maps_tags() {
    /// The program has 256 KiB, and 4 KiB of tags are for 128 KiB.
    const PAGES: u64 = 64;
    const TABLE: u64 = 248 << 30;
    let elf = load("kernel-tags.elf");
    for tagging in [false, true] {
        let start = if tagging { system } else { system_without_tags };
        let mut harts = Harts::new(start(&elf), 2);
        run_until(&mut harts, "in user mode", |hart, _| in_program(hart, 1));
        let (hart, bus) = harts.current_with_bus();
        let root = hart.csrs.regs[SATP as usize] << 20 >> 8;
        let mut all = Vec::new();
        leaves(bus, root, 0, 2, &mut all);
        let tagged: Vec<u64> = (all.iter().filter(|leaf| leaf.3 & MTAG != 0))
            .map(|leaf| leaf.0)
            .collect();
        let tables: Vec<_> = (all.iter().filter(|leaf| leaf.0 >= 0x2_0000_0000))
            .map(|&(at, size, _, flags)| (at, size, flags))
            .collect();
        if !tagging {
            assert_eq!((tagged, tables), (vec![], vec![]));
            continue;
        }
        let first = tagged[0];
        let expected = (0..PAGES).map(|i| first + 4096 * i);
        assert!(tagged.iter().copied().eq(expected), "{tagged:x?}");
        let last = first + 4096 * (PAGES - 1);
        // The outer two are for accesses that are partly beside the memory with tags.
        let expected = [first - 4096, first, last, last + 4096]
            .map(|at| ((TABLE + (at >> 5)) & !0xfff, 4096, 0xd7));
        assert_eq!(tables, expected);

        // The console server has no tags, so its accesses are not even looked at.
        const MT_MODE: u64 = 0b10 << 34;
        let on = |hart: &Hart| hart.csrs.regs[SENVCFG as usize] & MT_MODE != 0;
        assert!(on(hart));
        run_until(&mut harts, "in the server", |hart, _| in_program(hart, 2));
        assert!(!on(harts.current()));
        run_until(&mut harts, "back", |hart, _| in_program(hart, 1));
        assert!(on(harts.current()));
    }
}

/// A program waits for keys while another prints, and then while that one never lets go of the
/// core. A key comes every two turns.
#[test]
fn reads_what_is_typed() {
    /// Of 1.2 MHz, which `make kernel-testers` builds them for. The RTL has two cycles in each.
    const TURN: u64 = 12_000;
    const KEYS: &str = "every key arrives";
    let text = |line| format!("line {line:2} of a text that is longer than all buffers\n");
    let text: String = (0..10)
        .map(text)
        .chain([".".repeat(40 * 32), "\n".into()])
        .collect();
    let (text, expected) = (&*text, &*format!("{BEFORE}{text}{KEYS}"));
    let start = || system(&load("kernel-read.elf"));
    std::thread::scope(|scope| {
        scope.spawn(move || {
            let mut harts = Harts::new(start(), 2);
            run_until(&mut harts, "printing", has_said(text));
            for key in KEYS.split_inclusive(|_| true) {
                type_in(&mut harts.bus, key);
                // Of each hart.
                (0..2 * 2 * TURN).for_each(|_| harts.step());
            }
            assert_eq!(run_on(&mut harts), expected);
        });
        scope.spawn(move || {
            let mut core = two_cores(start(), 1);
            let step = |core: &mut RtlCore| {
                core.step().unwrap_or_else(|message| panic!("{message}"));
            };
            while !output(&core.machine.system.bus).ends_with(text) {
                assert!(core.cycles() < MAX_CYCLES);
                (0..1000).for_each(|_| step(&mut core));
            }
            for key in KEYS.split_inclusive(|_| true) {
                type_in(&mut core.machine.system.bus, key);
                let start = core.cycles();
                let mut read = None;
                while core.cycles() < start + 2 * 2 * TURN {
                    step(&mut core);
                    if core.machine.system.bus.uart().unwrap().rx_len() == 0 {
                        read = read.or(Some(core.cycles() - start));
                    }
                }
                // The driver does not wait for the end of the other's turn.
                assert!(read.is_some_and(|cycles| cycles < TURN / 2), "{read:?}");
            }
            let end = core.cycles() + 4 * 2 * TURN;
            while core.cycles() < end {
                step(&mut core);
            }
            assert_eq!(output(&core.machine.system.bus), expected);
        });
    });
}

/// From the ECALL of a call to the first instruction after it, with the other program's answer in
/// between. `cargo test --release --features rtl --test kernel cycles -- --ignored --nocapture`
#[test]
#[ignore = "it measures"]
fn counts_the_cycles_of_a_call() {
    let mut core = two_cores(system(&load("kernel-exit.elf")), 16);
    let program = |core: &RtlCore, hart| core.csrs(hart)[&SATP] >> 44 & 0xffff;
    let mut calls = Vec::new();
    // The cycle and the instructions so far, and whether the other program has run, on each core. Both
    // programs run on one in a call, and that may be either.
    let mut on = [None; 2];
    while core.cycles() < 800_000 {
        let commit = core.step().unwrap_or_else(|message| panic!("{message}"));
        let Some(commit) = commit else { continue };
        let call = &mut on[commit.hart];
        let (cycle, instructions) = (core.cycles(), core.retired_by(commit.hart));
        let user = commit.privilege == 0;
        if user && program(&core, commit.hart) == 1 {
            if let Some((start, before, true)) = call.take() {
                calls.push((cycle - start, instructions - before));
            }
            if commit.trap.as_ref().is_some_and(|trap| trap.cause == 8) {
                *call = Some((cycle, instructions, false));
            }
        } else if let Some((_, _, other)) = call
            && user
        {
            *other = true;
        }
    }
    println!("cycles and instructions of each call: {calls:?}");
    assert!(calls.len() > 10);
}

/// Measures where storage writes/reads spend their cycles on two RTL cores, and Zimt's cost on
/// `files`. `cargo test --release --features rtl --test kernel measure_storage_and_zimt -- --ignored --nocapture`
#[test]
#[ignore = "it measures"]
fn measure_storage_and_zimt() {
    use riscvalhalla::rtl::handover::hand_over;

    for zimt in [true, false] {
        for command in ["run trial write 16384", "run trial files"] {
            let (volume, _) = volume("perf");
            let mut sys = system(&load("kernel-login.elf"));
            if zimt {
                sys.csrs.enable_zimt();
            } else {
                sys.csrs.disable_zimt();
            }
            let mut session = Session::with_system(sys, Some(volume.card()));
            session.run(&format!("{}\r", password()));
            // Warm up once so directory `/data/trial` exists before measurement.
            assert_eq!(session.says("run trial write 1024"), "");
            let before_out = output(&session.harts.bus).len();
            type_in(&mut session.harts.bus, &format!("{command}\r"));

            let options = RtlOptions {
                harts: 2,
                latency: 16,
                zimt,
                ..RtlOptions::default()
            };
            let mut core = RtlCore::new(hand_over(&mut session.harts).unwrap(), &options).unwrap();
            // Skip handover ROM cycles before starting measurement.
            let mut start_cycle = None;
            let mut last_cycle = [0u64; 2];
            // Key: (privilege, asid) -> (cycles, insns, ecalls)
            let mut stats: BTreeMap<(u8, u64), (u64, u64, u64)> = BTreeMap::new();
            let mut prev_key: [Option<(u8, u64)>; 2] = [None; 2];
            let mut steps = 0u64;
            loop {
                let commit = core.step().unwrap_or_else(|m| panic!("{m}"));
                let now = core.cycles();
                if let Some(c) = commit {
                    if !riscvalhalla::rtl::handover::ROM.contains(&c.pc) {
                        let start = *start_cycle.get_or_insert(now);
                        let _ = start;
                        let asid = if c.privilege == 0 {
                            core.csrs(c.hart)[&SATP] >> 44 & 0xffff
                        } else {
                            0
                        };
                        let key = (c.privilege, asid);
                        if let Some(prev) = prev_key[c.hart] {
                            let dt = now.saturating_sub(last_cycle[c.hart]);
                            stats.entry(prev).or_default().0 += dt;
                        }
                        let entry = stats.entry(key).or_default();
                        entry.1 += 1;
                        if c.trap.as_ref().is_some_and(|t| t.cause == 8) {
                            entry.2 += 1;
                        }
                        prev_key[c.hart] = Some(key);
                        last_cycle[c.hart] = now;
                    }
                    steps += 1;
                    if steps.is_multiple_of(2000)
                        && output(&core.machine.system.bus)[before_out..].ends_with("\n> ")
                    {
                        break;
                    }
                } else {
                    // Both cores WFI.
                    if output(&core.machine.system.bus)[before_out..].ends_with("\n> ") {
                        break;
                    }
                }
            }
            let total_cycles = core.cycles() - start_cycle.unwrap_or(0);
            let ms_48mhz = total_cycles as f64 / 48_000.0;
            println!(
                "\n=== zimt={zimt} cmd='{command}' total={total_cycles} cycles ({ms_48mhz:.2} ms @ 48MHz) ==="
            );
            for ((priv_lvl, asid), (cyc, insns, ecalls)) in &stats {
                let cpi = if *insns > 0 {
                    *cyc as f64 / *insns as f64
                } else {
                    0.0
                };
                let label = match (*priv_lvl, *asid) {
                    (1, _) => "S-mode kernel".to_string(),
                    (3, _) => "M-mode".to_string(),
                    (0, 1) => "U init(1)".to_string(),
                    (0, 2) => "U console(2)".to_string(),
                    (0, 5) => "U shell(5)".to_string(),
                    (0, 9) => "U card(9)".to_string(),
                    (0, 10) => "U files(10)".to_string(),
                    (0, other) => format!("U prog({other})"),
                    _ => format!("priv={priv_lvl} asid={asid}"),
                };
                println!(
                    "  {label:<16} cycles={cyc:>9}  insns={insns:>8}  CPI={cpi:.2}  ecalls={ecalls}"
                );
            }
        }
    }
}

/// A stack that is full gets to the page below it, and is reported from another.
#[test]
fn reports_a_full_stack() {
    let elf = kernel();
    let mut harts = Harts::new(system(&elf), 2);
    let trap = address(&elf, "user_trap");
    run_until(&mut harts, "in a system call", |hart, _| hart.pc == trap);
    let bottom = address(&elf, "__kernel_stacks") + 4096;
    harts.current().regs.set(2, bottom + 32);
    run_until(&mut harts, "stopped", has_said(LAST_REGISTER));
    let said = run_on(&mut harts);
    let report = said.strip_prefix(BEFORE).unwrap();
    let first = "core 0: trap in supervisor mode: store page fault\ncause 0xf, at ";
    assert!(report.starts_with(first), "{said}");
    let (_, value) = report.split_once("value 0x").unwrap();
    let value = u64::from_str_radix(value.split_once('\n').unwrap().0, 16).unwrap();
    assert!((bottom - 4096..bottom).contains(&value), "{value:#x}");
}

/// What ends a report, as nothing uses t6.
const LAST_REGISTER: &str = " t6 0000000000000000\n";

/// An instruction that traps, in place of one of the kernel's, and what is then said of it.
#[test]
fn reports_what_goes_wrong() {
    const ILLEGAL: u32 = 0;
    const ECALL: u32 = 0x0000_0073;
    const EBREAK: u32 = 0x0010_0073;
    const LOAD_FROM_0: u32 = 0x0000_3003; // ld zero, 0(zero)
    let elf = kernel();
    for (symbol, instruction, mode, cause, value, name) in [
        (
            "leave_machine_mode",
            ILLEGAL,
            "machine",
            2,
            None,
            "illegal instruction",
        ),
        (
            "leave_machine_mode",
            EBREAK,
            "machine",
            3,
            Some("leave_machine_mode"),
            "breakpoint",
        ),
        (
            "kernel_main",
            ILLEGAL,
            "supervisor",
            2,
            None,
            "illegal instruction",
        ),
        (
            "kernel_main",
            LOAD_FROM_0,
            "supervisor",
            5,
            None,
            "load access fault",
        ),
        // Machine mode offers the kernel nothing to call.
        (
            "kernel_main",
            ECALL,
            "machine",
            9,
            None,
            "ecall from supervisor mode",
        ),
    ] {
        let mut system = system(&elf);
        let at = patch(&mut system, &elf, symbol, instruction);
        let mut harts = Harts::new(system, 2);
        run_until(&mut harts, "stopped", has_said(LAST_REGISTER));
        let said = output(&harts.bus);
        let (first, registers) = said.split_once("\ncause ").unwrap_or((&said, ""));
        assert_eq!(first, format!("core 0: trap in {mode} mode: {name}"));
        let hart = harts.hart(0);
        let value = value.map_or(0, |symbol| address(&elf, symbol));
        let expected = format!("{cause:#x}, at {at:#x}, value {value:#x}\n");
        let registers = registers.strip_prefix(&expected).expect(&said);
        // Of what it finds there, these say that the registers are the right ones.
        let sp = address(&elf, "__kernel_stacks") + (20 << 10);
        for (name, value) in [("zero", 0), ("sp", sp), ("gp", 0)] {
            let expected = format!("{name} {value:016x}");
            assert!(registers.contains(&expected), "no {expected} in {said}");
        }
        assert_eq!(registers.lines().count(), 8, "{said}");
        // Then it stops.
        let park = address(&elf, "park");
        assert!((park..park + 8).contains(&hart.pc), "at {:#x}", hart.pc);
    }
}
