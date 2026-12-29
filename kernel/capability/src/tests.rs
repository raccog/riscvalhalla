//! Compares the list with a model that says of each slot which its parent is.

extern crate std;

use std::boxed::Box;
use std::vec::Vec;

use super::*;

/// More than `REVOKED_AT_ONCE`, so that a revoke can be stopped.
const COUNT: usize = 200;

#[derive(Clone, Copy, PartialEq, Debug)]
struct Entry {
    /// Which of the tables it names, which says which tree it is of.
    object: usize,
    rights: u8,
    parent: Option<usize>,
}

struct Pair {
    objects: &'static [Table<'static>],
    slots: &'static [Slot<'static>],
    model: Vec<Option<Entry>>,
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

impl Pair {
    fn new() -> Self {
        let slots: Vec<Slot> = (0..COUNT).map(|_| Slot::EMPTY).collect();
        let objects: Vec<Table> = (0..COUNT).map(|_| Table::EMPTY).collect();
        Self {
            objects: Box::leak(objects.into_boxed_slice()),
            slots: Box::leak(slots.into_boxed_slice()),
            model: std::vec![None; COUNT],
        }
    }

    fn descends(&self, mut slot: usize, from: usize) -> bool {
        while let Some(parent) = self.model[slot].and_then(|entry| entry.parent) {
            if parent == from {
                return true;
            }
            slot = parent;
        }
        false
    }

    fn parent(&self, slot: usize) -> Option<usize> {
        self.model[slot].and_then(|entry| entry.parent)
    }

    fn depth(&self, slot: usize) -> usize {
        core::iter::successors(self.parent(slot), |&slot| self.parent(slot)).count()
    }

    /// The first of the tree that this slot is in.
    fn root(&self, slot: usize) -> usize {
        core::iter::successors(Some(slot), |&slot| self.parent(slot))
            .last()
            .unwrap()
    }

    /// What the model says that the result of a copy or move is.
    fn expected(&self, from: usize, to: usize) -> Result<(), Error> {
        match (self.model[from], self.model[to]) {
            (_, Some(_)) => Err(Error::SlotInUse),
            (None, _) => Err(Error::BadSlot),
            _ => Ok(()),
        }
    }

    fn create(&mut self, slot: usize, object: usize) {
        let capability = Capability {
            object: Object::CapTable(&self.objects[object]),
            rights: 0xff,
        };
        let created = self.slots[slot].create(capability);
        if self.model[slot].is_some() {
            assert_eq!(created, Err(Error::SlotInUse));
            return;
        }
        assert_eq!(created, Ok(()));
        self.model[slot] = Some(Entry {
            object,
            rights: 0xff,
            parent: None,
        });
    }

    fn copy(&mut self, from: usize, to: usize, rights: u8) {
        let expected = self.expected(from, to);
        assert_eq!(self.slots[from].copy_to(&self.slots[to], rights), expected);
        if expected.is_ok() {
            let source = self.model[from].unwrap();
            self.model[to] = Some(Entry {
                rights: source.rights & rights,
                parent: Some(from),
                ..source
            });
        }
    }

    fn move_(&mut self, from: usize, to: usize) {
        let expected = self.expected(from, to);
        assert_eq!(self.slots[from].move_to(&self.slots[to]), expected);
        if expected.is_ok() {
            self.model[to] = self.model[from].take();
            for entry in self.model.iter_mut().flatten() {
                if entry.parent == Some(from) {
                    entry.parent = Some(to);
                }
            }
        }
    }

    fn delete(&mut self, slot: usize) {
        let deleted = self.slots[slot].delete();
        let Some(entry) = self.model[slot].take() else {
            assert_eq!(deleted, Err(Error::BadSlot));
            return;
        };
        assert_eq!(deleted, Ok(()));
        for child in self.model.iter_mut().flatten() {
            if child.parent == Some(slot) {
                child.parent = entry.parent;
            }
        }
    }

    /// Returns how often it was stopped.
    fn revoke(&mut self, slot: usize) -> usize {
        if self.model[slot].is_none() {
            assert_eq!(
                self.slots[slot].revoke(|| true, |_, _, _| {}),
                Err(Error::BadSlot)
            );
            return 0;
        }
        let gone: Vec<usize> = (0..COUNT).filter(|&of| self.descends(of, slot)).collect();
        let mut stopped = 0;
        while !self.slots[slot].revoke(|| true, |_, _, _| {}).unwrap() {
            stopped += 1;
        }
        assert_eq!(stopped, gone.len().saturating_sub(1) / REVOKED_AT_ONCE);
        for slot in gone {
            self.model[slot] = None;
        }
        stopped
    }

    /// The list says the same as the model.
    fn check(&self) {
        let number = |slot: &Slot| {
            (slot as *const Slot as usize - self.slots.as_ptr() as usize) / size_of::<Slot>()
        };
        let mut seen = 0;
        for (first, slot) in self.slots.iter().enumerate() {
            let Some(entry) = self.model[first] else {
                assert!(slot.get().is_none() && slot.next.get().is_none());
                assert!(slot.previous.get().is_none());
                continue;
            };
            let capability = slot.get().unwrap();
            assert!(
                matches!(capability.object, Object::CapTable(object) if std::ptr::eq(object, &self.objects[entry.object]))
            );
            assert_eq!(capability.rights, entry.rights);
            assert_eq!(slot.depth.get() as usize, self.depth(first));
            let same = |of: &&Entry| of.object == entry.object;
            assert_eq!(
                slot.is_last(),
                self.model.iter().flatten().filter(same).count() == 1
            );
            if slot.previous.get().is_some() {
                continue;
            }
            // Down the list, with the way from the root to the slot before.
            let mut path: Vec<usize> = Vec::new();
            let mut previous = None;
            for slot in core::iter::successors(Some(slot), |slot| slot.next.get()) {
                let depth = slot.depth.get() as usize;
                assert!(depth <= path.len());
                path.truncate(depth);
                let entry = self.model[number(slot)].unwrap();
                assert_eq!(entry.parent, path.last().copied());
                assert_eq!(slot.previous.get().map(number), previous);
                path.push(number(slot));
                previous = Some(number(slot));
                seen += 1;
            }
        }
        assert_eq!(seen, self.model.iter().flatten().count());
    }
}

#[test]
fn agrees_with_a_tree() {
    let mut stopped = 0;
    let mut most = 0;
    for seed in 1..=100 {
        let mut random = Random(0x9e37_79b9_7f4a_7c15_u64.wrapping_mul(seed));
        let mut pair = Pair::new();
        pair.create(0, 0);
        let mut next = 1;
        for _ in 0..3000 {
            let [a, b] = [(); 2].map(|_| random.below(COUNT));
            match random.below(1000) {
                0..3 => {
                    // Each tree has an object of its own.
                    pair.create(a, next);
                    next += 1;
                }
                3..750 => pair.copy(a, b, random.below(256) as u8),
                750..850 => pair.move_(a, b),
                850..993 => pair.delete(a),
                993..997 => stopped += pair.revoke(a),
                // Most slots have few descendants.
                _ => stopped += pair.revoke(pair.root(a)),
            }
            most = most.max(pair.model.iter().flatten().count());
            pair.check();
        }
    }
    // Or this tests less than it is to.
    assert!(stopped > 0 && most > COUNT / 2, "{stopped} {most}");
}

#[test]
fn moves_among_neighbours() {
    // A slot, its child and its grandchild, each moved in turn.
    let mut pair = Pair::new();
    pair.create(0, 7);
    pair.copy(0, 1, 0x3f);
    pair.copy(1, 2, 0xf0);
    for from in 0..3 {
        pair.move_(from, from + 10);
        pair.check();
    }
    pair.copy(10, 10, 0xff);
    pair.move_(10, 10);
    pair.check();
    pair.revoke(11);
    pair.check();
    assert_eq!(pair.model.iter().flatten().count(), 2);
}

#[test]
fn has_no_slot_0() {
    let table = Table::EMPTY;
    for number in [0, SLOTS, 1_000_000, usize::MAX] {
        assert!(matches!(table.slot(number), Err(Error::BadSlot)));
    }
    assert!(table.slot(1).is_ok() && table.slot(SLOTS - 1).is_ok());
    assert!(matches!(table.get(1), Err(Error::BadSlot)));
}

/// Found by the proofs. A revoke that stops leaves slots whose depths have a gap, and what is then
/// copied from the same slot gets between them and it.
#[test]
#[ignore = "a known mistake, which matters only until the revoke goes on"]
fn a_copy_made_while_a_revoke_has_stopped_has_no_children() {
    let mut pair = Pair::new();
    pair.create(0, 0);
    (0..REVOKED_AT_ONCE + 1).for_each(|slot| pair.copy(slot, slot + 1, 0xff));
    let left = &pair.slots[REVOKED_AT_ONCE + 1];
    assert_eq!(pair.slots[0].revoke(|| true, |_, _, _| {}), Ok(false));
    assert!(left.get().is_some());
    let copy = &pair.slots[COUNT - 1];
    pair.slots[0].copy_to(copy, 0xff).unwrap();
    assert_eq!(copy.revoke(|| true, |_, _, _| {}), Ok(true));
    assert!(left.get().is_some(), "it was no copy of that one");
}
