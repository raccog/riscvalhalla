//! Capabilities: records of the kernel that name an object and what may be done with it. A
//! program only ever sees the number of the slot that holds one.
//!
//! A slot that was copied from another is its child. The slots of such a tree are in one list,
//! whichever tables they are in: each is followed by all that descends from it, and `depth` says
//! how far down it is. So a slot's descendants are those behind it up to the first that is not
//! deeper.

#![no_std]

pub mod memory;
mod objects;
pub mod thread;
mod tree;

use core::cell::Cell;

use abi::{Error, kind, right};
pub use objects::{Capability, Frame, Object};
use thread::Endpoint;
use vstd::prelude::*;

impl Frame {
    const PAGE: usize = 4096;
    /// To map it holds the kernel for so long.
    pub const MOST_PAGES: usize = 512;

    pub const fn new(physical: usize, pages: usize) -> Self {
        assert!(physical.is_multiple_of(Self::PAGE) && pages >= 1 && pages <= Self::MOST_PAGES);
        Self::of(physical / Self::PAGE, pages)
    }

    /// The number of the address space, and the address there.
    pub fn mapped(&self) -> Option<(usize, usize)> {
        (self.space != 0).then_some((self.space, self.address))
    }

    pub fn mapped_at(self, space: usize, address: usize) -> Self {
        Self {
            space,
            address,
            ..self
        }
    }

    pub fn unmapped(self) -> Self {
        self.mapped_at(0, 0)
    }
}

impl Object<'_> {
    pub fn kind(&self) -> usize {
        match self {
            Object::CapTable(_) => kind::CAP_TABLE,
            Object::Thread(_) => kind::THREAD,
            Object::AddressSpace(_) => kind::ADDRESS_SPACE,
            Object::Endpoint(..) => kind::ENDPOINT,
            Object::Reply(_) => kind::REPLY,
            Object::Frame(_) => kind::FRAME,
            Object::Notification(_) => kind::NOTIFICATION,
            Object::Irq(_) => kind::IRQ,
            Object::Untyped(_) => kind::UNTYPED,
        }
    }

    /// Of those that the kernel destroys.
    fn is_same(&self, other: &Self) -> bool {
        use core::ptr::eq;
        match (self, other) {
            (Object::CapTable(a), Object::CapTable(b)) => eq(*a, *b),
            (Object::Thread(a), Object::Thread(b)) => eq(*a, *b),
            (Object::AddressSpace(a), Object::AddressSpace(b)) => eq(*a, *b),
            (Object::Endpoint(a, _), Object::Endpoint(b, _)) => eq(*a, *b),
            (Object::Notification(a), Object::Notification(b)) => eq(*a, *b),
            _ => false,
        }
    }
}

impl<'a> Capability<'a> {
    pub fn receives_from(&self) -> Option<&'a Endpoint<'a>> {
        match self.object {
            Object::Endpoint(endpoint, _) if self.rights & right::RECEIVE != 0 => Some(endpoint),
            _ => None,
        }
    }
}

/// `tree` has the list that it is in, and the proof. What is here has only the rest: what may be
/// copied, and what endpoints and threads know of their capabilities.
pub type Slot<'a> = tree::Slot<'a, Capability<'a>>;

verus! {

/// The kernel's part of `Slot::revoke`.
#[verifier::external_body]
#[verifier::reject_recursive_types(S)]
#[verifier::reject_recursive_types(E)]
struct Revoke<S, E> {
    stop: S,
    emptied: E,
}

impl<'a, S: Fn() -> bool, E: Fn(&'a Slot<'a>, Capability<'a>, bool)> tree::Emptied<'a, Capability<'a>> for Revoke<S, E> {
    /// What a thread that ends has had: the answers that it owed, and what it could receive.
    /// `Scheduler::stop` deletes those and no others.
    closed spec fn deletes(&self, capability: Capability<'a>) -> bool {
        capability.object is Reply || capability.object is Endpoint && capability.rights & 2 != 0
    }

    #[verifier::external_body]
    fn stop(&self) -> bool {
        (self.stop)()
    }

    #[verifier::external_body]
    fn is_same(&self, a: &Capability<'a>, b: &Capability<'a>) -> bool {
        a.object.is_same(&b.object)
    }

    #[verifier::external_body]
    fn emptied(
        &self,
        slot: &'a Slot<'a>,
        capability: Capability<'a>,
        was_last: bool,
        _root: Ghost<vstd::cell::CellId>,
        _forest: Tracked<&mut tree::Forest<'a, Capability<'a>>>,
    ) {
        slot.departed(capability);
        (self.emptied)(slot, capability, was_last);
    }
}

} // verus!

const _: () = assert!(right::RECEIVE == 2, "as `Revoke::deletes` has it");

/// What a page has room for.
pub const SLOTS: usize = 64;

pub struct Table<'a> {
    /// In the list of those that `clean_up` is to empty. It is where slot 0 would be, which does
    /// not exist.
    next: Cell<Option<&'a Table<'a>>>,
    slots: [Slot<'a>; SLOTS - 1],
}

const _: () = assert!(size_of::<Slot>() == 64 && size_of::<Table>() == 4096);
// Objects of later kinds need more, and there is to be room for them.
const _: () = assert!(size_of::<Option<Capability>>() <= 40);

/// How many slots `revoke` deletes before it asks whether to go on.
/// The proofs have few slots, and are to see it stop.
const REVOKED_AT_ONCE: usize = if cfg!(kani) { 1 } else { 64 };

impl<'a> Slot<'a> {
    pub fn get(&self) -> Option<Capability<'a>> {
        self.capability(Tracked::assume_new())
    }

    /// Puts in a capability that is no copy of another. Only the kernel makes those.
    pub fn create(&'a self, capability: Capability<'a>) -> Result<(), Error> {
        self.expect_empty()?;
        self.arrived(capability);
        self.put(capability, Tracked::assume_new());
        Ok(())
    }

    /// Notes where a frame is mapped now.
    pub fn set_frame(&self, frame: Frame) {
        self.set_mapping(frame, Tracked::assume_new());
    }

    /// Whether this is the only capability to its object. Those to one object are always
    /// neighbours, as each copy goes next to its source.
    fn is_last(&'a self) -> bool {
        let is_same = Revoke {
            stop: || false,
            emptied: |_, _, _| {},
        };
        self.get().is_some() && self.is_last_by(&is_same, Tracked::assume_new())
    }

    pub fn expect_empty(&self) -> Result<(), Error> {
        match self.get() {
            None => Ok(()),
            Some(_) => Err(Error::SlotInUse),
        }
    }

    /// What it has, if that can be copied.
    pub fn to_copy(&self) -> Result<Capability<'a>, Error> {
        match self.get().ok_or(Error::BadSlot)? {
            Capability {
                object: Object::Reply(_) | Object::Untyped(_),
                ..
            } => Err(Error::BadArgument),
            capability => Ok(capability),
        }
    }

    /// Copies it to an empty slot. The copy has no right that this has not.
    pub fn copy_to(&'a self, to: &'a Self, rights: u8) -> Result<(), Error> {
        self.copy_as(to, rights, None, Tracked::assume_new())
    }

    /// As `copy_to`, of an endpoint that has no label, which the copy gets.
    pub fn label_to(&'a self, to: &'a Self, rights: u8, label: usize) -> Result<(), Error> {
        self.copy_as(to, rights, Some(label), Tracked::assume_new())
    }

    /// Moves it to an empty slot, with its place among the copies.
    pub fn move_to(&'a self, to: &'a Self) -> Result<(), Error> {
        to.expect_empty()?;
        let capability = self.get().ok_or(Error::BadSlot)?;
        to.arrived(capability);
        self.move_node(to, Tracked::assume_new());
        self.departed(capability);
        Ok(())
    }

    /// Empties it. Its children become those of its parent, or each the first of a tree of its
    /// own if it has none.
    pub fn delete(&'a self) -> Result<(), Error> {
        let capability = self.get().ok_or(Error::BadSlot)?;
        self.remove(Tracked::assume_new());
        self.departed(capability);
        Ok(())
    }

    /// Deletes all that descends from it, and calls `emptied` for each, with whether it was the
    /// last capability to its object. That may take long, so it
    /// asks now and then whether to stop. It returns whether it has finished; if not, it is to be
    /// called again.
    pub fn revoke(
        &'a self,
        stop: impl Fn() -> bool,
        emptied: impl Fn(&'a Self, Capability<'a>, bool),
    ) -> Result<bool, Error> {
        self.get().ok_or(Error::BadSlot)?;
        let by = Revoke { stop, emptied };
        Ok(self.revoke_by(&by, REVOKED_AT_ONCE, Tracked::assume_new()))
    }

    /// It is to get this. An endpoint counts by how many capabilities it can be received from, and a
    /// thread knows where the one to answer it is.
    fn arrived(&'a self, capability: Capability<'a>) {
        if let Object::Reply(caller) = capability.object {
            caller.answered_by.set(Some(self));
        }
        if let Some(endpoint) = capability.receives_from() {
            endpoint.add_way_to_receive();
        }
    }

    /// It had this.
    fn departed(&self, capability: Capability<'a>) {
        if let Some(endpoint) = capability.receives_from() {
            endpoint.remove_way_to_receive();
        }
        if let Object::Reply(caller) = capability.object
            // It may have moved.
            && (caller.answered_by.get()).is_some_and(|by| core::ptr::eq(by, self))
        {
            caller.answered_by.set(None);
        }
    }
}

impl<'a> Table<'a> {
    #[allow(
        clippy::declare_interior_mutable_const,
        reason = "to make new ones from"
    )]
    pub const EMPTY: Self = Self {
        next: Cell::new(None),
        slots: [const { Slot::EMPTY }; SLOTS - 1],
    };

    /// The slot of this number, which may be empty. 0 is none, so that a zero that a program has
    /// by mistake never names anything.
    pub fn slot(&self, number: usize) -> Result<&Slot<'a>, Error> {
        let slot = self.slots.get(number.wrapping_sub(1));
        slot.ok_or(Error::BadSlot)
    }

    fn slots(&self) -> impl Iterator<Item = &Slot<'a>> {
        self.slots.iter()
    }

    /// The capability in the slot of this number.
    pub fn get(&self, number: usize) -> Result<Capability<'a>, Error> {
        self.slot(number)?.get().ok_or(Error::BadSlot)
    }
}

#[cfg(kani)]
mod proofs;
#[cfg(test)]
mod tests;
