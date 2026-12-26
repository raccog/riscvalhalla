//! Two programs with tagged memory at the same address, each with tags of its own. In the end each
//! does something that it is stopped for.

use core::cell::UnsafeCell;
use core::fmt::Write;
use core::sync::atomic::{AtomicUsize, Ordering::Relaxed};

use abi::slot;
use program::{Server, exit, start, tags, yield_turn};

use crate::{await_end_of_other, settle, wait_for_first};

/// More than one page of tags is for, which are 128 KiB.
const SIZE: usize = 256 << 10;

/// The page before it has its tags in another page than these.
#[repr(align(0x20000))]
struct Memory(UnsafeCell<[u8; SIZE]>);

// SAFETY: a program has one thread.
unsafe impl Sync for Memory {}

#[unsafe(link_section = ".tagged")]
static MEMORY: Memory = Memory(UnsafeCell::new([0; SIZE]));

/// In a page that is not tagged.
static PLAIN: AtomicUsize = AtomicUsize::new(0);

/// A word in every page, and the last one.
fn words(tag: usize) -> impl Iterator<Item = *mut usize> {
    let start = tags::with_tag(MEMORY.0.get().cast::<u8>(), tag);
    let places = (0..SIZE).step_by(4096).chain([SIZE - 8]);
    places.map(move |at| start.wrapping_add(at).cast())
}

/// Writes by pointers with one tag after another, and reads the same after the others had a turn.
fn use_memory(own: usize) {
    let mut last = 0;
    for round in 0..6 {
        let tag = loop {
            // As both have the same tags in turn otherwise.
            match tags::random() {
                Some(tag) if tag != last && tag % 2 == own % 2 => break tag,
                Some(_) => {}
                None => unreachable!("it had tags"),
            }
        };
        last = tag;
        // SAFETY: only pointers with this tag are used, until the next round.
        unsafe { tags::set(words(tag).next().unwrap(), SIZE) };
        let value = |i| own << 32 | round << 16 | i;
        for (i, word) in words(tag).enumerate() {
            // SAFETY: it is within MEMORY, and has the right tag.
            unsafe { word.write_volatile(value(i)) };
        }
        yield_turn();
        for (i, word) in words(tag).enumerate() {
            // SAFETY: the same.
            assert_eq!(unsafe { word.read_volatile() }, value(i));
        }
    }
    // The tags of a pointer do not matter elsewhere.
    PLAIN.store(own, Relaxed);
    // SAFETY: it is a static.
    let read = unsafe { tags::with_tag(PLAIN.as_ptr(), 5).read_volatile() };
    assert_eq!(read, own);
}

pub fn first() -> ! {
    // Memory without tags is used by pointers without any, whether or not the core has them.
    for (i, word) in words(0).enumerate() {
        // SAFETY: as above.
        unsafe {
            assert_eq!(word.read_volatile(), 0);
            word.write_volatile(i);
            assert_eq!(word.read_volatile(), i);
        }
    }
    if tags::random().is_none() {
        let _ = writeln!(Server, "there is no memory tagging");
        exit(0)
    }
    assert!(start(slot::THIRD_THREAD).is_ok());
    use_memory(1);
    let _ = writeln!(Server, "the tags are right");
    // The other one is stopped by a wrong tag.
    await_end_of_other();
    use_memory(1);
    let _ = writeln!(Server, "the first program has its tags still");
    settle();
    // The tags themselves cannot be read.
    // SAFETY: that ends the program.
    unsafe { ((248usize << 30) as *const u8).read_volatile() };
    exit(1)
}

pub fn other() -> ! {
    use_memory(2);
    wait_for_first();
    let word = words(3).last().unwrap();
    // SAFETY: the tag is right the first time. Then that ends the program.
    unsafe {
        tags::set(word.wrapping_sub(1), 16);
        word.write_volatile(1);
        tags::with_tag(word, 4).write_volatile(2);
    }
    exit(1)
}
