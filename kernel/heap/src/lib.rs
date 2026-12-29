//! Hands out pieces of memory with random tags, so that wrong uses of them trap if the core has
//! memory tagging. All else in the heap has tag 0, which no pointer to a piece has:
//!
//! - The header before each piece. So whoever runs past the end of a piece always gets to a wrong
//!   tag, whatever tag the next piece has. Up to the next multiple of 16 bytes is not past it.
//! - Free memory. So a pointer to a freed piece is wrong until the memory is given out again, and
//!   most likely after that.
//!
//! Without memory tagging this is an ordinary allocator, whose pointers all have tag 0.

#![cfg_attr(not(test), no_std)]

use core::alloc::Layout;
use core::ptr;

#[cfg(test)]
mod tests;

/// What one tag is for, in bytes. All sizes here are multiples of it.
pub const GRANULE: usize = 16;
const TAG_SHIFT: u32 = 60;

/// The same address, for memory that has this tag.
pub fn with_tag<T>(pointer: *mut T, tag: usize) -> *mut T {
    pointer.map_addr(|address| address & !(0xf << TAG_SHIFT) | tag << TAG_SHIFT)
}

pub fn tag_of<T>(pointer: *mut T) -> usize {
    pointer.addr() >> TAG_SHIFT
}

/// What the core does.
///
/// # Safety
///
/// It changes nothing but tags.
pub unsafe trait Tags {
    /// 1 to 15, or always 0 without memory tagging.
    fn random(&self) -> usize;

    /// Gives memory the pointer's tag. Never called without memory tagging.
    ///
    /// # Safety
    ///
    /// It is whole granules of a heap.
    unsafe fn set(&self, pointer: *mut u8, bytes: usize);
}

/// Before each block's memory, by which the blocks are found in both directions.
#[derive(Clone, Copy)]
#[repr(C)]
struct Header {
    /// Of the block with its header. The next one begins there.
    size: Packed,
    /// Of the block before this one, or 0 for the first.
    before: Packed,
}

const HEADER: usize = size_of::<Header>();
const _: () = assert!(HEADER == GRANULE);

/// A multiple of 16, and something else in the 4 bits which that leaves.
#[derive(Clone, Copy)]
struct Packed(usize);

impl Packed {
    fn new(size: usize, other: usize) -> Self {
        debug_assert!(size.is_multiple_of(GRANULE) && other < GRANULE);
        Self(size | other)
    }

    fn size(self) -> usize {
        self.0 & !(GRANULE - 1)
    }

    fn other(self) -> usize {
        self.0 & (GRANULE - 1)
    }
}

/// A block, as its header has it. Places in the heap are counted from its start.
#[derive(Clone, Copy)]
struct Block {
    at: usize,
    size: usize,
    used: bool,
    before: usize,
    /// Of its memory, or if it is free, what that had last.
    tag: usize,
}

impl Block {
    fn end(self) -> usize {
        self.at + self.size
    }
}

/// In the memory of a free block: the free ones before and after it, in no order.
#[derive(Clone, Copy)]
#[repr(C)]
struct Links {
    previous: usize,
    next: usize,
}

const SMALLEST: usize = HEADER + size_of::<Links>();
const NONE: usize = usize::MAX;

pub struct Heap<T> {
    start: *mut u8,
    size: usize,
    /// Free, or `NONE`.
    first: usize,
    /// The block at the end, if there are any.
    last: usize,
    /// Whether there are blocks yet. A static cannot make them.
    is_ready: bool,
    tags: T,
}

impl<T: Tags> Heap<T> {
    /// # Safety
    ///
    /// The memory is only for this heap, for good, and all its tags are 0. Its start and size are
    /// multiples of 16.
    pub const unsafe fn new(start: *mut u8, size: usize, tags: T) -> Self {
        Self {
            start,
            size,
            first: NONE,
            last: 0,
            is_ready: false,
            tags,
        }
    }

    /// Null if there is not enough memory in one piece.
    pub fn allocate(&mut self, layout: Layout) -> *mut u8 {
        if !self.is_ready {
            self.make_first_block();
        }
        let size = layout.size().max(1).next_multiple_of(GRANULE);
        // The smallest that is large enough. With the first one, small pieces that stay would break up
        // the large blocks, until there is none for a large piece though half of the memory is free.
        let mut best: Option<(Block, usize)> = None;
        let mut at = self.first;
        while at != NONE {
            let block = self.block(at);
            // How much of its start is left over, for the alignment.
            let gap = self.gap(at, layout.align());
            let needed = gap + HEADER + size;
            if needed <= block.size && best.is_none_or(|(best, _)| block.size < best.size) {
                best = Some((block, gap));
                if block.size == needed {
                    break;
                }
            }
            at = self.links(at).next;
        }
        best.map_or(ptr::null_mut(), |(block, gap)| self.take(block, gap, size))
    }

    /// The heap goes on for so many bytes more.
    ///
    /// # Safety
    ///
    /// As for `new`, of the memory right behind the heap.
    pub unsafe fn grow(&mut self, bytes: usize) {
        assert!(bytes.is_multiple_of(GRANULE));
        let end = self.size;
        self.size += bytes;
        if !self.is_ready || bytes == 0 {
            return;
        }
        if end < SMALLEST {
            self.make_first_block();
            return;
        }
        let last = self.block(self.last);
        if last.used && bytes < SMALLEST {
            // Too little for a block, so nobody gets it.
            self.size = end;
            return;
        }
        let block = if last.used {
            Block {
                at: end,
                size: bytes,
                used: false,
                before: last.size,
                tag: 0,
            }
        } else {
            self.unlink(last.at);
            Block {
                size: last.size + bytes,
                ..last
            }
        };
        self.add_free(block);
    }

    pub fn size(&self) -> usize {
        self.size
    }

    /// How much is free right at the end, where what `grow` adds comes behind it.
    pub fn free_at_end(&self) -> usize {
        if !self.is_ready || self.size < SMALLEST {
            return self.size;
        }
        let last = self.block(self.last);
        if last.used { 0 } else { last.size }
    }

    fn make_first_block(&mut self) {
        self.is_ready = true;
        if self.size >= SMALLEST {
            self.add_free(Block {
                at: 0,
                size: self.size,
                used: false,
                before: 0,
                tag: 0,
            });
        }
    }

    /// 0, or enough for a block.
    fn gap(&self, at: usize, align: usize) -> usize {
        let address = self.start.addr() + at + HEADER;
        let gap = address.next_multiple_of(align) - address;
        // Only an alignment of more than 16 leaves a gap, so one more is enough.
        if gap == GRANULE { gap + align } else { gap }
    }

    fn take(&mut self, free: Block, gap: usize, size: usize) -> *mut u8 {
        self.unlink(free.at);
        let mut block = free;
        if gap != 0 {
            self.add_free(Block { size: gap, ..free });
            block.at += gap;
            block.size -= gap;
            block.before = gap;
        }
        let rest = block.size - HEADER - size;
        if rest >= SMALLEST {
            block.size -= rest;
            self.add_free(Block {
                at: block.end(),
                size: rest,
                before: block.size,
                ..free
            });
        }
        block.used = true;
        block.tag = loop {
            // Another than last time, as there may still be pointers from then.
            let tag = self.tags.random();
            if tag == 0 || tag != free.tag {
                break tag;
            }
        };
        self.write(block);
        let memory = with_tag(self.pointer(block.at + HEADER), block.tag);
        if block.tag != 0 {
            // SAFETY: it is within the block, whose size is a multiple of 16. What the block has
            // beyond the size keeps tag 0.
            unsafe { self.tags.set(memory, size) };
        }
        memory
    }

    /// # Panics
    ///
    /// If it is not from `allocate`, or was freed already. If the memory has been given out again
    /// since then, the header that this looks for may be in a piece with a tag, which traps.
    ///
    /// # Safety
    ///
    /// Nothing uses the memory any more.
    pub unsafe fn free(&mut self, memory: *mut u8) {
        // SAFETY: the caller says so.
        if let Err(problem) = unsafe { self.try_free(memory) } {
            panic!("{problem}")
        }
    }

    /// The same, but it says what is wrong instead of panicking.
    ///
    /// # Safety
    ///
    /// The same.
    pub unsafe fn try_free(&mut self, memory: *mut u8) -> Result<(), &'static str> {
        let place = with_tag(memory, 0).addr().wrapping_sub(self.start.addr());
        let is_place =
            self.is_ready && (HEADER..self.size).contains(&place) && place.is_multiple_of(GRANULE);
        if !is_place {
            return Err("freed what is not from the heap");
        }
        let mut block = self.block(place - HEADER);
        if !block.used || block.tag != tag_of(memory) {
            return Err("freed what is not in use");
        }
        if block.tag != 0 {
            // SAFETY: all of the block but its header.
            unsafe {
                self.tags.set(self.pointer(place), block.size - HEADER);
            }
        }
        block.used = false;
        // So that a second time is noticed, even if this is no header any more.
        self.write(block);
        if block.end() < self.size {
            let next = self.block(block.end());
            if !next.used {
                self.unlink(next.at);
                block.size += next.size;
            }
        }
        if block.at != 0 {
            let before = self.block(block.at - block.before);
            if !before.used {
                self.unlink(before.at);
                block = Block {
                    size: before.size + block.size,
                    ..before
                };
            }
        }
        self.add_free(block);
        Ok(())
    }

    fn pointer(&self, at: usize) -> *mut u8 {
        debug_assert!(at < self.size);
        // SAFETY: it is within the heap.
        unsafe { self.start.add(at) }
    }

    fn block(&self, at: usize) -> Block {
        // SAFETY: it is within the heap, and 16 bytes there are. Any value is a header.
        let header = unsafe { self.pointer(at).cast::<Header>().read() };
        Block {
            at,
            size: header.size.size(),
            used: header.size.other() == 1,
            before: header.before.size(),
            tag: header.before.other(),
        }
    }

    /// Writes its header, and its size into the next one.
    fn write(&mut self, block: Block) {
        let header = Header {
            size: Packed::new(block.size, block.used.into()),
            before: Packed::new(block.before, block.tag),
        };
        // SAFETY: headers are of the heap itself.
        unsafe { self.pointer(block.at).cast::<Header>().write(header) };
        if block.end() < self.size {
            let next = self.pointer(block.end()).cast::<Header>();
            // SAFETY: the same.
            unsafe {
                let tag = (*next).before.other();
                (*next).before = Packed::new(block.size, tag);
            }
        } else {
            self.last = block.at;
        }
    }

    fn links(&self, at: usize) -> Links {
        // SAFETY: only for free blocks, which are large enough and have tag 0.
        unsafe { self.pointer(at + HEADER).cast::<Links>().read() }
    }

    fn set_links(&mut self, at: usize, links: Links) {
        // SAFETY: the same.
        unsafe { self.pointer(at + HEADER).cast::<Links>().write(links) };
    }

    fn add_free(&mut self, block: Block) {
        self.write(block);
        let next = self.first;
        let previous = NONE;
        self.set_links(block.at, Links { previous, next });
        if next != NONE {
            let links = self.links(next);
            let previous = block.at;
            self.set_links(next, Links { previous, ..links });
        }
        self.first = block.at;
    }

    fn unlink(&mut self, at: usize) {
        let Links { previous, next } = self.links(at);
        if next != NONE {
            let links = self.links(next);
            self.set_links(next, Links { previous, ..links });
        }
        if previous != NONE {
            let links = self.links(previous);
            self.set_links(previous, Links { next, ..links });
        } else {
            self.first = next;
        }
    }
}
