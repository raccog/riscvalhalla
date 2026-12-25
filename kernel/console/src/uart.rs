//! The registers of a 16550. Its speed and its FIFOs are left as they are: the board's boot ROM has
//! set them, and the simulator needs neither.

use core::ptr::{read_volatile, write_volatile};

/// What is written here is sent, and what has come is read here.
const DATA: usize = 0;
/// Interrupt enable register: for what has come, and when all has been sent.
const IER: usize = 1;
const IER_RECEIVED: u8 = 1 << 0;
const IER_EMPTY: u8 = 1 << 1;
/// Line status register: something has come, and there is nothing to send any more.
const LSR: usize = 5;
const LSR_RECEIVED: u8 = 1 << 0;
const LSR_EMPTY: u8 = 1 << 5;

/// How many bytes it takes when it is empty.
pub const FIFO: usize = 16;

pub struct Uart {
    base: usize,
    interrupts: u8,
}

impl Uart {
    /// Has it interrupt when something comes.
    ///
    /// # Safety
    ///
    /// The UART has to be mapped at this address, for this only.
    pub unsafe fn new(base: usize) -> Self {
        let uart = Self {
            base,
            interrupts: IER_RECEIVED,
        };
        uart.write(IER, uart.interrupts);
        uart
    }

    // It takes accesses of one byte only.
    fn read(&self, register: usize) -> u8 {
        // SAFETY: `new` says so.
        unsafe { read_volatile((self.base + register) as *const u8) }
    }

    fn write(&self, register: usize, value: u8) {
        // SAFETY: as above.
        unsafe { write_volatile((self.base + register) as *mut u8, value) }
    }

    pub fn receive(&self) -> Option<u8> {
        (self.read(LSR) & LSR_RECEIVED != 0).then(|| self.read(DATA))
    }

    /// Whether it takes `FIFO` bytes.
    pub fn can_send(&self) -> bool {
        self.read(LSR) & LSR_EMPTY != 0
    }

    pub fn send(&self, byte: u8) {
        self.write(DATA, byte);
    }

    /// Off when there is nothing to send, as it would interrupt all the time.
    pub fn interrupt_when_empty(&mut self, on: bool) {
        let interrupts = match on {
            true => IER_RECEIVED | IER_EMPTY,
            false => IER_RECEIVED,
        };
        if interrupts != self.interrupts {
            self.interrupts = interrupts;
            self.write(IER, interrupts);
        }
    }
}
