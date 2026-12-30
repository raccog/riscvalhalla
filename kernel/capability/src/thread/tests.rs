//! Has threads do random things, and checks after each that all are where they should be, and that
//! each call ends with its own answer or with `Gone`. Signals are not lost either, nor are the
//! interrupts of a device whose driver has gone. Two cores do so in turn, as only one at a time is in
//! the kernel.

extern crate std;

use std::boxed::Box;
use std::rc::Rc;
use std::vec::Vec;

use super::*;
use abi::TIMER;

const THREADS: usize = 4;
/// Of each table, so that they are often in use.
const SLOTS: usize = 13;
/// How late a trap can be.
const LATE: usize = 50;
/// Slots 1 and 2 of each table have the endpoints at first, and these the rest.
const NOTIFICATIONS: usize = 3;
const IRQS: usize = 5;
const SOURCES: usize = 2;

/// A source of the PLIC, as `rtl/soc/plic.sv` has it.
#[derive(Default)]
struct Source {
    enabled: Cell<bool>,
    claimed: Cell<bool>,
    /// The device asks for an interrupt.
    asks: Cell<bool>,
}

/// With the number of the core that is in the kernel, and whether that has interrupted the other.
#[derive(Default, Clone)]
struct Plic(Rc<[Source; SOURCES]>, Rc<Cell<usize>>, Rc<Cell<bool>>);

impl Hardware for Plic {
    fn core(&self) -> usize {
        self.1.get()
    }

    fn stop_core(&self, _: usize) {
        unreachable!("threads end only themselves")
    }

    fn interrupt(&self, core: usize) {
        assert_ne!(core, self.core());
        self.2.set(true);
    }

    fn unmap(&self, _: Frame, _: &Space) {
        unreachable!("there are no frames")
    }

    fn clear(&self, _: usize) {
        unreachable!("no objects are made")
    }

    fn place<'a, T: 'a>(&self, _: usize, _: T) -> &'a T {
        unreachable!("no objects are made")
    }

    fn make_root(&self, _: usize) -> usize {
        unreachable!("no objects are made")
    }

    fn leave(&self, _: &Space) {
        unreachable!("no address space goes")
    }

    fn enable(&self, source: usize) {
        self.0[source].enabled.set(true);
    }

    fn complete(&self, source: usize) {
        if self.0[source].enabled.get() {
            self.0[source].claimed.set(false);
        }
    }

    fn disable(&self, source: usize) {
        self.0[source].enabled.set(false);
    }
}

struct Random(u64);

impl Random {
    fn below(&mut self, end: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 16) as usize % end
    }
}

/// The signal that threads give each other here.
const GIVEN: usize = 1 << 40;

/// What a thread waits for, as the test sees it.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Waits {
    No,
    ForAnswer { message: usize, label: usize },
    ForMessage,
    ForSignals,
}

#[derive(Default, Debug)]
struct Counts {
    answered: usize,
    gone: usize,
    received: usize,
    receives_gone: usize,
    slots_in_use: usize,
    stuck: usize,
    signalled: usize,
    given: usize,
    waited: usize,
    waits_gone: usize,
    released: usize,
    /// Turns that an urgent thread interrupted, and times that those had used up their share.
    interrupted: usize,
    limited: usize,
    /// Times that a core was interrupted because there was something to do, and that a thread which
    /// an interrupt woke was left to one that slept.
    woken: usize,
    left_to_sleeper: usize,
    /// Times that a thread became urgent which ran on the other core.
    hurried: usize,
    /// Times that a caller went on with its turn, before others.
    went_on: usize,
    /// Calls where nobody could answer any more.
    closed: usize,
    /// Capabilities that came with a message and with an answer, and messages that were not sent
    /// because theirs had been taken away.
    came: usize,
    came_back: usize,
    lost: usize,
}

struct World {
    scheduler: &'static Scheduler<'static, Plic>,
    plic: Plic,
    notifications: [&'static Notification<'static>; 2],
    irqs: [&'static Irq<'static>; SOURCES],
    /// The signals of each notification that nobody has taken.
    signals: [usize; 2],
    /// When the timer of each is due.
    timers: [usize; 2],
    time: usize,
    /// When each core was in the kernel last, and until when it is to be there again.
    last: [usize; CORES],
    deadlines: [usize; CORES],
    /// By how much urgent threads have had more than half of any time in which others were ready, on
    /// each core.
    excess: [usize; CORES],
    /// How much of its turn each thread has had since it was at the back of the queue.
    used: [usize; THREADS],
    /// In whose turn each runs, if not in its own, and until the answer to which message.
    serves: [Option<(usize, usize)>; THREADS],
    /// Who ran at the last check.
    ran: Vec<usize>,
    /// The turns that each has got.
    turns: [usize; THREADS],
    /// Who was in the queue.
    line: Vec<usize>,
    threads: Vec<&'static Thread<'static>>,
    endpoints: [&'static Endpoint<'static>; 2],
    waits: [Waits; THREADS],
    messages: usize,
    /// The slots that each thread has named for capabilities, until its wait ends.
    carries: [Carries<'static>; THREADS],
    /// What the last answer to each gave, unless the slot for it was in use.
    given: [Option<&'static Slot<'static>>; THREADS],
}

fn leak<T>(value: T) -> &'static T {
    Box::leak(Box::new(value))
}

fn new_thread(id: usize) -> &'static Thread<'static> {
    let context = Context {
        registers: [const { Cell::new(0) }; 32],
        pc: Cell::new(0),
        status: Cell::new(0),
        kernel_sp: Cell::new(0),
        kernel_tp: Cell::new(0),
    };
    leak(Thread::new(
        id,
        leak(Space::new(0, 0..0)),
        leak(Table::EMPTY),
        context,
    ))
}

fn can_receive(slot: &Slot) -> bool {
    slot.get()
        .is_some_and(|capability| capability.rights & right::RECEIVE != 0)
}

fn is_to(slot: &Slot<'static>, endpoint: &Endpoint<'static>) -> bool {
    matches!(slot.get().map(|capability| capability.object),
        Some(Object::Endpoint(to, _)) if std::ptr::eq(to, endpoint))
}

fn carries_nothing(thread: &Thread) -> bool {
    let carries = thread.carries.get();
    carries.give.is_none() && carries.accept.is_none()
}

/// Whether the second is the copy that was made of the first last.
fn is_copy(of: &Slot<'static>, slot: &Slot<'static>) -> bool {
    let (Some(from), Some(to)) = (of.get(), slot.get()) else {
        return false;
    };
    of.raw().next.is_some_and(|next| std::ptr::eq(next, slot))
        && slot.raw().depth == of.raw().depth + 1
        && to.object.kind() == from.object.kind()
        && to.rights == from.rights
}

fn answer_to(message: usize) -> usize {
    message ^ 0x5555
}

fn set_message(thread: &Thread, message: usize) {
    for (x, register) in (11..16).zip(&thread.context.registers[11..]) {
        register.set(message + x);
    }
}

fn has_message(thread: &Thread, message: usize) -> bool {
    (11..16).all(|x| thread.context.registers[x].get() == message + x)
}

impl World {
    fn new() -> Self {
        let plic = Plic::default();
        let world = Self {
            scheduler: leak(Scheduler::new(plic.clone())),
            plic,
            notifications: [(); 2].map(|_| leak(Notification::new())),
            irqs: core::array::from_fn(|source| leak(Irq::new(source))),
            signals: [0; 2],
            timers: [usize::MAX; 2],
            time: 0,
            last: [0; CORES],
            deadlines: [0; CORES],
            excess: [0; CORES],
            used: [0; THREADS],
            serves: [None; THREADS],
            ran: Vec::new(),
            turns: [0; THREADS],
            line: Vec::new(),
            threads: (0..THREADS).map(new_thread).collect(),
            endpoints: [leak(Endpoint::new()), leak(Endpoint::new())],
            waits: [Waits::No; THREADS],
            messages: 0,
            carries: [Carries::NOTHING; THREADS],
            given: [None; THREADS],
        };
        for (i, endpoint) in world.endpoints.iter().enumerate() {
            let slot = world.threads[0].table.get().unwrap().slot(i + 1).unwrap();
            let capability = Capability {
                object: Object::Endpoint(endpoint, 0),
                rights: 0xff,
            };
            slot.create(capability).unwrap();
            for thread in &world.threads[1..] {
                let to = thread.table.get().unwrap().slot(i + 1).unwrap();
                slot.label_to(to, 0xff, thread.id * 10 + i).unwrap();
            }
        }
        let share = |number: usize, object| {
            let slot = world.threads[0].table.get().unwrap().slot(number).unwrap();
            let rights = 0xff;
            // One that nobody can delete, so that the object stays. `memory` has tests of the rest.
            let anchor = leak(Slot::EMPTY);
            anchor.create(Capability { object, rights }).unwrap();
            anchor.copy_to(slot, rights).unwrap();
            for thread in &world.threads[1..] {
                slot.copy_to(thread.table.get().unwrap().slot(number).unwrap(), 0xff)
                    .unwrap();
            }
        };
        for (i, notification) in world.notifications.iter().enumerate() {
            world.scheduler.add_notification(notification);
            share(NOTIFICATIONS + i, Object::Notification(notification));
        }
        for (i, irq) in world.irqs.iter().enumerate() {
            world.scheduler.add_irq(irq);
            share(IRQS + i, Object::Irq(irq));
        }
        for thread in &world.threads {
            world.scheduler.start(thread).unwrap();
        }
        world
    }

    /// Then it is soon that nobody can receive.
    fn leave_one_receiver(&self) {
        for (i, thread) in self.threads.iter().enumerate().skip(1) {
            for number in 1..=self.endpoints.len() {
                let slot = |id: usize| self.threads[id].table.get().unwrap().slot(number).unwrap();
                self.scheduler.delete(slot(i)).unwrap();
                let label = thread.id * 10 + number - 1;
                (slot(0).label_to(slot(i), !right::RECEIVE, label)).unwrap();
            }
        }
    }

    fn slot(&self, random: &mut Random) -> &'static Slot<'static> {
        let table = self.threads[random.below(THREADS)].table.get().unwrap();
        table.slot(1 + random.below(SLOTS - 1)).unwrap()
    }

    /// One system call of the running thread, or the end of its turn. Returns whether it may have
    /// taken capabilities away.
    fn step(&mut self, random: &mut Random, counts: &mut Counts) -> bool {
        let scheduler = self.scheduler;
        let me = scheduler.running().unwrap();
        let own = |random: &mut Random| {
            me.table
                .get()
                .unwrap()
                .slot(1 + random.below(SLOTS - 1))
                .unwrap()
        };
        let (a, b) = (own(random), own(random));
        let object = a.get().map(|capability| capability.object);
        let mut some = || (random.below(3) == 0).then(|| own(random));
        let carries = Carries {
            give: some(),
            accept: some(),
        };
        match (random.below(100), object) {
            (0..60, Some(Object::Endpoint(endpoint, label))) => {
                self.messages += 1000;
                if random.below(2) == 0 || !can_receive(a) {
                    set_message(me, self.messages);
                    self.waits[me.id] = Waits::ForAnswer {
                        message: self.messages,
                        label,
                    };
                    self.carries[me.id] = carries;
                    match scheduler.call(a, endpoint, label, carries) {
                        Ok(()) => {}
                        // Nobody can answer.
                        Err(Error::Gone) => {
                            counts.closed += 1;
                            me.set_result(Err(Error::Gone));
                        }
                        Err(_) => {
                            assert!(carries.check().is_err());
                            self.waits[me.id] = Waits::No;
                        }
                    }
                    self.check_message(me, counts);
                } else {
                    let accept = carries.accept;
                    self.carries[me.id] = Carries { give: None, accept };
                    self.receive(counts, |_| scheduler.receive(a, endpoint, b, accept));
                }
            }
            (0..60, Some(Object::Reply(caller))) => {
                let Waits::ForAnswer { message, .. } = self.waits[caller.id] else {
                    panic!("nobody waits for this answer");
                };
                let fails = carries.check().is_err();
                let accept = self.carries[caller.id].accept;
                if !fails {
                    let in_use = accept.is_some_and(|slot| slot.get().is_some());
                    self.given[caller.id] = carries.give.filter(|_| !in_use);
                }
                set_message(me, answer_to(message));
                match b.get().map(|capability| capability.object) {
                    Some(Object::Endpoint(endpoint, _)) if can_receive(b) => {
                        let accept = carries.accept;
                        self.carries[me.id] = Carries { give: None, accept };
                        self.receive(counts, |_| {
                            scheduler.reply_and_receive(a, caller, b, endpoint, carries)
                        })
                    }
                    _ if fails => {}
                    _ => {
                        scheduler.reply(a, caller, carries.give).unwrap();
                        me.set_result(Ok(0));
                    }
                }
            }
            (0..60, Some(Object::Notification(notification))) => {
                let same = |of: &&Notification<'static>| std::ptr::eq(*of, notification);
                let number = self.notifications.iter().position(same).unwrap();
                match random.below(6) {
                    0 | 1 => {
                        let bound = scheduler.bind_thread(a, notification);
                        assert!(matches!(bound, Ok(()) | Err(Error::SlotInUse)));
                    }
                    2 => {
                        let time = self.time + random.below(4 * PERIOD);
                        self.timers[number] = time;
                        scheduler.set_timer(notification, time);
                    }
                    3 | 4 => {
                        self.signals[number] |= GIVEN;
                        scheduler.give_signals(notification, GIVEN).unwrap();
                        counts.given += 1;
                    }
                    _ => scheduler.unbind_thread(),
                }
                if random.below(2) == 0
                    && let Some(mine) = me.notification.get()
                    && std::ptr::eq(mine, notification)
                {
                    self.waits[me.id] = Waits::ForSignals;
                    if let Some(signals) = scheduler.wait_for_signals(a, notification).unwrap() {
                        me.set_result(Ok(signals));
                    }
                }
            }
            (0..60, Some(Object::Irq(irq))) => {
                if let Some(Object::Notification(notification)) =
                    b.get().map(|capability| capability.object)
                {
                    let _ = scheduler.bind_irq(irq, notification, 1 << irq.source, [a, b]);
                } else {
                    // The driver has served the device.
                    self.plic.0[irq.source].asks.set(false);
                    let _ = scheduler.acknowledge(irq);
                }
            }
            (60..75, _) => {
                let to = self.slot(random);
                let was_reply = matches!(object, Some(Object::Reply(_)));
                let rights = [0xff, !right::RECEIVE][random.below(2)];
                let copied = a.copy_to(to, rights);
                assert!(!(was_reply && copied.is_ok()));
            }
            (75..80, _) => {
                let _ = scheduler.move_slot(self.slot(random), b);
                return true;
            }
            (80..83, _) => {
                let _ = scheduler.delete(self.slot(random));
                return true;
            }
            (83..85, _) => {
                let _ = scheduler.revoke(self.slot(random), || false);
                return true;
            }
            (85, _) => {
                scheduler.exit();
                let receives = |slot: &Slot| {
                    let is_endpoint = |of: Capability| matches!(of.object, Object::Endpoint(..));
                    can_receive(slot) && slot.get().is_some_and(is_endpoint)
                };
                assert!(!me.table.get().unwrap().slots().any(receives));
                return true;
            }
            _ => scheduler.end_turn(),
        }
        false
    }

    /// What comes from outside. The kernel looks at that at each trap.
    fn interrupts(&mut self, random: &mut Random, counts: &mut Counts) {
        // As the kernel does before a program goes on.
        self.scheduler.schedule();
        self.check(false, counts);
        self.let_time_pass(random, counts);
        let next = *self.timers.iter().min().unwrap();
        assert_eq!(self.scheduler.next_timer(), next);
        for (timer, signals) in self.timers.iter_mut().zip(&mut self.signals) {
            if *timer <= self.time {
                *timer = usize::MAX;
                *signals |= TIMER;
            }
        }
        if self.scheduler.next_timer() <= self.time {
            self.scheduler.expire(self.time);
            self.check(false, counts);
        }
        let source = random.below(SOURCES);
        if random.below(8) == 0 {
            self.plic.0[source].asks.set(true);
        }
        let plic = self.plic.clone();
        // Core 0 takes them all.
        let sources = if plic.core() == 0 { &plic.0[..] } else { &[] };
        for (number, source) in sources.iter().enumerate() {
            if source.asks.get() && source.enabled.get() && !source.claimed.replace(true) {
                let bound = self.irqs[number].bound.get().unwrap();
                let same = |of: &&Notification<'static>| std::ptr::eq(*of, bound.notification);
                self.signals[self.notifications.iter().position(same).unwrap()] |= 1 << number;
                self.scheduler.interrupt(number);
                self.check(false, counts);
            } else if !source.enabled.get() {
                assert!(!source.claimed.get(), "it would never come again");
            }
        }
        let ran = self.scheduler.running();
        self.scheduler.schedule();
        let runs = self.scheduler.running();
        let is_urgent = |thread: Option<&Thread>| thread.is_some_and(|thread| thread.urgent.get());
        counts.interrupted += usize::from(is_urgent(runs) && ran.is_some() && !is_urgent(ran));
        counts.limited += usize::from(is_urgent(ran) && runs.is_some() && !is_urgent(runs));
        let nobody_can = |queue: &Queue| queue.first.get().is_none();
        let nobody_can = nobody_can(&self.scheduler.ready) && nobody_can(&self.scheduler.urgent);
        assert!(runs.is_some() || nobody_can);
        // An urgent one waits only for the limit.
        let urgent_waits = self.scheduler.urgent.first.get().is_some();
        let sleeper = self.scheduler.sleeper().is_some();
        counts.left_to_sleeper += usize::from(!is_urgent(runs) && urgent_waits && sleeper);
        assert!(is_urgent(runs) || !urgent_waits || !self.scheduler.has_share() || sleeper);
    }

    /// The core goes on with its thread, or sleeps.
    fn leave(&mut self, counts: &mut Counts) {
        let scheduler = self.scheduler;
        let own = self.plic.core();
        if scheduler.running().is_none() {
            scheduler.sleep();
        } else if let Some(core) = scheduler.core_to_wake() {
            assert_ne!(core, own);
            counts.woken += 1;
            self.deadlines[core] = self.time;
        }
        self.deadlines[own] = scheduler.deadline();
        if let Some(thread) = scheduler.running() {
            let most = if thread.urgent.get() {
                SHARE
            } else {
                thread.turn().left.get()
            };
            assert!(most > 0 && self.deadlines[own] <= self.time + most);
            if thread.urgent.get() && scheduler.ready.first.get().is_none() {
                // All others have had what they wanted.
                self.excess[own] = 0;
            }
        }
        if self.plic.2.take() {
            counts.hurried += 1;
            let other = 1 - own;
            self.deadlines[other] = self.time;
            // Up to then it ran in its turn.
            let elapsed = self.time - std::mem::replace(&mut self.last[other], self.time);
            let whose = scheduler.cores[other].running.get().unwrap().turn();
            let most = TURN - whose.left.get();
            self.used[whose.id] = (self.used[whose.id] + elapsed).min(most);
        }

        // Nobody waits for a core that could run it, unless that one is on its way.
        let ready = scheduler.ready.first.get().is_some();
        let urgent = scheduler.urgent.first.get().is_some();
        let cores = scheduler.cores.iter().zip(self.deadlines);
        let mut comes = cores.clone().filter(|(_, deadline)| *deadline <= self.time);
        if comes.any(|(core, _)| core.does.get() != Does::NotThere) {
            return;
        }
        for (core, _) in cores.filter(|(core, _)| core.does.get() != Does::NotThere) {
            match core.running.get() {
                None => assert!(!ready && !urgent, "it sleeps"),
                Some(thread) => assert!(
                    !urgent || thread.urgent.get() || !core.has_share(self.time),
                    "an urgent one waits"
                ),
            }
        }
    }

    /// Until the next trap, of either core, which comes at that one's deadline or before.
    fn let_time_pass(&mut self, random: &mut Random, counts: &mut Counts) {
        self.leave(counts);
        let scheduler = self.scheduler;
        let mut core = random.below(CORES);
        if self.deadlines[core] == usize::MAX {
            // It sleeps, and only interrupts can wake it.
            core = 0;
        }
        let until = (self.deadlines[core].saturating_sub(self.time)).min(2 * TURN);
        let mut elapsed = match random.below(4) {
            0 => until,
            1 => random.below(until + 1),
            _ => random.below(until.min(SHARE / 10) + 1),
        };
        let first = (0..CORES).min_by_key(|&core| self.deadlines[core]).unwrap();
        if self.deadlines[first] < self.time + elapsed {
            core = first;
            elapsed = self.deadlines[first].saturating_sub(self.time);
        }
        // The kernel takes some time too.
        self.time += elapsed + random.below(LATE);
        self.plic.1.set(core);
        let elapsed = self.time - std::mem::replace(&mut self.last[core], self.time);
        let excess = &mut self.excess[core];
        let urgent = scheduler
            .running()
            .is_some_and(|thread| thread.urgent.get());
        if !urgent {
            *excess = excess.saturating_sub(elapsed);
            if let Some(thread) = scheduler.running() {
                let whose = thread.turn();
                let serves = self.serves(thread.id).map(|(whose, _)| whose);
                assert_eq!(whose.id, serves.unwrap_or(thread.id));
                self.used[whose.id] += elapsed.min(whose.left.get());
            }
        } else if scheduler.ready.first.get().is_some() {
            *excess += elapsed;
            // Twice what they have more than half, as they can have the end of one period and the
            // start of the next. And as much before the other core made somebody ready.
            assert!(*excess <= 3 * SHARE + 40 * LATE, "{excess} {counts:?}");
        } else {
            *excess = 0;
        }
        scheduler.clock(self.time);
    }

    fn serves(&self, id: usize) -> Option<(usize, usize)> {
        self.serves[id].filter(|&(whose, call)| {
            matches!(self.waits[whose], Waits::ForAnswer { message, .. } if message == call)
        })
    }

    /// Nobody gets more than a turn between two times at the back of the queue, and all that wait
    /// there keep their order.
    fn check_turns(&mut self, counts: &mut Counts) {
        let line: Vec<usize> = self.scheduler.ready.iter().map(|of| of.id).collect();
        let old = std::mem::replace(&mut self.line, line.clone());
        let is_old = |id: &usize| old.contains(id);
        let stay: Vec<usize> = line.iter().copied().filter(is_old).collect();
        let stayed: Vec<usize> = old.iter().copied().filter(|id| line.contains(id)).collect();
        assert_eq!(stay, stayed);
        let turns: Vec<usize> = self.threads.iter().map(|of| of.turns.get()).collect();
        for (place, &id) in line.iter().enumerate() {
            let is_new_turn = turns[id] != self.turns[id];
            if is_old(&id) {
                assert!(!is_new_turn);
            } else if is_new_turn {
                assert!(!line[place..].iter().any(is_old), "it goes to the back");
            } else {
                assert!(!line[..place].iter().any(is_old), "it goes on");
                let has_time = self.threads[id].turn().left.get() > 0;
                assert!(has_time || self.ran.contains(&id), "it goes to the back");
                counts.went_on += usize::from(!stay.is_empty());
            }
        }
        for (id, turns) in turns.into_iter().enumerate() {
            if std::mem::replace(&mut self.turns[id], turns) != turns {
                self.used[id] = 0;
                self.serves[id] = None;
            }
        }
        let cores = self.scheduler.cores.iter();
        self.ran = (cores.filter_map(|core| core.running.get()))
            .map(|thread| thread.id)
            .collect();
        if let Some(thread) = self.scheduler.running()
            && let Some(place) = old.iter().position(|&id| id == thread.id)
            && !thread.urgent.get()
        {
            assert!(
                !old[..place].iter().any(|id| line.contains(id)),
                "out of turn"
            );
        }
        for thread in &self.threads {
            let (left, used) = (thread.left.get(), self.used[thread.id]);
            assert!(left + used <= TURN, "{left} after {used}");
        }
    }

    /// The thread has just been given these signals of the notification that is bound to it.
    fn take_signals(&mut self, thread: &'static Thread<'static>) {
        let signals = thread.context.registers[A0 + 1].get();
        let bound = thread.notification.get().unwrap();
        let same = |of: &&Notification<'static>| std::ptr::eq(*of, bound);
        let number = self.notifications.iter().position(same).unwrap();
        assert_ne!(signals, 0);
        assert_eq!(std::mem::take(&mut self.signals[number]), signals);
    }

    fn receive(&mut self, counts: &mut Counts, receive: impl Fn(()) -> Result<(), Error>) {
        let me = self.scheduler.running().unwrap();
        self.waits[me.id] = Waits::ForMessage;
        if receive(()).is_err() {
            self.waits[me.id] = Waits::No;
        }
        // It may have the message already.
        self.check_message(me, counts);
    }

    fn check_message(&mut self, thread: &'static Thread<'static>, counts: &mut Counts) {
        let id = thread.id;
        let waits = matches!(
            thread.state.get(),
            State::Calling | State::Receiving | State::AwaitingReply | State::Waiting
        );
        if self.waits[id] == Waits::No || waits {
            return;
        }
        let status = thread.context.registers[A0].get();
        let Carries { give, accept } = self.carries[id];
        match std::mem::replace(&mut self.waits[id], Waits::No) {
            Waits::ForAnswer { message, .. } if status == 0 => {
                assert!(has_message(thread, answer_to(message)));
                if let (Some(given), Some(accept)) = (self.given[id].take(), accept) {
                    assert!(is_copy(given, accept));
                    counts.came_back += 1;
                }
                counts.answered += 1;
            }
            Waits::ForMessage if status == 0 => {
                // The caller waits for the answer that this thread has the capability to give.
                let caller = (self.threads.iter()).find(|caller| match self.waits[caller.id] {
                    Waits::ForAnswer { message, .. } => has_message(thread, message),
                    _ => false,
                });
                let caller = caller.expect("the message is nobody's");
                assert_eq!(caller.state.get(), State::AwaitingReply);
                let Waits::ForAnswer { label, message } = self.waits[caller.id] else {
                    unreachable!()
                };
                let whose = self.serves(caller.id).unwrap_or((caller.id, message));
                let has_time = self.threads[whose.0].left.get() > 0;
                self.serves[id] = has_time.then_some(whose);
                assert_eq!(thread.context.registers[LABEL].get(), label);
                assert!(thread.table.get().unwrap().slots().any(|slot| matches!(
                    slot.get().map(|capability| capability.object),
                    Some(Object::Reply(of)) if of.id == caller.id
                )));
                counts.received += 1;
                match (self.carries[caller.id].give, accept) {
                    (Some(give), Some(accept)) => {
                        assert!(is_copy(give, accept));
                        counts.came += 1;
                    }
                    (_, Some(accept)) => assert!(accept.get().is_none()),
                    _ => {}
                }
            }
            Waits::ForAnswer { .. }
                if status == Error::Gone as usize
                    && give.is_some_and(|give| give.to_copy().is_err()) =>
            {
                counts.lost += 1;
            }
            Waits::ForAnswer { .. } if status == Error::Gone as usize => counts.gone += 1,
            Waits::ForMessage if status == Error::Gone as usize => counts.receives_gone += 1,
            Waits::ForMessage if status == Error::SlotInUse as usize => counts.slots_in_use += 1,
            Waits::ForMessage if status == Error::Signalled as usize => {
                self.take_signals(thread);
                counts.signalled += 1;
            }
            Waits::ForSignals if status == 0 => {
                self.take_signals(thread);
                counts.waited += 1;
            }
            Waits::ForSignals if status == Error::Gone as usize => counts.waits_gone += 1,
            waits => panic!("status {status} for {waits:?}"),
        }
    }

    fn check(&mut self, took_away: bool, counts: &mut Counts) {
        self.check_turns(counts);
        let mut places = [0; THREADS];
        let mut put = |thread: &Thread, state| {
            assert_eq!(thread.state.get(), state);
            places[thread.id] += 1;
        };
        for core in &self.scheduler.cores {
            if let Some(thread) = core.running.get() {
                put(thread, State::Running);
            }
        }
        let queues = [
            (&self.scheduler.ready, false),
            (&self.scheduler.urgent, true),
        ];
        for (queue, urgent) in queues {
            for thread in queue.iter() {
                put(thread, State::Ready);
                assert_eq!(thread.urgent.get(), urgent);
            }
        }
        for endpoint in self.endpoints {
            let queues = [
                (&endpoint.callers, State::Calling),
                (&endpoint.receivers, State::Receiving),
            ];
            for (queue, state) in queues {
                for thread in queue.iter() {
                    put(thread, state);
                    let through = thread.through.get().unwrap().get().unwrap();
                    assert!(matches!(through.object,
                        Object::Endpoint(to, _) if std::ptr::eq(to, endpoint)));
                }
            }
            assert!(queues.iter().any(|(queue, _)| queue.first.get().is_none()));
            // Also by what somebody has put into the table of one that has ended.
            let receives = |slot: &Slot<'static>| is_to(slot, endpoint) && can_receive(slot);
            let mut tables = self
                .threads
                .iter()
                .map(|thread| thread.table.get().unwrap());
            let anybody_can_receive = tables.any(|table| table.slots().any(receives));
            assert!(
                anybody_can_receive || endpoint.callers.first.get().is_none(),
                "it waits forever"
            );
        }
        for thread in &self.threads {
            for slot in thread.table.get().unwrap().slots() {
                if let Some(Object::Reply(caller)) = slot.get().map(|capability| capability.object)
                {
                    put(caller, State::AwaitingReply);
                }
            }
        }
        for thread in &self.threads {
            if thread.state.get() == State::Waiting {
                let through = thread.through.get().unwrap().get().unwrap();
                let bound = thread.notification.get().unwrap();
                assert!(matches!(through.object,
                    Object::Notification(of) if std::ptr::eq(of, bound)));
                put(thread, State::Waiting);
            }
            if let Some(notification) = thread.notification.get() {
                assert_ne!(thread.state.get(), State::Ended);
                let (of, by) = notification.bound.get().unwrap();
                assert!(std::ptr::eq(of, *thread));
                assert!(matches!(by.get().unwrap().object,
                    Object::Notification(of) if std::ptr::eq(of, notification)));
                let waits = matches!(thread.state.get(), State::Receiving | State::Waiting);
                assert!(
                    !waits || notification.signals.get() == 0,
                    "it misses a signal"
                );
            }
        }
        for (irq, source) in self.irqs.iter().zip(self.plic.0.iter()) {
            assert_eq!(irq.bound.get().is_some(), source.enabled.get());
            for slot in irq.bound.get().iter().flat_map(|bound| bound.slots) {
                assert!(slot.get().is_some());
            }
        }
        for thread in &self.threads {
            let can_run = matches!(thread.state.get(), State::Ready | State::Running);
            assert!(can_run || !thread.urgent.get());
            assert!(!can_run || carries_nothing(thread));
            assert!(
                thread.state.get() == State::Calling || thread.carries.get().give.is_none(),
                "it gives twice"
            );
            let ended = usize::from(thread.state.get() == State::Ended);
            assert_eq!(places[thread.id] + ended, 1, "{:?}", thread.state.get());
        }
        let gone = |counts: &Counts| counts.gone + counts.receives_gone + counts.waits_gone;
        let before = gone(counts);
        for thread in self.threads.clone() {
            self.check_message(thread, counts);
        }
        assert!(took_away || gone(counts) == before);
        // Those taken in this step have been compared.
        for (notification, signals) in self.notifications.iter().zip(self.signals) {
            assert_eq!(notification.signals.get(), signals);
        }
    }
}

#[test]
fn loses_no_thread_and_no_message() {
    let mut counts = Counts::default();
    let mut random = Random(0x9e37_79b9_7f4a_7c15);
    for _ in 0..20_000 {
        let mut world = World::new();
        if random.below(2) == 0 {
            world.leave_one_receiver();
        }
        for _ in 0..500 {
            let enabled = |world: &World| world.plic.0.iter().filter(|of| of.enabled.get()).count();
            let before = enabled(&world);
            let mut took_away = false;
            if world.scheduler.running().is_some() {
                took_away = world.step(&mut random, &mut counts);
            } else if !world.scheduler.can_be_woken() && world.scheduler.others_sleep() {
                counts.stuck += 1;
                break;
            }
            counts.released += usize::from(enabled(&world) < before);
            world.check(took_away, &mut counts);
            world.interrupts(&mut random, &mut counts);
            world.check(false, &mut counts);
        }
    }
    // Or this tests less than it is to.
    let Counts {
        answered,
        gone,
        received,
        receives_gone,
        slots_in_use,
        stuck,
        signalled,
        given,
        waited,
        waits_gone,
        released,
        interrupted,
        limited,
        woken,
        left_to_sleeper,
        hurried,
        went_on,
        closed,
        came,
        came_back,
        lost,
    } = counts;
    for count in [
        answered,
        gone,
        received,
        receives_gone,
        slots_in_use,
        stuck,
        signalled,
        given,
        waited,
        waits_gone,
        released,
        interrupted,
        limited,
        woken,
        left_to_sleeper,
        hurried,
        went_on,
        closed,
        came,
        came_back,
        lost,
    ] {
        assert!(count > 100, "{counts:?}");
    }
}

/// Two that call each other share a turn, so that a third gets its own.
#[test]
fn shares_a_turn() {
    let world = World::new();
    let scheduler = world.scheduler;
    let state = || {
        let left = scheduler.deadline() - scheduler.core().time.get();
        (scheduler.running().unwrap().id, left)
    };
    let [server, client] = [0, 1].map(|id| {
        let slot = world.threads[id].table.get().unwrap().slot(1).unwrap();
        (slot, world.threads[id])
    });
    let reply = server.1.table.get().unwrap().slot(9).unwrap();
    let endpoint = world.endpoints[0];
    assert_eq!(state(), (0, TURN));
    scheduler.receive(server.0, endpoint, reply, None).unwrap();
    assert_eq!(state(), (1, TURN));
    for i in 1..4 {
        scheduler
            .call(client.0, endpoint, 10, Carries::NOTHING)
            .unwrap();
        scheduler.clock(i * 100);
        assert_eq!(state(), (0, TURN - i * 100));
        scheduler
            .reply_and_receive(reply, client.1, server.0, endpoint, Carries::NOTHING)
            .unwrap();
        assert_eq!(state(), (1, TURN - i * 100));
    }
    scheduler.end_turn();
    assert_eq!(state(), (2, TURN));
    scheduler.end_turn();
    scheduler.end_turn();
    assert_eq!(state(), (1, TURN));
    assert_eq!(scheduler.start(world.threads[3]), Err(Error::BadArgument));
}

/// A program that is interrupted has the rest of its turn, and the driver at most its share.
#[test]
fn interrupts_a_turn() {
    let world = World::new();
    let scheduler = world.scheduler;
    let running = || scheduler.running().unwrap().id;
    let mut now = 0;
    let mut pass = |time: usize| {
        now += time;
        scheduler.clock(now);
        scheduler.schedule();
    };
    let left = || scheduler.deadline() - scheduler.core().time.get();
    let slot = |number| world.threads[0].table.get().unwrap().slot(number).unwrap();
    let (notification, irq) = (world.notifications[0], world.irqs[0]);
    let slots = [slot(IRQS), slot(NOTIFICATIONS)];
    scheduler.bind_thread(slots[1], notification).unwrap();
    scheduler.bind_irq(irq, notification, 1, slots).unwrap();
    let wait = || scheduler.wait_for_signals(slots[1], notification);
    assert_eq!(wait(), Ok(None));
    assert_eq!((running(), left()), (1, TURN));

    pass(TURN / 4);
    scheduler.interrupt(0);
    pass(0);
    assert_eq!((running(), left()), (0, SHARE));
    pass(SHARE / 2);
    assert_eq!(wait(), Ok(None));
    assert_eq!((running(), left()), (1, TURN - TURN / 4));

    // The rest of its share, and then not before the next period.
    scheduler.interrupt(0);
    pass(0);
    assert_eq!((running(), left()), (0, SHARE / 2));
    pass(SHARE / 2);
    assert_eq!((running(), left()), (1, SHARE));
    pass(SHARE);
    assert_eq!((running(), left()), (0, SHARE));
    // It has its signal, and waits for the next.
    assert_eq!(wait(), Ok(None));
    assert_eq!((running(), left()), (1, TURN - TURN / 4 - SHARE));

    // A timer does not interrupt.
    scheduler.set_timer(notification, scheduler.core().time.get() + 1);
    pass(1);
    scheduler.expire(scheduler.core().time.get());
    pass(0);
    assert_eq!(running(), 1);
    // But an interrupt gets it out of the ready queue.
    scheduler.interrupt(0);
    pass(0);
    assert_eq!(running(), 0);
    assert_eq!(wait(), Ok(Some(1)));
    assert_eq!(wait(), Ok(None));
    let rest = left();
    pass(rest);
    assert_eq!((running(), left()), (2, TURN));
}

/// The caller that an urgent driver answers goes on with its own turn, and not in that of whoever
/// was interrupted.
#[test]
fn answers_while_urgent() {
    let world = World::new();
    let scheduler = world.scheduler;
    let running = || scheduler.running().unwrap().id;
    let slot = |id: usize, number| world.threads[id].table.get().unwrap().slot(number).unwrap();
    let endpoint = world.endpoints[0];
    let slots = [slot(0, IRQS), slot(0, NOTIFICATIONS)];
    let notification = world.notifications[0];
    scheduler.bind_thread(slots[1], notification).unwrap();
    scheduler
        .bind_irq(world.irqs[0], notification, 1, slots)
        .unwrap();
    let receive = |reply| scheduler.receive(slot(0, 1), endpoint, slot(0, reply), None);
    receive(9).unwrap();
    // It has the message, and waits for its device before it answers.
    scheduler
        .call(slot(1, 1), endpoint, 10, Carries::NOTHING)
        .unwrap();
    receive(10).unwrap();
    assert_eq!(running(), 2);
    scheduler.clock(TURN / 4);
    scheduler.interrupt(0);
    scheduler.schedule();
    assert_eq!(running(), 0);
    scheduler
        .reply_and_receive(
            slot(0, 9),
            world.threads[1],
            slot(0, 1),
            endpoint,
            Carries::NOTHING,
        )
        .unwrap();
    // It has used nothing yet.
    assert_eq!((running(), scheduler.deadline()), (1, TURN / 4 + TURN));
    scheduler.clock(scheduler.deadline());
    scheduler.schedule();
    let left = scheduler.deadline() - scheduler.core().time.get();
    assert_eq!((running(), left), (2, TURN - TURN / 4));
}

/// While no program is ready, an urgent thread uses up nothing.
#[test]
fn has_no_limit_when_alone() {
    let world = World::new();
    let scheduler = world.scheduler;
    let table = world.threads[0].table.get().unwrap();
    let slots = [IRQS, NOTIFICATIONS].map(|number| table.slot(number).unwrap());
    let (notification, other) = (world.notifications[0], world.notifications[1]);
    scheduler.bind_thread(slots[1], notification).unwrap();
    scheduler
        .bind_irq(world.irqs[0], notification, 1, slots)
        .unwrap();
    let wait = |slot, notification| scheduler.wait_for_signals(slot, notification).unwrap();
    wait(slots[1], notification);
    let by = world.threads[1]
        .table
        .get()
        .unwrap()
        .slot(NOTIFICATIONS + 1)
        .unwrap();
    scheduler.bind_thread(by, other).unwrap();
    scheduler.set_timer(other, SHARE + SHARE / 2);
    wait(by, other);
    scheduler.exit();
    scheduler.exit();
    assert!(scheduler.running().is_none());

    scheduler.interrupt(0);
    scheduler.schedule();
    // To see whether another core has made somebody ready.
    assert_eq!(scheduler.deadline(), SHARE);
    scheduler.clock(SHARE);
    scheduler.schedule();
    assert_eq!(scheduler.deadline(), SHARE + SHARE / 2);
    scheduler.clock(scheduler.deadline());
    scheduler.expire(scheduler.core().time.get());
    scheduler.schedule();
    assert_eq!(scheduler.running().unwrap().id, 0);
    // The period's end, as the share is still whole.
    assert_eq!(scheduler.deadline(), PERIOD);
}

/// A client whose driver is interrupted has the rest of its turn, and never more, however often it
/// calls, and also if the driver has used up its share when it does.
#[test]
fn leaves_the_turn_to_the_client() {
    for used_up in [false, true] {
        let world = World::new();
        let scheduler = world.scheduler;
        let running = || scheduler.running().unwrap().id;
        let slot = |id: usize, number| world.threads[id].table.get().unwrap().slot(number).unwrap();
        let endpoint = world.endpoints[0];
        let slots = [slot(0, IRQS), slot(0, NOTIFICATIONS)];
        let notification = world.notifications[0];
        scheduler.bind_thread(slots[1], notification).unwrap();
        scheduler
            .bind_irq(world.irqs[0], notification, 1, slots)
            .unwrap();
        let pass = |time: usize| {
            scheduler.clock(scheduler.core().time.get() + time);
            scheduler.schedule();
        };
        let (by, reply) = (slot(0, 1), slot(0, 9));
        scheduler.receive(by, endpoint, reply, None).unwrap();
        // The others are to run in turn, but for the time that urgent threads take.
        let mut had = [0; THREADS];
        while had[1] < TURN {
            assert_eq!(running(), 1);
            pass(TURN / 100);
            had[1] += TURN / 100;
            if had[1] == TURN {
                break;
            }
            if used_up {
                scheduler.interrupt(0);
                scheduler.schedule();
                while running() == 0 {
                    pass(SHARE / 4);
                }
                // The driver waits for the next period, and so does the client for it.
                scheduler
                    .call(slot(1, 1), endpoint, 10, Carries::NOTHING)
                    .unwrap();
                while running() != 0 {
                    let time = scheduler.deadline() - scheduler.core().time.get();
                    had[running()] += time;
                    pass(time);
                }
                scheduler.receive(by, endpoint, reply, None).unwrap();
            } else {
                scheduler
                    .call(slot(1, 1), endpoint, 10, Carries::NOTHING)
                    .unwrap();
                scheduler.interrupt(0);
            }
            assert_eq!(running(), 0);
            pass(SHARE / 100);
            scheduler
                .reply_and_receive(reply, world.threads[1], by, endpoint, Carries::NOTHING)
                .unwrap();
            if running() == 0 {
                scheduler.receive(by, endpoint, reply, None).unwrap();
            }
        }
        // The next is whoever has waited, and it has a whole turn less what it has had.
        assert_eq!(running(), 2);
        assert_eq!(had[1], TURN);
    }
}

/// What an interrupt began goes on in the thread that the driver tells of it, in the same share. One
/// that is not urgent does not make others so.
#[test]
fn hands_on_that_it_is_urgent() {
    let world = World::new();
    let scheduler = world.scheduler;
    let running = || scheduler.running().unwrap().id;
    let [driver, server] = world.notifications;
    let slot = |id: usize, number| world.threads[id].table.get().unwrap().slot(number).unwrap();
    let slots = [slot(0, IRQS), slot(0, NOTIFICATIONS)];
    scheduler.bind_thread(slots[1], driver).unwrap();
    scheduler.bind_irq(world.irqs[0], driver, 1, slots).unwrap();
    let wait_0 = || scheduler.wait_for_signals(slots[1], driver);
    assert_eq!(wait_0(), Ok(None));
    let by = slot(1, NOTIFICATIONS + 1);
    scheduler.bind_thread(by, server).unwrap();
    assert_eq!(scheduler.wait_for_signals(by, server), Ok(None));
    assert_eq!(running(), 2);

    scheduler.interrupt(0);
    scheduler.schedule();
    assert_eq!(running(), 0);
    scheduler.clock(SHARE / 4);
    scheduler.give_signals(server, 2).unwrap();
    scheduler.schedule();
    assert_eq!(running(), 0);
    assert_eq!(wait_0(), Ok(None));
    // Before those that were ready, and only for the rest of the share.
    assert_eq!((running(), scheduler.deadline()), (1, SHARE));
    assert_eq!(scheduler.wait_for_signals(by, server), Ok(None));

    assert_eq!(running(), 2);
    scheduler.give_signals(server, 2).unwrap();
    scheduler.schedule();
    assert_eq!(running(), 2);
    for wrong in [0, TIMER, TIMER | 1] {
        let given = scheduler.give_signals(server, wrong);
        assert_eq!(given, Err(Error::BadArgument));
    }
}

/// Or any program could get ahead of others.
#[test]
fn is_not_urgent_for_a_timer() {
    let world = World::new();
    let scheduler = world.scheduler;
    let notification = world.notifications[0];
    let slot = world.threads[0]
        .table
        .get()
        .unwrap()
        .slot(NOTIFICATIONS)
        .unwrap();
    scheduler.bind_thread(slot, notification).unwrap();
    scheduler.set_timer(notification, SHARE);
    scheduler.clock(SHARE);
    scheduler.expire(SHARE);
    scheduler.schedule();
    assert_eq!(scheduler.running().unwrap().id, 0);
    scheduler.clock(TURN);
    scheduler.schedule();
    assert_eq!(scheduler.running().unwrap().id, 1);
}

/// A call ends once nobody can receive it any more, and not while anybody can.
#[test]
fn does_not_wait_for_who_has_ended() {
    // Whether another thread that lives can receive too.
    for another in [false, true] {
        let world = World::new();
        let scheduler = world.scheduler;
        let slot = |id: usize, number| world.threads[id].table.get().unwrap().slot(number).unwrap();
        let running = || scheduler.running().unwrap().id;
        let endpoint = world.endpoints[0];
        // Thread 0 is the server. The others may only call, but for the last if so.
        for id in 1..THREADS {
            scheduler.delete(slot(id, 1)).unwrap();
            let rights = match another && id == THREADS - 1 {
                true => right::SEND | right::RECEIVE,
                false => right::SEND,
            };
            slot(0, 1).copy_to(slot(id, 1), rights).unwrap();
        }
        while running() != 1 {
            scheduler.end_turn();
        }
        scheduler
            .call(slot(1, 1), endpoint, 0, Carries::NOTHING)
            .unwrap();
        while running() != 0 {
            scheduler.end_turn();
        }
        scheduler.exit();

        let caller = world.threads[1];
        let status = |thread: &Thread| thread.context.registers[A0].get();
        if another {
            assert_eq!(caller.state.get(), State::Calling);
            while running() != THREADS - 1 {
                scheduler.end_turn();
            }
            let last = world.threads[THREADS - 1];
            scheduler
                .receive(slot(last.id, 1), endpoint, slot(last.id, 9), None)
                .unwrap();
            assert_eq!((running(), status(last)), (last.id, 0));
            scheduler.reply(slot(last.id, 9), caller, None).unwrap();
            assert_eq!(status(caller), 0);
            scheduler.delete(slot(last.id, 1)).unwrap();
        } else {
            assert_eq!(caller.state.get(), State::Ready);
            assert_eq!(status(caller), Error::Gone as usize);
        }
        // Nor does a later one.
        while running() != 2 {
            scheduler.end_turn();
        }
        let called = scheduler.call(slot(2, 1), endpoint, 0, Carries::NOTHING);
        assert_eq!(called, Err(Error::Gone));
        assert_eq!(running(), 2);
    }
}

/// What becomes of a capability in a message when a slot is not as it was named.
#[test]
fn carries_capabilities() {
    let world = World::new();
    let scheduler = world.scheduler;
    let slot = |id: usize, number| world.threads[id].table.get().unwrap().slot(number).unwrap();
    let running = || scheduler.running().unwrap().id;
    let run = |id| {
        while running() != id {
            scheduler.end_turn();
        }
    };
    let status = |id: usize| world.threads[id].context.registers[A0].get();
    let endpoint = world.endpoints[0];
    let signals = slot(3, NOTIFICATIONS);
    let carries = |give, accept| Carries { give, accept };
    let call = |id, carries| scheduler.call(slot(id, 1), endpoint, 0, carries);
    let receive = |accept| scheduler.receive(slot(0, 1), endpoint, slot(0, 9), accept);

    // Nothing is sent with slots that cannot be. Thread 0 receives, and the others call.
    run(1);
    let empty = Some(slot(1, 10));
    assert_eq!(call(1, carries(empty, None)), Err(Error::BadSlot));
    let in_use = Some(slot(1, NOTIFICATIONS));
    assert_eq!(call(1, carries(None, in_use)), Err(Error::SlotInUse));
    assert_eq!(call(1, carries(in_use, in_use)), Err(Error::SlotInUse));
    assert_eq!(running(), 1);

    // What is given goes while the call waits, so the next one gets through.
    signals.copy_to(slot(1, 10), !0).unwrap();
    call(1, carries(empty, None)).unwrap();
    run(2);
    call(2, carries(Some(slot(2, NOTIFICATIONS)), Some(slot(2, 10)))).unwrap();
    scheduler.delete(slot(1, 10)).unwrap();
    run(0);
    assert_eq!(receive(Some(slot(0, 9))), Err(Error::BadArgument));
    let accept = slot(0, 10);
    assert_eq!(receive(Some(slot(0, 1))), Err(Error::SlotInUse));
    receive(Some(accept)).unwrap();
    assert_eq!((running(), status(1)), (0, Error::Gone as usize));
    assert!(is_copy(slot(2, NOTIFICATIONS), accept));

    // An answer without what somebody else keeps out, and one that cannot be given is none.
    let client = world.threads[2];
    let reply = slot(0, 9);
    let answer = |give| scheduler.reply(reply, client, give);
    assert_eq!(answer(Some(reply)), Err(Error::BadArgument));
    assert_eq!(answer(Some(slot(0, 11))), Err(Error::BadSlot));
    assert_eq!(client.state.get(), State::AwaitingReply);
    signals.copy_to(slot(2, 10), !0).unwrap();
    answer(Some(slot(0, 1))).unwrap();
    assert_eq!(status(2), 0);
    assert!(is_copy(signals, slot(2, 10)));

    // Who gave it can take it back.
    let from = slot(2, NOTIFICATIONS);
    assert_eq!(scheduler.revoke(from, || false), Ok(true));
    assert!(accept.get().is_none() && from.get().is_some());

    // The slot of one that receives is filled, so the message is for the next.
    run(0);
    receive(Some(accept)).unwrap();
    run(3);
    let mine = [1, 9, 10].map(|number| slot(3, number));
    scheduler
        .receive(mine[0], endpoint, mine[1], Some(mine[2]))
        .unwrap();
    signals.copy_to(accept, !0).unwrap();
    run(1);
    call(1, carries(in_use, None)).unwrap();
    assert_eq!((running(), status(3)), (3, 0));
    assert_eq!(status(0), Error::SlotInUse as usize);
    assert!(is_copy(slot(1, NOTIFICATIONS), mine[2]));

    // It named no slot for the answer, which comes anyway.
    let caller = world.threads[1];
    scheduler.reply(mine[1], caller, Some(mine[0])).unwrap();
    assert_eq!(status(1), 0);
    assert!(carries_nothing(caller));
}

/// Two threads run at once, a third gets the core of whoever has had its turn, and a core sleeps only
/// while nobody is ready.
#[test]
fn runs_on_two_cores() {
    let world = World::new();
    let scheduler = world.scheduler;
    let on = |core: usize| world.plic.1.set(core);
    let running = || scheduler.running().map(|thread| thread.id);
    // The other has not come yet.
    assert_eq!((running(), scheduler.core_to_wake()), (Some(0), None));
    assert!(scheduler.others_sleep());
    on(1);
    scheduler.clock(0);
    scheduler.schedule();
    assert_eq!(running(), Some(1));
    scheduler.clock(TURN);
    scheduler.schedule();
    assert_eq!(running(), Some(2));
    on(0);
    assert!(!scheduler.others_sleep());
    scheduler.clock(TURN);
    scheduler.schedule();
    assert_eq!(running(), Some(3));
    // 0 and 1 are left, and get a new turn.
    for (core, thread) in [(1, 1), (0, 0)] {
        on(core);
        scheduler.exit();
        assert_eq!((running(), scheduler.core_to_wake()), (Some(thread), None));
        assert_eq!(scheduler.deadline(), 2 * TURN);
    }

    // Alone, one goes on, but looks after each turn whether somebody has come.
    on(1);
    let slot = |id: usize, number| world.threads[id].table.get().unwrap().slot(number).unwrap();
    let (endpoint, reply) = (world.endpoints[0], slot(1, 9));
    (scheduler.receive(slot(1, 1), endpoint, reply, None)).unwrap();
    assert_eq!(running(), None);
    scheduler.sleep();
    on(0);
    assert!(scheduler.others_sleep());
    scheduler.clock(2 * TURN);
    scheduler.schedule();
    assert_eq!((running(), scheduler.deadline()), (Some(0), 3 * TURN));
    assert_eq!(scheduler.core_to_wake(), None);
    // Who receives a message runs where the caller did, and the caller where there is room.
    (scheduler.call(slot(0, 1), endpoint, 0, Carries::NOTHING)).unwrap();
    assert_eq!((running(), scheduler.core_to_wake()), (Some(1), None));
    scheduler.reply(reply, world.threads[0], None).unwrap();
    assert_eq!((running(), scheduler.core_to_wake()), (Some(1), Some(1)));
    // It is on its way.
    assert_eq!(scheduler.core_to_wake(), None);
    assert!(!scheduler.others_sleep());
    on(1);
    scheduler.clock(2 * TURN);
    scheduler.schedule();
    assert_eq!(running(), Some(0));
}

/// It gets a core that sleeps, or that of a program, and if neither has any of its share left, the
/// first where a period begins.
#[test]
fn finds_a_core_for_an_urgent_one() {
    for sleeps in [false, true] {
        let world = World::new();
        let scheduler = world.scheduler;
        let on = |core: usize| {
            world.plic.1.set(core);
            scheduler.clock(
                scheduler
                    .cores
                    .iter()
                    .map(|of| of.time.get())
                    .max()
                    .unwrap(),
            );
            scheduler.schedule();
        };
        let running = || scheduler.running().map(|thread| thread.id);
        let slot = |id: usize, number| world.threads[id].table.get().unwrap().slot(number).unwrap();
        // Both notifications are of drivers, 0 and 1, and the programs are 2 and 3.
        for id in 0..2 {
            assert_eq!(running(), Some(id));
            let by = slot(id, NOTIFICATIONS + id);
            let notification = world.notifications[id];
            scheduler.bind_thread(by, notification).unwrap();
            let slots = [slot(id, IRQS + id), by];
            (scheduler.bind_irq(world.irqs[id], notification, 1, slots)).unwrap();
            assert_eq!(scheduler.wait_for_signals(by, notification), Ok(None));
        }
        assert_eq!(running(), Some(2));
        on(1);
        assert_eq!(running(), Some(3));
        if sleeps {
            scheduler.exit();
            scheduler.sleep();
        }

        on(0);
        scheduler.interrupt(0);
        scheduler.schedule();
        if sleeps {
            assert_eq!((running(), scheduler.core_to_wake()), (Some(2), Some(1)));
            // There is nothing left for this core to do about it.
            assert_eq!(scheduler.deadline(), TURN);
            on(1);
            assert_eq!((running(), scheduler.core_to_wake()), (Some(0), None));
            continue;
        }
        assert_eq!((running(), scheduler.core_to_wake()), (Some(0), None));
        // The second goes where the other program is.
        scheduler.interrupt(1);
        scheduler.schedule();
        assert_eq!((running(), scheduler.core_to_wake()), (Some(0), Some(1)));
        on(1);
        assert_eq!((running(), scheduler.core_to_wake()), (Some(1), None));
        assert_eq!(scheduler.deadline(), SHARE);

        // Each core has the limit for itself.
        scheduler.clock(SHARE);
        scheduler.schedule();
        assert_eq!(running(), Some(3));
        assert_eq!(scheduler.deadline(), PERIOD);
        on(0);
        assert_eq!((running(), scheduler.core_to_wake()), (Some(2), None));
        assert_eq!(scheduler.deadline(), PERIOD);
        scheduler.clock(PERIOD);
        scheduler.schedule();
        assert_eq!((running(), scheduler.core_to_wake()), (Some(1), Some(1)));
        on(1);
        assert_eq!(running(), Some(0));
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
