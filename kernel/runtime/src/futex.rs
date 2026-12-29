//! Waiting until a number in memory changes. All that waits in `std` is made of this. Each thread has a
//! notification to be woken by, whose timer is for the time limit.

use core::sync::atomic::{AtomicU32, Ordering::Relaxed};

use abi::TIMER;
use program::{set_timer, signal, time};

use crate::lock::SpinLock;
use crate::threads::{MOST, control};

const WOKEN: usize = 1 << 0;

/// For each thread, by its number, the address that it waits for, and its notification.
static WAITING: SpinLock<[Option<(usize, usize)>; MOST]> = SpinLock::new([None; MOST]);

/// Waits if the number is `expected`, until somebody wakes this thread or it is `until`. Returns false
/// if it was the time. It can also end for no reason, so look at the number again.
pub fn wait(number: &AtomicU32, expected: u32, until: Option<usize>) -> bool {
    let me = control();
    let entry = Some((number.as_ptr().addr(), me.notification));
    // Who changes the number and then wakes others needs the lock for that. So either this finds the
    // new number, or that one finds this thread.
    let waits = WAITING.with(|waiting| {
        let waits = number.load(Relaxed) == expected;
        if waits {
            waiting[me.number] = entry;
        }
        waits
    });
    if !waits {
        return true;
    }
    if let Some(until) = until {
        let _ = set_timer(me.notification, until);
    }
    // There can be signals from an earlier time, so only the list says what has happened.
    let in_time = loop {
        if program::wait(me.notification).is_err() {
            // It cannot be, as the notification is bound to this thread.
            crate::abort()
        }
        let result = WAITING.with(|waiting| {
            let entry = &mut waiting[me.number];
            if entry.is_none() {
                return Some(true);
            }
            if until.is_some_and(|until| time() >= until) {
                *entry = None;
                return Some(false);
            }
            None
        });
        if let Some(in_time) = result {
            break in_time;
        }
    };
    if until.is_some() {
        const NEVER: usize = usize::MAX;
        let _ = set_timer(me.notification, NEVER);
    }
    in_time
}

/// Wakes at most so many threads that wait for this number. Returns how many there were. Nothing is read
/// there, as the memory may be used for something else by now.
pub fn wake(number: *const AtomicU32, most: usize) -> usize {
    let mut woken = [None; MOST];
    let mut count = 0;
    WAITING.with(|waiting| {
        for entry in waiting.iter_mut() {
            if count < most
                && let Some((address, notification)) = *entry
                && address == number.addr()
            {
                *entry = None;
                woken[count] = Some(notification);
                count += 1;
            }
        }
    });
    for notification in woken.into_iter().flatten() {
        let _ = signal(notification, WOKEN);
    }
    count
}

pub fn sleep_until(until: usize) {
    static NEVER_WOKEN: AtomicU32 = AtomicU32::new(0);
    while time() < until {
        wait(&NEVER_WOKEN, 0, Some(until));
    }
}

const _: () = assert!(WOKEN & TIMER == 0);
