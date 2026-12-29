//! What is below Rust's standard library, for programs that the shell's `run` starts: memory, threads,
//! files and so on, by the capabilities that `program::started` names. `std` itself has only a thin
//! layer over this, std/std.patch, so that most of the work can stay as it is with a new compiler.

#![no_std]

pub mod files;
pub mod futex;
mod lock;
pub mod memory;
pub mod net;
mod slots;
pub mod threads;

use core::arch::{asm, naked_asm};
use core::num::NonZeroI32;
use core::sync::atomic::{AtomicUsize, Ordering::Relaxed};

use abi::{TIME_HZ, console, entropy, slot};
use program::started::{self, RANDOM};
use program::{bytes, call};

pub use program::time;

use crate::lock::Lock;

/// What the program was started with, in a0.
static ARGUMENT: AtomicUsize = AtomicUsize::new(0);

/// The thread-locals of the first thread go below what the shell has put at the top of the stack, and
/// the stack below them.
#[unsafe(no_mangle)]
#[unsafe(naked)]
extern "C" fn _start(argument: usize) -> ! {
    naked_asm!(
        "lui t0, %hi(__tls_size)",
        "addi t0, t0, %lo(__tls_size)",
        "sub a1, a0, t0",
        "andi a1, a1, -64",
        "addi sp, a1, -{control}",
        "j {start}",
        control = const threads::CONTROL_ROOM,
        start = sym start,
    )
}

extern "C" fn start(argument: usize, thread_locals: usize) -> ! {
    unsafe extern "C" {
        /// By the compiler, for the `main` of the program. It begins with what `std` has to set up.
        fn main(count: isize, arguments: *const *const u8) -> i32;
    }
    ARGUMENT.store(argument, Relaxed);
    // SAFETY: that is how `_start` has made it, and this is the first thread.
    unsafe {
        threads::become_first(thread_locals);
        exit(main(0, core::ptr::null()))
    }
}

/// What the program was started with.
fn argument() -> usize {
    ARGUMENT.load(Relaxed)
}

/// What was typed behind the name of the program.
pub fn line() -> &'static [u8] {
    // SAFETY: that is what the shell has put there.
    unsafe { started::line(argument()) }
}

pub fn name() -> &'static [u8] {
    // SAFETY: the same.
    unsafe { started::name(argument()) }
}

/// Ends the program with all its threads. The shell shows the lowest byte, if that is not 0.
pub fn exit(code: i32) -> ! {
    loop {
        // The shell never answers, but stops this program. If it cannot be asked, it is ending.
        let _ = call(
            slot::ENDPOINT,
            [console::END, usize::from(code as u8), 0, 0, 0],
        );
        abort()
    }
}

/// The program crashes.
pub fn abort() -> ! {
    // SAFETY: this instruction always traps, and nothing runs behind it.
    unsafe { asm!("unimp", options(noreturn)) }
}

/// Ticks of `time`, rounded up. More than there will ever be is as many as there can be.
pub fn ticks(seconds: u64, nanoseconds: u32) -> usize {
    const SECOND: u128 = 1_000_000_000;
    let nanoseconds = u128::from(seconds) * SECOND + u128::from(nanoseconds);
    let ticks = (nanoseconds * TIME_HZ as u128).div_ceil(SECOND);
    // `usize::MAX` is no timer at all.
    usize::try_from(ticks).unwrap_or(usize::MAX).min(usize::MAX / 2)
}

/// Seconds and nanoseconds since the board was turned on.
pub fn uptime() -> (u64, u32) {
    let time = time();
    let rest = (time % TIME_HZ) as u64 * 1_000_000_000 / TIME_HZ as u64;
    ((time / TIME_HZ) as u64, rest as u32)
}

/// The visitor is there no more.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Closed;

/// Prints, with ends of lines as a terminal wants them. Returns how many bytes it has taken, which are
/// all but after an error.
pub fn write(from: &[u8]) -> Result<usize, Closed> {
    let mut part = [0; console::MOST];
    let mut count = 0;
    let mut sent = 0;
    for (i, &byte) in from.iter().enumerate() {
        let next: &[u8] = if byte == b'\n' { b"\r\n" } else { &[byte] };
        if count + next.len() > part.len() {
            match print(&part[..count]) {
                Ok(()) => sent = i,
                Err(_) if sent > 0 => return Ok(sent),
                Err(error) => return Err(error),
            }
            count = 0;
        }
        part[count..][..next.len()].copy_from_slice(next);
        count += next.len();
    }
    if count > 0 && print(&part[..count]).is_err() {
        return if sent > 0 { Ok(sent) } else { Err(Closed) };
    }
    Ok(from.len())
}

fn print(part: &[u8]) -> Result<(), Closed> {
    match program::print(part) {
        Ok(count) if count == part.len() => Ok(()),
        _ => Err(Closed),
    }
}

/// What has been typed, and 0 bytes once nothing more will be. Waits until there is something.
pub fn read(to: &mut [u8]) -> usize {
    struct Typed {
        bytes: [u8; console::MOST],
        /// What of them was not read yet.
        start: usize,
        end: usize,
    }
    static TYPED: Lock<Typed> = Lock::new(Typed {
        bytes: [0; console::MOST],
        start: 0,
        end: 0,
    });
    if to.is_empty() {
        return 0;
    }
    TYPED.with(|typed| {
        if typed.start == typed.end {
            let Ok((bytes, count)) = program::read() else {
                return 0;
            };
            *typed = Typed {
                bytes,
                start: 0,
                end: count.min(console::MOST),
            };
        }
        let count = to.len().min(typed.end - typed.start);
        to[..count].copy_from_slice(&typed.bytes[typed.start..][..count]);
        typed.start += count;
        count
    })
}

/// There is no entropy server, or its ring oscillators are not good.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NotRandom;

/// Random numbers, good enough for keys.
pub fn random(to: &mut [u8]) -> Result<(), NotRandom> {
    for part in to.chunks_mut(32) {
        match call(RANDOM, [entropy::RANDOM, 0, 0, 0, 0]) {
            Ok([32, random @ ..]) => part.copy_from_slice(&bytes(random)[..part.len()]),
            _ => return Err(NotRandom),
        }
    }
    Ok(())
}

/// By this name the crate `getrandom` finds it, from 0.3 on. Its `Error` is such a number, and this is
/// its first one for what others make.
///
/// # Safety
///
/// There is room for so many bytes.
#[unsafe(no_mangle)]
unsafe extern "Rust" fn __getrandom_v03_custom(to: *mut u8, count: usize) -> Result<(), NonZeroI32> {
    const ERROR: NonZeroI32 = NonZeroI32::new(1 << 17).unwrap();
    // SAFETY: the caller says so, and with these zeroes they can be a slice.
    let to = unsafe {
        to.write_bytes(0, count);
        core::slice::from_raw_parts_mut(to, count)
    };
    random(to).map_err(|_| ERROR)
}
