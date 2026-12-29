//! Memory with tags that the program maps itself, while a thread of it runs on the other core. It has
//! none before, so the checks begin for both with that. In the end it is stopped for a wrong tag.

use core::fmt::Write;
use core::hint::spin_loop;
use core::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};

use abi::{DEVICES, Error, TAGGED, TIME_HZ, kind, right, slot};
use program::{
    Server, copy, exit, map, retype, retype_thread, revoke, start_at, tags, time, unmap,
};

use crate::settle;

const FRAME: usize = 16;
const NEXT: usize = 17;
const ONLY_READ: usize = 18;
const MEMORY: usize = 19;
const TABLE: usize = 20;
const THREAD: usize = 21;
const BEFORE: usize = 22;

const PAGE: usize = 4096;
const PAGES: usize = 4;
/// The page of `NEXT` is behind these, and has its tags in another page. That of `BEFORE` has them in
/// the same.
const HERE: usize = DEVICES.start + (128 << 10) - PAGES * PAGE;
const READ_WRITE: u8 = right::READ | right::WRITE;

#[repr(align(16))]
struct Stack([AtomicU64; 128]);
static STACK: Stack = Stack([const { AtomicU64::new(0) }; 128]);

const RUNS: usize = 1;
const HAS_TAGS: usize = 2;
static STATE: AtomicUsize = AtomicUsize::new(0);

extern "C" fn other(_: usize) -> ! {
    STATE.store(RUNS, Relaxed);
    while tags::random().is_none() {}
    STATE.store(HAS_TAGS, Relaxed);
    loop {
        spin_loop();
    }
}

fn until(state: usize) {
    let end = time() + TIME_HZ / 10;
    while STATE.load(Relaxed) != state {
        assert!(time() < end, "the other thread is not at {state}");
        spin_loop();
    }
}

fn start_other() {
    assert_eq!(retype(slot::UNTYPED, kind::UNTYPED, MEMORY, 8), Ok(()));
    assert_eq!(retype(MEMORY, kind::CAP_TABLE, TABLE, 1), Ok(()));
    let made = retype_thread(MEMORY, THREAD, TABLE, slot::ADDRESS_SPACE);
    assert_eq!(made, Ok(()));
    let entry = other as *const () as usize;
    let stack = STACK.0.as_ptr_range().end as usize;
    assert_eq!(start_at(THREAD, entry, stack, 0), Ok(()));
    until(RUNS);
}

/// The first and the last word of each page, by pointers with this tag.
fn words(address: usize, pages: usize, tag: usize) -> impl Iterator<Item = *mut usize> {
    let start = tags::with_tag(address as *mut u8, tag);
    let places = (0..pages * PAGE).step_by(PAGE);
    places
        .flat_map(|at| [at, at + PAGE - 8])
        .map(move |at| start.wrapping_add(at).cast())
}

fn write(address: usize, pages: usize, tag: usize) {
    for (i, word) in words(address, pages, tag).enumerate() {
        // SAFETY: it is mapped, and nothing else uses it.
        unsafe { word.write_volatile(tag << 8 | i) };
    }
}

/// Reads by pointers with one tag what `write` has written by those with another.
fn has(address: usize, pages: usize, tag: usize, written: usize) {
    for (i, word) in words(address, pages, tag).enumerate() {
        // SAFETY: the same.
        assert_eq!(unsafe { word.read_volatile() }, written << 8 | i);
    }
}

pub fn first() -> ! {
    for (frame, pages) in [(FRAME, PAGES), (NEXT, 1), (BEFORE, 1)] {
        assert_eq!(retype(slot::UNTYPED, kind::FRAME, frame, pages), Ok(()));
    }
    assert_eq!(copy(ONLY_READ, FRAME, right::READ), Ok(0));
    for (frame, rights, error) in [
        (FRAME, right::READ, Error::BadArgument),
        (FRAME, right::READ | right::EXECUTE, Error::BadArgument),
        (FRAME, 0, Error::BadArgument),
        (ONLY_READ, READ_WRITE, Error::NoRight),
    ] {
        assert_eq!(map(frame, HERE, rights | TAGGED), Err(error));
    }
    assert_eq!(tags::random(), None);
    start_other();

    let end = HERE + PAGES * PAGE;
    assert_eq!(map(FRAME, HERE, READ_WRITE | TAGGED), Ok(()));
    assert_eq!(map(NEXT, end, READ_WRITE | TAGGED), Ok(()));
    let before = HERE - PAGE;
    assert_eq!(map(BEFORE, before, READ_WRITE | TAGGED), Ok(()));
    write(HERE, PAGES, 0);
    has(HERE, PAGES, 0, 0);
    if tags::random().is_none() {
        assert_eq!(revoke(MEMORY), Ok(0));
        let _ = writeln!(Server, "there is no memory tagging");
        exit(0)
    }
    until(HAS_TAGS);
    assert_eq!(revoke(MEMORY), Ok(0));

    // SAFETY: only pointers with these tags are used from here on.
    unsafe {
        tags::set(tags::with_tag(HERE as *mut u8, 5), PAGES * PAGE);
        tags::set(tags::with_tag(end as *mut u8, 6), PAGE);
        tags::set(tags::with_tag(before as *mut u8, 4), PAGE);
    }
    write(before, 1, 4);
    write(HERE, PAGES, 5);
    write(end, 1, 6);
    // Mapped again it has the same in it, but no tags, and what is beside it still has them.
    assert_eq!(unmap(FRAME), Ok(()));
    assert_eq!(map(FRAME, HERE, READ_WRITE | TAGGED), Ok(()));
    has(HERE, PAGES, 0, 5);
    has(end, 1, 6, 6);
    has(before, 1, 4, 4);
    // Without tags every pointer is right.
    assert_eq!(unmap(FRAME), Ok(()));
    assert_eq!(map(FRAME, HERE, READ_WRITE), Ok(()));
    has(HERE, PAGES, 3, 5);
    assert_eq!(unmap(FRAME), Ok(()));

    // Far from each other each needs more pages for its tags, until there are none.
    let mut places = (1..100).map(|i| HERE + i * (64 << 20));
    let failed = places.find_map(|address| {
        let mapped = map(FRAME, address, READ_WRITE | TAGGED);
        mapped.and_then(|()| unmap(FRAME)).err()
    });
    assert_eq!(failed, Some(Error::NoMemory));
    assert_eq!(map(FRAME, HERE, READ_WRITE | TAGGED), Ok(()));
    has(HERE, PAGES, 0, 5);
    has(end, 1, 6, 6);
    let _ = writeln!(Server, "the tags of mapped memory are right");
    settle();
    has(end, 1, 7, 6);
    exit(1)
}
