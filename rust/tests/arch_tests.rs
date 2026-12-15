use std::path::Path;

use riscvalhalla::decode::{Instr, OPCODE_STORE};
use riscvalhalla::{Access, Elf, Hart};

const DEFAULT_ARCH_MAX_STEPS: u64 = 200_000;
const TOHOST_PASS: u64 = 1;

const UART_BASE: u64 = 0x1000_0000;
const UART_SIZE: u64 = 0x1000;
const UART_THR: u64 = UART_BASE;
const UART_LSR: u64 = UART_BASE + 5;
const UART_LSR_THRE: u64 = 0x20;
const CLINT_BASE: u64 = 0x0200_0000;
const CLINT_SIZE: u64 = 0x1_0000;

// Back every hole between PT_LOAD segments (where the arch-test stack lives)
// and attach the stub 16550 UART and CLINT expected by rvmodel_macros.h.
fn setup_arch_platform(hart: &mut Hart) {
    let loaded: Vec<(u64, u64)> = hart
        .memory
        .regions
        .values()
        .map(|r| (r.base, r.size))
        .collect();
    for pair in loaded.windows(2) {
        let end = pair[0].0 + pair[0].1;
        if pair[1].0 > end {
            hart.memory.add_region(end, pair[1].0 - end);
        }
    }

    hart.memory.add_region(UART_BASE, UART_SIZE);
    let _ = hart.memory.write(UART_LSR, 1, UART_LSR_THRE, Access::Store);
    hart.memory.add_region(CLINT_BASE, CLINT_SIZE);
}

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
        .join("../riscv-arch-test/work/riscvalhalla-rv64gc/elfs")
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
        let instr = Instr(raw);
        let store = if !instr.is_compressed() && instr.opcode() == OPCODE_STORE {
            Some((
                hart.regs.get(instr.rs1()).wrapping_add(instr.imm_s() as u64),
                hart.regs.get(instr.rs2()),
            ))
        } else {
            None
        };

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
