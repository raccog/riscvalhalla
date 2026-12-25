//! Has threads do random things, and checks after each that all are where they should be, and that
//! each call ends with its own answer or with `Gone`. Signals are not lost either, nor are the
//! interrupts of a device whose driver has gone.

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

#[derive(Default, Clone)]
struct Plic(Rc<[Source; SOURCES]>);

impl Hardware for Plic {
    fn unmap(&self, _: Frame) {
        unreachable!("there are no frames")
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
    waited: usize,
    waits_gone: usize,
    released: usize,
    /// Turns that an urgent thread interrupted, and times that those had used up their share.
    interrupted: usize,
    limited: usize,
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
    /// By how much urgent threads have had more than half of any time in which others were ready.
    excess: usize,
    threads: Vec<&'static Thread<'static>>,
    endpoints: [&'static Endpoint<'static>; 2],
    waits: [Waits; THREADS],
    messages: usize,
}

fn leak<T>(value: T) -> &'static T {
    Box::leak(Box::new(value))
}

fn new_thread(id: usize) -> &'static Thread<'static> {
    let context = Context {
        registers: [const { Cell::new(0) }; 32],
        pc: Cell::new(0),
        status: Cell::new(0),
        kernel_sp: 0,
        kernel_tp: 0,
    };
    leak(Thread::new(id, 0, leak(Table::EMPTY), context))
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
            excess: 0,
            threads: (0..THREADS).map(new_thread).collect(),
            endpoints: [leak(Endpoint::new()), leak(Endpoint::new())],
            waits: [Waits::No; THREADS],
            messages: 0,
        };
        for (i, endpoint) in world.endpoints.iter().enumerate() {
            let slot = world.threads[0].table.slot(i + 1).unwrap();
            let capability = Capability {
                object: Object::Endpoint(endpoint, 0),
                rights: 0xff,
            };
            slot.create(capability).unwrap();
            for thread in &world.threads[1..] {
                let to = thread.table.slot(i + 1).unwrap();
                slot.label_to(to, 0xff, thread.id * 10 + i).unwrap();
            }
        }
        let share = |number: usize, object| {
            let slot = world.threads[0].table.slot(number).unwrap();
            let rights = 0xff;
            slot.create(Capability { object, rights }).unwrap();
            for thread in &world.threads[1..] {
                slot.copy_to(thread.table.slot(number).unwrap(), 0xff)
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

    fn slot(&self, random: &mut Random) -> &'static Slot<'static> {
        let table = self.threads[random.below(THREADS)].table;
        table.slot(1 + random.below(SLOTS - 1)).unwrap()
    }

    /// One system call of the running thread, or the end of its turn. Returns whether it may have
    /// taken capabilities away.
    fn step(&mut self, random: &mut Random, counts: &mut Counts) -> bool {
        let scheduler = self.scheduler;
        let me = scheduler.running().unwrap();
        let own = |random: &mut Random| me.table.slot(1 + random.below(SLOTS - 1)).unwrap();
        let (a, b) = (own(random), own(random));
        let object = a.get().map(|capability| capability.object);
        match (random.below(100), object) {
            (0..60, Some(Object::Endpoint(endpoint, label))) => {
                self.messages += 1000;
                if random.below(2) == 0 {
                    set_message(me, self.messages);
                    self.waits[me.id] = Waits::ForAnswer {
                        message: self.messages,
                        label,
                    };
                    scheduler.call(a, endpoint, label);
                } else {
                    self.receive(counts, |_| scheduler.receive(a, endpoint, b));
                }
            }
            (0..60, Some(Object::Reply(caller))) => {
                let Waits::ForAnswer { message, .. } = self.waits[caller.id] else {
                    panic!("nobody waits for this answer");
                };
                set_message(me, answer_to(message));
                match b.get().map(|capability| capability.object) {
                    Some(Object::Endpoint(endpoint, _)) => self.receive(counts, |_| {
                        scheduler.reply_and_receive(a, caller, b, endpoint);
                        Ok(())
                    }),
                    _ => {
                        scheduler.reply(a, caller);
                        me.set_result(Ok(0));
                    }
                }
            }
            (0..60, Some(Object::Notification(notification))) => {
                match random.below(4) {
                    0 | 1 => {
                        let bound = scheduler.bind_thread(a, notification);
                        assert!(matches!(bound, Ok(()) | Err(Error::SlotInUse)));
                    }
                    2 => {
                        let time = self.time + random.below(4 * PERIOD);
                        let same = |of: &&Notification<'static>| std::ptr::eq(*of, notification);
                        self.timers[self.notifications.iter().position(same).unwrap()] = time;
                        scheduler.set_timer(notification, time);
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
                let copied = a.copy_to(to, 0xff);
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
                return true;
            }
            _ => scheduler.end_turn(),
        }
        false
    }

    /// What comes from outside. The kernel looks at that at each trap.
    fn interrupts(&mut self, random: &mut Random, counts: &mut Counts) {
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
        for (number, source) in plic.0.iter().enumerate() {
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
        counts.interrupted += usize::from(self.scheduler.interrupted.get());
        counts.limited += usize::from(is_urgent(ran) && runs.is_some() && !is_urgent(runs));
        let nobody_can = |queue: &Queue| queue.first.get().is_none();
        let nobody_can = nobody_can(&self.scheduler.ready) && nobody_can(&self.scheduler.urgent);
        assert!(runs.is_some() || nobody_can);
        // An urgent one waits only for the limit.
        let urgent_waits = self.scheduler.urgent.first.get().is_some();
        assert!(is_urgent(runs) || !urgent_waits || !self.scheduler.has_share());
    }

    /// Until the next trap, which comes at the deadline or before.
    fn let_time_pass(&mut self, random: &mut Random, counts: &Counts) {
        let scheduler = self.scheduler;
        let until = (scheduler.deadline().saturating_sub(self.time)).min(2 * TURN);
        let mut elapsed = match random.below(4) {
            0 => until,
            1 => random.below(until + 1),
            _ => random.below(until.min(SHARE / 10) + 1),
        };
        // The kernel takes some time too.
        elapsed += random.below(LATE);
        self.time += elapsed;
        let urgent = scheduler
            .running()
            .is_some_and(|thread| thread.urgent.get());
        if !urgent {
            self.excess = self.excess.saturating_sub(elapsed);
        } else if scheduler.ready.first.get().is_some() {
            self.excess += elapsed;
            // Twice what they have more than half, as they can have the end of one period and the
            // start of the next.
            assert!(
                self.excess <= 2 * SHARE + 40 * LATE,
                "{} {counts:?}",
                self.excess
            );
        } else {
            self.excess = 0;
        }
        scheduler.clock(self.time);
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
        match std::mem::replace(&mut self.waits[id], Waits::No) {
            Waits::ForAnswer { message, .. } if status == 0 => {
                assert!(has_message(thread, answer_to(message)));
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
                let Waits::ForAnswer { label, .. } = self.waits[caller.id] else {
                    unreachable!()
                };
                assert_eq!(thread.context.registers[LABEL].get(), label);
                assert!(thread.table.slots().any(|slot| matches!(
                    slot.get().map(|capability| capability.object),
                    Some(Object::Reply(of)) if of.id == caller.id
                )));
                counts.received += 1;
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
        let ready = self.scheduler.ready.first.get();
        assert!(!self.scheduler.interrupted.get() || ready.is_some());
        let mut places = [0; THREADS];
        let mut put = |thread: &Thread, state| {
            assert_eq!(thread.state.get(), state);
            places[thread.id] += 1;
        };
        if let Some(thread) = self.scheduler.running() {
            put(thread, State::Running);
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
        }
        for thread in &self.threads {
            for slot in thread.table.slots() {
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
        for _ in 0..500 {
            let enabled = |world: &World| world.plic.0.iter().filter(|of| of.enabled.get()).count();
            let before = enabled(&world);
            let mut took_away = false;
            if world.scheduler.running().is_some() {
                took_away = world.step(&mut random, &mut counts);
            } else if !world.scheduler.can_be_woken() {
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
        waited,
        waits_gone,
        released,
        interrupted,
        limited,
    } = counts;
    for count in [
        answered,
        gone,
        received,
        receives_gone,
        slots_in_use,
        stuck,
        signalled,
        waited,
        waits_gone,
        released,
        interrupted,
        limited,
    ] {
        assert!(count > 100, "{counts:?}");
    }
}

/// Two that call each other share a turn, so that a third gets its own.
#[test]
fn shares_a_turn() {
    let world = World::new();
    let scheduler = world.scheduler;
    let running = || scheduler.running().unwrap().id;
    let [server, client] = [0, 1].map(|id| {
        let slot = world.threads[id].table.slot(1).unwrap();
        (slot, world.threads[id])
    });
    let reply = server.1.table.slot(9).unwrap();
    let endpoint = world.endpoints[0];
    assert_eq!((running(), scheduler.turns()), (0, 1));
    scheduler.receive(server.0, endpoint, reply).unwrap();
    assert_eq!((running(), scheduler.turns()), (1, 2));
    for _ in 0..3 {
        scheduler.call(client.0, endpoint, 10);
        assert_eq!((running(), scheduler.turns()), (0, 2));
        scheduler.reply_and_receive(reply, client.1, server.0, endpoint);
        assert_eq!((running(), scheduler.turns()), (1, 2));
    }
    scheduler.end_turn();
    assert_eq!((running(), scheduler.turns()), (2, 3));
    scheduler.end_turn();
    scheduler.end_turn();
    assert_eq!((running(), scheduler.turns()), (1, 5));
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
    let left = || scheduler.deadline() - scheduler.time.get();
    let slot = |number| world.threads[0].table.slot(number).unwrap();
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
    scheduler.set_timer(notification, scheduler.time.get() + 1);
    pass(1);
    scheduler.expire(scheduler.time.get());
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

/// The caller that an urgent driver answers gets a turn of its own, and not that of whoever was
/// interrupted.
#[test]
fn answers_while_urgent() {
    let world = World::new();
    let scheduler = world.scheduler;
    let running = || scheduler.running().unwrap().id;
    let slot = |id: usize, number| world.threads[id].table.slot(number).unwrap();
    let endpoint = world.endpoints[0];
    let slots = [slot(0, IRQS), slot(0, NOTIFICATIONS)];
    let notification = world.notifications[0];
    scheduler.bind_thread(slots[1], notification).unwrap();
    scheduler
        .bind_irq(world.irqs[0], notification, 1, slots)
        .unwrap();
    let receive = |reply| scheduler.receive(slot(0, 1), endpoint, slot(0, reply));
    receive(9).unwrap();
    // It has the message, and waits for its device before it answers.
    scheduler.call(slot(1, 1), endpoint, 10);
    receive(10).unwrap();
    assert_eq!(running(), 2);
    scheduler.clock(TURN / 4);
    scheduler.interrupt(0);
    scheduler.schedule();
    assert_eq!(running(), 0);
    scheduler.reply_and_receive(slot(0, 9), world.threads[1], slot(0, 1), endpoint);
    assert_eq!(running(), 2);
    assert_eq!(scheduler.deadline(), TURN);
}

/// While no program is ready, an urgent thread uses up nothing.
#[test]
fn has_no_limit_when_alone() {
    let world = World::new();
    let scheduler = world.scheduler;
    let table = world.threads[0].table;
    let slots = [IRQS, NOTIFICATIONS].map(|number| table.slot(number).unwrap());
    let (notification, other) = (world.notifications[0], world.notifications[1]);
    scheduler.bind_thread(slots[1], notification).unwrap();
    scheduler
        .bind_irq(world.irqs[0], notification, 1, slots)
        .unwrap();
    let wait = |slot, notification| scheduler.wait_for_signals(slot, notification).unwrap();
    wait(slots[1], notification);
    let by = world.threads[1].table.slot(NOTIFICATIONS + 1).unwrap();
    scheduler.bind_thread(by, other).unwrap();
    scheduler.set_timer(other, SHARE + SHARE / 2);
    wait(by, other);
    scheduler.exit();
    scheduler.exit();
    assert!(scheduler.running().is_none());

    scheduler.interrupt(0);
    scheduler.schedule();
    assert_eq!(scheduler.deadline(), SHARE + SHARE / 2);
    scheduler.clock(scheduler.deadline());
    scheduler.expire(scheduler.time.get());
    scheduler.schedule();
    assert_eq!(scheduler.running().unwrap().id, 0);
    // The period's end, as the share is still whole.
    assert_eq!(scheduler.deadline(), PERIOD);
}
