//! The serial line, a 16550. Its speed is left as it is: the board's boot ROM has set it, and
//! the simulator has none.
//!
//! On the board, tools/board.py takes the bytes 0x04 and 0x15 for the end of the program, so
//! do not print those.

use core::fmt;
use core::ptr::{read_volatile, write_volatile};

const BASE: usize = 0x1000_0000;
/// Transmitter holding register: what is written here is sent.
const THR: *mut u8 = BASE as *mut u8;
/// Receiver buffer register, at the same address: what has come is read here.
const RBR: *const u8 = BASE as *const u8;
/// Line status register.
const LSR: *const u8 = (BASE + 5) as *const u8;
/// In LSR: something has come.
const LSR_DR: u8 = 1 << 0;
/// In LSR: THR can take another byte, or as many as the FIFO holds, which is on.
const LSR_THRE: u8 = 1 << 5;
const FIFO: usize = 16;

pub struct Uart;

impl Uart {
    fn print(&mut self, byte: u8) {
        // A terminal goes down a line at \n, but not back to its start.
        if byte == b'\n' {
            self.send(b'\r');
        }
        self.send(byte);
    }

    fn send(&mut self, byte: u8) {
        // SAFETY: these are the UART's registers, on every machine that the kernel runs on. It
        // faults on accesses wider than a byte.
        unsafe {
            while read_volatile(LSR) & LSR_THRE == 0 {}
            write_volatile(THR, byte);
        }
    }

    /// Sends all of these, at most 16, if that needs no waiting. Returns whether it has.
    pub fn send_all(&mut self, bytes: &[u8]) -> bool {
        assert!(bytes.len() <= FIFO);
        // SAFETY: as above.
        unsafe {
            if read_volatile(LSR) & LSR_THRE == 0 {
                return false;
            }
            for &byte in bytes {
                write_volatile(THR, byte);
            }
        }
        true
    }

    /// A byte that has come, if there is one.
    pub fn receive(&mut self) -> Option<u8> {
        // SAFETY: as above. To read RBR takes the byte away.
        unsafe { (read_volatile(LSR) & LSR_DR != 0).then(|| read_volatile(RBR)) }
    }
}

impl fmt::Write for Uart {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        text.bytes().for_each(|byte| self.print(byte));
        Ok(())
    }
}

/// Prints a line. There is no lock, so only one core may do so at a time.
#[macro_export]
macro_rules! println {
    ($($arg:tt)*) => {{
        use core::fmt::Write;
        // It cannot fail, as `Uart` never does.
        let _ = writeln!($crate::uart::Uart, $($arg)*);
    }};
}
