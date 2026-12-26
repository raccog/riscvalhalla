//! What the cores need of each other. The kernel has one lock, and a core has it from soon after a
//! trap until just before the program goes on, so all the rest is written as for one core.
//!
//! A core that runs a program can be made to leave it: its registers are saved then, and it has
//! switched to the kernel's own page table. That is how a thread ends that runs elsewhere, and how a
//! page goes that another core may be using.

use core::sync::atomic::{
    AtomicBool, AtomicU8, AtomicUsize,
    Ordering::{Acquire, Relaxed, Release},
};

use crate::{CORES, machine, paging, this_core};

/// What only the core that has the lock uses.
pub struct Locked<T>(pub T);

// SAFETY: that is so.
unsafe impl<T> Sync for Locked<T> {}

/// Those who come get the lock in the order of their numbers, so that none waits for ever.
/// On a cache line of its own, as those who wait take that from the core that has the lock.
#[repr(align(64))]
struct Lock {
    next: AtomicUsize,
    serving: AtomicUsize,
}

static LOCK: Lock = Lock {
    next: AtomicUsize::new(0),
    serving: AtomicUsize::new(0),
};

/// Of each core, on a cache line of its own.
#[repr(align(64))]
struct State {
    /// The address space that it is set up for.
    space: AtomicUsize,
    /// What it may know that is not so any more. It has to forget that before it runs a program.
    old: AtomicU8,
    /// Another core waits until this one has left its program.
    asked: AtomicBool,
}

static STATES: [State; CORES] = [const {
    State {
        space: AtomicUsize::new(0),
        old: AtomicU8::new(TRANSLATIONS | CODE),
        asked: AtomicBool::new(false),
    }
}; CORES];

/// Bits of `old`.
pub const TRANSLATIONS: u8 = 1 << 0;
pub const CODE: u8 = 1 << 1;

fn own() -> &'static State {
    &STATES[this_core().id % CORES]
}

fn others() -> impl Iterator<Item = (usize, &'static State)> {
    let own = this_core().id;
    (STATES.iter().enumerate()).filter(move |&(core, _)| core != own)
}

/// The registers of the program that ran are saved. Whoever has the lock may need to know that before
/// it can go on.
pub fn lock() {
    let ticket = LOCK.next.fetch_add(1, Relaxed);
    while LOCK.serving.load(Acquire) != ticket {
        let state = own();
        if state.asked.load(Relaxed) {
            leave_space();
            state.asked.store(false, Release);
        }
        core::hint::spin_loop();
    }
}

pub fn unlock() {
    LOCK.serving.store(LOCK.serving.load(Relaxed) + 1, Release);
}

/// Whether another core waits for the lock, which this one has. What takes long stops then.
pub fn lock_is_wanted() -> bool {
    LOCK.next.load(Relaxed) != LOCK.serving.load(Relaxed) + 1
}

/// Has another core, which runs a program, leave that. Afterwards it waits for the lock.
pub fn stop(core: usize) {
    let state = &STATES[core];
    state.asked.store(true, Relaxed);
    machine::interrupt(core);
    while state.asked.load(Acquire) {
        core::hint::spin_loop();
    }
}

/// Has all other cores leave their programs. They go on once this one has unlocked.
pub fn stop_others() {
    for (core, state) in others() {
        // One that sleeps, or has not started, has no program to leave.
        if ![0, paging::kernel()].contains(&state.space.load(Relaxed)) {
            stop(core);
        }
    }
}

/// Sets this core up for a program.
pub fn use_space(satp: usize) {
    let state = own();
    let old = state.old.load(Relaxed);
    if old != 0 {
        state.old.store(0, Relaxed);
        // SAFETY: they only have this core look again at what is in memory.
        unsafe {
            if old & TRANSLATIONS != 0 {
                core::arch::asm!("sfence.vma");
            }
            if old & CODE != 0 {
                core::arch::asm!("fence.i");
            }
        }
    }
    if state.space.load(Relaxed) != satp {
        state.space.store(satp, Relaxed);
        paging::switch(satp);
    }
}

/// Has this core use nothing of any program.
pub fn leave_space() {
    let (state, kernel) = (own(), paging::kernel());
    if state.space.load(Relaxed) != kernel {
        state.space.store(kernel, Relaxed);
        paging::switch(kernel);
    }
}

pub fn uses_space(satp: usize) -> bool {
    own().space.load(Relaxed) == satp
}

/// The page tables with this `satp` have changed, and perhaps the code there. Returns once no other
/// core can use what was there before.
pub fn tell_others(satp: usize, old: u8) {
    for (core, state) in others() {
        state.old.fetch_or(old, Relaxed);
        if state.space.load(Relaxed) == satp {
            stop(core);
        }
    }
}
