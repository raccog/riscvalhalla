//! Whose turn it is. Programs take turns, but a thread that an interrupt wakes is urgent, and runs
//! before them until it waits again: a device's buffers are full long before a turn is over. A
//! device that never stops would then leave nothing to the programs, so there is a limit.
//!
//! Each thread has its own rest of a turn, and gets a new one only at the back of the queue. Whoever
//! serves another does so in that one's turn.
//!
//! All cores take from the same queues, and each has the limit for itself. What an interrupt wakes
//! runs on a core that sleeps, if there is one, and otherwise on the one that took the interrupt.

use core::cell::Cell;

use abi::TIME_HZ;

use super::{Core, Does, Hardware, Scheduler, State, Thread};

/// How long a program's turn is: 10 ms.
pub const TURN: usize = TIME_HZ / 100;
/// How long all urgent threads together may run in each `PERIOD` while a program is ready: 1 ms in
/// 2 ms. The Ethernet's packet memory holds what comes in the pause.
pub const SHARE: usize = TIME_HZ / 1000;
pub const PERIOD: usize = 2 * SHARE;

impl<'a> Thread<'a> {
    fn begin_turn(&self) {
        self.left.set(TURN);
        #[cfg(test)]
        self.turns.set(self.turns.get() + 1);
    }

    /// It works for this caller now, or for whoever that one works for.
    pub(super) fn serve(&'a self, caller: &'a Thread<'a>) {
        let whose = caller.turn();
        let same = core::ptr::eq(whose, caller);
        let serves = if same {
            Some((caller, caller.calls.get()))
        } else {
            caller.serves.get()
        };
        // Without anything left there, it has its own.
        self.serves.set(serves.filter(|_| whose.left.get() > 0));
    }

    /// Whose turn it runs in. That one still waits for the answer to the same call, or it is this
    /// thread itself.
    pub(super) fn turn(&'a self) -> &'a Thread<'a> {
        match self.serves.get() {
            Some((of, call))
                if of.state.get() == State::AwaitingReply && of.calls.get() == call =>
            {
                of
            }
            _ => self,
        }
    }
}

impl<'a> Core<'a> {
    pub(super) const fn new() -> Self {
        Self {
            running: Cell::new(None),
            time: Cell::new(0),
            period_end: Cell::new(0),
            spent: Cell::new(0),
            does: Cell::new(Does::NotThere),
        }
    }

    pub(super) fn runs(&self, thread: &Thread<'a>) -> bool {
        (self.running.get()).is_some_and(|running| core::ptr::eq(running, thread))
    }

    /// Begins a period if the last one is over.
    fn renew_share(&self, now: usize) {
        if now >= self.period_end.get() {
            self.period_end.set(now + PERIOD);
            self.spent.set(0);
        }
    }

    pub(super) fn has_share(&self, now: usize) -> bool {
        self.spent.get() < SHARE || now >= self.period_end.get()
    }
}

impl<'a, H: Hardware> Scheduler<'a, H> {
    /// To be called at each trap, before anything else, with the time.
    pub fn clock(&self, now: usize) {
        let core = self.core();
        core.does.set(Does::Runs);
        self.count_time(core, now);
    }

    /// What a core has run since it was last looked at.
    #[inline(always)]
    fn count_time(&self, core: &Core<'a>, now: usize) {
        let elapsed = now - core.time.replace(now);
        match core.running.get() {
            Some(thread) if thread.urgent.get() => {
                // It takes nothing from anybody while nobody else is ready.
                if self.ready.first.get().is_some() {
                    core.spent.set(core.spent.get() + elapsed);
                }
                core.renew_share(now);
            }
            Some(thread) => {
                let left = &thread.turn().left;
                left.set(left.get().saturating_sub(elapsed));
            }
            None => {}
        }
    }

    pub(super) fn has_share(&self) -> bool {
        let core = self.core();
        core.has_share(core.time.get())
    }

    /// This core has nothing to run, and will wait for an interrupt.
    pub fn sleep(&self) {
        self.core().does.set(Does::Sleeps);
    }

    /// Whether no other core has a thread to run, or was woken to look for one.
    pub fn others_sleep(&self) -> bool {
        self.others().all(|(_, core)| core.does.get() != Does::Runs)
    }

    /// Another core that there is something to do for, which is to be interrupted. To be called
    /// before a program goes on, after `schedule`.
    #[inline(always)]
    pub fn core_to_wake(&self) -> Option<usize> {
        // Mostly nobody waits, and this is in the way of each call.
        let urgent = self.urgent.first.get().is_some();
        if !urgent && self.ready.first.get().is_none() {
            return None;
        }
        self.find_core(urgent)
    }

    #[inline(never)]
    fn find_core(&self, urgent: bool) -> Option<usize> {
        if let Some((number, core)) = self.sleeper() {
            // So that it is not woken for the next one too, or taken for one that will do nothing.
            core.does.set(Does::Runs);
            return Some(number);
        }
        let now = self.core().time.get();
        let is_for = |core: &Core<'a>| {
            (core.running.get()).is_some_and(|thread| !thread.urgent.get() && core.has_share(now))
        };
        let found = self.others().find(|&(_, core)| urgent && is_for(core));
        found.map(|(number, _)| number)
    }

    pub(super) fn sleeper(&self) -> Option<(usize, &Core<'a>)> {
        self.others()
            .find(|(_, core)| core.does.get() == Does::Sleeps)
    }

    /// Decides who is to run now on this core. To be called before a program goes on.
    pub fn schedule(&self) {
        let others = self.ready.first.get().is_some();
        let Some(thread) = self.running() else {
            return self.next_turn();
        };
        if thread.urgent.get() {
            if others && !self.has_share() {
                self.end_turn();
            }
        } else if self.urgent.first.get().is_some() && self.has_share() && self.sleeper().is_none()
        {
            // It goes on where it was.
            thread.state.set(State::Ready);
            self.ready.push_first(thread);
            self.next_turn();
        } else if thread.turn().left.get() == 0 {
            match others {
                true => self.end_turn(),
                false => thread.turn().begin_turn(),
            }
        }
    }

    /// When `schedule` could decide otherwise with no other cause than the time, or a timer is
    /// due. All ones is for never.
    ///
    /// A turn ends even if nobody is ready, as another core can make somebody so at any time, and
    /// does not say so.
    pub fn deadline(&self) -> usize {
        let core = self.core();
        let now = core.time.get();
        let end = match core.running.get() {
            Some(thread) if thread.urgent.get() => match self.ready.first.get() {
                Some(_) => {
                    (now + SHARE.saturating_sub(core.spent.get())).min(core.period_end.get())
                }
                None => now + SHARE,
            },
            Some(thread) => {
                let turn = now + thread.turn().left.get();
                // If this core could run it now, another was woken for that.
                match self.urgent.first.get() {
                    Some(_) if !core.has_share(now) => turn.min(core.period_end.get()),
                    _ => turn,
                }
            }
            None => usize::MAX,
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
        let core = self.core();
        core.running.set(None);
        if (self.has_share() || self.ready.first.get().is_none())
            && let Some(thread) = self.urgent.pop()
        {
            core.renew_share(core.time.get());
            self.switch_to(thread);
        } else if let Some(thread) = self.ready.pop() {
            self.switch_to(thread);
        }
    }

    /// It goes behind the others, and so gets a new turn if it is not urgent.
    pub(super) fn make_ready(&self, thread: &'a Thread<'a>) {
        thread.state.set(State::Ready);
        if thread.urgent.get() {
            self.urgent.push(thread);
        } else {
            thread.serves.set(None);
            thread.begin_turn();
            self.ready.push(thread);
        }
    }

    /// It has its answer, and goes before the others with what it has left of its turn. Otherwise
    /// it would wait for all of them whenever its driver has more to do.
    pub(super) fn go_on_with_turn(&self, thread: &'a Thread<'a>) {
        if thread.turn().left.get() == 0 {
            return self.make_ready(thread);
        }
        thread.state.set(State::Ready);
        self.ready.push_first(thread);
    }

    /// An interrupt has come for this thread, which is not waiting for it.
    pub(super) fn hurry(&self, thread: &'a Thread<'a>) {
        match thread.state.get() {
            State::Ready if !thread.urgent.get() => {
                self.ready.remove(thread);
                thread.urgent.set(true);
                self.make_ready(thread);
            }
            State::Running if !thread.urgent.get() => {
                let now = self.core().time.get();
                for (number, core) in self.others().filter(|(_, core)| core.runs(thread)) {
                    // Until now it ran in its turn. That core has to look when its share ends.
                    self.count_time(core, now.max(core.time.get()));
                    self.hardware.interrupt(number);
                }
                thread.urgent.set(true);
                let core = self.cores.iter().find(|core| core.runs(thread));
                core.inspect(|core| core.renew_share(now));
            }
            // Once it goes on, it finds the signal.
            _ => {}
        }
    }
}
