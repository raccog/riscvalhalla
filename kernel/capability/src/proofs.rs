//! Proofs with the model checker Kani, `make kernel-proofs`. Each begins with *any* state of
//! `COUNT` slots in which `State::holds`, does one operation with any arguments, and shows that it
//! did what it should and that `holds` is still true. As that is true of empty slots, it is so after
//! any number of operations, in any order. So only the number of slots is bounded, not the time.
//!
//! What an operation should do is said by parents, as programs think of it: `State::parent` finds
//! them from the list and the depths, which is all that the kernel has.

extern crate std;

use std::boxed::Box;

use super::*;

/// Instead of the number of a slot.
pub(crate) const NONE: usize = usize::MAX;
/// How many endpoints and notifications there are.
const OBJECTS: usize = 2;

#[derive(Clone, Copy, PartialEq, Eq, kani::Arbitrary)]
pub(crate) enum What {
    Endpoint {
        number: usize,
        label: usize,
    },
    Notification {
        number: usize,
    },
    Frame {
        pages: usize,
        space: usize,
        address: usize,
    },
    Untyped,
}

impl What {
    fn is_valid(&self) -> bool {
        match *self {
            Self::Endpoint { number, .. } | Self::Notification { number } => number < OBJECTS,
            _ => true,
        }
    }

    /// Whether they are to the same object, of those that are destroyed.
    fn is_same(&self, other: &Self) -> bool {
        match (*self, *other) {
            (Self::Endpoint { number: a, .. }, Self::Endpoint { number: b, .. })
            | (Self::Notification { number: a }, Self::Notification { number: b }) => a == b,
            _ => false,
        }
    }

    /// Whether this can be a copy of the other.
    fn can_be_of(&self, other: &Self) -> bool {
        match (*self, *other) {
            (Self::Endpoint { label: a, .. }, Self::Endpoint { label: b, .. }) => {
                self.is_same(other) && (a == b || b == 0)
            }
            (Self::Frame { pages: a, .. }, Self::Frame { pages: b, .. }) => a == b,
            _ => self.is_same(other),
        }
    }
}

/// What one slot has, with numbers instead of references.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Entry {
    pub(crate) used: bool,
    pub(crate) what: What,
    pub(crate) rights: u8,
    depth: u32,
    previous: usize,
    next: usize,
}

#[derive(Clone, Copy)]
pub(crate) struct State<const COUNT: usize>(pub(crate) [Entry; COUNT]);

/// Each is of its own, and not in an array. So the checker knows that a write to one leaves the
/// others as they are, which takes it far less time.
pub(crate) type Slots<'a, const COUNT: usize> = [&'a Slot<'a>; COUNT];

pub(crate) fn leak<'a, T, const N: usize>(new: impl Fn() -> T) -> [&'a T; N] {
    core::array::from_fn(|_| &*Box::leak(Box::new(new())))
}

pub(crate) struct Objects<'a> {
    pub(crate) endpoints: [&'a Endpoint<'a>; OBJECTS],
    pub(crate) notifications: [&'a Notification<'a>; OBJECTS],
}

impl<'a> Objects<'a> {
    pub(crate) fn new() -> Self {
        Self {
            endpoints: leak(Endpoint::new),
            notifications: leak(Notification::new),
        }
    }

    fn object(&self, what: What) -> Object<'a> {
        match what {
            What::Endpoint { number, label } => Object::Endpoint(self.endpoints[number], label),
            What::Notification { number } => Object::Notification(self.notifications[number]),
            What::Frame {
                pages,
                space,
                address,
            } => Object::Frame(Frame {
                pages,
                space,
                address,
            }),
            What::Untyped => Object::Untyped(Untyped::new(0, 1)),
        }
    }

    fn what(&self, object: Object) -> What {
        use core::ptr::addr_eq as eq;
        let is = |same: bool| usize::from(!same);
        match object {
            Object::Endpoint(endpoint, label) => {
                let number = is(eq(endpoint, self.endpoints[0]));
                assert!(eq(endpoint, self.endpoints[number]));
                What::Endpoint { number, label }
            }
            Object::Notification(notification) => {
                let number = is(eq(notification, self.notifications[0]));
                assert!(eq(notification, self.notifications[number]));
                What::Notification { number }
            }
            Object::Frame(Frame {
                pages,
                space,
                address,
            }) => What::Frame {
                pages,
                space,
                address,
            },
            Object::Untyped(_) => What::Untyped,
            _ => unreachable!(),
        }
    }
}

impl<const COUNT: usize> State<COUNT> {
    /// What is always true of the slots.
    pub(crate) fn holds(&self) -> bool {
        self.is_sound(COUNT as u32, false)
    }

    /// The same without what is not true after a `revoke` that has stopped, and with a limit for the
    /// depth instead. An operation adds at most one, so nobody gets to the end of a `u32`.
    pub(crate) fn holds_loosely(&self, deepest: u32) -> bool {
        self.is_sound(deepest, true)
    }

    fn is_sound(&self, deepest: u32, stopped: bool) -> bool {
        let all = &self.0;
        let is_number = |number| number < COUNT || number == NONE;
        let mut good = true;
        for slot in all {
            good &= slot.what.is_valid() && slot.depth <= deepest;
            good &= is_number(slot.previous) && is_number(slot.next);
        }
        if !good {
            return false;
        }
        for (number, slot) in all.iter().enumerate() {
            if !slot.used {
                good &= slot.previous == NONE && slot.next == NONE;
                continue;
            }
            // Neighbours agree. The first is no copy, and none is deeper than a child of the one
            // before it.
            if slot.next != NONE {
                good &= all[slot.next].used && all[slot.next].previous == number;
            }
            if slot.previous == NONE {
                good &= stopped || slot.depth == 0;
            } else {
                let previous = &all[slot.previous];
                good &= previous.used && previous.next == number;
                good &= stopped || slot.depth <= previous.depth + 1;
            }
            // There is no ring.
            let mut at = number;
            for _ in 0..COUNT {
                if at != NONE {
                    at = all[at].previous;
                }
            }
            good &= at == NONE;
            if !good {
                return false;
            }
            // A child is a copy with no more rights, or was made of memory.
            let parent = self.parent(number);
            if !stopped && parent != NONE && all[parent].what != What::Untyped {
                good &= slot.what.can_be_of(&all[parent].what);
                good &= slot.rights & !all[parent].rights == 0;
            }
            // `is_last` counts on this: if there are more to an object, one is next to this.
            for other in number + 1..COUNT {
                if all[other].used && slot.what.is_same(&all[other].what) {
                    good &= self.are_joined(number, other) || self.are_joined(other, number);
                }
            }
        }
        good
    }

    /// Whether the second is behind the first, with only the same object between them.
    fn are_joined(&self, first: usize, second: usize) -> bool {
        let what = self.0[first].what;
        let mut at = first;
        for _ in 0..COUNT {
            if at == second || at == NONE || !self.0[at].what.is_same(&what) {
                break;
            }
            at = self.0[at].next;
        }
        at == second
    }

    fn parent(&self, number: usize) -> usize {
        let depth = self.0[number].depth;
        let mut at = self.0[number].previous;
        for _ in 0..COUNT {
            if at == NONE || self.0[at].depth < depth {
                break;
            }
            at = self.0[at].previous;
        }
        at
    }

    fn descends(&self, mut number: usize, from: usize) -> bool {
        let mut found = false;
        for _ in 0..COUNT {
            if number != NONE {
                number = self.parent(number);
                found |= number == from;
            }
        }
        found
    }

    /// Any at all, or any whose lists go through the slots in the order of their numbers, with the
    /// empty ones last. Nothing in the kernel depends on where a slot is, so each state is like one
    /// of those but for the numbers, and they take far less time.
    fn any(in_order: bool, holds: impl Fn(&Self) -> bool) -> Self {
        Self::any_of(kani::any, in_order, holds)
    }

    pub(crate) fn any_of(
        what: impl Fn() -> What,
        in_order: bool,
        holds: impl Fn(&Self) -> bool,
    ) -> Self {
        let mut state = Self(core::array::from_fn(|_| Entry {
            used: kani::any(),
            what: what(),
            rights: kani::any(),
            depth: kani::any(),
            previous: kani::any(),
            next: kani::any(),
        }));
        if in_order {
            let mut previous = NONE;
            for number in 0..COUNT {
                let more = number + 1 < COUNT && state.0[number + 1].used;
                kani::assume(state.0[number].used || !more);
                state.0[number].previous = previous;
                let is_joined = more && kani::any();
                state.0[number].next = if is_joined { number + 1 } else { NONE };
                previous = if is_joined { number } else { NONE };
            }
        }
        kani::assume(holds(&state));
        state
    }

    pub(crate) fn ways_to_receive(&self, endpoint: usize) -> usize {
        let receives = |slot: &&Entry| {
            slot.used
                && slot.rights & right::RECEIVE != 0
                && matches!(slot.what, What::Endpoint { number, .. } if number == endpoint)
        };
        self.0.iter().filter(receives).count()
    }

    pub(crate) fn write<'a>(
        &self,
        in_order: bool,
        slots: &Slots<'a, COUNT>,
        objects: &Objects<'a>,
    ) {
        for (number, slot) in slots.iter().enumerate() {
            let entry = &self.0[number];
            // Said like this, the checker knows that there are only two slots that it can be.
            let find = |of, expected| match of {
                NONE => None,
                _ if in_order => slots.get(expected).copied(),
                _ => slots.get(of).copied(),
            };
            if entry.used {
                slot.capability.set(Some(Capability {
                    object: objects.object(entry.what),
                    rights: entry.rights,
                }));
            }
            slot.depth.set(entry.depth);
            slot.previous
                .set(find(entry.previous, number.wrapping_sub(1)));
            slot.next.set(find(entry.next, number + 1));
        }
        for (number, endpoint) in objects.endpoints.iter().enumerate() {
            endpoint.ways_to_receive.set(self.ways_to_receive(number));
        }
    }

    pub(crate) fn read<'a>(slots: &Slots<'a, COUNT>, objects: &Objects<'a>) -> Self {
        let state = Self(core::array::from_fn(|number| {
            let slot = slots[number];
            let capability = slot.get();
            Entry {
                used: capability.is_some(),
                what: capability.map_or(What::Untyped, |of| objects.what(of.object)),
                rights: capability.map_or(0, |of| of.rights),
                depth: slot.depth.get(),
                previous: number_of(slots, slot.previous.get()),
                next: number_of(slots, slot.next.get()),
            }
        }));
        for (number, endpoint) in objects.endpoints.iter().enumerate() {
            assert!(endpoint.ways_to_receive.get() == state.ways_to_receive(number));
        }
        state
    }

    /// Nothing at all has changed.
    fn is(&self, other: &Self) -> bool {
        (0..COUNT).all(|number| {
            let (a, b) = (&self.0[number], &other.0[number]);
            a.used == b.used && (!a.used || a == b)
        })
    }

    /// This slot has the same capability as before.
    fn has_same(&self, other: &Self, number: usize) -> bool {
        let (a, b) = (&self.0[number], &other.0[number]);
        a.used == b.used && (!a.used || a.what == b.what && a.rights == b.rights)
    }
}

pub(crate) fn number_of<'a, const COUNT: usize>(
    slots: &Slots<'a, COUNT>,
    of: Option<&'a Slot<'a>>,
) -> usize {
    let Some(of) = of else { return NONE };
    let number = slots.iter().position(|slot| core::ptr::eq(*slot, of));
    // It is one of these.
    number.unwrap()
}

pub(crate) fn any_slot<const COUNT: usize>() -> usize {
    let number = kani::any();
    kani::assume(number < COUNT);
    number
}

/// Runs an operation on any state, and returns the state before and after it, and what the
/// operation returned.
macro_rules! step {
    (|$slots:ident, $objects:ident| $operation:expr) => {{
        let objects = Objects::new();
        let slots: Slots<COUNT> = leak(|| Slot::EMPTY);
        let before = State::<COUNT>::any(IN_ORDER, State::holds);
        before.write(IN_ORDER, &slots, &objects);
        let ($slots, $objects) = (&slots, &objects);
        let result = $operation;
        let after = State::read(&slots, &objects);
        (before, after, result)
    }};
}

/// What a copy to `to` changes: that slot, and nothing else.
fn check_copy<const COUNT: usize>(
    before: &State<COUNT>,
    after: &State<COUNT>,
    from: usize,
    to: usize,
) {
    assert!(after.0[to].used && after.parent(to) == from);
    for number in 0..COUNT {
        if number != to {
            assert!(after.has_same(before, number));
            if before.0[number].used {
                assert!(after.parent(number) == before.parent(number));
            }
        }
    }
}

fn copies<const COUNT: usize, const IN_ORDER: bool>() {
    let (from, to, rights) = (any_slot::<COUNT>(), any_slot::<COUNT>(), kani::any());
    let (before, after, result) = step!(|slots, _objects| slots[from].copy_to(slots[to], rights));
    assert!(after.holds());
    let source = before.0[from];
    if before.0[to].used {
        assert!(result == Err(Error::SlotInUse) && after.is(&before));
    } else if !source.used {
        assert!(result == Err(Error::BadSlot) && after.is(&before));
    } else if source.what == What::Untyped {
        assert!(result == Err(Error::BadArgument) && after.is(&before));
    } else {
        assert!(result == Ok(()));
        check_copy(&before, &after, from, to);
        assert!(after.0[to].rights == source.rights & rights);
        match (source.what, after.0[to].what) {
            // It is mapped nowhere yet.
            (What::Frame { pages, .. }, copy) => {
                let (space, address) = (0, 0);
                assert!(
                    copy == What::Frame {
                        pages,
                        space,
                        address
                    }
                );
            }
            (what, copy) => assert!(copy == what),
        }
        kani::cover!(before.0[from].next != NONE, "a copy between two");
    }
}

fn labels<const COUNT: usize, const IN_ORDER: bool>() {
    let (from, to, rights, new) = (
        any_slot::<COUNT>(),
        any_slot::<COUNT>(),
        kani::any(),
        kani::any(),
    );
    let (before, after, result) =
        step!(|slots, _objects| slots[from].label_to(slots[to], rights, new));
    assert!(after.holds());
    let source = before.0[from];
    match source.what {
        What::Endpoint { number, label: 0 } if source.used && !before.0[to].used && new != 0 => {
            assert!(result == Ok(()));
            check_copy(&before, &after, from, to);
            assert!(after.0[to].rights == source.rights & rights);
            assert!(after.0[to].what == What::Endpoint { number, label: new });
            kani::cover!();
        }
        _ => assert!(result.is_err() && after.is(&before)),
    }
}

fn moves<const COUNT: usize, const IN_ORDER: bool>() {
    let (from, to) = (any_slot::<COUNT>(), any_slot::<COUNT>());
    let (before, after, result) = step!(|slots, _objects| slots[from].move_to(slots[to]));
    assert!(after.holds());
    if before.0[to].used || !before.0[from].used {
        assert!(result.is_err() && after.is(&before));
        return;
    }
    assert!(result == Ok(()) && !after.0[from].used && after.0[to].used);
    assert!(after.0[to].what == before.0[from].what);
    assert!(after.0[to].rights == before.0[from].rights);
    let moved = |number| if number == from { to } else { number };
    for number in 0..COUNT {
        if before.0[number].used {
            assert!(after.parent(moved(number)) == moved(before.parent(number)));
        }
        if number != from && number != to {
            assert!(after.has_same(&before, number));
        }
    }
    kani::cover!(before.0[from].previous != NONE && before.0[from].next != NONE);
}

fn deletes<const COUNT: usize, const IN_ORDER: bool>() {
    let slot = any_slot::<COUNT>();
    let (before, after, (was_last, result)) =
        step!(|slots, _objects| (slots[slot].is_last(), slots[slot].delete()));
    assert!(after.holds());
    if !before.0[slot].used {
        assert!(!was_last && result == Err(Error::BadSlot) && after.is(&before));
        return;
    }
    assert!(result == Ok(()) && !after.0[slot].used);
    let same = |of: &Entry| of.used && of.what.is_same(&before.0[slot].what);
    if matches!(
        before.0[slot].what,
        What::Endpoint { .. } | What::Notification { .. }
    ) {
        assert!(was_last == !after.0.iter().any(same));
        kani::cover!(was_last);
        kani::cover!(!was_last);
    }
    for number in 0..COUNT {
        if number != slot {
            assert!(after.has_same(&before, number));
            if before.0[number].used {
                // Its children become those of its parent.
                let parent = match before.parent(number) {
                    of if of == slot => before.parent(slot),
                    of => of,
                };
                assert!(after.parent(number) == parent);
            }
        }
    }
    kani::cover!(before.0[slot].previous != NONE && before.0[slot].next != NONE);
}

/// It may stop after any of them.
fn revokes<const COUNT: usize, const IN_ORDER: bool>() {
    let slot = any_slot::<COUNT>();
    let emptied = [const { Cell::new(0_u8) }; COUNT];
    let (before, after, result) = step!(|slots, objects| {
        slots[slot].revoke(kani::any::<bool>, |of, capability, was_last| {
            let number = number_of(slots, Some(of));
            emptied[number].set(emptied[number].get() + 1);
            assert!(of.get().is_none());
            // It says so of the last one, and only then.
            let what = objects.what(capability.object);
            let same = |slot: &&Slot| {
                (slot.get()).is_some_and(|of| objects.what(of.object).is_same(&what))
            };
            if matches!(what, What::Endpoint { .. } | What::Notification { .. }) {
                assert!(was_last == !slots.iter().any(same));
            }
        })
    });
    if !before.0[slot].used {
        assert!(result == Err(Error::BadSlot) && after.is(&before));
        return;
    }
    let finished = result.unwrap();
    // One that has stopped leaves gaps in the depths; see `goes_on_after_a_stop`.
    assert!(if finished {
        after.holds()
    } else {
        after.holds_loosely(COUNT as u32)
    });
    for number in 0..COUNT {
        let descends = before.0[number].used && before.descends(number, slot);
        if descends && !after.0[number].used {
            assert!(emptied[number].get() == 1);
        } else {
            // Nothing else has changed, and if it has finished no descendant is left.
            assert!(!(descends && finished) && emptied[number].get() == 0);
            assert!(after.has_same(&before, number));
            if before.0[number].used && !descends {
                assert!(after.parent(number) == before.parent(number));
            }
        }
    }
    kani::cover!(finished && (0..COUNT).all(|number| number == slot || !after.0[number].used));
    kani::cover!(!finished);
}

/// Only of an object that nobody has a capability to, as the kernel does.
fn creates<const COUNT: usize, const IN_ORDER: bool>() {
    let (slot, new, rights): (_, What, _) = (any_slot::<COUNT>(), kani::any(), kani::any());
    kani::assume(new.is_valid());
    let (before, after, result) = step!(|slots, objects| {
        let is_new =
            |slot: &&Slot| (slot.get()).is_none_or(|of| !objects.what(of.object).is_same(&new));
        kani::assume(slots.iter().all(is_new));
        let object = objects.object(new);
        slots[slot].create(Capability { object, rights })
    });
    assert!(after.holds());
    if before.0[slot].used {
        assert!(result == Err(Error::SlotInUse) && after.is(&before));
        return;
    }
    assert!(result == Ok(()) && after.parent(slot) == NONE);
    assert!(after.0[slot].used && after.0[slot].what == new && after.0[slot].rights == rights);
    for number in 0..COUNT {
        assert!(number == slot || after.has_same(&before, number));
    }
}

/// A revoke that has stopped leaves slots whose parents are gone, so that `parent` is no longer right.
/// This is what holds even then, whatever is done next: the list has no ring and leads only to slots
/// in use, no slot has more rights than its source, `is_last` is right, and to call it again
/// finishes the revoke.
fn goes_on_after_a_stop<const COUNT: usize, const IN_ORDER: bool>() {
    const DEEPEST: u32 = u32::MAX / 2;
    let (from, to) = (any_slot::<COUNT>(), any_slot::<COUNT>());
    let objects = Objects::new();
    let slots: Slots<COUNT> = leak(|| Slot::EMPTY);
    let before = State::<COUNT>::any(IN_ORDER, |state| state.holds_loosely(DEEPEST));
    before.write(IN_ORDER, &slots, &objects);
    let slot = slots[from];
    match kani::any() {
        0_u8 => drop(slot.copy_to(slots[to], kani::any())),
        1 => drop(slot.label_to(slots[to], kani::any(), kani::any())),
        2 => drop(slot.move_to(slots[to])),
        3 => {
            let was_last = slot.is_last();
            if slot.delete().is_ok() {
                let what = before.0[from].what;
                let same = |slot: &&Slot| {
                    (slot.get()).is_some_and(|of| objects.what(of.object).is_same(&what))
                };
                if matches!(what, What::Endpoint { .. } | What::Notification { .. }) {
                    assert!(was_last == !slots.iter().any(same));
                }
            }
        }
        _ => {
            if slot.revoke(kani::any::<bool>, |_, _, _| {}) == Ok(true) {
                assert!(slot.descendants().next().is_none());
                for number in 0..COUNT {
                    if before.0[number].used && before.descends(number, from) {
                        assert!(slots[number].get().is_none());
                    } else {
                        assert!(slots[number].get().is_some() == before.0[number].used);
                    }
                }
            }
        }
    }
    assert!(State::read(&slots, &objects).holds_loosely(DEEPEST + 1));
}

/// So the proofs above are not of nothing: such states exist, and the first is one.
#[kani::proof]
#[kani::unwind(6)]
fn begins() {
    let objects = Objects::new();
    let slots: Slots<3> = leak(|| Slot::EMPTY);
    assert!(State::read(&slots, &objects).holds());
}

/// Whatever number a program gives, it gets a slot of the table or an error.
#[kani::proof]
#[kani::unwind(66)]
fn finds_only_slots_of_the_table() {
    let table = Table::EMPTY;
    let number: usize = kani::any();
    match table.slot(number) {
        Ok(slot) => {
            assert!(number != 0 && number < SLOTS && core::ptr::eq(slot, &table.0[number]));
        }
        Err(error) => assert!(error == Error::BadSlot && (number == 0 || number >= SLOTS)),
    }
}

macro_rules! prove {
    ($module:ident, $count:literal, $in_order:literal, $unwind:literal: $($name:ident)*) => {
        mod $module {
            $(
                #[kani::proof]
                #[kani::unwind($unwind)]
                fn $name() {
                    super::$name::<$count, $in_order>()
                }
            )*
        }
    };
}

// The number after `true` or `false` is how often a loop may go around, which is checked too.
prove!(any_order, 3, false, 5: creates copies labels moves deletes revokes goes_on_after_a_stop);
prove!(in_order, 4, true, 6: creates copies labels moves deletes revokes goes_on_after_a_stop);
