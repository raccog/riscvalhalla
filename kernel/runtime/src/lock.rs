//! Locks for the runtime itself.

use core::cell::UnsafeCell;
use core::sync::atomic::{
    AtomicU32,
    Ordering::{Acquire, Relaxed, Release},
};

use crate::futex;
use crate::threads::yield_turn;

const FREE: u32 = 0;
const TAKEN: u32 = 1;
/// Somebody may wait for it.
const WAITED_FOR: u32 = 2;

/// Threads that have to wait for it sleep.
pub struct Lock<T> {
    state: AtomicU32,
    value: UnsafeCell<T>,
}

// SAFETY: only who has the lock gets to the value.
unsafe impl<T: Send> Sync for Lock<T> {}

impl<T> Lock<T> {
    pub const fn new(value: T) -> Self {
        Self {
            state: AtomicU32::new(FREE),
            value: UnsafeCell::new(value),
        }
    }

    /// `run` must not panic, as the message may need a lock, nor use this lock again.
    pub fn with<R>(&self, run: impl FnOnce(&mut T) -> R) -> R {
        if (self.state)
            .compare_exchange(FREE, TAKEN, Acquire, Relaxed)
            .is_err()
        {
            while self.state.swap(WAITED_FOR, Acquire) != FREE {
                futex::wait(&self.state, WAITED_FOR, None);
            }
        }
        // SAFETY: only this thread has the lock.
        let result = run(unsafe { &mut *self.value.get() });
        if self.state.swap(FREE, Release) == WAITED_FOR {
            futex::wake(&self.state, 1);
        }
        result
    }
}

/// For the few instructions that the others are made with. Threads that have to wait let others go on,
/// as it may be one of those that has it.
pub struct SpinLock<T> {
    state: AtomicU32,
    value: UnsafeCell<T>,
}

// SAFETY: as before.
unsafe impl<T: Send> Sync for SpinLock<T> {}

impl<T> SpinLock<T> {
    pub const fn new(value: T) -> Self {
        Self {
            state: AtomicU32::new(FREE),
            value: UnsafeCell::new(value),
        }
    }

    pub fn with<R>(&self, run: impl FnOnce(&mut T) -> R) -> R {
        while self.state.swap(TAKEN, Acquire) != FREE {
            yield_turn();
        }
        // SAFETY: only this thread has the lock.
        let result = run(unsafe { &mut *self.value.get() });
        self.state.store(FREE, Release);
        result
    }
}
