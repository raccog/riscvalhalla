//! ISA tests on the SystemVerilog core, each in lockstep with the simulator.
//! `build.rs` picks the tests that the core's extensions allow.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

#[allow(dead_code)]
#[path = "support/elf_discovery.rs"]
mod elf_discovery;
#[path = "support/random_program.rs"]
mod random_program;

use elf_discovery::{ARCH_RV64IMAC_TESTS_DIR, RISCV_TESTS_DIR};
use random_program::{
    CLINT_BASE, CODE, HANDLER, PLIC_BASE, Rng, UART_BASE, UART_IRQ, random_program,
};
use riscvalhalla::platform::{self, CLINT_SIZE, DRAM_BASE, DRAM_SIZE, PLIC_SIZE, UART_SIZE};
use riscvalhalla::rtl::{RtlCore, RtlOptions, add_boot_rom, run_elf};
use riscvalhalla::{Access, Clint, Elf, Hart, Plic, Uart16550};

const MAX_STEPS: u64 = 500_000;

/// RTL_REFERENCE=spike checks against Spike instead of the simulator.
fn with_spike() -> bool {
    std::env::var("RTL_REFERENCE").is_ok_and(|name| name == "spike")
}

fn options(no_caches: bool, stall_seed: Option<u64>) -> RtlOptions {
    RtlOptions {
        no_caches,
        stall_seed,
        spike: with_spike(),
        ..RtlOptions::default()
    }
}

/// Runs a test with caches and without, each with memory that answers at once and
/// with memory that stalls at random.
fn run(tests_dir: &str, name: &str) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(tests_dir)
        .join(name);
    let elf = Elf::load(&path).unwrap_or_else(|e| panic!("failed to load {}: {e}", path.display()));
    for no_caches in [false, true] {
        for stall_seed in [None, Some(1)] {
            let options = options(no_caches, stall_seed);
            if let Err(message) = run_elf(&elf, MAX_STEPS, &options, |_| {}) {
                panic!(
                    "FAIL {name} (no caches: {no_caches}, stall seed {stall_seed:?})\n{message}"
                );
            }
        }
    }
}

#[allow(dead_code)]
mod riscv_tests {
    fn run_riscv_test(name: &str) {
        super::run(super::RISCV_TESTS_DIR, name);
    }

    include!(concat!(env!("OUT_DIR"), "/rtl_riscv_tests_gen.rs"));
}

#[allow(dead_code)]
mod arch_tests {
    fn run_arch_test(rel_path: &str) {
        // Writes the reserved value 2 to mstatus.MPP, which Spike turns into 0.
        // The core keeps the old value.
        if super::with_spike() && rel_path == "priv/Sm/Sm_mcsr_walk-00.elf" {
            return;
        }
        super::run(super::ARCH_RV64IMAC_TESTS_DIR, rel_path);
    }

    include!(concat!(env!("OUT_DIR"), "/arch_rv64imac_tests_gen.rs"));
}

#[test]
fn boot_rom_enters_firmware_with_its_arguments() {
    const FIRMWARE: u64 = DRAM_BASE + 0x100;
    const DEVICE_TREE: u64 = DRAM_BASE + 0x20_0000;
    let mut system = Hart::new();
    system.bus.init_dram(DRAM_BASE, DRAM_SIZE);
    system.pc = FIRMWARE;
    system.regs.set(11, DEVICE_TREE);
    add_boot_rom(&mut system);
    let mut core = RtlCore::new(system, &options(false, Some(1))).unwrap();
    let mut x = [None; 32];
    for _ in 0..8 {
        let commit = core.step().unwrap().expect("asleep in the boot ROM");
        assert!(commit.trap.is_none(), "{commit}");
        for (rd, value) in commit.x_writes {
            x[rd as usize] = Some(value);
        }
        if commit.next_pc == FIRMWARE {
            assert_eq!((x[10], x[11]), (Some(0), Some(DEVICE_TREE)));
            return;
        }
    }
    panic!("the boot ROM did not reach the firmware");
}

/// Runs a program from the start of DRAM, in lockstep, with memory that answers
/// at once and that stalls in various ways, with caches and without. `memory` is
/// 64-bit words to load beside it. Returns the last value each register was given.
fn run_program(code: &[u32], memory: &[(u64, u64)], steps: u64) -> [u64; 32] {
    let mut x = [0; 32];
    // Some faults show only when the stalls fall just so.
    for seed in 0..128 {
        let no_caches = seed % 2 == 1;
        let stall_seed = (seed > 1).then_some(seed | 1);
        let mut system = Hart::new();
        system.bus.init_dram(DRAM_BASE, DRAM_SIZE);
        let code: Vec<u8> = code.iter().flat_map(|word| word.to_le_bytes()).collect();
        system.bus.load_bytes_into_dram(DRAM_BASE, &code).unwrap();
        for (addr, word) in memory {
            let bytes = word.to_le_bytes();
            system.bus.load_bytes_into_dram(*addr, &bytes).unwrap();
        }
        system.pc = DRAM_BASE;
        let mut core = RtlCore::new(system, &options(no_caches, stall_seed)).unwrap();
        for _ in 0..steps {
            let commit = core.step().unwrap_or_else(|message| panic!("{message}"));
            for (rd, value) in commit.expect("asleep").x_writes {
                x[rd as usize] = value;
            }
        }
    }
    x
}

/// A walk for a predicted jump reads a pointer to a table, the program changes
/// the pointer and fences, and the walk must not go on with the old one.
#[test]
fn fence_stops_a_speculative_walk() {
    const CODE: [u32; 27] = [
        0x0008_02b7, // lui x5,0x80
        0x0102_829b, // addiw x5,x5,16
        0x0080_0313, // li x6,8
        0x03c3_1313, // slli x6,x6,0x3c
        0x0062_e2b3, // or x5,x5,x6
        0x1802_9073, // csrw satp,x5
        0x0000_12b7, // lui x5,0x1
        0x8002_829b, // addiw x5,x5,-2048
        0x3002_a073, // csrs mstatus,x5
        0x0000_0297, // auipc x5,0x0
        0x0102_8293, // addi x5,x5,16
        0x3412_9073, // csrw mepc,x5
        0x3020_0073, // mret
        0x8001_13b7, // lui x7,0x80011
        0x0203_9393, // slli x7,x7,0x20
        0x0203_d393, // srli x7,x7,0x20
        0x0000_1e37, // lui x28,0x1
        0x12c0_0413, // li x8,300
        0x1200_0073, // sfence.vma
        0x0003_b303, // ld x6,0(x7)
        0x4003_4313, // xori x6,x6,1024
        0x0063_b023, // sd x6,0(x7)
        0x1200_0073, // sfence.vma
        0x000e_00e7, // jalr x28
        0xfff4_0413, // addi x8,x8,-1
        0xfe04_12e3, // bnez x8,48
        0x0000_006f, // j 68
    ];
    // Two tables map the page at 0x1000 to code that returns different values.
    const ROOT: u64 = DRAM_BASE + 0x1_0000;
    const MIDDLE: u64 = DRAM_BASE + 0x1_1000;
    const TABLES: [u64; 2] = [DRAM_BASE + 0x1_2000, DRAM_BASE + 0x1_3000];
    const PAGES: [u64; 2] = [DRAM_BASE + 0x2_0000, DRAM_BASE + 0x2_1000];
    const POINTER: u64 = 0x1;
    const LEAF: u64 = 0xcf;
    let mut memory = vec![
        (ROOT, MIDDLE >> 2 | POINTER),
        (ROOT + 16, DRAM_BASE >> 2 | LEAF),
        (MIDDLE, TABLES[0] >> 2 | POINTER),
    ];
    for i in 0..2 {
        memory.push((TABLES[i] + 8, PAGES[i] >> 2 | LEAF));
        // li a0, 1 or 2; ret
        memory.push((PAGES[i], 0x0000_8067_0010_0513 + ((i as u64) << 20)));
    }
    // Ten instructions a turn. An even number of turns ends on the first page.
    let x = run_program(&CODE, &memory, 17 + 300 * 10);
    assert_eq!((x[8], x[10]), (0, 1));
}

/// The second page of the store does not exist, so nothing may reach the first.
#[test]
fn store_that_faults_on_its_second_page_writes_nothing() {
    // Spike does write the first page, which the ISA allows.
    if with_spike() {
        return;
    }
    const CODE: [u32; 9] = [
        0x0000_0317, // auipc x6,0x0
        0x0203_0313, // addi x6,x6,32
        0x3053_1073, // csrw mtvec,x6
        0x8040_02b7, // lui x5,0x80400
        0x0202_9293, // slli x5,x5,0x20
        0x0202_d293, // srli x5,x5,0x20
        0xfff0_0393, // li x7,-1
        0xfe72_be23, // sd x7,-4(x5)
        0xff82_b383, // ld x7,-8(x5)
    ];
    let x = run_program(&CODE, &[], CODE.len() as u64);
    assert_eq!(x[7], 0);
}

/// Runs one random program and returns how often it trapped, by cause.
fn run_random(seed: u64, no_caches: bool, harts: usize, steps: u64) -> BTreeMap<(bool, u64), u64> {
    let mut system = Hart::new();
    system.bus.init_dram(DRAM_BASE, DRAM_SIZE);
    system
        .bus
        .attach(CLINT_BASE, CLINT_SIZE, Box::new(Clint::with_harts(harts)));
    system
        .bus
        .attach(PLIC_BASE, PLIC_SIZE, Box::new(Plic::with_harts(harts)));
    system
        .bus
        .attach_with_irq(UART_BASE, UART_SIZE, UART_IRQ, Box::new(Uart16550::new()));
    // A store that faults on its second page has already written the first in
    // Spike, and changes nothing here. The ISA allows either.
    for (addr, bytes) in random_program(&mut Rng::new(seed), !with_spike(), harts as u64) {
        system.bus.load_bytes_into_dram(addr, &bytes).unwrap();
    }
    system.pc = DRAM_BASE;
    let options = RtlOptions {
        harts,
        ..options(no_caches, (seed % 2 == 1).then_some(seed))
    };
    let mut core = RtlCore::new(system, &options).unwrap_or_else(|message| panic!("{message}"));
    let mut traps = BTreeMap::new();
    while core.retired < steps {
        match core.step() {
            // Interrupts may all be disabled; then the program is over.
            Ok(None) => break,
            Ok(Some(commit)) => {
                if let Some(trap) = commit.trap {
                    *traps.entry((trap.interrupt, trap.cause)).or_default() += 1;
                    if (HANDLER..CODE).contains(&commit.pc) {
                        break;
                    }
                }
            }
            Err(message) => {
                panic!(
                    "FAIL random program {seed} (no caches: {no_caches}, harts: {harts})\n{message}"
                )
            }
        }
    }
    traps
}

/// RTL_SEEDS=first..last runs other programs than the usual ones.
#[test]
fn random_programs() {
    for_random_programs(|seed, traps| {
        for no_caches in [false, true] {
            for (cause, count) in run_random(seed, no_caches, 1, 100_000) {
                *traps.entry(cause).or_insert(0) += count;
            }
        }
    });
}

/// The harts overwrite each other's code, data and page tables.
#[test]
fn random_programs_on_several_harts() {
    if with_spike() {
        return;
    }
    for_random_programs(|seed, traps| {
        let harts = if seed % 4 == 3 { 3 } else { 2 };
        for (cause, count) in run_random(seed, false, harts, 200_000) {
            *traps.entry(cause).or_insert(0) += count;
        }
    });
}

type Traps = BTreeMap<(bool, u64), u64>;

fn for_random_programs(run: impl Fn(u64, &mut Traps) + Sync) {
    let seeds = std::env::var("RTL_SEEDS").unwrap_or("0..40".to_string());
    let (first, last) = seeds.split_once("..").expect("RTL_SEEDS=first..last");
    let last: u64 = last.parse().unwrap();
    let next = AtomicU64::new(first.parse().unwrap());
    let run_some = || {
        let mut traps = BTreeMap::new();
        loop {
            let seed = next.fetch_add(1, Ordering::Relaxed);
            if seed >= last {
                return traps;
            }
            run(seed, &mut traps);
        }
    };
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
    let mut traps = BTreeMap::new();
    std::thread::scope(|scope| {
        let workers: Vec<_> = (0..threads).map(|_| scope.spawn(run_some)).collect();
        for worker in workers {
            // The worker has already printed why it failed.
            for (cause, count) in worker.join().expect("a random program failed") {
                *traps.entry(cause).or_insert(0) += count;
            }
        }
    });
    println!("traps taken (interrupt, cause): {traps:?}");
}

/// `tests/soc/smp.c` on two harts, with memory of different speeds.
#[test]
fn two_harts() {
    if with_spike() {
        return;
    }
    const PROGRAM: &[u8] = include_bytes!("support/smp.bin");
    /// Where start.S leaves 1 more than the number of failures.
    const RESULT: u64 = DRAM_BASE + 8;
    let run = |seed: u64| {
        let mut system = Hart::new();
        let bus = &mut system.bus;
        bus.init_dram(DRAM_BASE, DRAM_SIZE);
        let clint = Box::new(Clint::with_harts(2));
        bus.attach(platform::CLINT_BASE, CLINT_SIZE, clint);
        let plic = Box::new(Plic::with_harts(2));
        bus.attach(platform::PLIC_BASE, PLIC_SIZE, plic);
        let uart = Box::new(Uart16550::new());
        bus.attach_with_irq(platform::UART_BASE, UART_SIZE, UART_IRQ, uart);
        bus.load_bytes_into_dram(DRAM_BASE, PROGRAM).unwrap();
        system.pc = DRAM_BASE;
        let options = RtlOptions {
            harts: 2,
            latency: 7 * seed,
            ..options(false, (seed != 0).then_some(seed))
        };
        let mut core = RtlCore::new(system, &options).unwrap();
        loop {
            let commit = core
                .step()
                .unwrap_or_else(|message| panic!("{seed}: {message}"));
            let commit = commit.unwrap_or_else(|| panic!("{seed}: both harts sleep"));
            if commit.stores.iter().any(|store| store.vaddr == RESULT) {
                break;
            }
            assert!(core.retired < 10_000_000, "{seed}: this does not end");
        }
        let bus = &mut core.machine.system.bus;
        let failures = bus.read(RESULT, 8, Access::Load).unwrap() - 1;
        let output = bus.uart().map_or(String::new(), |uart| uart.tx_string());
        assert_eq!(failures, 0, "{seed}: {output}");
    };
    std::thread::scope(|scope| {
        for seed in 0..4 {
            scope.spawn(move || run(seed));
        }
    });
}
