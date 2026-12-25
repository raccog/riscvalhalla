//! The timer of supervisor mode (Sstc): an interrupt comes once `time` has reached `stimecmp`.

use crate::csr;

/// How long a program's turn is: 10 ms.
pub const TURN: usize = abi::TIME_HZ / 100;

pub fn now() -> usize {
    csr::read!("time")
}

/// Has the interrupt come at this time, or never if it is all ones, and ends one that has come.
pub fn set(time: usize) {
    // SAFETY: the kernel is ready for the interrupt whenever it has them on.
    unsafe { csr::write!("stimecmp", time) };
}
