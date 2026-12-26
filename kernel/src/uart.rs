//! The serial line, a 16550, for what the kernel itself says. Its driver is a program, the console
//! server, whose lines this can come in the middle of. Its speed is left as it is: the board's boot ROM has set it, and
//! the simulator has none.
//!
//! On the board, tools/board.py takes the bytes 0x04 and 0x15 for the end of the program, so
//! do not print those.

use core::fmt;
use core::ptr::{read_volatile, write_volatile};

const BASE: usize = 0x1000_0000;
/// Transmitter holding register: what is written here is sent.
const THR: *mut u8 = BASE as *mut u8;
/// Line status register.
const LSR: *const u8 = (BASE + 5) as *const u8;
/// In LSR: THR can take another byte.
const LSR_THRE: u8 = 1 << 5;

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
            wait();
            write_volatile(THR, byte);
        }
    }
}

impl fmt::Write for Uart {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        text.bytes().for_each(|byte| self.print(byte));
        Ok(())
    }
}

/// Returns once the serial line can take another byte. Its driver may have been stopped after it
/// found that out for itself, and would write one now.
pub fn wait() {
    // SAFETY: as in `send`.
    while unsafe { read_volatile(LSR) } & LSR_THRE == 0 {}
}

/// Prints a line about a program while others may run. The driver of the serial line does not get in
/// between, on whichever core it is.
#[macro_export]
macro_rules! report {
    ($($arg:tt)*) => {{
        $crate::cores::stop_others();
        $crate::println!($($arg)*);
        $crate::uart::wait();
    }};
}

/// Prints a line. Only one core may do so at a time, and the driver writes in between if it runs on
/// another. Once there are programs, use `report`.
#[macro_export]
macro_rules! println {
    ($($arg:tt)*) => {{
        use core::fmt::Write;
        // It cannot fail, as `Uart` never does.
        let _ = writeln!($crate::uart::Uart, $($arg)*);
    }};
}
