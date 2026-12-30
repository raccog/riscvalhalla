use super::*;

#[test]
fn tx_rx_lsr_and_dlab_behavior() {
    let mut uart = Uart16550::new();
    assert_eq!(
        uart.read(UART_REG_LSR, 1).unwrap() as u8,
        LSR_THRE | LSR_TEMT
    );

    // Transmit bytes and inspect TX buffer.
    uart.write(UART_REG_RBR_THR_DLL, 1, b'H' as u64).unwrap();
    uart.write(UART_REG_RBR_THR_DLL, 1, b'i' as u64).unwrap();
    assert_eq!(uart.tx_string(), "Hi");

    // Receive bytes update LSR.DR and drain in FIFO order.
    uart.push_rx(b'a');
    uart.push_rx(b'b');
    assert_eq!(
        uart.read(UART_REG_LSR, 1).unwrap() as u8,
        LSR_DR | LSR_THRE | LSR_TEMT
    );
    assert_eq!(uart.read(UART_REG_RBR_THR_DLL, 1).unwrap() as u8, b'a');
    assert_eq!(uart.read(UART_REG_RBR_THR_DLL, 1).unwrap() as u8, b'b');
    assert_eq!(
        uart.read(UART_REG_LSR, 1).unwrap() as u8,
        LSR_THRE | LSR_TEMT
    );

    // DLAB redirects offsets 0 and 1 to divisor latch without touching TX/IER.
    uart.write(UART_REG_LCR, 1, LCR_DLAB as u64).unwrap();
    uart.write(UART_REG_RBR_THR_DLL, 1, 0x34).unwrap();
    uart.write(UART_REG_IER_DLM, 1, 0x12).unwrap();
    assert_eq!(uart.read(UART_REG_RBR_THR_DLL, 1).unwrap(), 0x34);
    assert_eq!(uart.read(UART_REG_IER_DLM, 1).unwrap(), 0x12);
    assert_eq!(uart.tx_string(), "Hi");
}

#[test]
fn irq_priority_thre_and_rx_clearing() {
    let mut uart = Uart16550::new();
    assert!(!uart.irq_pending());
    assert_eq!(uart.read(UART_REG_IIR_FCR, 1).unwrap() as u8, IIR_NO_INT);

    // Enabling ETBEI asserts THRE interrupt; reading IIR clears it.
    uart.write(UART_REG_IER_DLM, 1, IER_ETBEI as u64).unwrap();
    assert!(uart.irq_pending());
    assert_eq!(uart.read(UART_REG_IIR_FCR, 1).unwrap() as u8, IIR_THRE);
    assert!(!uart.irq_pending());

    // Writing THR while ETBEI is enabled re-asserts THRE; disabling ETBEI clears it.
    uart.write(UART_REG_RBR_THR_DLL, 1, b'!' as u64).unwrap();
    assert!(uart.irq_pending());
    uart.write(UART_REG_IER_DLM, 1, 0).unwrap();
    assert!(!uart.irq_pending());

    // RDA has higher priority than THRE and clears once RBR is drained.
    uart.push_rx(b'x');
    uart.write(UART_REG_IER_DLM, 1, (IER_ERBFI | IER_ETBEI) as u64)
        .unwrap();
    assert!(uart.irq_pending());
    assert_eq!(uart.read(UART_REG_IIR_FCR, 1).unwrap() as u8, IIR_RDA);
    assert_eq!(uart.read(UART_REG_RBR_THR_DLL, 1).unwrap() as u8, b'x');
    assert_eq!(uart.read(UART_REG_IIR_FCR, 1).unwrap() as u8, IIR_THRE);
    assert!(!uart.irq_pending());
}

#[test]
fn loopback_and_scratch_register() {
    let mut uart = Uart16550::new();
    uart.write(UART_REG_SCR, 1, 0x5a).unwrap();
    assert_eq!(uart.read(UART_REG_SCR, 1).unwrap(), 0x5a);

    uart.write(UART_REG_MCR, 1, MCR_LOOPBACK as u64).unwrap();
    uart.write(UART_REG_RBR_THR_DLL, 1, b'Z' as u64).unwrap();
    assert!(uart.tx_bytes().is_empty());
    assert_eq!(uart.read(UART_REG_RBR_THR_DLL, 1).unwrap() as u8, b'Z');
}

#[test]
fn fcr_fifo_bits_rx_reset_msr_loopback_and_reset() {
    let mut uart = Uart16550::new();

    // Reading empty RBR returns 0.
    assert_eq!(uart.read(UART_REG_RBR_THR_DLL, 1).unwrap(), 0);

    // Enabling FIFO sets IIR[7:6] = 0b11; RX reset clears RX FIFO and RDA interrupt.
    uart.push_rx(b'1');
    uart.push_rx(b'2');
    uart.write(UART_REG_IER_DLM, 1, IER_ERBFI as u64).unwrap();
    uart.write(UART_REG_IIR_FCR, 1, FCR_FIFO_ENABLE as u64)
        .unwrap();
    assert_eq!(
        uart.read(UART_REG_IIR_FCR, 1).unwrap() as u8,
        IIR_FIFO_ENABLED | IIR_RDA
    );
    uart.write(UART_REG_IIR_FCR, 1, (FCR_FIFO_ENABLE | FCR_RX_RESET) as u64)
        .unwrap();
    assert!(!uart.irq_pending());
    assert_eq!(
        uart.read(UART_REG_IIR_FCR, 1).unwrap() as u8,
        IIR_FIFO_ENABLED | IIR_NO_INT
    );
    assert_eq!(
        uart.read(UART_REG_LSR, 1).unwrap() as u8,
        LSR_THRE | LSR_TEMT
    );

    // Loopback MSR reflects MCR[3:0] -> MSR[7:4]: DTR->DSR, RTS->CTS, OUT1->RI, OUT2->DCD.
    uart.write(UART_REG_MCR, 1, (MCR_LOOPBACK | 0b0001) as u64)
        .unwrap();
    assert_eq!(uart.read(UART_REG_MSR, 1).unwrap() as u8, 1 << 5); // DSR
    uart.write(UART_REG_MCR, 1, (MCR_LOOPBACK | 0b0010) as u64)
        .unwrap();
    assert_eq!(uart.read(UART_REG_MSR, 1).unwrap() as u8, 1 << 4); // CTS
    uart.write(UART_REG_MCR, 1, (MCR_LOOPBACK | 0b0100) as u64)
        .unwrap();
    assert_eq!(uart.read(UART_REG_MSR, 1).unwrap() as u8, 1 << 6); // RI
    uart.write(UART_REG_MCR, 1, (MCR_LOOPBACK | 0b1000) as u64)
        .unwrap();
    assert_eq!(uart.read(UART_REG_MSR, 1).unwrap() as u8, 1 << 7); // DCD
    uart.write(UART_REG_MCR, 1, 0b1111).unwrap();
    assert_eq!(uart.read(UART_REG_MSR, 1).unwrap(), 0);

    // Invalid bus widths return BusError; reset clears buffers and control regs.
    assert_eq!(uart.read(0, 0), Err(BusError));
    assert_eq!(uart.write(0, 9, 0), Err(BusError));
    uart.write(UART_REG_RBR_THR_DLL, 1, b'A' as u64).unwrap();
    uart.reset();
    assert!(uart.tx_bytes().is_empty());
    assert_eq!(uart.read(UART_REG_IER_DLM, 1).unwrap(), 0);
    assert_eq!(uart.read(UART_REG_LCR, 1).unwrap(), 0);
    assert_eq!(uart.read(UART_REG_SCR, 1).unwrap(), 0);
}
