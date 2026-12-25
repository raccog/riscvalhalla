//! Boots the microkernel of `kernel/` on two harts of the simulator, and on two RTL cores in
//! lockstep with it. `make kernel-tests` builds the kernel first.

use std::collections::BTreeMap;
use std::path::Path;

use riscvalhalla::csr::{MSCRATCH, Privilege};
use riscvalhalla::elf::PT_LOAD;
use riscvalhalla::harts::Harts;
use riscvalhalla::isa::IsaSubset;
use riscvalhalla::platform::{DRAM_BASE, DRAM_SIZE, setup_linux_platform};
use riscvalhalla::rtl::{RtlCore, RtlOptions};
use riscvalhalla::{Access, Bus, Elf, Hart};

/// All that the kernel says.
const OUTPUT: &str = "\
hello from supervisor mode
core 1 is in supervisor mode too
tick 1
tick 2
tick 3
tick 4
tick 5
";
const MAX_STEPS: u64 = 10_000_000;
/// The last tick is at 1.2 million cycles, and there is to be nothing for long after it.
const MAX_CYCLES: u64 = 1_500_000;

fn kernel() -> Elf {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/kernel.elf");
    Elf::load(&path).unwrap_or_else(|e| panic!("{}: {e}; `make kernel` builds it", path.display()))
}

/// At the kernel's entry point, as after a reset. RAM has junk in it then, so whatever counts on
/// zeroes that the kernel did not write goes wrong here.
fn system(elf: &Elf) -> Hart {
    let mut system = Hart::new();
    let bus = &mut system.bus;
    bus.init_dram(DRAM_BASE, DRAM_SIZE);
    bus.load_bytes_into_dram(DRAM_BASE, &vec![0xa5; DRAM_SIZE as usize])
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

/// Puts another instruction where a symbol is.
fn patch(system: &mut Hart, elf: &Elf, symbol: &str, instruction: u32) -> u64 {
    let at = address(elf, symbol);
    let bytes = instruction.to_le_bytes();
    system.bus.load_bytes_into_dram(at, &bytes).unwrap();
    at
}

/// Runs two harts of the simulator until the output ends with this, or for `MAX_STEPS`.
fn simulate(system: Hart, end: &str) -> (Harts, String) {
    let mut harts = Harts::new(system, 2);
    for _ in 0..MAX_STEPS / 1000 {
        for _ in 0..1000 {
            harts.step();
        }
        if output(&harts.current().bus).ends_with(end) {
            break;
        }
    }
    let output = output(&harts.current().bus);
    (harts, output)
}

#[test]
fn clears_bss() {
    let elf = kernel();
    let main = address(&elf, "kernel_main");
    let bss = &elf.section(".bss").expect("no .bss").header;
    assert_ne!(bss.size, 0);
    let mut harts = Harts::new(system(&elf), 2);
    let step = (0..MAX_STEPS).find(|_| {
        harts.step();
        harts.current().pc == main
    });
    assert!(step.is_some(), "no hart got to kernel_main");
    for addr in bss.addr..bss.addr + bss.size {
        let byte = harts.current().bus.read(addr, 1, Access::Load);
        assert_eq!(byte, Ok(0), "in .bss, at {addr:#x}");
    }
}

/// Also, that interrupts leave all registers as they were: the loop that waits for them uses
/// none, so each can have a value of its own there.
#[test]
fn boots_in_the_simulator() {
    let elf = kernel();
    let mut harts = Harts::new(system(&elf), 2);
    let waits = |harts: &Harts| {
        harts.hart(0).is_wfi() && harts.hart(0).csrs.privilege == Privilege::Supervisor
    };
    let wait = |harts: &mut Harts| {
        let step = (0..MAX_STEPS).find(|_| {
            harts.step();
            waits(harts)
        });
        assert!(step.is_some(), "hart 0 does not wait");
    };
    wait(&mut harts);
    while harts.current().id != 0 {
        harts.step();
    }
    let said = output(&harts.current().bus);
    assert_eq!(said.lines().count(), 1, "before any interrupt: {said}");
    let regs = &mut harts.current().regs;
    // sp and tp are the kernel's.
    for x in (1..32).filter(|x| ![2, 4].contains(x)) {
        regs.set(x, 0x0101_0101_0101_0101 * x as u64);
    }
    let before = regs.snapshot();
    // Long after the last tick, to see that nothing comes after it.
    for _ in 0..MAX_STEPS / 5 {
        harts.step();
    }
    wait(&mut harts);
    assert_eq!(output(&harts.current().bus), OUTPUT);
    assert_eq!(harts.hart(0).regs.snapshot(), before);
    // The harts must not share a stack. Hart 1 has hardly used its own yet.
    for id in 0..2 {
        let hart = harts.hart(id);
        let top = |symbol, size: u64| address(&elf, symbol) + (id as u64 + 1) * size;
        let kernel = top("__kernel_stacks", 20 << 10);
        let sp = hart.regs.get(2);
        assert!(
            (kernel - (16 << 10)..=kernel).contains(&sp),
            "{id}: {sp:#x}"
        );
        let frame = top("__panic_stacks", 8 << 10) - 256;
        assert_eq!(hart.csrs.regs[MSCRATCH as usize], frame, "{id}");
    }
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
    let options = RtlOptions {
        harts: 2,
        latency,
        ..RtlOptions::default()
    };
    let mut core = RtlCore::new(system(elf), &options).unwrap();
    let stacks = ["__kernel_stacks", "__panic_stacks"].map(|name| address(elf, name));
    let mut traps = BTreeMap::new();
    let mut privilege = [3; 2];
    while core.cycles() < MAX_CYCLES {
        // None is when both sleep, which they do until a timer interrupt.
        let commit = core.step().unwrap_or_else(|message| panic!("{message}"));
        let Some(commit) = commit else { continue };
        privilege[commit.hart] = commit.next_privilege;
        for store in &commit.stores {
            let whose = match store.vaddr {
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
    assert_eq!(output(&core.machine.system.bus), OUTPUT);
    assert_eq!(privilege, [1, 1], "supervisor mode");
    // Core 1's interrupt of core 0, in machine mode and passed on, and the timer.
    let expected = [((0, true, 1), 1), ((0, true, 3), 1), ((0, true, 5), 5)];
    assert_eq!(traps, BTreeMap::from(expected));
}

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
        let (harts, said) = simulate(system, " t6 0000000000000000\n");
        let (first, registers) = said.split_once("\ncause ").unwrap_or((&said, ""));
        assert_eq!(first, format!("core 0: trap in {mode} mode: {name}"));
        let hart = harts.hart(0);
        let value = value.map_or(0, |symbol| address(&elf, symbol));
        let expected = format!("{cause:#x}, at {at:#x}, value {value:#x}\n");
        let registers = registers.strip_prefix(&expected).expect(&said);
        // Of what it finds there, these say that the registers are the right ones.
        let sp = address(&elf, "__kernel_stacks") + (20 << 10);
        for (name, value) in [("zero", 0), ("sp", sp), ("tp", 0), ("a0", 0)] {
            let expected = format!("{name} {value:016x}");
            assert!(registers.contains(&expected), "no {expected} in {said}");
        }
        assert_eq!(registers.lines().count(), 8, "{said}");
        // Then it stops.
        let park = address(&elf, "park");
        assert!((park..park + 8).contains(&hart.pc), "at {:#x}", hart.pc);
    }
}
