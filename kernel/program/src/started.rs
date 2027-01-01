//! For programs that the shell's `run` starts. They print and read as others do, by the shell.

use core::ops::Range;

use abi::{console, pages_for_tags, slot};

use crate::{call, exit};

/// Slots of such a program, beside those for its table, its thread and `slot::ENDPOINT`.
pub const TIMER_NOTIFICATION: usize = 4;
/// Nobody is to receive from this. By a call to it the shell finds out that the program has ended.
pub const CALLED_BY_WATCHER: usize = 6;
/// A directory of its own, for `files::Directory`. It is empty if there is no storage. No name leads
/// out of it.
pub const FILES: usize = 7;
/// Memory of its own, to make objects of. With `slot::ADDRESS_SPACE` it can map what it makes.
pub const MEMORY: usize = 8;
pub const MEMORY_PAGES: usize = (8 << 20) >> 12;
/// Where it can ask for random numbers, see `abi::entropy`.
pub const RANDOM: usize = 9;

/// A TCP port, for `network::Port`, if it was started with `run --port`.
pub const PORT: usize = 10;
/// A client-network capability, for `network::Client`, if it was started with `run --net`.
pub const CLIENT: usize = 11;

/// Its address space has pages enough for the tables and tags of what it maps here. The heap is
/// mapped with `abi::TAGGED`, and the stacks of further threads are not.
pub const HEAP: Range<usize> = 0x1_2000_0000..0x1_2000_0000 + (MEMORY_PAGES << 12);
pub const STACKS: Range<usize> = 0x1_3000_0000..0x1_3000_0000 + (8 << 21);
/// Beside those for the program itself. A table is for 2 MiB. The table of these tables is one that the
/// program's own stack needs too.
pub const PAGES_FOR_TABLES: usize = pages_for_tags(HEAP.start, HEAP.end)
    + ((HEAP.end - HEAP.start) >> 21)
    + ((STACKS.end - STACKS.start) >> 21);

/// What was typed behind the name of the program.
///
/// # Safety
///
/// This is what the program was started with, in a0.
pub unsafe fn line(argument: usize) -> &'static [u8] {
    let length = argument as *const usize;
    // SAFETY: there is the length, and then so many bytes, which nothing changes.
    unsafe { core::slice::from_raw_parts(length.add(1).cast(), length.read()) }
}

/// The name that the program was started by.
///
/// # Safety
///
/// As for `line`.
pub unsafe fn name(argument: usize) -> &'static [u8] {
    // SAFETY: it is behind the line, and has its length before it too, which is one byte.
    unsafe {
        let length = line(argument).as_ptr_range().end;
        core::slice::from_raw_parts(length.add(1), length.read().into())
    }
}

/// The number of the port in `PORT`, or 0 if there is none.
///
/// # Safety
///
/// As for `line`.
pub unsafe fn port(argument: usize) -> u16 {
    // SAFETY: it is behind the name.
    unsafe {
        let end = name(argument).as_ptr_range().end;
        u16::from_le_bytes(end.cast::<[u8; 2]>().read())
    }
}

/// Tells the shell what came of it. 0 is that all went well.
pub fn end(result: usize) -> ! {
    // The shell never answers, but stops this program.
    let _ = call(slot::ENDPOINT, [console::END, result, 0, 0, 0]);
    exit(result)
}
