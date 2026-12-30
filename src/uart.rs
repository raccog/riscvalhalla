use std::any::Any;
use std::collections::VecDeque;

use crate::bus::{BusError, Device};

// Register offsets (1-byte stride, matching QEMU virt NS16550A)
pub const UART_REG_RBR_THR_DLL: u64 = 0;
pub const UART_REG_IER_DLM: u64 = 1;
pub const UART_REG_IIR_FCR: u64 = 2;
pub const UART_REG_LCR: u64 = 3;
pub const UART_REG_MCR: u64 = 4;
pub const UART_REG_LSR: u64 = 5;
pub const UART_REG_MSR: u64 = 6;
pub const UART_REG_SCR: u64 = 7;

// IER bits
pub const IER_ERBFI: u8 = 1 << 0; // Received Data Available interrupt
pub const IER_ETBEI: u8 = 1 << 1; // Transmitter Holding Register Empty interrupt
pub const IER_ELSI: u8 = 1 << 2; // Receiver Line Status interrupt
pub const IER_EDSSI: u8 = 1 << 3; // Modem Status interrupt
const IER_MASK: u8 = IER_ERBFI | IER_ETBEI | IER_ELSI | IER_EDSSI;

// IIR interrupt IDs
pub const IIR_NO_INT: u8 = 0x01;
pub const IIR_THRE: u8 = 0x02;
pub const IIR_RDA: u8 = 0x04;
const IIR_FIFO_ENABLED: u8 = 0xc0;

// FCR bits
const FCR_FIFO_ENABLE: u8 = 1 << 0;
const FCR_RX_RESET: u8 = 1 << 1;

// LCR bits
const LCR_DLAB: u8 = 1 << 7;

// MCR bits
const MCR_LOOPBACK: u8 = 1 << 4;
const MCR_MASK: u8 = 0x1f;

// LSR bits
pub const LSR_DR: u8 = 1 << 0; // Data Ready
pub const LSR_THRE: u8 = 1 << 5; // Transmitter Holding Register Empty
pub const LSR_TEMT: u8 = 1 << 6; // Transmitter Empty

/// NS16550A-compatible UART with RX/TX buffers and interrupt generation.
#[derive(Debug, Clone)]
pub struct Uart16550 {
    rx_fifo: VecDeque<u8>,
    tx_buf: Vec<u8>,
    ier: u8,
    fcr: u8,
    lcr: u8,
    mcr: u8,
    scr: u8,
    dll: u8,
    dlm: u8,
    /// Latched THRE interrupt pending flag; set when THR becomes empty (or
    /// when IER.ETBEI is enabled while THR is already empty) and cleared on
    /// IIR read or when ETBEI is disabled.
    thre_ip: bool,
}

impl Default for Uart16550 {
    fn default() -> Self {
        Self::new()
    }
}

impl Uart16550 {
    pub fn new() -> Self {
        Self {
            rx_fifo: VecDeque::new(),
            tx_buf: Vec::new(),
            ier: 0,
            fcr: 0,
            lcr: 0,
            mcr: 0,
            scr: 0,
            dll: 0,
            dlm: 0,
            thre_ip: false,
        }
    }

    /// Enqueue a byte from the host into the UART receive FIFO.
    pub fn push_rx(&mut self, byte: u8) {
        self.rx_fifo.push_back(byte);
    }

    pub fn tx_bytes(&self) -> &[u8] {
        &self.tx_buf
    }

    pub fn has_tx(&self) -> bool {
        !self.tx_buf.is_empty()
    }

    pub fn rx_enabled(&self) -> bool {
        (self.ier & IER_ERBFI) != 0
    }

    pub fn rx_len(&self) -> usize {
        self.rx_fifo.len()
    }

    pub fn drain_tx(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.tx_buf)
    }

    pub fn tx_string(&self) -> String {
        String::from_utf8_lossy(&self.tx_buf).into_owned()
    }

    fn dlab(&self) -> bool {
        (self.lcr & LCR_DLAB) != 0
    }

    #[inline]
    fn rx_irq_pending(&self) -> bool {
        (self.ier & IER_ERBFI) != 0 && !self.rx_fifo.is_empty()
    }

    #[inline]
    fn tx_irq_pending(&self) -> bool {
        (self.ier & IER_ETBEI) != 0 && self.thre_ip
    }

    fn read_reg(&mut self, reg: u64) -> u8 {
        match reg {
            UART_REG_RBR_THR_DLL => {
                if self.dlab() {
                    self.dll
                } else {
                    self.rx_fifo.pop_front().unwrap_or(0)
                }
            }
            UART_REG_IER_DLM => {
                if self.dlab() {
                    self.dlm
                } else {
                    self.ier
                }
            }
            UART_REG_IIR_FCR => {
                let fifo_bits = if (self.fcr & FCR_FIFO_ENABLE) != 0 {
                    IIR_FIFO_ENABLED
                } else {
                    0
                };
                if self.rx_irq_pending() {
                    fifo_bits | IIR_RDA
                } else if self.tx_irq_pending() {
                    // Per 16550 spec, reading IIR when THRE is reported clears it.
                    self.thre_ip = false;
                    fifo_bits | IIR_THRE
                } else {
                    fifo_bits | IIR_NO_INT
                }
            }
            UART_REG_LCR => self.lcr,
            UART_REG_MCR => self.mcr,
            UART_REG_LSR => {
                let mut lsr = LSR_THRE | LSR_TEMT;
                if !self.rx_fifo.is_empty() {
                    lsr |= LSR_DR;
                }
                lsr
            }
            UART_REG_MSR => {
                if (self.mcr & MCR_LOOPBACK) != 0 {
                    // In loopback mode, MCR[3:0] feed back into MSR[7:4].
                    ((self.mcr & 0x01) << 5)
                        | ((self.mcr & 0x02) << 3)
                        | ((self.mcr & 0x04) << 4)
                        | ((self.mcr & 0x08) << 4)
                } else {
                    0
                }
            }
            UART_REG_SCR => self.scr,
            _ => 0,
        }
    }

    fn write_reg(&mut self, reg: u64, byte: u8) {
        match reg {
            UART_REG_RBR_THR_DLL => {
                if self.dlab() {
                    self.dll = byte;
                } else {
                    if (self.mcr & MCR_LOOPBACK) != 0 {
                        self.rx_fifo.push_back(byte);
                    } else {
                        self.tx_buf.push(byte);
                    }
                    // Transmission completes immediately so THR is empty again.
                    if (self.ier & IER_ETBEI) != 0 {
                        self.thre_ip = true;
                    }
                }
            }
            UART_REG_IER_DLM => {
                if self.dlab() {
                    self.dlm = byte;
                } else {
                    self.ier = byte & IER_MASK;
                    // THR is always empty here, so enabling ETBEI immediately
                    // raises the THRE interrupt and disabling it clears it.
                    self.thre_ip = (self.ier & IER_ETBEI) != 0;
                }
            }
            UART_REG_IIR_FCR => {
                self.fcr = byte & (FCR_FIFO_ENABLE | 0xc0);
                if (byte & FCR_RX_RESET) != 0 {
                    self.rx_fifo.clear();
                }
            }
            UART_REG_LCR => self.lcr = byte,
            UART_REG_MCR => self.mcr = byte & MCR_MASK,
            UART_REG_SCR => self.scr = byte,
            _ => {}
        }
    }
}

impl Device for Uart16550 {
    fn read(&mut self, offset: u64, len: u64) -> Result<u64, BusError> {
        if len == 0 || len > 8 {
            return Err(BusError);
        }
        Ok(self.read_reg(offset) as u64)
    }

    fn write(&mut self, offset: u64, len: u64, value: u64) -> Result<(), BusError> {
        if len == 0 || len > 8 {
            return Err(BusError);
        }
        self.write_reg(offset, value as u8);
        Ok(())
    }

    fn reset(&mut self) {
        self.rx_fifo.clear();
        self.tx_buf.clear();
        self.ier = 0;
        self.fcr = 0;
        self.lcr = 0;
        self.mcr = 0;
        self.scr = 0;
        self.dll = 0;
        self.dlm = 0;
        self.thre_ip = false;
    }

    #[inline]
    fn irq_pending(&self) -> bool {
        self.rx_irq_pending() || self.tx_irq_pending()
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

#[cfg(test)]
mod tests;
