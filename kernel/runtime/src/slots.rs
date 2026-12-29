//! Which slots of the program's table are free.

use core::sync::atomic::{AtomicU64, Ordering::Relaxed};

use program::started::RANDOM;

/// A bit for each slot. The first ones are those of `program::started`, and slot 0.
static USED: AtomicU64 = AtomicU64::new((2 << RANDOM) - 1);

/// An empty slot, for whoever asks for it.
pub fn take() -> Option<usize> {
    let mut used = USED.load(Relaxed);
    loop {
        let slot = used.trailing_ones();
        if slot == u64::BITS {
            return None;
        }
        match USED.compare_exchange_weak(used, used | 1 << slot, Relaxed, Relaxed) {
            Ok(_) => return Some(slot as usize),
            Err(now) => used = now,
        }
    }
}

/// It is empty again.
pub fn give_back(slot: usize) {
    USED.fetch_and(!(1 << slot), Relaxed);
}
