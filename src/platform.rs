use crate::{Clint, Elf, Hart, Plic, Uart16550, VirtioBlk};

pub const TOHOST_PASS: u64 = 1;

pub const DRAM_BASE: u64 = 0x8000_0000;
// rv64ssvnapot places its 64 KiB test region 2 MiB above DRAM_BASE.
pub const DRAM_SIZE: u64 = 0x0040_0000;
pub const XV6_DRAM_SIZE: u64 = 128 * 1024 * 1024;

pub const CLINT_BASE: u64 = 0x0200_0000;
pub const CLINT_SIZE: u64 = 0x0001_0000;

pub const PLIC_BASE: u64 = 0x0C00_0000;
pub const PLIC_SIZE: u64 = 0x0040_0000;

pub const UART_BASE: u64 = 0x1000_0000;
pub const UART_SIZE: u64 = 0x0000_1000;
pub const UART_IRQ: u32 = 10;

pub const VIRTIO0_BASE: u64 = 0x1000_1000;
pub const VIRTIO0_SIZE: u64 = 0x0000_1000;
pub const VIRTIO0_IRQ: u32 = 1;

// Backs the RAM window above the ELF's loaded segments so env/v's kernel stack
// and page pool are mapped without shadowing the ELF's own regions.
pub fn add_dram(hart: &mut Hart) {
    let end = hart
        .bus
        .ram_ranges()
        .into_iter()
        .map(|(base, size)| base + size)
        .fold(DRAM_BASE, u64::max);
    if end < DRAM_BASE + DRAM_SIZE {
        hart.bus.add_ram(end, DRAM_BASE + DRAM_SIZE - end);
    }
}

// Back every hole between PT_LOAD segments (where the arch-test stack lives)
// and attach the CLINT, PLIC, and 16550 UART expected by rvmodel_macros.h.
pub fn setup_arch_platform(hart: &mut Hart) {
    let loaded = hart.bus.ram_ranges();
    for pair in loaded.windows(2) {
        let end = pair[0].0 + pair[0].1;
        if pair[1].0 > end {
            hart.bus.add_ram(end, pair[1].0 - end);
        }
    }

    hart.bus
        .attach(CLINT_BASE, CLINT_SIZE, Box::new(Clint::new()));
    hart.bus
        .attach(PLIC_BASE, PLIC_SIZE, Box::new(Plic::new()));
    hart.bus.attach_with_irq(
        UART_BASE,
        UART_SIZE,
        UART_IRQ,
        Box::new(Uart16550::new()),
    );
    hart.sync_bus_state();
}

/// Configure a hart for booting xv6-riscv on a QEMU-virt-compatible memory map:
/// CLINT, PLIC, 16550 UART (IRQ 10), VirtIO-blk MMIO v2 (IRQ 1), plus PMP CSRs
/// and hardware PTE A/D updates.
pub fn setup_xv6_platform(hart: &mut Hart, disk: Vec<u8>) {
    hart.csrs.enable_adue_bit();
    hart.csrs.enable_pmp_csrs();
    hart.hw_ad_update = true;

    hart.bus
        .attach(CLINT_BASE, CLINT_SIZE, Box::new(Clint::new()));
    hart.bus
        .attach(PLIC_BASE, PLIC_SIZE, Box::new(Plic::new()));
    hart.bus.attach_with_irq(
        UART_BASE,
        UART_SIZE,
        UART_IRQ,
        Box::new(Uart16550::new()),
    );
    hart.bus.attach_with_irq(
        VIRTIO0_BASE,
        VIRTIO0_SIZE,
        VIRTIO0_IRQ,
        Box::new(VirtioBlk::new(disk)),
    );
    hart.sync_bus_state();
}

/// Allocate contiguous DRAM, load the xv6 kernel ELF, and attach all xv6
/// peripherals.
pub fn load_xv6(elf: &Elf, disk: Vec<u8>, dram_size: u64) -> Result<Hart, &'static str> {
    let mut hart = Hart::new();
    hart.load_elf_into_ram(elf, DRAM_BASE, dram_size)?;
    setup_xv6_platform(&mut hart, disk);
    Ok(hart)
}
