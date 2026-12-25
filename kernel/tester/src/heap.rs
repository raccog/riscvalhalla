//! Two programs that allocate memory. In the end each uses some wrongly, and is stopped if the
//! core has memory tagging.

extern crate alloc;

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::vec::Vec;
use core::fmt::Write;
use core::hint::black_box;

use abi::slot;
use program::memory::{Allocator, Memory};
use program::{Server, exit, start, tags, yield_turn};

use crate::settle;

// By a name of its own, so that it is left out of the other scenarios.
#[unsafe(link_section = ".tagged.heap")]
static MEMORY: Memory<{ 64 << 10 }> = Memory::new();
#[global_allocator]
// SAFETY: it is in that section, and nothing else uses it.
static ALLOCATOR: Allocator = unsafe { Allocator::new(&MEMORY) };

/// Allocates, grows and frees pieces of many sizes, while the other program does the same.
fn use_memory(own: usize) {
    let mut random = own;
    let mut below = |limit| {
        random = random.wrapping_mul(0x5851_f42d_4c95_7f2d).wrapping_add(1);
        (random >> 33) % limit
    };
    let mut lists: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for step in 1..=125 {
        let key = below(24);
        if below(3) == 0 {
            lists.remove(&key);
        } else {
            let list = lists.entry(key).or_default();
            let more = below(30);
            list.extend((list.len()..list.len() + more).map(|i| own << 32 | key << 16 | i));
        }
        if step % 25 == 0 {
            yield_turn();
            for (key, list) in &lists {
                let expected = |i| own << 32 | key << 16 | i;
                assert!(list.iter().enumerate().all(|(i, &x)| x == expected(i)));
            }
        }
    }
}

pub fn first() -> ! {
    assert!(start(slot::THIRD_THREAD).is_ok());
    use_memory(1);
    let _ = writeln!(Server, "the memory is right");
    // The other one is stopped meanwhile.
    (0..8).for_each(|_| settle());
    if tags::random().is_none() {
        let _ = writeln!(Server, "there is no memory tagging");
        exit(0)
    }
    let mut piece = Box::new([1u8; 48]);
    let next = Box::new([2u8; 48]);
    let start = black_box(piece.as_mut_ptr());
    // SAFETY: that is not so for the last one, which ends the program.
    unsafe {
        start.add(47).write_volatile(3);
        start.add(48).write_volatile(3);
    }
    let _ = writeln!(Server, "it wrote past the end: {piece:?} {next:?}");
    exit(1)
}

pub fn other() -> ! {
    use_memory(2);
    // The first says something now.
    (0..4).for_each(|_| settle());
    if tags::random().is_none() {
        exit(0)
    }
    let mut piece = Box::new(5usize);
    let place = black_box(&raw mut *piece);
    drop(piece);
    // SAFETY: that is not so, which ends the program.
    unsafe { place.read_volatile() };
    exit(1)
}
