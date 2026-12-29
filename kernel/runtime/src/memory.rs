//! The heap, which grows as it is needed, up to what the program was given.

use core::alloc::Layout;
use core::ptr::without_provenance_mut;

use abi::{Error, TAGGED, kind, right};
use heap::{GRANULE, Heap};
use program::memory::Core;
use program::started::{HEAP, MEMORY};
use program::{delete, map, retype};

use crate::lock::Lock;
use crate::slots;

const PAGE: usize = 4096;
/// Each part takes a slot, which it keeps.
const PART: usize = 512 << 10;

struct Growing(Heap<Core>);

// SAFETY: the memory belongs to the heap and to no thread.
unsafe impl Send for Growing {}

static THE_HEAP: Lock<Growing> = Lock::new(Growing(
    // SAFETY: nothing else is mapped there, and what is mapped has tags that are 0.
    unsafe { Heap::new(without_provenance_mut(HEAP.start), 0, Core) },
));

/// Null if there is not enough memory.
pub fn allocate(layout: Layout) -> *mut u8 {
    THE_HEAP.with(|Growing(heap)| {
        // With room for its header, and for one before a gap that the alignment leaves.
        let most = layout.size().saturating_add(layout.align()).saturating_add(4 * GRANULE);
        loop {
            let memory = heap.allocate(layout);
            if !memory.is_null() {
                return memory;
            }
            // What cannot come true is not to take all the memory first.
            let could_be = HEAP.end - HEAP.start - heap.size() + heap.free_at_end();
            if most > could_be || grow(heap).is_err() {
                return memory;
            }
        }
    })
}

/// # Panics
///
/// If it is not from `allocate`, or was freed already.
///
/// # Safety
///
/// Nothing uses the memory any more.
pub unsafe fn free(memory: *mut u8) {
    // SAFETY: the caller says so.
    let freed = THE_HEAP.with(|Growing(heap)| unsafe { heap.try_free(memory) });
    if let Err(problem) = freed {
        panic!("{problem}")
    }
}

fn grow(heap: &mut Heap<Core>) -> Result<(), Error> {
    const RIGHTS: u8 = right::READ | right::WRITE | TAGGED;
    map_new(HEAP.start + heap.size(), PART / PAGE, RIGHTS)?;
    // SAFETY: that is there now, and new.
    unsafe { heap.grow(PART) };
    Ok(())
}

/// Maps new pages, which are zeroes. They stay.
pub fn map_new(address: usize, pages: usize, rights: u8) -> Result<(), Error> {
    let slot = slots::take().ok_or(Error::NoMemory)?;
    let mapped = retype(MEMORY, kind::FRAME, slot, pages).and_then(|()| {
        let mapped = map(slot, address, rights);
        if mapped.is_err() {
            let _ = delete(slot);
        }
        mapped
    });
    if mapped.is_err() {
        slots::give_back(slot);
    }
    mapped
}
