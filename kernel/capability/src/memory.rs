//! Memory that programs hand out: how objects are made of it, and what happens when the last
//! capability to one goes. Memory is used again only once nothing descends from the `Untyped` that
//! it is of, so what is destroyed until then is only to be left by all that refer to it.

use core::cell::Cell;

use abi::{Error, right};

use crate::thread::signal::Notification;
use crate::thread::{Context, Endpoint, Hardware, Scheduler, Thread};
use crate::{Capability, Frame, Object, Slot, Table};

/// Memory that objects can be made of, in pages. It is in the slot itself, which is the only one
/// that has it.
// Or a capability would not be made of whole words, and each copy of one would take a call of memcpy.
#[repr(align(8))]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Untyped {
    /// The number of its first page.
    first: u32,
    pages: u32,
    /// How many from the start on have been given to objects.
    used: u32,
    /// How many from the start on nobody has to clear any more.
    cleared: u32,
}

impl Untyped {
    pub const fn new(first: usize, pages: usize) -> Self {
        assert!(first + pages <= u32::MAX as usize);
        Self {
            first: first as u32,
            pages: pages as u32,
            used: 0,
            cleared: 0,
        }
    }
}

/// What the kernel knows of an address space.
pub struct Space<'a> {
    /// What the kernel switches to it with.
    pub satp: usize,
    /// No other ever has the same, so a frame that was mapped here is not taken for one that is
    /// mapped in a later address space.
    number: Cell<usize>,
    /// Its pages for tables that nothing has used yet.
    next_table: Cell<usize>,
    tables_end: usize,
    /// In the list of all.
    next: Cell<Option<&'a Space<'a>>>,
}

impl Space<'_> {
    /// The range has the numbers of its pages for lower tables, all zeroes.
    pub const fn new(satp: usize, tables: core::ops::Range<usize>) -> Self {
        Self {
            satp,
            number: Cell::new(0),
            next_table: Cell::new(tables.start),
            tables_end: tables.end,
            next: Cell::new(None),
        }
    }

    pub fn number(&self) -> usize {
        self.number.get()
    }

    /// The number of a page for a table.
    pub fn take_table(&self) -> Result<usize, Error> {
        let page = self.next_table.get();
        if page == self.tables_end {
            return Err(Error::NoMemory);
        }
        self.next_table.set(page + 1);
        Ok(page)
    }
}

/// What an object is to be.
#[allow(
    clippy::large_enum_variant,
    reason = "there is one, for as long as the call takes"
)]
pub enum New<'a> {
    CapTable,
    Endpoint,
    Notification,
    Thread {
        table: &'a Table<'a>,
        space: &'a Space<'a>,
        context: Context,
    },
    AddressSpace,
    Frame,
    Untyped,
}

impl New<'_> {
    fn allows(&self, pages: usize) -> bool {
        match self {
            // One for `Space`, and one for the root table.
            Self::AddressSpace => pages >= 3,
            Self::Frame => (1..=Frame::MOST_PAGES).contains(&pages),
            Self::Untyped => pages >= 1,
            _ => pages == 1,
        }
    }
}

impl<'a, H: Hardware> Scheduler<'a, H> {
    /// To be called once for each address space.
    pub fn add_space(&self, space: &'a Space<'a>) {
        let number = self.last_space.get() + 1;
        self.last_space.set(number);
        space.number.set(number);
        space.next.set(self.spaces.replace(Some(space)));
    }

    /// Where the frame is mapped, if that still exists.
    pub fn space_of(&self, frame: Frame) -> Option<&'a Space<'a>> {
        let (number, _) = frame.mapped()?;
        core::iter::successors(self.spaces.get(), |space| space.next.get())
            .find(|space| space.number.get() == number)
    }

    /// Does nothing for a frame that is not mapped.
    pub fn unmap(&self, frame: Frame) {
        if let Some(space) = self.space_of(frame) {
            self.hardware.unmap(frame, space);
        }
    }

    /// Makes an object of the memory in the slot `from`, and puts the capability into the empty
    /// slot `to`. As it clears the memory before, it asks now and then whether to stop. It returns
    /// whether it has finished; if not, it is to be called again.
    pub fn retype(
        &self,
        from: &'a Slot<'a>,
        to: &'a Slot<'a>,
        new: New<'a>,
        pages: usize,
        stop: impl Fn() -> bool,
    ) -> Result<bool, Error> {
        let Some(Object::Untyped(mut untyped)) = from.get().map(|of| of.object) else {
            return Err(Error::WrongKind);
        };
        if !new.allows(pages) {
            return Err(Error::BadArgument);
        }
        to.expect_empty()?;
        // Tables that still have something in them may be of this memory. The caller's own could be
        // among them, or become so, so it has to begin again if it still can.
        if self.is_dying() {
            self.clean_up(&stop);
            return Ok(false);
        }
        if from.descendants().next().is_none() && untyped.used > 0 {
            (untyped.used, untyped.cleared) = (0, 0);
        }
        if pages > (untyped.pages - untyped.used) as usize {
            return Err(Error::NoMemory);
        }
        let first = (untyped.first + untyped.used) as usize;
        let used = untyped.used + pages as u32;
        let to_clear = match new {
            // It clears its own.
            New::Untyped => untyped.used,
            // The kernel clears those for tables when it takes them.
            New::AddressSpace => untyped.used + 2,
            _ => used,
        };
        while untyped.cleared < to_clear {
            self.hardware
                .clear((untyped.first + untyped.cleared) as usize);
            untyped.cleared += 1;
            from.set_object(Object::Untyped(untyped));
            if untyped.cleared < to_clear && stop() {
                return Ok(false);
            }
        }
        untyped.used = used;
        untyped.cleared = untyped.cleared.max(used);
        from.set_object(Object::Untyped(untyped));
        let (object, rights) = self.make(new, first, pages);
        from.add_child(to, Capability { object, rights });
        Ok(true)
    }

    /// Of these pages, with all rights that there are to it.
    fn make(&self, new: New<'a>, first: usize, pages: usize) -> (Object<'a>, u8) {
        let hardware = &self.hardware;
        match new {
            New::CapTable => {
                let table = hardware.place(first, Table::EMPTY);
                (Object::CapTable(table), right::READ | right::WRITE)
            }
            New::Endpoint => {
                let endpoint = Object::Endpoint(hardware.place(first, Endpoint::new()), 0);
                (endpoint, right::SEND | right::RECEIVE)
            }
            New::Notification => {
                let notification = hardware.place(first, Notification::new());
                self.add_notification(notification);
                let rights = right::SIGNAL | right::WAIT;
                (Object::Notification(notification), rights)
            }
            New::Thread {
                table,
                space,
                context,
            } => {
                let thread = Thread::new(self.last_thread.get() + 1, space, table, context);
                let thread = hardware.place(first, thread);
                self.add_thread(thread);
                (Object::Thread(thread), right::CONTROL)
            }
            New::AddressSpace => {
                let satp = hardware.make_root(first + 1);
                let space = Space::new(satp, first + 2..first + pages);
                let space = hardware.place(first, space);
                self.add_space(space);
                (Object::AddressSpace(space), right::MAP)
            }
            New::Frame => {
                let frame = Frame::new(first * Frame::PAGE, pages);
                let rights = right::READ | right::WRITE | right::EXECUTE;
                (Object::Frame(frame), rights)
            }
            New::Untyped => (Object::Untyped(Untyped::new(first, pages)), right::RETYPE),
        }
    }

    /// The last capability to it has gone. Afterwards nothing refers to it any more, but for a
    /// table, which `clean_up` has to empty first.
    pub(crate) fn destroy(&self, object: Object<'a>) {
        match object {
            Object::Thread(thread) => {
                self.stop(thread);
                self.remove_thread(thread);
            }
            Object::CapTable(table) => {
                for thread in self.threads() {
                    if thread
                        .table
                        .get()
                        .is_some_and(|of| core::ptr::eq(of, table))
                    {
                        self.stop(thread);
                        thread.table.set(None);
                    }
                }
                table.set_next(self.dying.replace(Some(table)));
            }
            Object::AddressSpace(space) => {
                for thread in self.threads() {
                    if thread
                        .space
                        .get()
                        .is_some_and(|of| core::ptr::eq(of, space))
                    {
                        self.stop(thread);
                        thread.space.set(None);
                    }
                }
                remove(&self.spaces, space, |space| &space.next);
                self.hardware.leave(space);
            }
            Object::Notification(notification) => self.remove_notification(notification),
            // Whoever waited at an endpoint did so by a capability. The others are not of memory
            // that programs hand out, or nothing refers to them.
            _ => {}
        }
    }

    /// Whether there is something for `clean_up`.
    pub fn is_dying(&self) -> bool {
        self.dying.get().is_some()
    }

    /// Empties the tables that were destroyed. A slot of one may have the last capability to
    /// another, which then is next. That may take long, so it asks after each slot whether to stop.
    /// It returns whether it has finished.
    pub fn clean_up(&self, stop: impl Fn() -> bool) -> bool {
        while let Some(table) = self.dying.get() {
            let used = table.slots().skip(1).find(|slot| slot.get().is_some());
            let Some(slot) = used else {
                self.dying.set(table.take_next());
                continue;
            };
            let deleted = self.delete(slot);
            debug_assert!(deleted.is_ok());
            if stop() {
                return !self.is_dying();
            }
        }
        true
    }
}

/// Takes something out of a list in which each knows the next.
pub(crate) fn remove<'a, T>(
    first: &Cell<Option<&'a T>>,
    which: &'a T,
    next: impl Fn(&'a T) -> &'a Cell<Option<&'a T>>,
) {
    let is_it = |cell: &Cell<Option<&'a T>>| cell.get().is_some_and(|of| core::ptr::eq(of, which));
    if is_it(first) {
        first.set(next(which).take());
        return;
    }
    let mut at = first.get();
    while let Some(this) = at {
        if is_it(next(this)) {
            next(this).set(next(which).take());
            return;
        }
        at = next(this).get();
    }
}

/// The first slot of a table is never used, so one that is to be emptied has the next there.
impl<'a> Table<'a> {
    fn set_next(&self, next: Option<&'a Table<'a>>) {
        self.0[0].capability.set(next.map(|table| Capability {
            object: Object::CapTable(table),
            rights: 0,
        }));
    }

    fn take_next(&self) -> Option<&'a Table<'a>> {
        match self.0[0].capability.take()?.object {
            Object::CapTable(table) => Some(table),
            _ => None,
        }
    }
}

#[cfg(kani)]
pub(crate) mod proofs;
#[cfg(test)]
mod tests;
