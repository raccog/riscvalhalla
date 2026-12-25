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
                        let time = self.time + random.below(40);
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
        self.time += 1;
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
        self.scheduler.schedule();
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
        let mut places = [0; THREADS];
        let mut put = |thread: &Thread, state| {
            assert_eq!(thread.state.get(), state);
            places[thread.id] += 1;
        };
        if let Some(thread) = self.scheduler.running() {
            put(thread, State::Running);
        }
        self.scheduler
            .ready
            .iter()
            .for_each(|thread| put(thread, State::Ready));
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
