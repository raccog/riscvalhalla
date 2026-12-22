use std::path::Path;

use riscvalhalla::decode::Instr;
use riscvalhalla::platform::{TOHOST_PASS, UART_THR, setup_arch_platform};
use riscvalhalla::{Access, Elf, Hart};

const DEFAULT_ARCH_MAX_STEPS: u64 = 200_000;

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
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("riscv-arch-test/work/riscvalhalla-rv64gc/elfs")
        .join(rel_path);
    let elf = Elf::load(&path).unwrap_or_else(|e| panic!("failed to load {}: {e}", path.display()));
    let tohost_addr = elf
        .section(".tohost")
        .unwrap_or_else(|| panic!("{rel_path}: ELF has no .tohost section"))
        .header
        .addr;

    let mut hart = Hart::new();
    hart.load_elf(&elf)
        .unwrap_or_else(|e| panic!("{rel_path}: failed to map ELF: {e}"));
    setup_arch_platform(&mut hart);

    let mut uart_out = String::new();
    for step in 1..=DEFAULT_ARCH_MAX_STEPS {
        let raw = hart.fetch_instr(hart.pc).unwrap_or(0);
        let store = Instr(raw).store_info().map(|st| {
            (
                hart.regs.get(st.base).wrapping_add(st.offset as u64),
                hart.regs.get(st.src),
            )
        });

        hart.step();

        if !hart.trapped
            && let Some((addr, val)) = store
            && addr == UART_THR
        {
            uart_out.push((val & 0xff) as u8 as char);
        }

        if let Ok(tohost) = hart.memory.read(tohost_addr, 8, Access::Load)
            && tohost != 0
        {
            if tohost == TOHOST_PASS {
                return;
            }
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

    panic!(
        "TIMEOUT {rel_path} after {DEFAULT_ARCH_MAX_STEPS} steps (pc={:#x}, last_trap={:?})\n{uart_out}",
        hart.pc, hart.last_trap
    );
}

include!(concat!(env!("OUT_DIR"), "/arch_tests_gen.rs"));
