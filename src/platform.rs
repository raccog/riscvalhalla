use crate::elf::{ET_EXEC, PT_LOAD};
use crate::fdt::{LinuxDtbConfig, build_linux_dtb};
use crate::isa::IsaSubset;
use crate::spi::{SdCard, Spi};
use crate::{Bus, Clint, Elf, Plic, SingleHart, Syscon, Uart16550, VirtioBlk};

pub const TOHOST_PASS: u64 = 1;

/// The most harts that the CLINT and PLIC models can serve.
pub const MAX_HARTS: usize = 4;

pub const DRAM_BASE: u64 = 0x8000_0000;
// rv64ssvnapot places its 64 KiB test region 2 MiB above DRAM_BASE.
pub const DRAM_SIZE: u64 = 0x0040_0000;
pub const LINUX_DRAM_SIZE: u64 = 256 * 1024 * 1024;
// Standard RV64 OpenSBI `fw_jump` next-stage jump offset (2 MiB above DRAM_BASE).
pub const LINUX_KERNEL_OFFSET: u64 = 0x0020_0000;
pub const LINUX_TIMEBASE_FREQ: u32 = 10_000_000;
pub const LINUX_DEFAULT_CMDLINE: &str = "console=ttyS0 earlycon=sbi";

pub const SYSCON_BASE: u64 = 0x0010_0000;
pub const SYSCON_SIZE: u64 = 0x0000_1000;

pub const CLINT_BASE: u64 = 0x0200_0000;
pub const CLINT_SIZE: u64 = 0x0001_0000;

pub const PLIC_BASE: u64 = 0x0C00_0000;
pub const PLIC_SIZE: u64 = 0x0040_0000;

pub const UART_BASE: u64 = 0x1000_0000;
pub const UART_SIZE: u64 = 0x0000_1000;
pub const UART_IRQ: u32 = 10;

/// The board's, which Linux is not told of here, as it has the disk below.
pub const SPI_BASE: u64 = 0x1005_0000;
pub const SPI_SIZE: u64 = 0x0000_1000;
pub const SPI_IRQ: u32 = 6;

pub const VIRTIO0_BASE: u64 = 0x1000_1000;
pub const VIRTIO0_SIZE: u64 = 0x0000_1000;
pub const VIRTIO0_IRQ: u32 = 1;

pub const ETHERNET_BASE: u64 = 0x1009_0000;
pub const ETHERNET_SIZE: u64 = 0x0001_0000;
pub const ETHERNET_IRQ: u32 = 7;

pub const ENTROPY_BASE: u64 = 0x100A_0000;
pub const ENTROPY_SIZE: u64 = 0x0000_1000;

pub const SECRET_BASE: u64 = 0x100B_0000;
pub const SECRET_SIZE: u64 = 0x0000_1000;

// Backs the RAM window above the ELF's loaded segments so env/v's kernel stack
// and page pool are mapped without shadowing the ELF's own regions.
pub fn add_dram(hart: &mut SingleHart) {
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
pub fn setup_arch_platform(hart: &mut SingleHart) {
    let loaded = hart.bus.ram_ranges();
    for pair in loaded.windows(2) {
        let end = pair[0].0 + pair[0].1;
        if pair[1].0 > end {
            hart.bus.add_ram(end, pair[1].0 - end);
        }
    }

    hart.bus
        .attach(CLINT_BASE, CLINT_SIZE, Box::new(Clint::new()));
    hart.bus.attach(PLIC_BASE, PLIC_SIZE, Box::new(Plic::new()));
    hart.bus
        .attach_with_irq(UART_BASE, UART_SIZE, UART_IRQ, Box::new(Uart16550::new()));
    hart.sync_bus_state();
}

/// Configuration for loading an OpenSBI + Linux boot environment.
pub struct LinuxLoadConfig<'a> {
    /// OpenSBI firmware image (raw `fw_jump.bin` or ELF64 `fw_jump.elf`).
    pub opensbi: &'a [u8],
    /// Linux kernel flat `Image` loaded at `DRAM_BASE + LINUX_KERNEL_OFFSET`.
    pub kernel: &'a [u8],
    /// Optional initramfs archive (`initramfs.cpio.gz` or uncompressed cpio).
    pub initrd: Option<&'a [u8]>,
    /// Optional custom DTB; when `None`, one is generated for this platform.
    pub dtb: Option<&'a [u8]>,
    /// Optional VirtIO-blk backing disk image.
    pub disk: Option<Vec<u8>>,
    /// Kernel command line (`chosen/bootargs`) when generating the DTB.
    pub cmdline: &'a str,
    /// Total contiguous DRAM size starting at `DRAM_BASE`.
    pub dram_size: u64,
    /// Narrows the hart to part of the ISA.
    pub isa: Option<IsaSubset>,
    /// Harts that the devices serve and the generated DTB describes. The returned machine
    /// starts with hart zero.
    pub harts: usize,
}

/// Configure a hart for booting OpenSBI and Linux on a QEMU-virt-compatible
/// memory map: SiFive test syscon, CLINT, PLIC, 16550 UART (IRQ 10), and
/// optional VirtIO-blk MMIO v2 (IRQ 1). Beside them there is the board's controller for an SD card,
/// with an empty slot. The CLINT and PLIC serve `harts` harts.
pub fn setup_linux_platform(hart: &mut SingleHart, harts: usize, disk: Option<Vec<u8>>) {
    hart.bus
        .attach(SYSCON_BASE, SYSCON_SIZE, Box::new(Syscon::new()));
    hart.bus
        .attach(CLINT_BASE, CLINT_SIZE, Box::new(Clint::with_harts(harts)));
    hart.bus
        .attach(PLIC_BASE, PLIC_SIZE, Box::new(Plic::with_harts(harts)));
    hart.bus
        .attach_with_irq(UART_BASE, UART_SIZE, UART_IRQ, Box::new(Uart16550::new()));
    insert_card(&mut hart.bus, None);
    if let Some(disk_bytes) = disk {
        hart.bus.attach_with_irq(
            VIRTIO0_BASE,
            VIRTIO0_SIZE,
            VIRTIO0_IRQ,
            Box::new(VirtioBlk::new(disk_bytes)),
        );
    }
    hart.sync_bus_state();
}

/// Puts a card into the slot, or takes it out, while the power is off.
pub fn insert_card(bus: &mut Bus, card: Option<SdCard>) {
    let spi = Box::new(Spi::new(card));
    bus.attach_with_irq(SPI_BASE, SPI_SIZE, SPI_IRQ, spi);
}

/// A machine with `elf` in its RAM and Linux's devices, whose harts are to start at its entry
/// point with nothing below it. The `Hart` that comes back is the first of them.
pub fn load_program(
    elf: &Elf,
    dram_size: u64,
    isa: Option<IsaSubset>,
    harts: usize,
    disk: Option<Vec<u8>>,
) -> Result<SingleHart, String> {
    let mut hart = SingleHart::new();
    if let Some(isa) = isa {
        hart.csrs.narrow(isa);
    }
    hart.load_elf_into_ram(elf, DRAM_BASE, dram_size)?;
    setup_linux_platform(&mut hart, harts, disk);
    Ok(hart)
}

/// Allocate contiguous DRAM, load OpenSBI, Linux `Image`, optional initrd and
/// DTB, attach peripherals, and initialize `pc`, `a0` (hartid=0), and `a1` (DTB).
pub fn load_linux(cfg: LinuxLoadConfig<'_>) -> Result<(SingleHart, u64), String> {
    const MIB_2: u64 = 2 * 1024 * 1024;
    const KIB_64: u64 = 64 * 1024;
    const PAGE_4K: u64 = 4096;

    if cfg.dram_size <= LINUX_KERNEL_OFFSET + KIB_64 {
        return Err("DRAM size too small for OpenSBI + Linux layout".to_string());
    }
    let dram_end = DRAM_BASE
        .checked_add(cfg.dram_size)
        .ok_or_else(|| "DRAM range overflow".to_string())?;

    let mut hart = SingleHart::new();
    if let Some(isa) = cfg.isa {
        hart.csrs.narrow(isa);
    }
    hart.bus.init_dram(DRAM_BASE, cfg.dram_size);

    let kernel_addr = DRAM_BASE + LINUX_KERNEL_OFFSET;
    let kernel_end = kernel_addr
        .checked_add(cfg.kernel.len() as u64)
        .ok_or_else(|| "kernel size overflow".to_string())?;
    if kernel_end > dram_end {
        return Err("Linux kernel image does not fit in DRAM".to_string());
    }

    // Load OpenSBI firmware (either ELF64 or flat binary at DRAM_BASE).
    let entry = if cfg.opensbi.starts_with(b"\x7fELF") {
        let elf = Elf::parse(cfg.opensbi).map_err(|e| format!("invalid OpenSBI ELF: {e}"))?;
        if elf.header.kind != ET_EXEC {
            return Err("OpenSBI ELF is not executable".to_string());
        }
        for seg in &elf.segments {
            if seg.header.kind != PT_LOAD {
                continue;
            }
            let seg_end = seg
                .header
                .paddr
                .checked_add(seg.header.memsz)
                .ok_or_else(|| "OpenSBI ELF segment overflow".to_string())?;
            if seg.header.paddr < DRAM_BASE || seg_end > kernel_addr {
                return Err(format!(
                    "OpenSBI segment [{:#x}, {:#x}) overlaps outside [{:#x}, {:#x})",
                    seg.header.paddr, seg_end, DRAM_BASE, kernel_addr
                ));
            }
            let copy_len = (seg.header.filesz as usize).min(seg.data.len());
            hart.bus
                .load_bytes_into_dram(seg.header.paddr, &seg.data[..copy_len])
                .map_err(|e| format!("failed to load OpenSBI segment: {e}"))?;
        }
        elf.header.entry
    } else {
        let sbi_end = DRAM_BASE
            .checked_add(cfg.opensbi.len() as u64)
            .ok_or_else(|| "OpenSBI image overflow".to_string())?;
        if sbi_end > kernel_addr {
            return Err(format!(
                "OpenSBI image ({} bytes) overlaps kernel load address {kernel_addr:#x}",
                cfg.opensbi.len()
            ));
        }
        hart.bus
            .load_bytes_into_dram(DRAM_BASE, cfg.opensbi)
            .map_err(|e| format!("failed to load OpenSBI binary: {e}"))?;
        DRAM_BASE
    };

    // Load Linux kernel flat Image at DRAM_BASE + 2 MiB.
    hart.bus
        .load_bytes_into_dram(kernel_addr, cfg.kernel)
        .map_err(|e| format!("failed to load Linux kernel image: {e}"))?;

    // Reserve a well-aligned DTB window near the top of DRAM with headroom for
    // OpenSBI to expand the FDT in-place (e.g., /reserved-memory for PMP).
    let dtb_align = if cfg.dram_size >= 8 * 1024 * 1024 {
        MIB_2
    } else {
        PAGE_4K
    };
    let min_dtb_slot = if cfg.dram_size >= 8 * 1024 * 1024 {
        MIB_2
    } else {
        KIB_64
    };
    let custom_need = cfg
        .dtb
        .map_or(0, |d| (d.len() as u64).saturating_add(KIB_64));
    let dtb_slot = custom_need
        .max(min_dtb_slot)
        .div_ceil(dtb_align)
        .saturating_mul(dtb_align);
    if dtb_slot >= cfg.dram_size {
        return Err("DTB does not fit in DRAM".to_string());
    }
    let dtb_addr = (dram_end - dtb_slot) & !(dtb_align - 1);
    if dtb_addr < kernel_end {
        return Err("DTB placement overlaps Linux kernel image; increase --dram-mb".to_string());
    }

    // Place initrd right below the DTB window on a 4 KiB boundary.
    let initrd_range = if let Some(initrd_bytes) = cfg.initrd {
        let len = initrd_bytes.len() as u64;
        if len > dtb_addr.saturating_sub(kernel_end) {
            return Err(
                "initrd does not fit between kernel and DTB; increase --dram-mb".to_string(),
            );
        }
        let start = (dtb_addr - len) & !(PAGE_4K - 1);
        if start < kernel_end {
            return Err("initrd overlaps Linux kernel image; increase --dram-mb".to_string());
        }
        hart.bus
            .load_bytes_into_dram(start, initrd_bytes)
            .map_err(|e| format!("failed to load initrd: {e}"))?;
        Some((start, start + len))
    } else {
        None
    };

    let has_virtio_blk = cfg.disk.is_some();
    let generated_dtb;
    let dtb_bytes = match cfg.dtb {
        Some(custom) => custom,
        None => {
            generated_dtb = build_linux_dtb(&LinuxDtbConfig {
                dram_base: DRAM_BASE,
                dram_size: cfg.dram_size,
                timebase_freq: LINUX_TIMEBASE_FREQ,
                cmdline: cfg.cmdline.to_string(),
                initrd: initrd_range,
                has_virtio_blk,
                isa: cfg.isa,
                harts: cfg.harts,
            });
            &generated_dtb
        }
    };
    if dtb_addr.saturating_add(dtb_bytes.len() as u64) > dram_end {
        return Err("DTB exceeds top of DRAM".to_string());
    }
    hart.bus
        .load_bytes_into_dram(dtb_addr, dtb_bytes)
        .map_err(|e| format!("failed to load DTB: {e}"))?;

    setup_linux_platform(&mut hart, cfg.harts, cfg.disk);
    hart.tlb.flush_all();
    hart.pc = entry;
    // RISC-V boot ABI: a0 = boot hart ID (0), a1 = physical address of DTB.
    hart.regs.set(10, 0);
    hart.regs.set(11, dtb_addr);

    Ok((hart, dtb_addr))
}
