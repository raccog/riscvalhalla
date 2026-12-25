//! Whose turn it is. Programs take turns, but a thread that an interrupt wakes is urgent, and runs
//! before them until it waits again: a device's buffers are full long before a turn is over. A
//! device that never stops would then leave nothing to the programs, so there is a limit.

use abi::TIME_HZ;

use super::{Hardware, Scheduler, State, Thread};

/// How long a program's turn is: 10 ms.
pub const TURN: usize = TIME_HZ / 100;
/// How long all urgent threads together may run in each `PERIOD` while a program is ready: 1 ms in
/// 2 ms. The Ethernet's packet memory holds what comes in the pause.
pub const SHARE: usize = TIME_HZ / 1000;
pub const PERIOD: usize = 2 * SHARE;

impl<'a, H: Hardware> Scheduler<'a, H> {
    /// To be called at each trap, before anything else, with the time.
    pub fn clock(&self, now: usize) {
        let elapsed = now - self.time.replace(now);
        match self.running() {
            Some(thread) if thread.urgent.get() => {
                // It takes nothing from anybody while nobody else is ready.
                if self.ready.first.get().is_some() {
                    self.spent.set(self.spent.get() + elapsed);
                }
                self.renew_share();
            }
            Some(_) => self.left.set(self.left.get().saturating_sub(elapsed)),
            None => {}
        }
    }

    /// Begins a period if the last one is over.
    fn renew_share(&self) {
        if self.time.get() >= self.period_end.get() {
            self.period_end.set(self.time.get() + PERIOD);
            self.spent.set(0);
        }
    }

    pub(super) fn has_share(&self) -> bool {
        self.spent.get() < SHARE || self.time.get() >= self.period_end.get()
    }

    /// Decides who is to run now. To be called before a program goes on.
    pub fn schedule(&self) {
        let others = self.ready.first.get().is_some();
        let Some(thread) = self.running() else {
            return self.next_turn();
        };
        if thread.urgent.get() {
            if others && !self.has_share() {
                self.end_turn();
            }
        } else if self.urgent.first.get().is_some() && self.has_share() {
            // It goes on where it was.
            thread.state.set(State::Ready);
            self.ready.push_first(thread);
            self.interrupted.set(true);
            self.next_turn();
        } else if others && self.left.get() == 0 {
            self.end_turn();
        }
    }

    /// When `schedule` could decide otherwise with no other cause than the time, or a timer is
    /// due. All ones is for never.
    pub fn deadline(&self) -> usize {
        let now = self.time.get();
        let others = self.ready.first.get().is_some();
        let end = match self.running() {
            Some(thread) if thread.urgent.get() && others => {
                (now + SHARE.saturating_sub(self.spent.get())).min(self.period_end.get())
            }
            Some(thread) if !thread.urgent.get() => {
                let urgent = self.urgent.first.get().map(|_| self.period_end.get());
                let turn = others.then_some(now + self.left.get());
                urgent.into_iter().chain(turn).min().unwrap_or(usize::MAX)
            }
            _ => usize::MAX,
        };
        end.min(self.next_timer())
    }

    /// The running thread goes behind all that are ready, or that are urgent if it is.
    pub fn end_turn(&self) {
        if let Some(thread) = self.running() {
            self.make_ready(thread);
            self.next_turn();
        }
    }

    pub(super) fn next_turn(&self) {
        self.running.set(None);
        if (self.has_share() || self.ready.first.get().is_none())
            && let Some(thread) = self.urgent.pop()
        {
            self.renew_share();
            self.switch_to(thread);
        } else if let Some(thread) = self.ready.pop() {
            self.switch_to(thread);
            // The one that was interrupted is always the first.
            if !self.interrupted.replace(false) {
                self.left.set(TURN);
                self.turns.set(self.turns.get() + 1);
            }
        }
    }

    pub(super) fn make_ready(&self, thread: &'a Thread<'a>) {
        thread.state.set(State::Ready);
        match thread.urgent.get() {
            true => self.urgent.push(thread),
            false => self.ready.push(thread),
        }
    }

    /// An interrupt has come for this thread, which is not waiting for it.
    pub(super) fn hurry(&self, thread: &'a Thread<'a>) {
        match thread.state.get() {
            State::Ready if !thread.urgent.get() => {
                if self
                    .ready
                    .first
                    .get()
                    .is_some_and(|first| core::ptr::eq(first, thread))
                {
                    self.interrupted.set(false);
                }
                self.ready.remove(thread);
                thread.urgent.set(true);
                self.make_ready(thread);
            }
            State::Running if !thread.urgent.replace(true) => self.renew_share(),
            // Once it goes on, it finds the signal.
            _ => {}
        }
    }
}
