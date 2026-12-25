//! The timer of supervisor mode (Sstc): an interrupt comes once `time` has reached `stimecmp`.

use core::sync::atomic::{AtomicUsize, Ordering::Relaxed};

use crate::{csr, println};

/// Ticks of `time` in a second. Nothing tells the kernel, so it is a build setting: 12 MHz is
/// the board's. In simulation a second means nothing.
const FREQUENCY: usize = match option_env!("KERNEL_TIME_HZ") {
    None => 12_000_000,
    Some(text) => match usize::from_str_radix(text, 10) {
        Ok(frequency) => frequency,
        Err(_) => panic!("KERNEL_TIME_HZ is not a number"),
    },
};

/// 10 ms.
const INTERVAL: usize = FREQUENCY / 100;

/// It has nothing to do yet but to show that it works, so it stops after so many.
const TICKS: usize = 5;

pub fn start() {
    set(csr::read!("time") + INTERVAL);
}

static COUNT: AtomicUsize = AtomicUsize::new(0);

/// How many there have been.
pub fn ticks() -> usize {
    COUNT.load(Relaxed)
}

/// The interrupt.
pub fn tick() {
    let count = COUNT.fetch_add(1, Relaxed) + 1;
    println!("tick {count}");
    set(if count < TICKS {
        // From when it was due, not from now, so that it does not fall behind.
        csr::read!("stimecmp") + INTERVAL
    } else {
        usize::MAX
    });
}

/// This also ends the interrupt, if the time is yet to come.
fn set(time: usize) {
    // SAFETY: the kernel is ready for the interrupt whenever it has them on.
    unsafe { csr::write!("stimecmp", time) };
}
