use super::*;

#[test]
fn read_write_roundtrip() {
    let mut bus = Bus::new();
    bus.add_ram(0x8000_0000, 0x1000);
    bus.write(0x8000_0008, 8, 0xdead_beef_cafe_babe, Access::Store)
        .unwrap();
    assert_eq!(
        bus.read(0x8000_0008, 8, Access::Load).unwrap(),
        0xdead_beef_cafe_babe
    );
}

#[test]
fn unmapped_access_reports_matching_cause() {
    let mut bus = Bus::new();
    assert_eq!(
        bus.read(0x1000, 4, Access::Load),
        Err(Trap::exception(Exception::LoadAccess, 0x1000))
    );
    assert_eq!(
        bus.read(0x1000, 4, Access::Store),
        Err(Trap::exception(Exception::StoreAccess, 0x1000))
    );
    assert_eq!(
        bus.fetch(0x1000),
        Err(Trap::exception(Exception::InstrAccess, 0x1000))
    );
}

#[test]
fn mmio_device_rejects_instruction_fetch() {
    let mut bus = Bus::new();
    bus.attach(0x1000_0000, 0x1000, Box::new(Uart16550::new()));
    assert_eq!(
        bus.fetch(0x1000_0000),
        Err(Trap::exception(Exception::InstrAccess, 0x1000_0000))
    );
    assert_eq!(
        bus.fetch_half(0x1000_0000),
        Err(Trap::exception(Exception::InstrAccess, 0x1000_0000))
    );
}

#[test]
fn fetch_boundary_compressed_vs_32bit_and_alignment() {
    let mut bus = Bus::new();
    bus.add_ram(0x8000_0000, 16);

    // Odd PC always raises InstrMisalign before consulting devices.
    assert_eq!(
        bus.fetch(0x8000_0001),
        Err(Trap::exception(Exception::InstrMisalign, 0x8000_0001))
    );

    // Compressed instruction (c.nop = 0x0001) at last 2 bytes of RAM succeeds.
    bus.write(0x8000_000e, 2, 0x0001, Access::Store).unwrap();
    assert_eq!(bus.fetch(0x8000_000e), Ok(0x0001));

    // 32-bit instruction (low bits 0b11) at last 2 bytes of RAM faults on pc + 2.
    bus.write(0x8000_000e, 2, 0x0013, Access::Store).unwrap();
    assert_eq!(
        bus.fetch(0x8000_000e),
        Err(Trap::exception(Exception::InstrAccess, 0x8000_0010))
    );

    // Mapping contiguous RAM at 0x8000_0010 allows the 32-bit fetch to assemble.
    bus.add_ram(0x8000_0010, 16);
    bus.write(0x8000_0010, 2, 0x0020, Access::Store).unwrap();
    assert_eq!(bus.fetch(0x8000_000e), Ok(0x0020_0013));

    // Out-of-bounds, zero-length, >8-byte, and u64::MAX-wrapping accesses fault.
    assert_eq!(
        bus.read(0x8000_001c, 8, Access::Load),
        Err(Trap::exception(Exception::LoadAccess, 0x8000_001c))
    );
    assert_eq!(
        bus.read(0x8000_0000, 0, Access::Load),
        Err(Trap::exception(Exception::LoadAccess, 0x8000_0000))
    );
    assert_eq!(
        bus.write(0x8000_0000, 9, 0, Access::Store),
        Err(Trap::exception(Exception::StoreAccess, 0x8000_0000))
    );
    assert_eq!(
        bus.read(u64::MAX, 4, Access::Load),
        Err(Trap::exception(Exception::LoadAccess, u64::MAX))
    );
}

#[test]
fn range_checks_and_atomic_zero_ram_across_segments() {
    let mut bus = Bus::new();
    bus.insert_ram(0x8000_0000, vec![0xaa; 32]);
    bus.insert_ram(0x8000_0020, vec![0xbb; 64]);
    bus.attach(0x8000_0060, 0x100, Box::new(Uart16550::new()));

    assert!(!bus.contains_range(0x8000_0000, 0));
    assert!(!bus.is_ram_range(0x8000_0000, 0));
    assert!(!bus.contains_range(u64::MAX - 4, 64));

    // 64-byte block spanning two adjacent RAM segments succeeds.
    assert!(bus.contains_range(0x8000_0000, 64));
    assert!(bus.is_ram_range(0x8000_0000, 64));
    bus.zero_ram(0x8000_0000, 64).unwrap();
    for addr in 0x8000_0000..0x8000_0040 {
        assert_eq!(bus.read(addr, 1, Access::Load).unwrap(), 0);
    }
    // Bytes past the zeroed block remain intact.
    for addr in 0x8000_0040..0x8000_0060 {
        assert_eq!(bus.read(addr, 1, Access::Load).unwrap(), 0xbb);
    }

    // Range crossing from RAM into MMIO passes contains_range but fails is_ram_range/zero_ram
    // atomically without clobbering the RAM prefix.
    assert!(bus.contains_range(0x8000_0040, 64));
    assert!(!bus.is_ram_range(0x8000_0040, 64));
    assert_eq!(bus.zero_ram(0x8000_0040, 64), Err(BusError));
    for addr in 0x8000_0040..0x8000_0060 {
        assert_eq!(bus.read(addr, 1, Access::Load).unwrap(), 0xbb);
    }

    // Range extending past mapped devices into unmapped space fails both checks.
    assert!(!bus.contains_range(0x8000_0140, 64));
    assert!(!bus.is_ram_range(0x8000_0140, 64));
}

#[test]
fn poll_irqs_caches_and_invalidates_across_tick_mmio_and_mut_access() {
    use crate::clint::{CLINT_MSIP_OFFSET, CLINT_MTIME_OFFSET, CLINT_MTIMECMP_OFFSET};
    use crate::uart::{IER_ERBFI, UART_REG_IER_DLM, UART_REG_RBR_THR_DLL};

    const CLINT_BASE: u64 = 0x0200_0000;
    const PLIC_BASE: u64 = 0x0C00_0000;
    const UART_BASE: u64 = 0x1000_0000;
    const UART_IRQ: u32 = 10;

    let mut bus = Bus::new();
    assert_eq!(
        bus.poll_irqs(),
        BusIrqState {
            mip: 0,
            mtime: None
        }
    );

    bus.attach(CLINT_BASE, 0x1_0000, Box::new(Clint::new()));
    bus.attach(PLIC_BASE, 0x40_0000, Box::new(Plic::new()));
    bus.attach_with_irq(UART_BASE, 0x1000, UART_IRQ, Box::new(Uart16550::new()));
    assert_eq!(
        bus.poll_irqs(),
        BusIrqState {
            mip: 0,
            mtime: Some(0)
        }
    );
    // Clean fast-path poll returns the same state.
    assert_eq!(
        bus.poll_irqs(),
        BusIrqState {
            mip: 0,
            mtime: Some(0)
        }
    );

    // Arm mtimecmp = 3 and advance via tick() without touching MMIO.
    bus.write(CLINT_BASE + CLINT_MTIMECMP_OFFSET, 8, 3, Access::Store)
        .unwrap();
    assert_eq!(
        bus.poll_irqs(),
        BusIrqState {
            mip: 0,
            mtime: Some(0)
        }
    );
    bus.tick();
    assert_eq!(
        bus.poll_irqs(),
        BusIrqState {
            mip: 0,
            mtime: Some(1)
        }
    );
    bus.tick();
    assert_eq!(
        bus.poll_irqs(),
        BusIrqState {
            mip: 0,
            mtime: Some(2)
        }
    );
    bus.tick();
    assert_eq!(
        bus.poll_irqs(),
        BusIrqState {
            mip: MIP_MTIP,
            mtime: Some(3)
        }
    );

    // Wraparound from u64::MAX to 0 clears MTIP in place on tick().
    bus.write(
        CLINT_BASE + CLINT_MTIMECMP_OFFSET,
        8,
        u64::MAX,
        Access::Store,
    )
    .unwrap();
    bus.write(CLINT_BASE + CLINT_MTIME_OFFSET, 8, u64::MAX, Access::Store)
        .unwrap();
    assert_eq!(
        bus.poll_irqs(),
        BusIrqState {
            mip: MIP_MTIP,
            mtime: Some(u64::MAX)
        }
    );
    bus.tick();
    assert_eq!(
        bus.poll_irqs(),
        BusIrqState {
            mip: 0,
            mtime: Some(0)
        }
    );

    // MSIP and PLIC SEIP stay preserved across tick() updates.
    bus.write(CLINT_BASE + CLINT_MSIP_OFFSET, 4, 1, Access::Store)
        .unwrap();
    bus.write(PLIC_BASE + 4 * (UART_IRQ as u64), 4, 5, Access::Store)
        .unwrap();
    bus.write(PLIC_BASE + 0x2080, 4, 1 << UART_IRQ, Access::Store)
        .unwrap();
    bus.write(
        UART_BASE + UART_REG_IER_DLM,
        1,
        IER_ERBFI as u64,
        Access::Store,
    )
    .unwrap();
    assert_eq!(
        bus.poll_irqs(),
        BusIrqState {
            mip: MIP_MSIP,
            mtime: Some(0)
        }
    );

    // Host RX push via uart_mut() invalidates cache and raises SEIP.
    bus.uart_mut().unwrap().push_rx(b'A');
    assert_eq!(
        bus.poll_irqs(),
        BusIrqState {
            mip: MIP_MSIP | MIP_SEIP,
            mtime: Some(0)
        }
    );
    bus.tick();
    assert_eq!(
        bus.poll_irqs(),
        BusIrqState {
            mip: MIP_MSIP | MIP_SEIP,
            mtime: Some(1)
        }
    );

    // Claiming clears SEIP; draining RBR + polling + completing keeps it clear.
    assert_eq!(
        bus.read(PLIC_BASE + 0x20_1004, 4, Access::Load).unwrap(),
        UART_IRQ as u64
    );
    assert_eq!(
        bus.poll_irqs(),
        BusIrqState {
            mip: MIP_MSIP,
            mtime: Some(1)
        }
    );
    assert_eq!(
        bus.read(UART_BASE + UART_REG_RBR_THR_DLL, 1, Access::Load)
            .unwrap(),
        b'A' as u64
    );
    bus.poll_irqs();
    bus.write(PLIC_BASE + 0x20_1004, 4, UART_IRQ as u64, Access::Store)
        .unwrap();
    assert_eq!(
        bus.poll_irqs(),
        BusIrqState {
            mip: MIP_MSIP,
            mtime: Some(1)
        }
    );

    // Reset clears devices and invalidates cached IRQ state.
    bus.reset_devices();
    assert_eq!(
        bus.poll_irqs(),
        BusIrqState {
            mip: 0,
            mtime: Some(0)
        }
    );
}

#[test]
fn poll_irqs_handles_custom_interior_mutable_and_duplicate_devices() {
    use std::cell::Cell;
    use std::rc::Rc;

    struct CellIrqDevice(Rc<Cell<bool>>);
    impl Device for CellIrqDevice {
        fn read(&mut self, _offset: u64, _len: u64) -> Result<u64, BusError> {
            Ok(self.0.get() as u64)
        }
        fn write(&mut self, _offset: u64, _len: u64, value: u64) -> Result<(), BusError> {
            self.0.set(value != 0);
            Ok(())
        }
        fn irq_pending(&self) -> bool {
            self.0.get()
        }
        fn as_any(&self) -> &dyn Any {
            self
        }
        fn as_any_mut(&mut self) -> &mut dyn Any {
            self
        }
    }

    const PLIC_BASE: u64 = 0x0C00_0000;
    const CLINT_BASE: u64 = 0x0200_0000;
    const UART1_BASE: u64 = 0x1000_0000;
    const UART2_BASE: u64 = 0x1000_2000;
    const CUSTOM_BASE: u64 = 0x1000_3000;

    let flag = Rc::new(Cell::new(false));
    let mut bus = Bus::new();
    bus.attach(CLINT_BASE, 0x1_0000, Box::new(Clint::new()));
    bus.attach(PLIC_BASE, 0x40_0000, Box::new(Plic::new()));
    bus.attach_with_irq(UART1_BASE, 0x1000, 10, Box::new(Uart16550::new()));
    bus.attach_with_irq(UART2_BASE, 0x1000, 11, Box::new(Uart16550::new()));
    bus.attach_with_irq(
        CUSTOM_BASE,
        0x1000,
        12,
        Box::new(CellIrqDevice(Rc::clone(&flag))),
    );

    // Both UARTs remain addressable via `device()` while `uart()` tracks the latest.
    assert!(bus.device::<Uart16550>(UART1_BASE).is_some());
    assert!(bus.device::<Uart16550>(UART2_BASE).is_some());
    assert!(bus.uart().is_some());

    // `insert_ram` at an already-slotted base preserves the slotted device.
    bus.insert_ram(UART2_BASE, vec![0; 0x1000]);
    assert!(bus.is_mmio(UART2_BASE));

    // Enable IRQs 10 and 12 on M-context.
    bus.write(PLIC_BASE + 4 * 10, 4, 3, Access::Store).unwrap();
    bus.write(PLIC_BASE + 4 * 12, 4, 3, Access::Store).unwrap();
    bus.write(PLIC_BASE + 0x2000, 4, (1 << 10) | (1 << 12), Access::Store)
        .unwrap();
    assert_eq!(bus.poll_irqs().mip, 0);

    // Interior-mutable custom device asserts without any &mut Bus call.
    flag.set(true);
    assert_eq!(bus.poll_irqs().mip, MIP_MEIP);
    assert_eq!(
        bus.read(PLIC_BASE + 0x20_0004, 4, Access::Load).unwrap(),
        12
    );
    flag.set(false);
    assert_eq!(bus.poll_irqs().mip, 0);

    // Demoted first UART still drives its PLIC IRQ line.
    bus.device_mut::<Uart16550>(UART1_BASE)
        .unwrap()
        .write(
            crate::uart::UART_REG_IER_DLM,
            1,
            crate::uart::IER_ETBEI as u64,
        )
        .unwrap();
    assert_eq!(bus.poll_irqs().mip, MIP_MEIP);
    assert_eq!(
        bus.read(PLIC_BASE + 0x20_0004, 4, Access::Load).unwrap(),
        10
    );

    // Overwriting CLINT_BASE with another device clears the CLINT slot.
    bus.attach(CLINT_BASE, 0x1000, Box::new(Ram::new(0x1000)));
    assert!(bus.clint().is_none());
    assert_eq!(bus.poll_irqs().mtime, None);
}
