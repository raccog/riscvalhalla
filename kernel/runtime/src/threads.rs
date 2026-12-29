//! Threads. One that is done does not end, but waits for the next `spawn`: when a thread ends, the kernel
//! takes all rights to receive and to answer out of its table, which here belongs to all of them. The
//! shell finds out by that if any thread has crashed.

use core::arch::{asm, naked_asm};
use core::cell::UnsafeCell;
use core::ptr;
use core::sync::atomic::{
    AtomicU32,
    Ordering::{Acquire, Relaxed, Release},
};

use abi::{Error, TIME_HZ, kind, operation, right, slot};
use program::started::{MEMORY, STACKS, TIMER_NOTIFICATION};
use program::{retype, retype_thread, start_at, system_call, time};

use crate::memory::map_new;
use crate::{abort, futex, slots};

/// With the first. Each needs three slots, and one more if it gets a larger stack later.
pub const MOST: usize = 8;
const OTHERS: usize = MOST - 1;

const PAGE: usize = 4096;
/// Stacks are this far apart, so there is much room below each where nothing is mapped. One that is full
/// is noticed even if a function has large arrays.
const APART: usize = (STACKS.end - STACKS.start) / MOST;
pub const DEFAULT_STACK: usize = 64 << 10;
pub const LARGEST_STACK: usize = APART / 2;
const _: () = assert!(APART.is_multiple_of(2 << 20));

/// What a thread knows of itself, right below its thread-locals, where tp points.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Control {
    thread: usize,
    pub notification: usize,
    /// The first has 0.
    pub number: usize,
}

/// The stack begins below this.
pub const CONTROL_ROOM: usize = 64;
const _: () = assert!(size_of::<Control>() <= CONTROL_ROOM);

fn thread_locals() -> usize {
    let tp;
    // SAFETY: it only reads.
    unsafe { asm!("mv {}, tp", out(reg) tp, options(nomem, nostack, preserves_flags)) };
    tp
}

pub fn control() -> Control {
    // SAFETY: `become_first` or `make_control` has put it there.
    unsafe { ptr::with_exposed_provenance::<Control>(thread_locals()).sub(1).read() }
}

unsafe extern "C" {
    // By program.ld, around what thread-locals begin with.
    static __tdata_start: u8;
    static __tdata_end: u8;
}

/// With those that begin as zeroes.
fn thread_locals_size() -> usize {
    let size;
    // It is a symbol of program.ld too, but no address, so it is too far away for how the compiler gets
    // addresses.
    // SAFETY: it only makes a number.
    unsafe {
        asm!("lui {0}, %hi(__tls_size)", "addi {0}, {0}, %lo(__tls_size)", out(reg) size,
            options(pure, nomem, nostack, preserves_flags));
    }
    size
}

/// # Safety
///
/// There is room for them, which nothing uses.
unsafe fn reset_thread_locals(at: usize) {
    let start = &raw const __tdata_start;
    let count = (&raw const __tdata_end).addr() - start.addr();
    let to = ptr::with_exposed_provenance_mut::<u8>(at);
    // SAFETY: the caller says so, and what they begin with is in the program.
    unsafe {
        to.copy_from_nonoverlapping(start, count);
        to.add(count).write_bytes(0, thread_locals_size() - count);
    }
}

/// # Safety
///
/// As above, for `CONTROL_ROOM` below that.
unsafe fn make_control(at: usize, control: Control) {
    // SAFETY: the caller says so.
    unsafe {
        ptr::with_exposed_provenance_mut::<Control>(at)
            .sub(1)
            .write(control);
    }
}

/// # Safety
///
/// Only for the first thread, at its start. Its stack is below `at`, with room for `Control` between.
pub unsafe fn become_first(at: usize) {
    let control = Control {
        thread: slot::THREAD,
        notification: TIMER_NOTIFICATION,
        number: 0,
    };
    // SAFETY: the caller says so. No code uses tp before this.
    unsafe {
        reset_thread_locals(at);
        make_control(at, control);
        asm!("mv tp, {}", in(reg) at);
    }
    bind(control);
}

fn bind(control: Control) {
    let registers = [control.notification, 0, 0, 0, 0, 0];
    if system_call(operation::THREAD_BIND, control.thread, registers).is_err() {
        abort()
    }
}

/// Returns after all others that can run had a turn.
pub fn yield_turn() {
    let _ = system_call(operation::THREAD_YIELD, control().thread, [0; 6]);
}

type Function = extern "C" fn(usize);

/// Whether a place is in use, in the lowest two bits, and above them how many threads have been there.
const FREE: u32 = 0;
/// `spawn` prepares it.
const TAKEN: u32 = 1;
const RUNS: u32 = 2;
const STATE: u32 = 3;
const ONE_MORE: u32 = 4;

/// For a thread of the kernel, which many threads of the program can use one after another.
struct Place {
    state: AtomicU32,
    /// Only for who has `TAKEN` the place.
    made: UnsafeCell<Made>,
    /// The same, and then for the thread there.
    job: UnsafeCell<Option<(Function, usize)>>,
}

/// What there is of it. If there was too little memory for all, the next `spawn` goes on from there.
struct Made {
    stack_pages: usize,
    notification: Option<usize>,
    thread: Option<usize>,
    has_started: bool,
}

// SAFETY: `state` says who can use it.
unsafe impl Sync for Place {}

static PLACES: [Place; OTHERS] = [const {
    Place {
        state: AtomicU32::new(FREE),
        made: UnsafeCell::new(Made {
            stack_pages: 0,
            notification: None,
            thread: None,
            has_started: false,
        }),
        job: UnsafeCell::new(None),
    }
}; OTHERS];

pub struct Thread {
    place: &'static Place,
    /// The state while it runs. Later there is another one.
    state: u32,
}

/// Has a thread call this function. The stack is at least that large.
pub fn spawn(stack: usize, function: Function, argument: usize) -> Result<Thread, Error> {
    if stack > LARGEST_STACK {
        return Err(Error::NoMemory);
    }
    // `std` can say that a thread is done a moment before its place is free, such as at the end of a
    // `scope`. So it is no error yet that there is none.
    let until = time() + TIME_HZ / 100;
    let (i, state) = loop {
        if let Some(found) = take_place() {
            break found;
        }
        if time() >= until {
            return Err(Error::NoMemory);
        }
        yield_turn();
    };
    let place = &PLACES[i];
    let top = STACKS.start + (i + 1) * APART;
    let at = (top - thread_locals_size()) & !63;
    // SAFETY: this has taken the place, and nothing runs there.
    let made = unsafe {
        *place.job.get() = Some((function, argument));
        &mut *place.made.get()
    };
    // SAFETY: the same.
    let thread = match unsafe { made.prepare(i, top, at, stack) } {
        Ok(thread) => thread,
        Err(error) => {
            place.state.store(state | FREE, Release);
            return Err(error);
        }
    };
    // Once it runs, it can be done and the place be taken by another, so this comes before.
    let is_new = !core::mem::replace(&mut made.has_started, true);
    place.state.store(state | RUNS, Release);
    if !is_new {
        futex::wake(&place.state, usize::MAX);
    } else if start_at(thread, begin as *const () as usize, at - CONTROL_ROOM, at).is_err() {
        // It has never run, and has all that it needs.
        abort()
    }
    Ok(Thread {
        place,
        state: state | RUNS,
    })
}

/// A free one, if possible with a thread that waits there already. Returns its state without the lowest
/// bits.
fn take_place() -> Option<(usize, u32)> {
    // Those that have a thread come first, as they are taken in this order.
    PLACES.iter().enumerate().find_map(|(i, place)| {
        let state = place.state.load(Relaxed);
        let taken = state & STATE == FREE
            && (place.state)
                .compare_exchange(state, state | TAKEN, Acquire, Relaxed)
                .is_ok();
        taken.then_some((i, state))
    })
}

impl Made {
    /// Returns the slot of the thread.
    ///
    /// # Safety
    ///
    /// This is of the place `i`, which the caller has taken.
    unsafe fn prepare(&mut self, i: usize, top: usize, at: usize, stack: usize) -> Result<usize, Error> {
        let pages = (stack.max(DEFAULT_STACK) + thread_locals_size() + CONTROL_ROOM).div_ceil(PAGE);
        if pages > self.stack_pages {
            // A stack that is there grows downwards.
            let rights = right::READ | right::WRITE;
            map_new(top - pages * PAGE, pages - self.stack_pages, rights)?;
            self.stack_pages = pages;
        }
        let make = |kind| {
            let slot = slots::take().ok_or(Error::NoMemory)?;
            let made = match kind {
                kind::THREAD => {
                    retype_thread(MEMORY, slot, slot::CAP_TABLE, slot::ADDRESS_SPACE)
                }
                _ => retype(MEMORY, kind, slot, 1),
            };
            made.inspect_err(|_| slots::give_back(slot)).map(|()| slot)
        };
        let notification = match self.notification {
            Some(slot) => slot,
            None => *self.notification.insert(make(kind::NOTIFICATION)?),
        };
        if let Some(thread) = self.thread {
            return Ok(thread);
        }
        let thread = *self.thread.insert(make(kind::THREAD)?);
        let control = Control {
            thread,
            notification,
            number: i + 1,
        };
        // SAFETY: the stack is there, and nothing runs on it yet.
        unsafe {
            reset_thread_locals(at);
            make_control(at, control);
        }
        Ok(thread)
    }
}

/// tp is what it finds in a0.
#[unsafe(naked)]
extern "C" fn begin() -> ! {
    naked_asm!("mv tp, a0", "j {work}", work = sym work)
}

extern "C" fn work() -> ! {
    let control = control();
    bind(control);
    let place = &PLACES[control.number - 1];
    loop {
        let state = place.state.load(Acquire);
        if state & STATE != RUNS {
            futex::wait(&place.state, state, None);
            continue;
        }
        // SAFETY: `spawn` has put it there for this thread.
        if let Some((function, argument)) = unsafe { (*place.job.get()).take() } {
            function(argument);
        }
        // SAFETY: that was all that used them, and the next is to find them as new.
        unsafe { reset_thread_locals(thread_locals()) };
        // Who waits for the thread finds another number, even if the next one runs already.
        let next = (state & !STATE).wrapping_add(ONE_MORE) | FREE;
        place.state.store(next, Release);
        futex::wake(&place.state, usize::MAX);
    }
}

impl Thread {
    /// Returns once its function has.
    pub fn join(self) {
        while self.place.state.load(Acquire) == self.state {
            futex::wait(&self.place.state, self.state, None);
        }
    }
}
