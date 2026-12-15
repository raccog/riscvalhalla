use std::path::Path;

use riscvalhalla::{Access, Elf, Hart};

const DEFAULT_MAX_STEPS: u64 = 50_000;
const TOHOST_PASS: u64 = 1;
const DRAM_BASE: u64 = 0x8000_0000;
const DRAM_SIZE: u64 = 0x0020_0000;

// Backs the RAM window above the ELF's loaded segments so env/v's kernel stack
// and page pool are mapped without shadowing the ELF's own regions.
fn add_dram(hart: &mut Hart) {
    let end = hart
        .memory
        .regions
        .values()
        .map(|r| r.base + r.size)
        .fold(DRAM_BASE, u64::max);
    if end < DRAM_BASE + DRAM_SIZE {
        hart.memory.add_region(end, DRAM_BASE + DRAM_SIZE - end);
    }
}

fn run_riscv_test(name: &str) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../riscv-tests/isa")
        .join(name);
    let elf = Elf::load(&path).unwrap_or_else(|e| panic!("failed to load {}: {e}", path.display()));
    let tohost_addr = elf
        .section(".tohost")
        .unwrap_or_else(|| panic!("{name}: ELF has no .tohost section"))
        .header
        .addr;

    let mut hart = Hart::new();
    hart.load_elf(&elf)
        .unwrap_or_else(|e| panic!("{name}: failed to map ELF: {e}"));
    add_dram(&mut hart);

    for step in 1..=DEFAULT_MAX_STEPS {
        hart.step();

        if let Ok(tohost) = hart.memory.read(tohost_addr, 8, Access::Load)
            && tohost != 0
        {
            assert_eq!(
                tohost,
                TOHOST_PASS,
                "FAIL {name} (tohost={tohost:#x}, test={}, {step} steps, pc={:#x})",
                tohost >> 1,
                hart.pc
            );
            return;
        }
    }

    panic!(
        "TIMEOUT {name} after {DEFAULT_MAX_STEPS} steps (pc={:#x}, last_trap={:?})",
        hart.pc, hart.last_trap
    );
}

include!(concat!(env!("OUT_DIR"), "/riscv_tests_gen.rs"));
