//! The timer of supervisor mode (Sstc): an interrupt comes once `time` has reached `stimecmp`.

use crate::csr;

/// Ticks of `time` in a second. Nothing tells the kernel, so it is a build setting: 12 MHz is
/// the board's. In simulation a second means nothing.
const FREQUENCY: usize = match option_env!("KERNEL_TIME_HZ") {
    None => 12_000_000,
    Some(text) => match usize::from_str_radix(text, 10) {
        Ok(frequency) => frequency,
        Err(_) => panic!("KERNEL_TIME_HZ is not a number"),
    },
};

/// How long a program's turn is: 10 ms.
pub const TURN: usize = FREQUENCY / 100;

pub fn now() -> usize {
    csr::read!("time")
}

/// Has the interrupt come at this time, and ends one that has come.
pub fn set(time: usize) {
    // SAFETY: the kernel is ready for the interrupt whenever it has them on.
    unsafe { csr::write!("stimecmp", time) };
}

pub fn stop() {
    set(usize::MAX);
}
