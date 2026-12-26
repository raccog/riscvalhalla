//! Only for a check of `put` on the board: nearly as large as it can be, and all of it is real data.

#![no_std]
#![no_main]

use core::fmt::Write;

use program::started::end;
use program::Lines;

static BYTES: [u8; 495_000] = *include_bytes!("../full.bytes");

program::version!("0.1.0");

#[unsafe(no_mangle)]
extern "C" fn _start(_: usize) -> ! {
    let mut sum = 0xcbf2_9ce4_8422_2325_usize;
    for byte in &BYTES {
        // SAFETY: it is there. The compiler is not to compute the sum itself.
        let byte = unsafe { (byte as *const u8).read_volatile() };
        sum = (sum ^ usize::from(byte)).wrapping_mul(0x100_0000_01b3);
    }
    let _ = writeln!(Lines::default(), "{sum:016x}");
    end(0)
}
