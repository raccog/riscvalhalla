//! The interrupt controller. The kernel keeps it, and gives programs only the interrupts of
//! single sources. All of them go to core 0, but whichever core runs the driver completes them.

use core::ptr::{read_volatile, write_volatile};

const BASE: usize = 0x0c00_0000;
/// Of 4 bytes for each source, and there is no source 0.
const PRIORITIES: usize = BASE;
/// Supervisor mode of core 0 is context 1: a bit for each source, the threshold, and where
/// sources are claimed and completed.
const ENABLES: usize = BASE + 0x2080;
const THRESHOLD: usize = BASE + 0x20_1000;
const CLAIM: usize = BASE + 0x20_1004;

/// As many as the board's has, with source 0.
const SOURCES: usize = 16;

fn read(register: usize) -> u32 {
    // SAFETY: only this file uses these registers, with the lock, or before other cores run.
    unsafe { read_volatile(register as *const u32) }
}

fn write(register: usize, value: u32) {
    // SAFETY: as above.
    unsafe { write_volatile(register as *mut u32, value) }
}

/// Lets no source interrupt yet, whatever ran before.
pub fn reset() {
    write(THRESHOLD, 0);
    for source in 1..SOURCES {
        write(PRIORITIES + 4 * source, 1);
        // Whoever claimed it may not have completed it, which works only while it is enabled.
        enable(source);
        complete(source);
        disable(source);
    }
}

pub fn enable(source: usize) {
    write(ENABLES, read(ENABLES) | 1 << source);
}

pub fn disable(source: usize) {
    write(ENABLES, read(ENABLES) & !(1 << source));
}

/// A source that interrupts, which it does not again until it is completed.
pub fn claim() -> Option<usize> {
    match read(CLAIM) {
        0 => None,
        source => Some(source as usize),
    }
}

/// Does nothing if the source is not enabled.
pub fn complete(source: usize) {
    write(CLAIM, source as u32);
}
