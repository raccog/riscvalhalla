//! Memory tagging, if the core has it: Zimt, as AGENTS.md of the repository has it. Each 16 bytes
//! of a program's memory have a tag of 4 bits, and its pointers have one in their top bits. Where
//! the two differ, a load or store traps, but only in pages that are marked for it.

use core::sync::atomic::{AtomicBool, Ordering::Relaxed};

use crate::csr;
use crate::paging::TAGS;

/// In `senvcfg`, for programs: tags of 4 bits, and pointers whose top 7 bits do not count.
const ON: usize = 0b1010 << 32;

static AVAILABLE: AtomicBool = AtomicBool::new(false);

pub fn is_available() -> bool {
    AVAILABLE.load(Relaxed)
}

/// Finds out whether there is tagging, and leaves it off. Only for core 0, as no other runs
/// programs.
pub fn detect() {
    turn(true);
    // A core without tagging leaves the bits for that at 0. Its other CSRs would trap there.
    if csr::read!("senvcfg") & ON == ON {
        // SAFETY: they are only about user mode.
        unsafe {
            // The table is at the same place in every address space.
            csr::write!("0x5c0", TAGS.start); // svittu
            // GENTAG never makes tag 0, which is that of all memory and pointers without one.
            csr::write!("0x5c1", 1usize); // senvmtagexclude0
        }
        AVAILABLE.store(true, Relaxed);
    }
    turn(false);
}

/// For the program that runs next.
pub fn turn(on: bool) {
    // SAFETY: it is only about user mode.
    unsafe { csr::write!("senvcfg", if on { ON } else { 0 }) };
}
