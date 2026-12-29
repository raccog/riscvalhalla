//! Memory for `alloc`'s `Box`, `Vec` and so on, for a program that has
//!
//! ```ignore
//! #[unsafe(link_section = ".tagged")]
//! static MEMORY: Memory<SIZE> = Memory::new();
//! #[global_allocator]
//! static ALLOCATOR: Allocator = unsafe { Allocator::new(&MEMORY) };
//! ```
//!
//! With memory tagging, a wrong use of a piece ends the program, as the `heap` crate has it.

use core::alloc::{GlobalAlloc, Layout};
use core::cell::{RefCell, UnsafeCell};

use heap::{Heap, Tags};

use crate::tags;

#[repr(align(4096))]
pub struct Memory<const SIZE: usize>(UnsafeCell<[u8; SIZE]>);

// SAFETY: only an allocator uses it.
unsafe impl<const SIZE: usize> Sync for Memory<SIZE> {}

impl<const SIZE: usize> Memory<SIZE> {
    #[expect(clippy::new_without_default, reason = "it is only for statics")]
    pub const fn new() -> Self {
        assert!(SIZE.is_multiple_of(tags::GRANULE));
        Self(UnsafeCell::new([0; SIZE]))
    }
}

pub struct Core;

// SAFETY: these instructions change only tags.
unsafe impl Tags for Core {
    fn random(&self) -> usize {
        tags::random().unwrap_or(0)
    }

    unsafe fn set(&self, pointer: *mut u8, bytes: usize) {
        // SAFETY: the heap's memory is in `.tagged`, and the caller says the rest.
        unsafe { tags::set(pointer, bytes) }
    }
}

/// For memory that the program maps itself, which the kernel gives no tags.
pub struct Untagged;

// SAFETY: it changes nothing.
unsafe impl Tags for Untagged {
    fn random(&self) -> usize {
        0
    }

    unsafe fn set(&self, _: *mut u8, _: usize) {}
}

pub struct Allocator<T = Core>(RefCell<Heap<T>>);

// SAFETY: a program has one thread.
unsafe impl<T> Sync for Allocator<T> {}

impl Allocator<Untagged> {
    /// # Safety
    ///
    /// By the first use there are so many bytes of memory at this address, for no other allocator. Both are
    /// multiples of 16.
    pub const unsafe fn at(address: usize, size: usize) -> Self {
        let start = core::ptr::without_provenance_mut(address);
        // SAFETY: the caller says so.
        Self(RefCell::new(unsafe { Heap::new(start, size, Untagged) }))
    }
}

impl Allocator {
    /// # Safety
    ///
    /// The memory is in the section `.tagged`, and for no other allocator.
    pub const unsafe fn new<const SIZE: usize>(memory: &'static Memory<SIZE>) -> Self {
        // SAFETY: the caller says so. The kernel makes all tags 0.
        Self(RefCell::new(unsafe {
            Heap::new(memory.0.get().cast(), SIZE, Core)
        }))
    }
}

// SAFETY: the heap gives out memory of its own, each piece only once until it is freed.
unsafe impl<T: Tags> GlobalAlloc for Allocator<T> {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        self.0.borrow_mut().allocate(layout)
    }

    unsafe fn dealloc(&self, memory: *mut u8, _: Layout) {
        // SAFETY: the caller says so.
        unsafe { self.0.borrow_mut().free(memory) }
    }
}
