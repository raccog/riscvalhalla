//! For programs that the shell's `run` starts. They print and read as others do, by the shell.

use abi::{console, slot};

use crate::{call, exit};

/// Slots of such a program, beside those for its table, its thread and `slot::ENDPOINT`.
pub const TIMER_NOTIFICATION: usize = 4;
/// Nobody is to receive from this. By a call to it the shell finds out that the program has ended.
pub const CALLED_BY_WATCHER: usize = 6;
/// A directory of its own, for `files::Directory`. It is empty if there is no storage. No name leads
/// out of it.
pub const FILES: usize = 7;
/// A TCP port, for `network::Port`, if it was started with `run --port`.
pub const PORT: usize = 10;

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

/// Tells the shell what came of it. 0 is that all went well.
pub fn end(result: usize) -> ! {
    // The shell never answers, but stops this program.
    let _ = call(slot::ENDPOINT, [console::END, result, 0, 0, 0]);
    exit(result)
}
