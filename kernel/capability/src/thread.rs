//! Threads, whose turn it is, and the messages between them.
//!
//! A thread is always in one place: it runs, is in the ready queue or the urgent one, is in one of
//! the queues of an endpoint, is named by the one capability to answer it, or waits for signals. A
//! message goes straight from the registers of one thread to those of another once both are there,
//! so there are no buffers. It can bring a capability with it, which is copied at that moment too.

mod clock;
pub mod signal;

use core::cell::Cell;

use abi::{Error, right};

use crate::memory::{self, Space};
use crate::{Capability, Frame, Object, Slot, Table};
pub use clock::{PERIOD, SHARE, TURN};
use signal::{Irq, Notification};

/// The number of a0. a1 to a5 have the message, and a6 the label.
const A0: usize = 10;
const MESSAGE: core::ops::Range<usize> = 11..16;
const LABEL: usize = 16;

/// What a thread's registers have while it does not run. trap.S knows this layout.
#[repr(C)]
pub struct Context {
    /// By number. That of x0 has no meaning.
    pub registers: [Cell<usize>; 32],
    pub pc: Cell<usize>,
    pub status: Cell<usize>,
    /// What trap.S loads into sp and tp for the kernel: those of the core that it runs on.
    pub kernel_sp: Cell<usize>,
    pub kernel_tp: Cell<usize>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum State {
    /// It never ran.
    Stopped,
    Ready,
    Running,
    /// In the queue of callers of an endpoint.
    Calling,
    /// In the queue of receivers of an endpoint.
    Receiving,
    AwaitingReply,
    /// For signals of the notification that is bound to it.
    Waiting,
    Ended,
}

#[repr(C)]
pub struct Thread<'a> {
    pub context: Context,
    /// The kernel's own number for it.
    pub id: usize,
    /// Its address space and table, or None once that was destroyed. Then it never runs again.
    pub space: Cell<Option<&'a Space<'a>>>,
    /// What the hardware switches to for that. It is here too, as each object begins a page, and the
    /// first lines of many pages do not fit into the cache at once.
    pub satp: usize,
    pub table: Cell<Option<&'a Table<'a>>>,
    state: Cell<State>,
    /// Its neighbours in the queue that it is in.
    previous: Cell<Option<&'a Thread<'a>>>,
    next: Cell<Option<&'a Thread<'a>>>,
    /// While it is in a queue of an endpoint, the slot by which it got there.
    through: Cell<Option<&'a Slot<'a>>>,
    /// While it receives, the slot for the capability to answer.
    reply: Cell<Option<&'a Slot<'a>>>,
    /// While its message waits, and until one comes to it, be that an answer or not.
    carries: Cell<Carries<'a>>,
    /// While it waits for an answer, where the capability to give that is.
    pub(crate) answered_by: Cell<Option<&'a Slot<'a>>>,
    /// Whose signals it gets.
    notification: Cell<Option<&'a Notification<'a>>>,
    /// An interrupt came for it, and it has not waited since.
    urgent: Cell<bool>,
    /// The rest of its turn, which it keeps while it waits.
    left: Cell<usize>,
    /// Whose turn it runs in, if that is not its own, and which of that one's `calls` it serves.
    serves: Cell<Option<(&'a Thread<'a>, usize)>>,
    /// How many calls of this thread have been received.
    calls: Cell<usize>,
    /// In the list of all.
    next_of_all: Cell<Option<&'a Thread<'a>>>,
    /// How many turns it has got.
    #[cfg(test)]
    turns: Cell<usize>,
}

impl<'a> Thread<'a> {
    pub fn new(id: usize, space: &'a Space<'a>, table: &'a Table<'a>, context: Context) -> Self {
        Self {
            context,
            id,
            space: Cell::new(Some(space)),
            satp: space.satp,
            table: Cell::new(Some(table)),
            state: Cell::new(State::Stopped),
            previous: Cell::new(None),
            next: Cell::new(None),
            through: Cell::new(None),
            reply: Cell::new(None),
            carries: Cell::new(Carries::NOTHING),
            answered_by: Cell::new(None),
            notification: Cell::new(None),
            urgent: Cell::new(false),
            left: Cell::new(0),
            serves: Cell::new(None),
            calls: Cell::new(0),
            next_of_all: Cell::new(None),
            #[cfg(test)]
            turns: Cell::new(0),
        }
    }

    pub fn is_urgent(&self) -> bool {
        self.urgent.get()
    }

    fn forget_wait(&self) {
        self.through.set(None);
        self.reply.set(None);
        self.carries.set(Carries::NOTHING);
    }

    /// Writes what its system call returns.
    pub fn set_result(&self, result: Result<usize, Error>) {
        match result {
            Ok(result) => self.set_status(0, result),
            Err(error) => self.set_status(error as usize, 0),
        }
    }

    fn set_status(&self, status: usize, result: usize) {
        self.context.registers[A0].set(status);
        self.context.registers[A0 + 1].set(result);
    }

    fn send_message(&self, to: &Self) {
        for x in MESSAGE {
            to.context.registers[x].set(self.context.registers[x].get());
        }
        to.context.registers[A0].set(0);
    }
}

/// The slots for capabilities that go with messages.
#[derive(Clone, Copy)]
pub struct Carries<'a> {
    /// Of what is given with the message that is sent.
    pub give: Option<&'a Slot<'a>>,
    /// For what is given with the message that comes.
    pub accept: Option<&'a Slot<'a>>,
}

impl<'a> Carries<'a> {
    pub const NOTHING: Self = Self {
        give: None,
        accept: None,
    };

    fn check(&self) -> Result<(), Error> {
        if let Some(give) = self.give {
            give.to_copy()?;
        }
        self.accept.map_or(Ok(()), Slot::expect_empty)
    }

    /// Copies what this gives to where the other accepts. Nothing is overwritten, so whoever has
    /// filled that slot meanwhile keeps this from coming.
    fn give_to(&self, other: Self) {
        if let (Some(give), Some(accept)) = (self.give, other.accept) {
            let _ = give.copy_to(accept, !0);
        }
    }
}

/// First in, first out.
struct Queue<'a> {
    first: Cell<Option<&'a Thread<'a>>>,
    last: Cell<Option<&'a Thread<'a>>>,
}

impl<'a> Queue<'a> {
    const fn new() -> Self {
        Self {
            first: Cell::new(None),
            last: Cell::new(None),
        }
    }

    fn push(&self, thread: &'a Thread<'a>) {
        let last = self.last.replace(Some(thread));
        thread.previous.set(last);
        thread.next.set(None);
        match last {
            Some(last) => last.next.set(Some(thread)),
            None => self.first.set(Some(thread)),
        }
    }

    fn push_first(&self, thread: &'a Thread<'a>) {
        let first = self.first.replace(Some(thread));
        thread.previous.set(None);
        thread.next.set(first);
        match first {
            Some(first) => first.previous.set(Some(thread)),
            None => self.last.set(Some(thread)),
        }
    }

    fn pop(&self) -> Option<&'a Thread<'a>> {
        let first = self.first.get()?;
        self.remove(first);
        Some(first)
    }

    /// The thread has to be in this queue.
    fn remove(&self, thread: &'a Thread<'a>) {
        let (previous, next) = (thread.previous.take(), thread.next.take());
        match previous {
            Some(previous) => previous.next.set(next),
            None => self.first.set(next),
        }
        match next {
            Some(next) => next.previous.set(previous),
            None => self.last.set(previous),
        }
    }

    #[cfg(test)]
    fn iter(&self) -> impl Iterator<Item = &'a Thread<'a>> + use<'a> {
        core::iter::successors(self.first.get(), |thread| thread.next.get())
    }
}

/// A place where threads exchange messages. Only one of the queues has anything at a time.
pub struct Endpoint<'a> {
    callers: Queue<'a>,
    receivers: Queue<'a>,
    /// How many capabilities allow to receive. Once there is none, there never is again, as only
    /// those can be copied.
    pub(crate) ways_to_receive: Cell<usize>,
}

impl Endpoint<'_> {
    pub const fn new() -> Self {
        Self {
            callers: Queue::new(),
            receivers: Queue::new(),
            ways_to_receive: Cell::new(0),
        }
    }

    pub(crate) fn add_way_to_receive(&self) {
        self.ways_to_receive.set(self.ways_to_receive.get() + 1);
    }

    pub(crate) fn remove_way_to_receive(&self) {
        self.ways_to_receive.set(self.ways_to_receive.get() - 1);
    }
}

impl Default for Endpoint<'_> {
    fn default() -> Self {
        Self::new()
    }
}

/// How many cores can run threads.
pub const CORES: usize = 2;

/// What the hardware has to do with capabilities.
pub trait Hardware {
    /// The number of the core that this runs on, below `CORES`.
    fn core(&self) -> usize;
    /// Has another core leave the thread that it runs. Once this returns, all registers of that one
    /// are saved, and the core uses neither them nor its address space.
    fn stop_core(&self, core: usize);
    /// Has another core trap soon, if it does not at the moment.
    fn interrupt(&self, core: usize);
    /// Of a frame that is mapped in this address space.
    fn unmap(&self, frame: Frame, space: &Space);
    /// Fills the page of this number with zeroes.
    fn clear(&self, page: usize);
    /// Puts a value there. The memory is used for something else only once nothing refers to the
    /// value any more.
    fn place<'a, T: 'a>(&self, page: usize, value: T) -> &'a T;
    /// Makes a root table in this page, and returns what to switch to it with.
    fn make_root(&self, page: usize) -> usize;
    /// Forgets all translations of an address space, and does not use its tables any more.
    fn leave(&self, space: &Space);
    /// Lets this source interrupt.
    fn enable(&self, source: usize);
    /// Does nothing for a source that is not enabled.
    fn complete(&self, source: usize);
    fn disable(&self, source: usize);
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Does {
    /// It has not come yet, or there is none.
    NotThere,
    /// It runs a thread, or looks for one. That is also so once it was woken for that.
    Runs,
    /// Until an interrupt.
    Sleeps,
}

/// What each core has of its own. On cache lines of its own, as the other writes to its part just as
/// often.
#[repr(align(64))]
struct Core<'a> {
    running: Cell<Option<&'a Thread<'a>>>,
    /// At its last trap.
    time: Cell<usize>,
    /// Until when the period lasts, and how much of it urgent threads have had.
    period_end: Cell<usize>,
    spent: Cell<usize>,
    does: Cell<Does>,
}

/// Which threads run, and which could. What waits is made to go on here too, so all changes to
/// slots go through this.
///
/// Only one core at a time may use this and all that it refers to. A thread belongs to no core: any
/// takes the first that is ready.
pub struct Scheduler<'a, H> {
    ready: Queue<'a>,
    /// Those that are ready and urgent.
    urgent: Queue<'a>,
    cores: [Core<'a>; CORES],
    /// All that there are.
    notifications: Cell<Option<&'a Notification<'a>>>,
    /// When the first of their timers is due.
    next_timer: Cell<usize>,
    irqs: Cell<Option<&'a Irq<'a>>>,
    pub(crate) spaces: Cell<Option<&'a Space<'a>>>,
    threads: Cell<Option<&'a Thread<'a>>>,
    /// The highest number that one had.
    pub(crate) last_space: Cell<usize>,
    pub(crate) last_thread: Cell<usize>,
    /// Tables that were destroyed, and that may still have something in them.
    pub(crate) dying: Cell<Option<&'a Table<'a>>>,
    pub(crate) hardware: H,
}

impl<'a, H: Hardware> Scheduler<'a, H> {
    pub const fn new(hardware: H) -> Self {
        Self {
            ready: Queue::new(),
            urgent: Queue::new(),
            cores: [const { Core::new() }; CORES],
            notifications: Cell::new(None),
            next_timer: Cell::new(usize::MAX),
            irqs: Cell::new(None),
            spaces: Cell::new(None),
            threads: Cell::new(None),
            last_space: Cell::new(0),
            last_thread: Cell::new(0),
            dying: Cell::new(None),
            hardware,
        }
    }

    /// The thread to run on this core. If there is none, `schedule` may find one after an interrupt.
    #[inline(always)]
    pub fn running(&self) -> Option<&'a Thread<'a>> {
        self.core().running.get()
    }

    /// Looked up at each use, so it has to be cheap.
    #[inline(always)]
    fn core(&self) -> &Core<'a> {
        &self.cores[self.hardware.core() % CORES]
    }

    fn others(&self) -> impl Iterator<Item = (usize, &Core<'a>)> {
        let own = self.hardware.core();
        self.cores
            .iter()
            .enumerate()
            .filter(move |&(core, _)| core != own)
    }

    /// To be called once for each thread.
    pub fn add_thread(&self, thread: &'a Thread<'a>) {
        self.last_thread.set(self.last_thread.get().max(thread.id));
        (thread.next_of_all).set(self.threads.replace(Some(thread)));
    }

    pub(crate) fn threads(&self) -> impl Iterator<Item = &'a Thread<'a>> + use<'a, H> {
        core::iter::successors(self.threads.get(), |thread| thread.next_of_all.get())
    }

    /// Of one that has stopped.
    pub(crate) fn remove_thread(&self, thread: &'a Thread<'a>) {
        memory::remove(&self.threads, thread, |thread| &thread.next_of_all);
        for other in self.threads() {
            if (other.serves.get()).is_some_and(|(whose, _)| core::ptr::eq(whose, thread)) {
                other.serves.set(None);
            }
        }
    }

    /// Of a thread that has never run.
    pub fn start(&self, thread: &'a Thread<'a>) -> Result<(), Error> {
        if thread.state.get() != State::Stopped {
            return Err(Error::BadArgument);
        }
        self.make_ready(thread);
        self.schedule();
        Ok(())
    }

    /// The running thread ends.
    pub fn exit(&self) {
        let Some(thread) = self.running() else { return };
        self.stop(thread);
        self.next_turn();
    }

    /// Ends a thread wherever it is, and with it the answers that it owes, and what it could
    /// receive. If it runs, nobody does then on its core.
    pub(crate) fn stop(&self, thread: &'a Thread<'a>) {
        match thread.state.replace(State::Ended) {
            State::Ended => return,
            State::Stopped | State::Waiting => {}
            State::Running => {
                for (number, core) in self.others() {
                    if core.runs(thread) {
                        // It may be anywhere in the program, or already wait for its turn here.
                        self.hardware.stop_core(number);
                        core.running.set(None);
                    }
                }
                if self.core().runs(thread) {
                    self.core().running.set(None);
                }
            }
            State::Ready if thread.urgent.get() => self.urgent.remove(thread),
            State::Ready => self.ready.remove(thread),
            state @ (State::Calling | State::Receiving) => {
                let through = thread.through.get().and_then(Slot::get);
                let Some(Object::Endpoint(endpoint, _)) = through.map(|of| of.object) else {
                    unreachable!("it waits through no endpoint")
                };
                match state {
                    State::Calling => endpoint.callers.remove(thread),
                    _ => endpoint.receivers.remove(thread),
                }
            }
            State::AwaitingReply => {
                if let Some(slot) = thread.answered_by.get() {
                    // Not that of this type, which would wake it.
                    let deleted = slot.delete();
                    debug_assert!(deleted.is_ok());
                }
            }
        }
        thread.urgent.set(false);
        thread.forget_wait();
        Self::unbind(thread);
        let Some(table) = thread.table.get() else {
            return;
        };
        for slot in table.slots() {
            let owes = |of: Capability| {
                matches!(of.object, Object::Reply(_)) || of.receives_from().is_some()
            };
            if slot.get().is_some_and(owes) {
                // It is not empty.
                let _ = self.delete(slot);
            }
        }
    }

    /// The running thread sends its message through the slot, which has this endpoint and label,
    /// and waits for the answer. If nobody can receive it, the call ends at once.
    pub fn call(
        &self,
        through: &'a Slot<'a>,
        endpoint: &'a Endpoint<'a>,
        label: usize,
        carries: Carries<'a>,
    ) -> Result<(), Error> {
        carries.check()?;
        let Some(caller) = self.running() else {
            return Ok(());
        };
        if endpoint.ways_to_receive.get() == 0 {
            return Err(Error::Gone);
        }
        caller.carries.set(carries);
        caller.urgent.set(false);
        while let Some(receiver) = endpoint.receivers.pop() {
            receiver.through.set(None);
            let Some(slot) = receiver.reply.take() else {
                unreachable!("it does not receive")
            };
            if (slot
                .expect_empty()
                .and_then(|_| receiver.carries.get().check()))
            .is_err()
            {
                self.wake(receiver, Err(Error::SlotInUse));
                continue;
            }
            Self::deliver(caller, label, receiver, slot);
            self.switch_to(receiver);
            return Ok(());
        }
        self.wait(caller, State::Calling, through, &endpoint.callers);
        self.next_turn();
        Ok(())
    }

    /// The running thread takes a message through the slot, which has this endpoint, or waits for
    /// one. The capability to answer goes into the slot `reply`, and one that comes with the message
    /// into `accept`. Signals come first, so that messages cannot keep a driver from its device.
    pub fn receive(
        &self,
        through: &'a Slot<'a>,
        endpoint: &'a Endpoint<'a>,
        reply: &'a Slot<'a>,
        accept: Option<&'a Slot<'a>>,
    ) -> Result<(), Error> {
        reply.expect_empty()?;
        let carries = Carries { give: None, accept };
        carries.check()?;
        if accept.is_some_and(|accept| core::ptr::eq(accept, reply)) {
            return Err(Error::BadArgument);
        }
        if !self.take_or_wait(through, endpoint, reply, carries) {
            self.next_turn();
        }
        Ok(())
    }

    /// The running thread answers `caller`, by the capability in this slot, which is used up.
    pub fn reply(
        &self,
        slot: &'a Slot<'a>,
        caller: &'a Thread<'a>,
        give: Option<&'a Slot<'a>>,
    ) -> Result<(), Error> {
        let carries = Carries { give, accept: None };
        carries.check()?;
        self.answer(slot, caller, carries);
        self.go_on_with_turn(caller);
        Ok(())
    }

    /// The same, and then `receive`.
    pub fn reply_and_receive(
        &self,
        slot: &'a Slot<'a>,
        caller: &'a Thread<'a>,
        through: &'a Slot<'a>,
        endpoint: &'a Endpoint<'a>,
        carries: Carries<'a>,
    ) -> Result<(), Error> {
        carries.check()?;
        self.answer(slot, caller, carries);
        let accept = Carries {
            give: None,
            ..carries
        };
        if self.take_or_wait(through, endpoint, slot, accept) {
            self.go_on_with_turn(caller);
        } else {
            // It would be the first anyway.
            self.switch_to(caller);
        }
        Ok(())
    }

    /// `Slot::delete`
    pub fn delete(&self, slot: &'a Slot<'a>) -> Result<(), Error> {
        let capability = slot.get().ok_or(Error::BadSlot)?;
        let was_last = slot.is_last();
        slot.delete()?;
        self.emptied(slot, capability, was_last);
        Ok(())
    }

    /// `Slot::revoke`
    pub fn revoke(&self, slot: &'a Slot<'a>, stop: impl Fn() -> bool) -> Result<bool, Error> {
        slot.revoke(stop, |slot, capability, was_last| {
            self.emptied(slot, capability, was_last)
        })
    }

    /// `Slot::move_to`
    pub fn move_slot(&self, from: &'a Slot<'a>, to: &'a Slot<'a>) -> Result<(), Error> {
        let capability = from.get();
        from.move_to(to)?;
        match capability {
            // Whoever waits for the answer still can get it, and a frame stays mapped.
            None
            | Some(Capability {
                object: Object::Reply(_) | Object::Frame(_),
                ..
            }) => {}
            Some(capability) => self.emptied(from, capability, false),
        }
        Ok(())
    }

    /// Ends the waits that needed what this slot had, and destroys the object if nothing else has
    /// a capability to it.
    fn emptied(&self, slot: &'a Slot<'a>, capability: Capability<'a>, was_last: bool) {
        match capability.object {
            Object::Endpoint(endpoint, _) => {
                if endpoint.ways_to_receive.get() == 0 {
                    while let Some(caller) = endpoint.callers.pop() {
                        self.wake(caller, Err(Error::Gone));
                    }
                }
                for queue in [&endpoint.callers, &endpoint.receivers] {
                    let mut next = queue.first.get();
                    while let Some(thread) = next {
                        // Before it goes into another queue.
                        next = thread.next.get();
                        if thread
                            .through
                            .get()
                            .is_some_and(|by| core::ptr::eq(by, slot))
                        {
                            queue.remove(thread);
                            self.wake(thread, Err(Error::Gone));
                        }
                    }
                }
            }
            Object::Reply(caller) => self.wake(caller, Err(Error::Gone)),
            Object::Frame(frame) => self.unmap(frame),
            Object::Notification(notification) => self.notification_emptied(slot, notification),
            Object::Irq(irq) => self.irq_emptied(slot, irq),
            _ => {}
        }
        if was_last {
            self.destroy(capability.object);
        }
    }

    /// Returns whether there was a message or a signal.
    fn take_or_wait(
        &self,
        through: &'a Slot<'a>,
        endpoint: &'a Endpoint<'a>,
        reply: &'a Slot<'a>,
        accept: Carries<'a>,
    ) -> bool {
        let Some(receiver) = self.running() else {
            return false;
        };
        if let Some(signals) = receiver.notification.get().and_then(Notification::take) {
            receiver.set_status(Error::Signalled as usize, signals);
            return true;
        }
        receiver.carries.set(accept);
        let caller = loop {
            let Some(caller) = endpoint.callers.pop() else {
                receiver.reply.set(Some(reply));
                self.wait(receiver, State::Receiving, through, &endpoint.receivers);
                return false;
            };
            // Somebody may have taken away what it gives. The message would make no sense without.
            match caller.carries.get().give.map(Slot::to_copy) {
                Some(Err(_)) => self.wake(caller, Err(Error::Gone)),
                _ => break caller,
            }
        };
        // It would not wait any more if its capability had gone.
        let through = caller.through.take().and_then(Slot::get);
        let Some(Object::Endpoint(_, label)) = through.map(|capability| capability.object) else {
            unreachable!("it waits through no endpoint")
        };
        Self::deliver(caller, label, receiver, reply);
        true
    }

    /// The slot is empty.
    fn deliver(caller: &'a Thread<'a>, label: usize, receiver: &'a Thread<'a>, slot: &'a Slot<'a>) {
        let capability = Capability {
            object: Object::Reply(caller),
            rights: right::SEND,
        };
        let created = slot.create(capability);
        debug_assert!(created.is_ok());
        caller.send_message(receiver);
        let carries = caller.carries.get();
        carries.give_to(receiver.carries.replace(Carries::NOTHING));
        caller.carries.set(Carries {
            give: None,
            ..carries
        });
        receiver.context.registers[LABEL].set(label);
        caller.state.set(State::AwaitingReply);
        caller.calls.set(caller.calls.get() + 1);
        receiver.serve(caller);
    }

    fn answer(&self, slot: &'a Slot<'a>, caller: &'a Thread<'a>, carries: Carries<'a>) {
        if let Some(thread) = self.running() {
            thread.send_message(caller);
        }
        carries.give_to(caller.carries.replace(Carries::NOTHING));
        // Not that of this type, which would take the answer for lost.
        let deleted = slot.delete();
        debug_assert!(deleted.is_ok());
    }

    fn wait(&self, thread: &'a Thread<'a>, state: State, through: &'a Slot<'a>, queue: &Queue<'a>) {
        thread.state.set(state);
        thread.urgent.set(false);
        thread.through.set(Some(through));
        queue.push(thread);
    }

    /// Of one that waited, and is in no queue any more.
    fn wake(&self, thread: &'a Thread<'a>, result: Result<usize, Error>) {
        thread.set_result(result);
        self.end_wait(thread);
    }

    fn end_wait(&self, thread: &'a Thread<'a>) {
        thread.forget_wait();
        self.make_ready(thread);
    }

    fn switch_to(&self, thread: &'a Thread<'a>) {
        thread.state.set(State::Running);
        self.core().running.set(Some(thread));
    }
}

/// For the tests of `memory`.
#[cfg(test)]
impl<'a> Thread<'a> {
    pub(crate) fn does(&self) -> &'static str {
        match self.state.get() {
            State::Stopped => "Stopped",
            State::Ready => "Ready",
            State::Running => "Running",
            State::Calling => "Calling",
            State::Receiving => "Receiving",
            State::AwaitingReply => "AwaitingReply",
            State::Waiting => "Waiting",
            State::Ended => "Ended",
        }
    }

    /// Passes on all slots and threads that this refers to. `reply` is the address of the slot that
    /// has the capability to answer it.
    pub(crate) fn check_references(
        &self,
        slot: &dyn Fn(&'a Slot<'a>),
        thread: &dyn Fn(&'a Thread<'a>),
        reply: Option<usize>,
    ) {
        let carries = self.carries.get();
        [
            self.through.get(),
            self.reply.get(),
            carries.give,
            carries.accept,
        ]
        .into_iter()
        .flatten()
        .for_each(slot);
        [self.previous.get(), self.next.get()]
            .into_iter()
            .flatten()
            .chain(self.serves.get().map(|(of, _)| of))
            .for_each(thread);
        let by = self.answered_by.get();
        assert_eq!(by.map(|by| by as *const Slot as usize), reply);
        assert_eq!(reply.is_some(), self.state.get() == State::AwaitingReply);
        if let Some(notification) = self.notification.get() {
            let bound = notification.bound.get().unwrap();
            assert!(core::ptr::eq(bound.0, self));
        }
    }
}

#[cfg(test)]
impl<'a, H: Hardware> Scheduler<'a, H> {
    /// What another core runs.
    pub(crate) fn runs_elsewhere(&self) -> Option<&'a Thread<'a>> {
        self.others().find_map(|(_, core)| core.running.get())
    }

    /// Each thread is in the queue that its state says, and those have no others.
    pub(crate) fn check_queues(&self, endpoints: &[&'a Endpoint<'a>], threads: &[&'a Thread<'a>]) {
        let mut queued = 0;
        let mut check = |queue: &Queue<'a>, state| {
            for thread in queue.iter() {
                assert!(threads.iter().any(|of| core::ptr::eq(*of, thread)));
                assert_eq!(thread.state.get(), state);
                queued += 1;
            }
        };
        check(&self.ready, State::Ready);
        check(&self.urgent, State::Ready);
        for endpoint in endpoints {
            check(&endpoint.callers, State::Calling);
            check(&endpoint.receivers, State::Receiving);
        }
        let waits = |thread: &&&Thread| {
            let state = thread.state.get();
            matches!(state, State::Ready | State::Calling | State::Receiving)
        };
        assert_eq!(queued, threads.iter().filter(waits).count());
        let running = |thread: &&&Thread| thread.state.get() == State::Running;
        for thread in threads {
            let on = self.cores.iter().filter(|core| core.runs(thread)).count();
            assert_eq!(on, usize::from(running(&thread)));
        }
        for thread in self.cores.iter().filter_map(|core| core.running.get()) {
            assert!(threads.iter().any(|of| core::ptr::eq(*of, thread)));
        }
    }
}

#[cfg(kani)]
mod proofs;
#[cfg(test)]
mod tests;
