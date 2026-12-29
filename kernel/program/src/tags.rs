//! Memory tagging. Each 16 bytes of a static in the section `.tagged`, and of what is mapped
//! with `abi::TAGGED`, have a tag of 4 bits, 0 at first. A load or store there by a pointer whose top 4 bits differ from it ends the program,
//! but for one relative to sp. On a core without tagging nothing is checked. The assembler does
//! not know these instructions.

use core::arch::asm;

use heap::tag_of;
pub use heap::{GRANULE, with_tag};

/// A random tag, never 0, or `None` if the core has no memory tagging.
pub fn random() -> Option<usize> {
    let tag: usize;
    // SAFETY: it only makes a number, which is 0 without memory tagging.
    unsafe { asm!(".insn r 0x73, 4, 0x43, {}, x0, x0", out(reg) tag) }; // GENTAG
    (tag != 0).then(|| tag_of(tag as *mut u8))
}

/// Gives the memory from here on the pointer's tag.
///
/// # Safety
///
/// Nothing may use this memory by a pointer with another tag any more. It is whole granules, all
/// in the section `.tagged` or mapped with `abi::TAGGED`.
pub unsafe fn set<T>(pointer: *mut T, bytes: usize) {
    let mut at = pointer as usize;
    assert!((at | bytes).is_multiple_of(GRANULE));
    let end = at + bytes;
    // SAFETY: the caller says so. The number of the last register is that of granules, less one.
    unsafe {
        while end - at >= 16 * GRANULE {
            asm!(".insn r 0x73, 4, 0x41, x0, {}, x15", in(reg) at); // SETTAG
            at += 16 * GRANULE;
        }
        while at < end {
            asm!(".insn r 0x73, 4, 0x41, x0, {}, x0", in(reg) at);
            at += GRANULE;
        }
    }
}
