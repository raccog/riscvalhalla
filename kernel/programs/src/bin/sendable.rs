//! For the tests of `put`, and small, as they take long to send it. It prints a number that depends on
//! some bytes in it, and then what it reads, and ends with how much that was.

#![no_std]
#![no_main]

use core::fmt::Write;

use program::started::end;
use program::{Lines, exit, print, read};

/// The tests put other bytes here, in the file, to see that it came whole.
static REPLACED: [u8; 2048] = *include_bytes!("../sendable.bytes");

program::version!("0.1.0");

#[unsafe(no_mangle)]
extern "C" fn _start(_: usize) -> ! {
    // SAFETY: it is there. The compiler is not to know what the tests put there.
    let bytes = unsafe { (&raw const REPLACED).read_volatile() };
    // FNV-1a.
    let add = |sum: usize, &byte: &u8| (sum ^ usize::from(byte)).wrapping_mul(0x100_0000_01b3);
    let sum = bytes.iter().fold(0xcbf2_9ce4_8422_2325, add);
    let _ = writeln!(Lines::default(), "{sum:016x}");
    let mut total = 0;
    loop {
        match read() {
            Ok((_, 0)) => end(total),
            Ok((bytes, count)) => {
                total += count;
                let _ = print(&bytes[..count]);
            }
            Err(_) => exit(4),
        }
    }
}
