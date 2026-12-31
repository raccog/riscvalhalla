use std::path::Path;

#[allow(dead_code)]
#[path = "support/elf_discovery.rs"]
mod elf_discovery;

use elf_discovery::{
    ARCH_RTL_TESTS_DIR, ARCH_TESTS_DIR, assert_up_to_date, discover_arch_tests,
};
use riscvalhalla::isa::IsaSubset;
use riscvalhalla::platform::{TOHOST_PASS, setup_arch_platform};
use riscvalhalla::{Access, Elf, SingleHart};

const DEFAULT_ARCH_MAX_STEPS: u64 = 500_000;

fn console_summary(uart_out: &str) -> &str {
    const SUMMARY: &str = "RVCP-SUMMARY: ";
    const INFO: &str = "RVCP: Test Info: ";

    let mut best = "";
    for line in uart_out.lines() {
        let line = line.trim_end_matches(['\r', ' ']);
        if let Some(rest) = line.strip_prefix(INFO) {
            return rest;
        }
        if best.is_empty()
            && let Some(rest) = line.strip_prefix(SUMMARY)
        {
            best = rest;
        }
    }
    best
}

fn run_arch_test(rel_path: &str) {
    run(ARCH_TESTS_DIR, rel_path, None);
}

fn run(tests_dir: &str, rel_path: &str, isa: Option<IsaSubset>) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(tests_dir)
        .join(rel_path);
    let elf = Elf::load(&path).unwrap_or_else(|e| panic!("failed to load {}: {e}", path.display()));
    let tohost_addr = elf
        .section(".tohost")
        .unwrap_or_else(|| panic!("{rel_path}: ELF has no .tohost section"))
        .header
        .addr;

    let mut hart = SingleHart::new();
    // Zimop arch tests expect MOP.RR.1 to write 0 rather than Zimt's ADDTAG.
    hart.csrs.disable_zimt();
    hart.load_elf(&elf)
        .unwrap_or_else(|e| panic!("{rel_path}: failed to map ELF: {e}"));
    setup_arch_platform(&mut hart);
    if let Some(isa) = isa {
        hart.csrs.narrow(isa);
    }

    for step in 1..=DEFAULT_ARCH_MAX_STEPS {
        hart.step();

        if let Ok(tohost) = hart.bus.read(tohost_addr, 8, Access::Load)
            && tohost != 0
        {
            if tohost == TOHOST_PASS {
                return;
            }
            let uart_out = hart
                .bus
                .uart()
                .map(|u| u.tx_string())
                .unwrap_or_default();
            let summary = console_summary(&uart_out);
            let detail = if summary.is_empty() {
                format!("tohost={tohost:#x}, test={}", tohost >> 1)
            } else {
                summary.to_string()
            };
            panic!(
                "FAIL {rel_path} ({detail}, {step} steps, pc={:#x})\n{uart_out}",
                hart.pc
            );
        }
    }

    let uart_out = hart
        .bus
        .uart()
        .map(|u| u.tx_string())
        .unwrap_or_default();
    panic!(
        "TIMEOUT {rel_path} after {DEFAULT_ARCH_MAX_STEPS} steps (pc={:#x}, last_trap={:?})\n{uart_out}",
        hart.pc, hart.last_trap
    );
}

#[test]
fn every_built_elf_has_a_test() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join(ARCH_TESTS_DIR);
    assert_up_to_date(GENERATED_FOR, &discover_arch_tests(&dir));
}

include!(concat!(env!("OUT_DIR"), "/arch_tests_gen.rs"));

/// The tests built with ISA=rtl, on a hart that has only that.
#[allow(dead_code)] // The tests are optional.
mod rtl {
    use super::*;

    fn run_arch_test(rel_path: &str) {
        run(ARCH_RTL_TESTS_DIR, rel_path, Some(IsaSubset::RTL));
    }

    #[test]
    fn every_built_elf_has_a_test() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join(ARCH_RTL_TESTS_DIR);
        assert_up_to_date(GENERATED_FOR, &discover_arch_tests(&dir));
    }

    include!(concat!(env!("OUT_DIR"), "/arch_rtl_tests_gen.rs"));
}
