//! Prints its arguments.

#![no_std]
#![no_main]

use core::fmt::Write;

use program::Lines;
use program::started::{end, line};

program::version!("0.1.0");

#[unsafe(no_mangle)]
extern "C" fn _start(argument: usize) -> ! {
    // SAFETY: that is what the shell has put there.
    let line = unsafe { line(argument) };
    let mut lines = Lines::default();
    let _ = lines.write_str("hello");
    for word in line.split(u8::is_ascii_whitespace) {
        if !word.is_empty() {
            let _ = write!(lines, " {}", word.escape_ascii());
        }
    }
    let _ = writeln!(lines);
    end(0)
}
