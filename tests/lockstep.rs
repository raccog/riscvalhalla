//! Every ISA test that `riscv_tests.rs` and `arch_tests.rs` run, with each step
//! checked against Spike. Run with `make lockstep-tests`.

use std::path::Path;

use riscvalhalla::lockstep::Lockstep;
use riscvalhalla::platform::{add_dram, setup_arch_platform};
use riscvalhalla::spike::SpikeReference;
use riscvalhalla::{Access, Elf, SingleHart};

#[allow(dead_code)]
#[path = "support/elf_discovery.rs"]
mod elf_discovery;

fn run(dir: &str, name: &str, set_up_platform: fn(&mut SingleHart), max_steps: u64) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(dir).join(name);
    let elf = Elf::load(&path).unwrap_or_else(|e| panic!("failed to load {}: {e}", path.display()));
    let tohost = elf
        .section(".tohost")
        .unwrap_or_else(|| panic!("{name}: ELF has no .tohost section"))
        .header
        .addr;
    let mut hart = SingleHart::new();
    // Spike does not implement Zimt.
    hart.csrs.disable_zimt();
    hart.load_elf(&elf)
        .unwrap_or_else(|e| panic!("{name}: failed to map ELF: {e}"));
    set_up_platform(&mut hart);

    let reference = SpikeReference::new(&hart).unwrap_or_else(|e| panic!("{name}: {e}"));
    let mut lockstep = Lockstep::new(&hart, Box::new(reference));
    for _ in 0..max_steps {
        if let Err(divergence) = lockstep.step(&mut hart) {
            panic!("DIVERGED {name}\n{divergence}");
        }
        // Whether the test passed is for the other suites to say.
        if hart
            .bus
            .read(tohost, 8, Access::Load)
            .is_ok_and(|v| v != 0)
        {
            return;
        }
    }
    panic!("TIMEOUT {name} after {max_steps} steps");
}

#[allow(dead_code)]
mod riscv {
    fn run_riscv_test(name: &str) {
        let dir = super::elf_discovery::RISCV_TESTS_DIR;
        super::run(dir, name, super::add_dram, 50_000);
    }

    include!(concat!(env!("OUT_DIR"), "/riscv_tests_gen.rs"));
}

#[allow(dead_code)]
mod arch {
    fn run_arch_test(name: &str) {
        let dir = super::elf_discovery::ARCH_TESTS_DIR;
        super::run(dir, name, super::setup_arch_platform, 500_000);
    }

    include!(concat!(env!("OUT_DIR"), "/arch_tests_gen.rs"));
}
