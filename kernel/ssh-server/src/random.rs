//! Random numbers for the cryptography, which asks for them by the crate `getrandom`. That has no way
//! to fail but to end the program, so they are fetched before: `fill` says when there are no more.

use core::cell::Cell;

use abi::{entropy, slot};
use getrandom::Error;
use program::{bytes, call};

const PART: usize = 32;
/// More than `sunset` needs from one `fill` to the next: at most 32 bytes for a key, twice, and 16
/// or so for the padding of each packet.
const PARTS: usize = 16;

struct Store {
    parts: [Cell<[u8; PART]>; PARTS],
    /// How many bytes are left. They are taken from the end.
    left: Cell<usize>,
}

// SAFETY: a program has one thread.
unsafe impl Sync for Store {}

static STORE: Store = Store {
    parts: [const { Cell::new([0; PART]) }; PARTS],
    left: Cell::new(0),
};

/// 32 bytes from the entropy server, or None if it has none.
pub fn fresh() -> Option<[u8; PART]> {
    match call(slot::ENTROPY_ENDPOINT, [entropy::RANDOM, 0, 0, 0, 0]) {
        Ok([PART, random @ ..]) => Some(bytes(random)),
        _ => None,
    }
}

/// Returns false if there are not enough, and then the connection has to be closed.
pub fn fill() -> bool {
    // The part that is begun is replaced as a whole, so that no byte is used twice.
    let full = STORE.left.get() / PART;
    if full >= PARTS / 2 {
        return true;
    }
    STORE.left.set(full * PART);
    for part in &STORE.parts[full..] {
        let Some(random) = fresh() else {
            return false;
        };
        part.set(random);
        STORE.left.set(STORE.left.get() + PART);
    }
    true
}

fn take() -> Option<u8> {
    let at = STORE.left.get().checked_sub(1)?;
    STORE.left.set(at);
    let part = &STORE.parts[at / PART];
    let mut bytes = part.get();
    // Nobody is to find out later what it was.
    let byte = core::mem::replace(&mut bytes[at % PART], 0);
    part.set(bytes);
    Some(byte)
}

/// By this name `getrandom` finds it.
#[unsafe(no_mangle)]
unsafe extern "Rust" fn __getrandom_v03_custom(to: *mut u8, count: usize) -> Result<(), Error> {
    for i in 0..count {
        // There is nothing to fall back to, least of all the time.
        let byte = take().ok_or(Error::UNEXPECTED)?;
        // SAFETY: the caller has room for as many.
        unsafe { to.add(i).write(byte) };
    }
    Ok(())
}
