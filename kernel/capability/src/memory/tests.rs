//! Has threads make objects of memory and take it back at random, with real memory that is used
//! again. After each step, what is destroyed is overwritten, and nothing may refer to it. Two cores
//! do so in turn, and one leaves a thread that the other destroys before that is gone.

extern crate std;

use std::boxed::Box;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use std::vec::Vec;

use super::*;
use crate::SLOTS;
use crate::thread::{CORES, Carries};

const PAGE: usize = Frame::PAGE;
/// So few that they run out.
const PAGES: usize = 60;

#[derive(Default)]
struct State {
    /// The number of the arena's first page.
    first: usize,
    /// The pages of frames, by the number of the address space, and the address there.
    mapped: BTreeSet<(usize, usize)>,
    left: usize,
    cleared: usize,
    /// Which one is in the kernel, and whether it had the other leave its thread.
    core: usize,
    stopped: bool,
}

#[derive(Default, Clone)]
struct Machine(Rc<RefCell<State>>);

fn words(page: usize) -> &'static [Cell<usize>] {
    // SAFETY: only pages of the arena, which is never freed, are asked for.
    unsafe { std::slice::from_raw_parts((page * PAGE) as *const Cell<usize>, PAGE / 8) }
}

fn fill(page: usize, with: usize) {
    words(page).iter().for_each(|word| word.set(with));
}

impl Hardware for Machine {
    fn core(&self) -> usize {
        self.0.borrow().core
    }

    fn stop_core(&self, core: usize) {
        let mut state = self.0.borrow_mut();
        assert_ne!(core, state.core);
        state.stopped = true;
    }

    fn interrupt(&self, core: usize) {
        assert_ne!(core, self.core());
    }

    fn unmap(&self, frame: Frame, space: &Space) {
        let (_, address) = frame.mapped().unwrap();
        assert!(
            self.0
                .borrow_mut()
                .mapped
                .remove(&(space.number(), address))
        );
    }

    fn clear(&self, page: usize) {
        let mut state = self.0.borrow_mut();
        assert!((state.first..state.first + PAGES).contains(&page));
        state.cleared += 1;
        fill(page, 0);
    }

    fn place<'a, T: 'a>(&self, page: usize, value: T) -> &'a T {
        assert!(words(page).iter().all(|word| word.get() == 0));
        assert!(size_of::<T>() <= PAGE);
        // SAFETY: that is what this tests.
        unsafe {
            let at = (page * PAGE) as *mut T;
            at.write(value);
            &*at
        }
    }

    fn make_root(&self, page: usize) -> usize {
        page
    }

    fn leave(&self, space: &Space) {
        let mut state = self.0.borrow_mut();
        state.mapped.retain(|&(number, _)| number != space.number());
        state.left += 1;
    }

    fn enable(&self, _: usize) {}
    fn complete(&self, _: usize) {}
    fn disable(&self, _: usize) {}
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

type Slots = &'static Slot<'static>;

struct World {
    scheduler: &'static Scheduler<'static, Machine>,
    machine: Machine,
    /// Never runs out of capabilities, so it is always there.
    first: &'static Thread<'static>,
    /// Outside of all tables: what `first` is, and the memory.
    anchors: [Slots; 4],
    /// The objects at the last check, by address, with their first page and how many they have.
    live: BTreeMap<usize, usize>,
}

fn leak<T>(value: T) -> &'static T {
    Box::leak(Box::new(value))
}

fn context() -> Context {
    Context {
        registers: [const { Cell::new(0) }; 32],
        pc: Cell::new(0),
        status: Cell::new(0),
        kernel_sp: Cell::new(0),
        kernel_tp: Cell::new(0),
    }
}

fn address<T>(of: &T) -> usize {
    of as *const T as usize
}

/// Which slots of all tables, and of which table each is.
fn slots(table: &'static Table<'static>) -> impl Iterator<Item = Slots> {
    (1..SLOTS).map(|number| table.slot(number).unwrap())
}

impl World {
    fn new() -> Self {
        let arena = std::vec![0_u8; (PAGES + 1) * PAGE].leak();
        let first_page = (arena.as_ptr() as usize).div_ceil(PAGE);
        let machine = Machine::default();
        machine.0.borrow_mut().first = first_page;
        let scheduler = leak(Scheduler::new(machine.clone()));
        let (table, space) = (leak(Table::EMPTY), leak(Space::new(0, 0..0)));
        scheduler.add_space(space);
        let first = leak(Thread::new(1, space, table, context()));
        scheduler.add_thread(first);
        let anchors = [(); 4].map(|_| leak(Slot::EMPTY));
        let objects = [
            Object::CapTable(table),
            Object::AddressSpace(space),
            Object::Thread(first),
            Object::Untyped(Untyped::new(first_page, PAGES)),
        ];
        for ((slot, object), number) in anchors.iter().zip(objects).zip(1..) {
            let rights = 0xff;
            slot.create(Capability { object, rights }).unwrap();
            if number < 4 {
                slot.copy_to(table.slot(number).unwrap(), rights).unwrap();
            }
        }
        let world = Self {
            scheduler,
            machine,
            first,
            anchors,
            live: BTreeMap::new(),
        };
        world.supply();
        scheduler.start(first).unwrap();
        world
    }

    /// Gives the first thread memory, all of what there is.
    fn supply(&self) {
        let to = slots(self.first.table.get().unwrap()).find(|slot| slot.get().is_none());
        let to = to.unwrap_or_else(|| {
            let slot = self.first.table.get().unwrap().slot(SLOTS - 1).unwrap();
            self.scheduler.delete(slot).unwrap();
            slot
        });
        while !(self.scheduler)
            .retype(self.anchors[3], to, New::Untyped, PAGES, || true)
            .unwrap()
        {}
    }

    /// All slots that have something, and all objects that they name.
    fn check(&mut self) {
        let scheduler = self.scheduler;
        let mut tables = Vec::new();
        let (mut seen, mut seen_slots) = (BTreeSet::new(), BTreeSet::new());
        // Their first page and how many, by address.
        let mut live = BTreeMap::new();
        let (mut threads, mut spaces, mut notifications, mut endpoints) =
            (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        let mut frames = Vec::new();
        let mut replies = BTreeMap::new();
        let mut look = |slot: Slots, tables: &mut Vec<&'static Table<'static>>| {
            let Some(capability) = slot.get() else { return };
            // Most are found in two ways.
            if !seen_slots.insert(address(slot)) {
                return;
            }
            let (at, pages) = match capability.object {
                Object::CapTable(table) => (address(table), 1),
                Object::Thread(thread) => (address(thread), 1),
                Object::AddressSpace(space) => (address(space), space.tables_end),
                Object::Endpoint(endpoint, _) => (address(endpoint), 1),
                Object::Notification(notification) => (address(notification), 1),
                Object::Frame(frame) => {
                    frames.push(frame);
                    return;
                }
                Object::Reply(caller) => {
                    assert!(replies.insert(address(caller), address(slot)).is_none());
                    return;
                }
                _ => return,
            };
            if !seen.insert(at) {
                return;
            }
            match capability.object {
                Object::CapTable(table) => tables.push(table),
                Object::Thread(thread) => threads.push(thread),
                Object::AddressSpace(space) => spaces.push(space),
                Object::Endpoint(endpoint, _) => endpoints.push(endpoint),
                Object::Notification(notification) => notifications.push(notification),
                _ => {}
            }
            let pages = match capability.object {
                // Those of the first are not of the arena.
                Object::AddressSpace(_) if pages > 0 => pages - at / PAGE,
                _ => 1,
            };
            live.insert(at, pages);
        };
        let mut emptying = Vec::new();
        let mut dying = scheduler.dying.get();
        while let Some(table) = dying {
            emptying.push(table);
            dying = table.next.get();
        }
        tables.extend(&emptying);
        // All capabilities descend from these. A table that has the only one to itself cannot be
        // reached in another way, and is still there.
        for anchor in self.anchors {
            std::iter::successors(Some(anchor), |slot| slot.raw().next)
                .for_each(|slot| look(slot, &mut tables));
        }
        let mut known = BTreeSet::new();
        let mut all_tables = Vec::new();
        while let Some(table) = tables.pop() {
            assert!(known.insert(address(table)), "a table is in use and dying");
            all_tables.push(table);
            slots(table).for_each(|slot| look(slot, &mut tables));
        }
        live.extend(emptying.iter().map(|table| (address(*table), 1)));

        // Overwritten before anything else is looked at.
        for (&at, &pages) in &self.live {
            if !live.contains_key(&at) {
                (at / PAGE..at / PAGE + pages).for_each(|page| fill(page, 0xaaaa_aaaa_aaaa_aaaa));
            }
        }
        let state = self.machine.0.borrow();
        let arena = state.first..state.first + PAGES;
        let mut pages = BTreeSet::new();
        for (&at, &count) in &live {
            for page in (at / PAGE..at / PAGE + count).filter(|page| arena.contains(page)) {
                assert!(pages.insert(page), "two objects in one page");
            }
        }
        let mut frame_pages = BTreeSet::new();
        for frame in &frames {
            let first = frame.physical() / PAGE;
            frame_pages.extend(first..first + frame.pages());
        }
        assert!(pages.is_disjoint(&frame_pages));

        let same = |all: &mut dyn Iterator<Item = usize>, want: Vec<usize>| {
            let all: Vec<usize> = all.collect();
            assert_eq!(all.len(), want.len());
            assert_eq!(
                all.into_iter().collect::<BTreeSet<_>>(),
                want.into_iter().collect()
            );
        };
        let of = |threads: &[&Thread]| threads.iter().map(|this| address(*this)).collect();
        same(&mut scheduler.threads().map(address), of(&threads));
        let listed = std::iter::successors(scheduler.spaces.get(), |of| of.next.get());
        let numbers: BTreeMap<_, _> = spaces
            .iter()
            .map(|of| (of.number(), address(*of)))
            .collect();
        assert_eq!(numbers.len(), spaces.len());
        same(
            &mut listed.map(address),
            numbers.values().copied().collect(),
        );
        let want = notifications.iter().map(|this| address(*this)).collect();
        same(&mut scheduler.notifications_for_test().map(address), want);
        scheduler.check_next_timer();

        let is_slot = |slot: Slots| {
            let table = address(slot) / PAGE * PAGE;
            assert!(!arena.contains(&(table / PAGE)) || known.contains(&table));
        };
        // The list goes only through slots that there are.
        for table in &all_tables {
            for slot in slots(table) {
                let neighbours = [slot.raw().previous, slot.raw().next];
                neighbours.into_iter().flatten().for_each(&is_slot);
            }
        }
        let known_threads: BTreeSet<usize> = threads.iter().map(|this| address(*this)).collect();
        for thread in &threads {
            if let Some(table) = thread.table.get() {
                assert!(known.contains(&address(table)));
            }
            if let Some(space) = thread.space.get() {
                assert_eq!(numbers.get(&space.number()), Some(&address(space)));
            }
            thread.check_references(
                &is_slot,
                &|thread| assert!(known_threads.contains(&address(thread))),
                replies.get(&address(*thread)).copied(),
            );
        }
        assert!(replies.keys().all(|caller| known_threads.contains(caller)));
        for notification in &notifications {
            if let Some((thread, slot)) = notification.bound_for_test() {
                assert!(known_threads.contains(&address(thread)));
                assert!(slot.get().is_some());
                is_slot(slot);
            }
        }
        scheduler.check_queues(&endpoints, &threads);
        // Each mapping is of one capability.
        let mapped = frames.iter().filter_map(|frame| frame.mapped());
        let mapped: Vec<_> = mapped
            .filter(|(space, _)| numbers.contains_key(space))
            .collect();
        assert_eq!(mapped.len(), state.mapped.len());
        assert_eq!(mapped.into_iter().collect::<BTreeSet<_>>(), state.mapped);
        drop(state);
        self.live = live;
    }

    /// One system call of the running thread.
    fn step(&mut self, random: &mut Random, counts: &mut Counts) {
        let scheduler = self.scheduler;
        let me = scheduler.running().unwrap();
        let is_first = std::ptr::eq(me, self.first);
        let mine = me.table.get().unwrap();
        let any = |random: &mut Random| mine.slot(1 + random.below(24)).unwrap();
        // Of a kind that there is one of, if there is.
        let find = |random: &mut Random, want: fn(&Object) -> bool| {
            let start = random.below(SLOTS);
            (0..SLOTS)
                .filter_map(|i| mine.slot((start + i) % SLOTS).ok())
                .find(|slot| slot.get().is_some_and(|of| want(&of.object)))
        };
        let a = any(random);
        let empty = slots(mine).find(|slot| slot.get().is_none());
        let stops = random.below(4) == 0;
        match random.below(100) {
            0..30 => {
                let Some(from) = find(random, |of| matches!(of, Object::Untyped(_))) else {
                    return;
                };
                let Some(to) = empty else {
                    scheduler.delete(a).unwrap();
                    return;
                };
                let table = find(random, |of| matches!(of, Object::CapTable(_)));
                let space = find(random, |of| matches!(of, Object::AddressSpace(_)));
                let (new, pages) = match random.below(9) {
                    0 | 1 => (New::CapTable, 1),
                    2 => (New::Endpoint, 1),
                    3 => (New::Notification, 1),
                    4 | 5 => {
                        let table = table.and_then(|slot| slot.get()).map(|of| of.object);
                        let space = space.and_then(|slot| slot.get()).map(|of| of.object);
                        let (Some(Object::CapTable(table)), Some(Object::AddressSpace(space))) =
                            (table, space)
                        else {
                            return;
                        };
                        // Something to talk by, and the memory to take away what others have.
                        for number in 1..24 {
                            let _ = mine
                                .slot(number)
                                .unwrap()
                                .copy_to(table.slot(number).unwrap(), 0xff);
                        }
                        let new = New::Thread {
                            table,
                            space,
                            context: context(),
                        };
                        (new, 1)
                    }
                    6 => (New::AddressSpace, 2 + random.below(3)),
                    7 => (New::Frame, random.below(5)),
                    _ => (New::Untyped, random.below(20)),
                };
                let allowed = new.allows(pages);
                match scheduler.retype(from, to, new, pages, || stops) {
                    Ok(true) => {
                        counts.made += 1;
                        assert!(allowed && from.raw().next.is_some_and(|of| std::ptr::eq(of, to)));
                        if let Some(Object::Frame(frame)) = to.get().map(|of| of.object) {
                            for page in 0..frame.pages() {
                                let page = frame.physical() / PAGE + page;
                                assert!(words(page).iter().all(|word| word.get() == 0));
                                fill(page, 0x5555_5555_5555_5555);
                            }
                        }
                    }
                    Ok(false) => counts.stopped += 1,
                    Err(Error::NoMemory) => counts.no_memory += 1,
                    Err(error) => assert!(!allowed && error == Error::BadArgument),
                }
            }
            // Gives something to another table.
            30..42 => {
                let table = find(random, |of| matches!(of, Object::CapTable(_)));
                let Some(Object::CapTable(table)) = table.and_then(Slot::get).map(|of| of.object)
                else {
                    return;
                };
                let to = table.slot(1 + random.below(24)).unwrap();
                match random.below(3) {
                    0 => drop(scheduler.move_slot(a, to)),
                    _ => drop(a.copy_to(to, 0xff)),
                }
            }
            42..50 => {
                let thread = find(random, |of| matches!(of, Object::Thread(_)));
                if let Some(Object::Thread(thread)) = thread.and_then(Slot::get).map(|of| of.object)
                    && scheduler.start(thread).is_ok()
                {
                    counts.started += 1;
                }
            }
            50..53 => {
                let _ = scheduler.delete(a);
            }
            53..55 => {
                // Memory more often, as that is what this is about. It may be stopped, and may
                // not go on.
                let untyped = find(random, |of| matches!(of, Object::Untyped(_)));
                let slot = untyped.filter(|_| random.below(2) == 0).unwrap_or(a);
                if scheduler.revoke(slot, || stops) == Ok(false) {
                    counts.stopped += 1;
                }
            }
            55..66 => {
                let (Some(frame), Some(space)) = (
                    find(random, |of| matches!(of, Object::Frame(_))),
                    find(random, |of| matches!(of, Object::AddressSpace(_))),
                ) else {
                    return;
                };
                let Some(Object::Frame(mapped)) = frame.get().map(|of| of.object) else {
                    return;
                };
                let Some(Object::AddressSpace(space)) = space.get().map(|of| of.object) else {
                    return;
                };
                if scheduler.space_of(mapped).is_some() {
                    scheduler.unmap(mapped);
                    frame.set_frame(mapped.unmapped());
                    return;
                }
                counts.stale += usize::from(mapped.mapped().is_some());
                let place = (space.number(), random.below(1000) * PAGE);
                if self.machine.0.borrow_mut().mapped.insert(place) {
                    frame.set_frame(mapped.mapped_at(place.0, place.1));
                }
            }
            66..85 => {
                let (b, carries) = (any(random), Carries::NOTHING);
                let a = match random.below(4) {
                    0 => find(random, |of| matches!(of, Object::Reply(_))),
                    1 | 2 => find(random, |of| matches!(of, Object::Endpoint(..))),
                    _ => None,
                };
                let a = a.unwrap_or(b);
                match a.get().map(|of| of.object) {
                    Some(Object::Endpoint(endpoint, label)) if !is_first => {
                        if random.below(2) == 0 {
                            let _ = scheduler.call(a, endpoint, label, carries);
                        } else {
                            let _ = scheduler.receive(a, endpoint, b, None);
                        }
                    }
                    Some(Object::Reply(caller)) => {
                        counts.answered += 1;
                        scheduler.reply(a, caller, None).unwrap();
                    }
                    Some(Object::Notification(notification)) => {
                        let _ = scheduler.bind_thread(a, notification);
                        if random.below(4) == 0 {
                            scheduler.set_timer(notification, random.below(100));
                        }
                        if random.below(2) == 0 {
                            let _ = scheduler.give_signals(notification, 1);
                        } else if !is_first {
                            let _ = scheduler.wait_for_signals(a, notification);
                        }
                    }
                    _ => {}
                }
            }
            85 if !is_first => scheduler.exit(),
            _ => scheduler.end_turn(),
        }
    }
}

#[derive(Default, Debug)]
struct Counts {
    made: usize,
    no_memory: usize,
    stopped: usize,
    started: usize,
    answered: usize,
    /// Frames that were mapped where there is nothing any more.
    stale: usize,
    /// Threads that were destroyed, by what they did then.
    ended: BTreeMap<&'static str, usize>,
    supplied: usize,
    /// Threads that ran on the other core when they were destroyed.
    left: usize,
}

#[test]
fn leaves_nothing_behind() {
    let mut counts = Counts::default();
    let mut left = 0;
    for seed in 1..=400 {
        let mut random = Random(0x9e37_79b9_7f4a_7c15_u64.wrapping_mul(seed));
        let mut world = World::new();
        for step in 1..=4000 {
            let did = world.scheduler.threads().map(|of| (address(of), of.does()));
            let did: Vec<_> = did.collect();
            // The other goes on with what it does.
            let core = random.below(CORES);
            (
                world.machine.0.borrow_mut().core,
                world.machine.0.borrow_mut().stopped,
            ) = (core, false);
            world.scheduler.schedule();
            let ran = world.scheduler.runs_elsewhere();
            if world.scheduler.running().is_some() {
                world.step(&mut random, &mut counts);
            }
            let stopped = world.machine.0.borrow().stopped;
            assert_eq!(
                stopped,
                ran.is_some() && world.scheduler.runs_elsewhere().is_none()
            );
            counts.left += usize::from(stopped);
            let is_there: BTreeSet<_> = world.scheduler.threads().map(address).collect();
            for (thread, does) in did {
                if !is_there.contains(&thread) {
                    *counts.ended.entry(does).or_default() += 1;
                }
            }
            world.check();
            // Not always at once.
            if random.below(3) > 0 {
                world.scheduler.clean_up(|| random_bit(step));
                world.check();
            }
            world.scheduler.schedule();
            if step % 400 == 0 {
                // All of it goes, whatever it does, and can then be used again.
                assert_eq!(world.scheduler.revoke(world.anchors[3], || false), Ok(true));
                assert!(world.scheduler.clean_up(|| false));
                world.check();
                let mut on_heap = world.live.keys().filter(|&&at| {
                    let first = world.machine.0.borrow().first;
                    (first..first + PAGES).contains(&(at / PAGE))
                });
                assert_eq!(on_heap.next(), None);
                world.supply();
                counts.supplied += 1;
                world.scheduler.schedule();
            }
            let runs = world.scheduler.running();
            assert!(runs.or(world.scheduler.runs_elsewhere()).is_some());
        }
        left += world.machine.0.borrow().left;
    }
    // Or this tests less than it is to.
    std::println!("{counts:?} {left}");
    let states = [
        "Stopped",
        "Ready",
        "Running",
        "Calling",
        "Receiving",
        "AwaitingReply",
        "Waiting",
        "Ended",
    ];
    for state in states {
        assert!(
            counts.ended.get(state).is_some_and(|&count| count > 10),
            "{state} {counts:?}"
        );
    }
    let least = [
        counts.made,
        counts.no_memory,
        counts.stopped,
        counts.started,
        counts.answered,
        counts.stale,
        counts.left,
        left,
    ];
    assert!(
        least.into_iter().all(|count| count > 30),
        "{counts:?} {left}"
    );
}

fn random_bit(step: usize) -> bool {
    step.is_multiple_of(2)
}

/// Each has the only capability to the next, and the last to the first.
#[test]
fn empties_a_ring_of_tables() {
    let world = World::new();
    let mine = world.first.table.get().unwrap();
    let from = mine.slot(4).unwrap();
    let ring: Vec<Slots> = (10..40).map(|number| mine.slot(number).unwrap()).collect();
    for to in &ring {
        assert_eq!(
            world.scheduler.retype(from, to, New::CapTable, 1, || false),
            Ok(true)
        );
    }
    let tables: Vec<_> = (ring.iter())
        .map(|slot| match slot.get().unwrap().object {
            Object::CapTable(table) => table,
            _ => unreachable!(),
        })
        .collect();
    // Into the table before it, but for the first.
    for i in 1..ring.len() {
        let to = tables[i - 1].slot(7).unwrap();
        assert_eq!(world.scheduler.move_slot(ring[i], to), Ok(()));
    }
    let to = tables[ring.len() - 1].slot(7).unwrap();
    assert_eq!(ring[0].copy_to(to, 0xff), Ok(()));
    // The ring itself keeps them, as in any scheme without a search. The memory has them all.
    assert_eq!(world.scheduler.delete(ring[0]), Ok(()));
    assert!(!world.scheduler.is_dying());
    assert_eq!(world.scheduler.revoke(from, || false), Ok(true));
    let mut stops = 0;
    while !world.scheduler.clean_up(|| true) {
        stops += 1;
    }
    assert!(world.scheduler.dying.get().is_none(), "{stops}");
    // Now all of the memory is there again.
    let to = mine.slot(10).unwrap();
    assert_eq!(
        world
            .scheduler
            .retype(from, to, New::Frame, PAGES, || false),
        Ok(true)
    );
}

#[test]
fn names_an_address_space() {
    let space = Space::new(0, 0..0);
    assert_eq!(space.name(), None);
    for bad in [
        &b""[..],
        b"two words",
        b"bad\n",
        b"bad\x04",
        b"bad\x15",
        b"bad\x7f",
        &[0x80],
        &[b'a'; abi::LONGEST_NAME + 1],
    ] {
        assert_eq!(space.set_name(bad), Err(Error::BadArgument));
        assert_eq!(space.name(), None);
    }
    assert_eq!(space.set_name(b"simulated-ethernet"), Ok(()));
    assert_eq!(
        space.name().as_ref().map(Name::as_str),
        Some("simulated-ethernet")
    );
    // A name stays as it is.
    assert_eq!(space.set_name(b"other"), Err(Error::BadArgument));
    assert_eq!(
        space.name().as_ref().map(Name::as_str),
        Some("simulated-ethernet")
    );

    let full = [b'x'; abi::LONGEST_NAME];
    let second = Space::new(0, 0..0);
    assert_eq!(second.set_name(&full), Ok(()));
    assert_eq!(
        second.name().as_ref().map(Name::as_str),
        Some(core::str::from_utf8(&full).unwrap())
    );
}
