use crate::{Access, Hart};

pub const TOHOST_PASS: u64 = 1;

pub const DRAM_BASE: u64 = 0x8000_0000;
pub const DRAM_SIZE: u64 = 0x0020_0000;

pub const UART_BASE: u64 = 0x1000_0000;
pub const UART_SIZE: u64 = 0x1000;
pub const UART_THR: u64 = UART_BASE;
pub const UART_LSR: u64 = UART_BASE + 5;
pub const UART_LSR_THRE: u64 = 0x20;

pub const CLINT_BASE: u64 = 0x0200_0000;
pub const CLINT_SIZE: u64 = 0x1_0000;
pub const CLINT_MTIME: u64 = CLINT_BASE + 0xBFF8;

// Backs the RAM window above the ELF's loaded segments so env/v's kernel stack
// and page pool are mapped without shadowing the ELF's own regions.
pub fn add_dram(hart: &mut Hart) {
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

// Back every hole between PT_LOAD segments (where the arch-test stack lives)
// and attach the stub 16550 UART and CLINT expected by rvmodel_macros.h.
pub fn setup_arch_platform(hart: &mut Hart) {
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
    let _ = hart
        .memory
        .write(UART_LSR, 1, UART_LSR_THRE, Access::Store);
    hart.memory.add_region(CLINT_BASE, CLINT_SIZE);
}
