use std::path::Path;

use riscvalhalla::platform::{TOHOST_PASS, add_dram};
use riscvalhalla::{Access, Elf, Hart};

const DEFAULT_MAX_STEPS: u64 = 50_000;

fn run_riscv_test(name: &str) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("riscv-tests/isa")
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
