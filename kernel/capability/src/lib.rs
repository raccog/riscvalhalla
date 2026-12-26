//! Capabilities: records of the kernel that name an object and what may be done with it. A
//! program only ever sees the number of the slot that holds one.
//!
//! A slot that was copied from another is its child. The slots of such a tree are in one list,
//! whichever tables they are in: each is followed by all that descends from it, and `depth` says
//! how far down it is. So a slot's descendants are those behind it up to the first that is not
//! deeper.

#![no_std]

pub mod thread;

use core::cell::Cell;

use abi::{Error, kind, right};
use thread::signal::{Irq, Notification};
use thread::{Endpoint, Thread};

/// What a capability names.
#[derive(Clone, Copy)]
pub enum Object<'a> {
    CapTable(&'a Table<'a>),
    Thread(&'a Thread<'a>),
    /// By what the kernel switches to it with.
    AddressSpace(usize),
    /// With a label, or 0. It tells who receives a message which capability it came through.
    Endpoint(&'a Endpoint<'a>, usize),
    /// The answer that this thread waits for. There is never a second one for the same.
    Reply(&'a Thread<'a>),
    Frame(Frame),
    Notification(&'a Notification<'a>),
    Irq(&'a Irq<'a>),
}

/// Pages of a device, and where this capability has them mapped.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Frame {
    /// The physical address, and in its low bits how many pages. A slot has no room for more.
    pages: usize,
    /// What the kernel switches to the address space with, or 0 if it is not mapped.
    space: usize,
    address: usize,
}

impl Frame {
    const PAGE: usize = 4096;

    pub const fn new(physical: usize, pages: usize) -> Self {
        assert!(physical.is_multiple_of(Self::PAGE) && pages >= 1 && pages <= 16);
        Self {
            pages: physical | pages,
            space: 0,
            address: 0,
        }
    }

    pub fn physical(&self) -> usize {
        self.pages & !(Self::PAGE - 1)
    }

    pub fn pages(&self) -> usize {
        self.pages % Self::PAGE
    }

    /// The address space and the address there.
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
        }
    }
}

#[derive(Clone, Copy)]
pub struct Capability<'a> {
    pub object: Object<'a>,
    /// Bits of `abi::right`.
    pub rights: u8,
}

impl<'a> Capability<'a> {
    pub fn receives_from(&self) -> Option<&'a Endpoint<'a>> {
        match self.object {
            Object::Endpoint(endpoint, _) if self.rights & right::RECEIVE != 0 => Some(endpoint),
            _ => None,
        }
    }
}

/// One cache line, so that to look one up is at most one miss.
#[repr(align(64))]
pub struct Slot<'a> {
    capability: Cell<Option<Capability<'a>>>,
    depth: Cell<u32>,
    previous: Cell<Option<&'a Slot<'a>>>,
    next: Cell<Option<&'a Slot<'a>>>,
}

/// What a page has room for.
pub const SLOTS: usize = 64;

pub struct Table<'a>([Slot<'a>; SLOTS]);

const _: () = assert!(size_of::<Slot>() == 64 && size_of::<Table>() == 4096);
// Objects of later kinds need more, and there is to be room for them.
const _: () = assert!(size_of::<Option<Capability>>() <= 40);

/// How many slots `revoke` deletes before it asks whether to go on.
const REVOKED_AT_ONCE: usize = 64;

impl<'a> Slot<'a> {
    #[allow(
        clippy::declare_interior_mutable_const,
        reason = "to make new ones from"
    )]
    pub const EMPTY: Self = Self {
        capability: Cell::new(None),
        depth: Cell::new(0),
        previous: Cell::new(None),
        next: Cell::new(None),
    };

    pub fn get(&self) -> Option<Capability<'a>> {
        self.capability.get()
    }

    /// Puts in a capability that is no copy of another. Only the kernel makes those.
    pub fn create(&self, capability: Capability<'a>) -> Result<(), Error> {
        self.expect_empty()?;
        self.fill(capability);
        self.depth.set(0);
        Ok(())
    }

    /// Notes where a frame is mapped now.
    pub fn set_frame(&self, frame: Frame) {
        if let Some(mut capability) = self.get() {
            capability.object = Object::Frame(frame);
            self.capability.set(Some(capability));
        }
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
                object: Object::Reply(_),
                ..
            } => Err(Error::BadArgument),
            capability => Ok(capability),
        }
    }

    /// Copies it to an empty slot. The copy has no right that this has not.
    pub fn copy_to(&'a self, to: &'a Self, rights: u8) -> Result<(), Error> {
        to.expect_empty()?;
        self.derive(to, self.to_copy()?, rights);
        Ok(())
    }

    /// As `copy_to`, of an endpoint that has no label, which the copy gets.
    pub fn label_to(&'a self, to: &'a Self, rights: u8, label: usize) -> Result<(), Error> {
        to.expect_empty()?;
        let mut capability = self.get().ok_or(Error::BadSlot)?;
        let Object::Endpoint(endpoint, 0) = capability.object else {
            return Err(Error::BadArgument);
        };
        if label == 0 {
            return Err(Error::BadArgument);
        }
        capability.object = Object::Endpoint(endpoint, label);
        self.derive(to, capability, rights);
        Ok(())
    }

    fn derive(&'a self, to: &'a Self, mut capability: Capability<'a>, rights: u8) {
        capability.rights &= rights;
        if let Object::Frame(frame) = capability.object {
            capability.object = Object::Frame(frame.unmapped());
        }
        to.fill(capability);
        to.depth.set(self.depth.get() + 1);
        to.link(Some(self), self.next.get());
    }

    /// Moves it to an empty slot, with its place among the copies.
    pub fn move_to(&'a self, to: &'a Self) -> Result<(), Error> {
        to.expect_empty()?;
        let capability = self.get().ok_or(Error::BadSlot)?;
        to.fill(capability);
        to.depth.set(self.depth.get());
        to.link(self.previous.get(), self.next.get());
        self.clear();
        Ok(())
    }

    /// Empties it. Its children become those of its parent, or each the first of a tree of its
    /// own if it has none.
    pub fn delete(&'a self) -> Result<(), Error> {
        self.get().ok_or(Error::BadSlot)?;
        for descendant in self.descendants() {
            // Without this it would seem to descend from what is before this slot.
            descendant.depth.set(descendant.depth.get() - 1);
        }
        self.unlink();
        Ok(())
    }

    /// Deletes all that descends from it, and calls `emptied` for each. That may take long, so it
    /// asks now and then whether to stop. It returns whether it has finished; if not, it is to be
    /// called again.
    pub fn revoke(
        &'a self,
        stop: impl Fn() -> bool,
        emptied: impl Fn(&'a Self, Capability<'a>),
    ) -> Result<bool, Error> {
        self.get().ok_or(Error::BadSlot)?;
        let mut deleted = 0;
        // Not `delete`, as the descendants of that slot are next.
        while let Some(descendant) = self.descendants().next() {
            if deleted == REVOKED_AT_ONCE {
                if stop() {
                    return Ok(false);
                }
                deleted = 0;
            }
            let capability = descendant.get();
            descendant.unlink();
            deleted += 1;
            if let Some(capability) = capability {
                emptied(descendant, capability);
            }
        }
        Ok(true)
    }

    fn descendants(&self) -> impl Iterator<Item = &'a Slot<'a>> + use<'a> {
        let depth = self.depth.get();
        core::iter::successors(self.next.get(), |slot| slot.next.get())
            .take_while(move |slot| slot.depth.get() > depth)
    }

    /// Puts this between two that are neighbours, or were but for one that is to go.
    fn link(&'a self, previous: Option<&'a Self>, next: Option<&'a Self>) {
        self.previous.set(previous);
        self.next.set(next);
        if let Some(previous) = previous {
            previous.next.set(Some(self));
        }
        if let Some(next) = next {
            next.previous.set(Some(self));
        }
    }

    fn unlink(&self) {
        let (previous, next) = (self.previous.get(), self.next.get());
        if let Some(previous) = previous {
            previous.next.set(next);
        }
        if let Some(next) = next {
            next.previous.set(previous);
        }
        self.clear();
    }

    /// It is empty. An endpoint counts by how many capabilities it can be received from.
    fn fill(&self, capability: Capability<'a>) {
        if let Some(endpoint) = capability.receives_from() {
            endpoint.add_way_to_receive();
        }
        self.capability.set(Some(capability));
    }

    fn clear(&self) {
        if let Some(endpoint) = self.capability.take().and_then(|of| of.receives_from()) {
            endpoint.remove_way_to_receive();
        }
        self.previous.set(None);
        self.next.set(None);
    }
}

impl<'a> Table<'a> {
    #[allow(
        clippy::declare_interior_mutable_const,
        reason = "to make new ones from"
    )]
    pub const EMPTY: Self = Self([const { Slot::EMPTY }; SLOTS]);

    /// The slot of this number, which may be empty. 0 is none, so that a zero that a program has
    /// by mistake never names anything.
    pub fn slot(&self, number: usize) -> Result<&Slot<'a>, Error> {
        match number {
            0 => Err(Error::BadSlot),
            _ => self.0.get(number).ok_or(Error::BadSlot),
        }
    }

    fn slots(&self) -> impl Iterator<Item = &Slot<'a>> {
        self.0.iter()
    }

    /// The capability in the slot of this number.
    pub fn get(&self, number: usize) -> Result<Capability<'a>, Error> {
        self.slot(number)?.get().ok_or(Error::BadSlot)
    }
}

#[cfg(test)]
mod tests;
