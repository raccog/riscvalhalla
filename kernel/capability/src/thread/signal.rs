//! Signals: how interrupts and time reach threads. A notification has 64 of them, and one that
//! comes twice before it is taken counts once. It is bound to a thread, which gets the signals by
//! waiting for them or for a message. So a driver can wait for its device and its clients at once.

use core::cell::Cell;

use abi::{Error, TIMER};

use super::{Hardware, Scheduler, State, Thread};
use crate::{Object, Slot, memory};

const NEVER: usize = usize::MAX;

pub struct Notification<'a> {
    pub(super) signals: Cell<usize>,
    /// When `TIMER` comes.
    pub(super) timer: Cell<usize>,
    /// Which thread gets the signals, and the slot by which it was bound.
    pub(super) bound: Cell<Option<(&'a Thread<'a>, &'a Slot<'a>)>>,
    /// In the list of all.
    next: Cell<Option<&'a Notification<'a>>>,
}

/// An interrupt of a device.
pub struct Irq<'a> {
    pub(super) source: usize,
    pub(super) bound: Cell<Option<Binding<'a>>>,
    /// In the list of all.
    next: Cell<Option<&'a Irq<'a>>>,
}

#[derive(Clone, Copy)]
pub(super) struct Binding<'a> {
    pub(super) notification: &'a Notification<'a>,
    signal: usize,
    /// Those that the interrupt and the notification were named by.
    pub(super) slots: [&'a Slot<'a>; 2],
}

impl Notification<'_> {
    pub const fn new() -> Self {
        Self {
            signals: Cell::new(0),
            timer: Cell::new(NEVER),
            bound: Cell::new(None),
            next: Cell::new(None),
        }
    }

    /// The signals, if there are any, which then are there no more.
    pub(super) fn take(&self) -> Option<usize> {
        Some(self.signals.take()).filter(|&signals| signals != 0)
    }
}

#[cfg(test)]
impl<'a> Notification<'a> {
    pub(crate) fn bound_for_test(&self) -> Option<(&'a Thread<'a>, &'a Slot<'a>)> {
        self.bound.get()
    }
}

impl Default for Notification<'_> {
    fn default() -> Self {
        Self::new()
    }
}

impl Irq<'_> {
    /// By its number at the PLIC.
    pub const fn new(source: usize) -> Self {
        Self {
            source,
            bound: Cell::new(None),
            next: Cell::new(None),
        }
    }
}

impl<'a, H: Hardware> Scheduler<'a, H> {
    /// To be called once for each notification.
    pub fn add_notification(&self, notification: &'a Notification<'a>) {
        notification
            .next
            .set(self.notifications.replace(Some(notification)));
    }

    /// To be called once for each interrupt.
    pub fn add_irq(&self, irq: &'a Irq<'a>) {
        irq.next.set(self.irqs.replace(Some(irq)));
    }

    pub(crate) fn remove_notification(&self, notification: &'a Notification<'a>) {
        memory::remove(&self.notifications, notification, |of| &of.next);
        self.find_next_timer();
    }

    fn notifications(&self) -> impl Iterator<Item = &'a Notification<'a>> + use<'a, H> {
        core::iter::successors(self.notifications.get(), |this| this.next.get())
    }

    fn irqs(&self) -> impl Iterator<Item = &'a Irq<'a>> + use<'a, H> {
        core::iter::successors(self.irqs.get(), |this| this.next.get())
    }

    #[cfg(test)]
    pub(crate) fn notifications_for_test(&self) -> impl Iterator<Item = &'a Notification<'a>> {
        self.notifications()
    }

    #[cfg(test)]
    pub(crate) fn check_next_timer(&self) {
        let timers = self.notifications().map(|this| this.timer.get());
        assert_eq!(self.next_timer(), timers.min().unwrap_or(NEVER));
    }

    /// Whether something can still come that wakes a thread.
    pub fn can_be_woken(&self) -> bool {
        self.next_timer() != NEVER || self.irqs().any(|irq| irq.bound.get().is_some())
    }

    /// Binds the running thread to the notification that is in this slot.
    pub fn bind_thread(
        &self,
        slot: &'a Slot<'a>,
        notification: &'a Notification<'a>,
    ) -> Result<(), Error> {
        let Some(thread) = self.running() else {
            return Ok(());
        };
        if thread.notification.get().is_some() || notification.bound.get().is_some() {
            return Err(Error::SlotInUse);
        }
        thread.notification.set(Some(notification));
        notification.bound.set(Some((thread, slot)));
        Ok(())
    }

    /// Of the running thread. Signals that it has not taken stay for the next.
    pub fn unbind_thread(&self) {
        if let Some(thread) = self.running() {
            Self::unbind(thread);
        }
    }

    pub(super) fn unbind(thread: &'a Thread<'a>) {
        if let Some(notification) = thread.notification.take() {
            notification.bound.set(None);
        }
    }

    /// The running thread takes the signals, or waits for one through this slot. Returns those
    /// that there were.
    pub fn wait_for_signals(
        &self,
        through: &'a Slot<'a>,
        notification: &'a Notification<'a>,
    ) -> Result<Option<usize>, Error> {
        let thread = self.running().ok_or(Error::BadArgument)?;
        match notification.bound.get() {
            Some((bound, _)) if core::ptr::eq(bound, thread) => {}
            _ => return Err(Error::BadArgument),
        }
        let signals = notification.take();
        if signals.is_none() {
            thread.state.set(State::Waiting);
            thread.urgent.set(false);
            thread.through.set(Some(through));
            self.next_turn();
        }
        Ok(signals)
    }

    /// All ones is for never.
    pub fn set_timer(&self, notification: &Notification<'a>, time: usize) {
        let old = notification.timer.replace(time);
        if time < self.next_timer.get() {
            self.next_timer.set(time);
        } else if old == self.next_timer.get() {
            self.find_next_timer();
        }
    }

    /// When `expire` is to be called next, or all ones. This is asked for at each trap, too often to go
    /// through all of them.
    pub fn next_timer(&self) -> usize {
        self.next_timer.get()
    }

    fn find_next_timer(&self) {
        let timers = self.notifications().map(|this| this.timer.get());
        self.next_timer.set(timers.min().unwrap_or(NEVER));
    }

    /// Gives the signals of all timers that are due.
    pub fn expire(&self, now: usize) {
        for notification in self.notifications() {
            let timer = notification.timer.get();
            if timer != NEVER && timer <= now {
                notification.timer.set(NEVER);
                self.signal(notification, TIMER, false);
            }
        }
        self.find_next_timer();
    }

    /// The running thread gives another these signals. If it is urgent, so is the other: that one
    /// goes on with the work that the interrupt began, and in the same limit.
    pub fn give_signals(
        &self,
        notification: &'a Notification<'a>,
        signals: usize,
    ) -> Result<(), Error> {
        if signals == 0 || signals & TIMER != 0 {
            return Err(Error::BadArgument);
        }
        let urgent = (self.running()).is_some_and(|thread| thread.urgent.get());
        self.signal(notification, signals, urgent);
        Ok(())
    }

    /// Only interrupts are urgent, and what they lead to. Otherwise every program with a timer could
    /// get ahead of others.
    fn signal(&self, notification: &'a Notification<'a>, signals: usize, urgent: bool) {
        (notification.signals).set(notification.signals.get() | signals);
        let Some((thread, _)) = notification.bound.get() else {
            return;
        };
        let status = match thread.state.get() {
            State::Waiting => 0,
            State::Receiving => Error::Signalled as usize,
            // It will find them when it waits.
            _ => {
                if urgent {
                    self.hurry(thread);
                }
                return;
            }
        };
        if let Some(signals) = notification.take() {
            self.leave_queue(thread);
            thread.set_status(status, signals);
            thread.urgent.set(urgent);
            self.end_wait(thread);
        }
    }

    /// Of a thread that receives or waits for signals.
    fn leave_queue(&self, thread: &'a Thread<'a>) {
        if thread.state.get() == State::Receiving
            && let Some(capability) = thread.through.get().and_then(Slot::get)
            && let Object::Endpoint(endpoint, _) = capability.object
        {
            endpoint.receivers.remove(thread);
        }
    }

    /// Has the interrupt in the first slot give this signal of the notification in the second.
    pub fn bind_irq(
        &self,
        irq: &'a Irq<'a>,
        notification: &'a Notification<'a>,
        signal: usize,
        slots: [&'a Slot<'a>; 2],
    ) -> Result<(), Error> {
        if irq.bound.get().is_some() {
            return Err(Error::SlotInUse);
        }
        irq.bound.set(Some(Binding {
            notification,
            signal,
            slots,
        }));
        self.hardware.enable(irq.source);
        Ok(())
    }

    /// Lets it come again.
    pub fn acknowledge(&self, irq: &Irq<'a>) -> Result<(), Error> {
        irq.bound.get().ok_or(Error::BadArgument)?;
        self.hardware.complete(irq.source);
        Ok(())
    }

    /// This source has interrupted, and has been claimed. It cannot come again until its driver
    /// acknowledges it.
    pub fn interrupt(&self, source: usize) {
        let mut irqs = self.irqs().filter(|irq| irq.source == source);
        match irqs.next().and_then(|irq| irq.bound.get()) {
            Some(bound) => self.signal(bound.notification, bound.signal, true),
            // Nobody would.
            None => self.hardware.complete(source),
        }
    }

    fn release(&self, irq: &Irq<'a>) {
        irq.bound.set(None);
        // In this order. A source that is claimed while it is not enabled stays so, and would
        // never interrupt again.
        self.hardware.complete(irq.source);
        self.hardware.disable(irq.source);
    }

    pub(super) fn irq_emptied(&self, slot: &Slot<'a>, irq: &Irq<'a>) {
        if (irq.bound.get()).is_some_and(|bound| core::ptr::eq(bound.slots[0], slot)) {
            self.release(irq);
        }
    }

    pub(super) fn notification_emptied(&self, slot: &Slot<'a>, notification: &Notification<'a>) {
        for irq in self.irqs() {
            if (irq.bound.get()).is_some_and(|bound| core::ptr::eq(bound.slots[1], slot)) {
                self.release(irq);
            }
        }
        let Some((thread, by)) = notification.bound.get() else {
            return;
        };
        let was_bound_by_it = core::ptr::eq(by, slot);
        if was_bound_by_it {
            notification.bound.set(None);
            thread.notification.set(None);
        }
        let waits = match thread.state.get() {
            State::Waiting => {
                let through = thread.through.get();
                was_bound_by_it || through.is_some_and(|through| core::ptr::eq(through, slot))
            }
            // It may count on signals that cannot come any more.
            State::Receiving => was_bound_by_it,
            _ => false,
        };
        if waits {
            self.leave_queue(thread);
            self.wake(thread, Err(Error::Gone));
        }
    }
}
