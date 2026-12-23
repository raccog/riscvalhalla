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
use riscvalhalla::platform::{CLINT_SIZE, DRAM_BASE, DRAM_SIZE, PLIC_SIZE, UART_SIZE};
use riscvalhalla::rtl::{RtlCore, RtlOptions, add_boot_rom, run_elf};
use riscvalhalla::{Clint, Elf, Hart, Plic, Uart16550};

const MAX_STEPS: u64 = 500_000;

/// RTL_REFERENCE=spike checks against Spike instead of the simulator.
fn with_spike() -> bool {
    std::env::var("RTL_REFERENCE").is_ok_and(|name| name == "spike")
}

fn options(stall_seed: Option<u64>) -> RtlOptions {
    RtlOptions {
        stall_seed,
        spike: with_spike(),
        ..RtlOptions::default()
    }
}

/// Runs a test with memory that answers at once, and again with memory that
/// stalls at random.
fn run(tests_dir: &str, name: &str) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(tests_dir)
        .join(name);
    let elf = Elf::load(&path).unwrap_or_else(|e| panic!("failed to load {}: {e}", path.display()));
    for stall_seed in [None, Some(1)] {
        if let Err(message) = run_elf(&elf, MAX_STEPS, &options(stall_seed), |_| {}) {
            panic!("FAIL {name} (stall seed {stall_seed:?})\n{message}");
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
    let mut core = RtlCore::new(system, &options(Some(1))).unwrap();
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

/// Runs one random program and returns how often it trapped, by cause.
fn run_random(seed: u64, steps: u64) -> BTreeMap<(bool, u64), u64> {
    let mut system = Hart::new();
    system.bus.init_dram(DRAM_BASE, DRAM_SIZE);
    system
        .bus
        .attach(CLINT_BASE, CLINT_SIZE, Box::new(Clint::new()));
    system
        .bus
        .attach(PLIC_BASE, PLIC_SIZE, Box::new(Plic::new()));
    system
        .bus
        .attach_with_irq(UART_BASE, UART_SIZE, UART_IRQ, Box::new(Uart16550::new()));
    // A store that faults on its second page has already written the first in
    // Spike, and changes nothing here. The ISA allows either.
    for (addr, bytes) in random_program(&mut Rng::new(seed), !with_spike()) {
        system.bus.load_bytes_into_dram(addr, &bytes).unwrap();
    }
    system.pc = DRAM_BASE;
    let options = options((seed % 2 == 1).then_some(seed));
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
            Err(message) => panic!("FAIL random program {seed}\n{message}"),
        }
    }
    traps
}

/// RTL_SEEDS=first..last runs other programs than the usual ones.
#[test]
fn random_programs() {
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
            for (cause, count) in run_random(seed, 100_000) {
                *traps.entry(cause).or_insert(0) += count;
            }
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
