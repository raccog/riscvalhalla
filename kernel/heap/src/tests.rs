//! Does random things with a heap, and checks after each that all pieces are where they should be,
//! with what was written there, and that nothing else has their tags.

use std::cell::{Cell, RefCell};
use std::panic::{AssertUnwindSafe, catch_unwind};

use super::*;

/// The host has no tags, so this keeps them beside the memory.
struct Fake<'a> {
    start: usize,
    tags: &'a RefCell<Vec<usize>>,
    random: Cell<u64>,
    has_tagging: bool,
}

// SAFETY: it does not change the heap.
unsafe impl Tags for Fake<'_> {
    fn random(&self) -> usize {
        if !self.has_tagging {
            return 0;
        }
        1 + next(&self.random) % 15
    }

    unsafe fn set(&self, pointer: *mut u8, bytes: usize) {
        assert!(self.has_tagging);
        let at = with_tag(pointer, 0).addr() - self.start;
        assert!((at | bytes).is_multiple_of(GRANULE) && bytes > 0);
        self.tags.borrow_mut()[at / GRANULE..][..bytes / GRANULE].fill(tag_of(pointer));
    }
}

/// xorshift64*
fn next(state: &Cell<u64>) -> usize {
    let mut x = state.get();
    x ^= x >> 12;
    x ^= x << 25;
    x ^= x >> 27;
    state.set(x);
    (x.wrapping_mul(0x2545_f491_4f6c_dd1d) >> 33) as usize
}

const SIZE: usize = 8192;

#[repr(align(4096))]
struct Memory([u8; SIZE]);

struct Test<'a> {
    heap: Heap<Fake<'a>>,
    tags: &'a RefCell<Vec<usize>>,
}

fn with_heap(seed: u64, has_tagging: bool, run: impl FnOnce(Test)) {
    with_heap_of(SIZE, seed, has_tagging, run)
}

/// It can grow up to `SIZE`.
fn with_heap_of(size: usize, seed: u64, has_tagging: bool, run: impl FnOnce(Test)) {
    // Not zeroed, as the heap does not depend on that.
    let mut memory = Box::new(Memory([0xa5; SIZE]));
    let start = memory.0.as_mut_ptr();
    let tags = RefCell::new(vec![0; SIZE / GRANULE]);
    let fake = Fake {
        start: start.addr(),
        tags: &tags,
        random: Cell::new(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1),
        has_tagging,
    };
    // SAFETY: nothing else uses it until `memory` goes.
    let heap = unsafe { Heap::new(start, size, fake) };
    run(Test { heap, tags: &tags });
}

struct Piece {
    memory: *mut u8,
    layout: Layout,
    value: u8,
}

impl Piece {
    #[expect(clippy::mut_from_ref, reason = "the memory is not in here")]
    fn bytes(&self) -> &mut [u8] {
        let start = with_tag(self.memory, 0);
        // SAFETY: the heap gave it out, and the test uses it only here.
        unsafe { std::slice::from_raw_parts_mut(start, self.layout.size()) }
    }
}

impl Test<'_> {
    fn allocate(&mut self, size: usize, align: usize, value: u8) -> Option<Piece> {
        let layout = Layout::from_size_align(size, align).unwrap();
        let memory = self.heap.allocate(layout);
        let piece = Piece {
            memory,
            layout,
            value,
        };
        (!memory.is_null()).then(|| {
            piece.bytes().fill(value);
            piece
        })
    }

    fn free(&mut self, piece: &Piece) {
        // SAFETY: the test does not use it any more.
        unsafe { self.heap.free(piece.memory) };
    }

    fn check(&self, pieces: &[Piece], has_tagging: bool) {
        let mut expected = vec![0; SIZE / GRANULE];
        let mut used = vec![false; SIZE / GRANULE];
        for piece in pieces {
            assert!(piece.bytes().iter().all(|&byte| byte == piece.value));
            let address = with_tag(piece.memory, 0).addr();
            assert!(address.is_multiple_of(piece.layout.align().max(GRANULE)));
            let tag = tag_of(piece.memory);
            assert_eq!(tag != 0, has_tagging);
            let first = (address - self.heap.start.addr()) / GRANULE;
            let count = piece.layout.size().div_ceil(GRANULE);
            // Its header is its own too.
            for used in &mut used[first - 1..first + count] {
                assert!(!std::mem::replace(used, true), "two pieces overlap");
            }
            expected[first..first + count].fill(tag);
        }
        assert_eq!(*self.tags.borrow(), expected);
        self.check_blocks(pieces.len());
    }

    fn check_blocks(&self, pieces: usize) {
        let (mut at, mut before, mut in_use) = (0, 0, 0);
        let mut free = Vec::new();
        let mut last_was_free = false;
        while at < self.heap.size {
            let block = self.heap.block(at);
            assert_eq!(block.before, before);
            assert!(block.size >= SMALLEST);
            assert!(block.used || !last_was_free, "two free blocks in a row");
            last_was_free = !block.used;
            if block.used {
                in_use += 1;
            } else {
                free.push(at);
            }
            (at, before) = (block.end(), block.size);
        }
        assert_eq!((at, in_use), (self.heap.size, pieces));
        assert_eq!(self.heap.last, at - before);
        let mut listed = Vec::new();
        let (mut at, mut previous) = (self.heap.first, NONE);
        while at != NONE {
            assert_eq!(self.heap.links(at).previous, previous);
            listed.push(at);
            (previous, at) = (at, self.heap.links(at).next);
        }
        listed.sort();
        assert_eq!(listed, free);
    }
}

#[test]
fn does_random_things() {
    let (mut refused, mut aligned) = (0, 0);
    for seed in 1..=200 {
        let has_tagging = seed % 4 != 0;
        with_heap(seed, has_tagging, |mut test| {
            let random = Cell::new(seed.wrapping_mul(0xd129_1c4e_9b2f_6a35) | 1);
            let below = |limit| next(&random) % limit;
            let mut pieces: Vec<Piece> = Vec::new();
            for step in 0..600 {
                // It fills up and gets empty in turn.
                let more = if step / 100 % 2 == 0 { 7 } else { 3 };
                if below(10) < more {
                    let size = match below(8) {
                        0 => 1 + below(3000),
                        1..4 => 1 + below(300),
                        _ => 1 + below(40),
                    };
                    let align = if below(4) == 0 { 1 << below(11) } else { 8 };
                    match test.allocate(size, align, step as u8) {
                        Some(piece) => {
                            aligned += u32::from(align > GRANULE);
                            pieces.push(piece);
                        }
                        None => refused += 1,
                    }
                } else if !pieces.is_empty() {
                    let piece = pieces.swap_remove(below(pieces.len()));
                    test.free(&piece);
                }
                if test.heap.is_ready {
                    test.check(&pieces, has_tagging);
                }
            }
            for piece in pieces.drain(..) {
                test.free(&piece);
            }
            // All is one piece again.
            pieces.extend(test.allocate(SIZE - HEADER, 1, 0));
            assert_eq!(pieces.len(), 1);
            test.check(&pieces, has_tagging);
        });
    }
    assert!(refused > 100 && aligned > 1000, "{refused} {aligned}");
}

#[test]
fn grows() {
    for seed in 1..=300 {
        let has_tagging = seed % 4 != 0;
        let sizes = [0, 16, 32, 512];
        with_heap_of(sizes[seed as usize % 4], seed, has_tagging, |mut test| {
            let random = Cell::new(seed.wrapping_mul(0xd129_1c4e_9b2f_6a35) | 1);
            let below = |limit| next(&random) % limit;
            let mut pieces: Vec<Piece> = Vec::new();
            while test.heap.size < SIZE {
                match below(4) {
                    0 | 1 => pieces.extend(test.allocate(1 + below(400), 8, below(256) as u8)),
                    2 if !pieces.is_empty() => {
                        let piece = pieces.swap_remove(below(pieces.len()));
                        test.free(&piece);
                    }
                    _ => {
                        let more = (1 + below(40)) * GRANULE;
                        // SAFETY: all of `SIZE` is there for the heap.
                        unsafe { test.heap.grow(more.min(SIZE - test.heap.size)) };
                        if SIZE - test.heap.size < SMALLEST {
                            break;
                        }
                    }
                }
                if test.heap.first != NONE || !pieces.is_empty() {
                    test.check(&pieces, has_tagging);
                }
            }
            for piece in pieces.drain(..) {
                test.free(&piece);
            }
            // All is one piece again.
            pieces.extend(test.allocate(test.heap.size - HEADER, 1, 0));
            assert_eq!(pieces.len(), 1);
            test.check(&pieces, has_tagging);
        });
    }
}

/// A pointer from before is wrong for whoever has the memory next.
#[test]
fn changes_the_tag_of_used_memory() {
    with_heap(1, true, |mut test| {
        let mut last = test.allocate(100, 8, 1).unwrap();
        for _ in 0..1000 {
            test.free(&last);
            let piece = test.allocate(100, 8, 1).unwrap();
            let [old, new] = [&last, &piece].map(|piece| with_tag(piece.memory, 0));
            assert_eq!(old, new);
            assert_ne!(last.memory, piece.memory);
            last = piece;
        }
    });
}

#[test]
fn refuses_what_it_cannot_free() {
    fn refuses(test: &mut Test, memory: *mut u8, expected: &str) {
        // SAFETY: it does not get to the memory.
        let result = catch_unwind(AssertUnwindSafe(|| unsafe { test.heap.free(memory) }));
        let panic = result.unwrap_err();
        assert_eq!(*panic.downcast::<String>().unwrap(), expected);
    }
    const NOT_IN_USE: &str = "freed what is not in use";
    const NOT_FROM_IT: &str = "freed what is not from the heap";
    for has_tagging in [false, true] {
        with_heap(5, has_tagging, |mut test| {
            refuses(&mut test, ptr::null_mut(), NOT_FROM_IT);
            let pieces: Vec<Piece> = (0..3)
                .map(|value| test.allocate(64, 8, value).unwrap())
                .collect();
            let (start, memory) = (test.heap.start, pieces[1].memory);
            let end = start.wrapping_add(SIZE);
            for wrong in [ptr::null_mut(), start, end, memory.wrapping_add(8)] {
                refuses(&mut test, wrong, NOT_FROM_IT);
            }
            test.check(&pieces, has_tagging);
            // The second becomes part of the first one's block.
            for i in [0, 1] {
                test.free(&pieces[i]);
                refuses(&mut test, pieces[i].memory, NOT_IN_USE);
            }
            test.check(&pieces[2..], has_tagging);
            if has_tagging {
                // The same place, for someone else.
                let again = test.allocate(64, 8, 9).unwrap();
                assert_eq!(with_tag(again.memory, 0), with_tag(pieces[0].memory, 0));
                refuses(&mut test, pieces[0].memory, NOT_IN_USE);
            }
        });
    }
}

/// Whichever was freed first.
#[test]
fn takes_the_smallest_block_that_fits() {
    for order in [[0, 2, 4], [4, 2, 0], [2, 4, 0], [2, 0, 4]] {
        with_heap(1, true, |mut test| {
            let pieces: Vec<Piece> = [2000, 16, 200, 16, 1000, 16]
                .map(|size| test.allocate(size, 8, 1).unwrap())
                .into();
            for i in order {
                test.free(&pieces[i]);
            }
            for (size, expected) in [(100, 2), (900, 4), (1500, 0)] {
                let piece = test.allocate(size, 8, 2).unwrap();
                let [new, old] = [&piece, &pieces[expected]].map(|piece| with_tag(piece.memory, 0));
                assert_eq!(new, old, "{size} bytes, freed as {order:?}");
            }
        });
    }
}

#[test]
fn has_no_memory() {
    with_heap(1, true, |mut test| {
        assert!(test.allocate(SIZE - HEADER + 1, 1, 0).is_none());
        assert!(test.allocate(isize::MAX as usize, 1, 0).is_none());
        assert!(test.allocate(1, 1 << 62, 0).is_none());
        let all = test.allocate(SIZE - HEADER, 1, 0).unwrap();
        assert!(test.allocate(1, 1, 0).is_none());
        test.check(&[all], true);
    });
}
