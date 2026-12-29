//! What capabilities name and allow, with a proof of two rules for any number of them:
//!
//! - What was copied from a capability is to the same object, and has no right that it has not. A
//!   label of an endpoint stays.
//! - Two capabilities have no memory in common, but if they are to the same object, or one is
//!   `Untyped` and the other was made of it.
//!
//! `fits` says that of two. The proof takes as given that it is so of what `create` puts in, which
//! only the kernel does as it starts, and for answers, which have no memory. And that `Maker::make`
//! puts an object where it is told to.
#![allow(
    dead_code,
    non_shorthand_field_patterns,
    clippy::collapsible_if,
    clippy::assign_op_pattern,
    reason = "some is for the proof only, and Verus does not take all that Rust does"
)]

use abi::Error;
use vstd::prelude::*;

use crate::Table;
use crate::memory::Space;
use crate::thread::signal::{Irq, Notification};
use crate::thread::{Endpoint, Thread};
#[cfg(verus_keep_ghost)]
use crate::tree::Entry;
use crate::tree::{Authority, Forest, Slot};
#[cfg(verus_keep_ghost)]
use crate::tree::{
    all_fit, at, below, child_fits, descends, listed, one_fits, place, placed, same_depths,
    two_fit, valid,
};

verus! {

#[verifier::external_type_specification]
#[verifier::external_body]
pub struct ExTable<'a>(Table<'a>);
#[verifier::external_type_specification]
#[verifier::external_body]
pub struct ExThread<'a>(Thread<'a>);
#[verifier::external_type_specification]
#[verifier::external_body]
pub struct ExSpace<'a>(Space<'a>);
#[verifier::external_type_specification]
#[verifier::external_body]
pub struct ExEndpoint<'a>(Endpoint<'a>);
#[verifier::external_type_specification]
#[verifier::external_body]
pub struct ExNotification<'a>(Notification<'a>);
#[verifier::external_type_specification]
#[verifier::external_body]
pub struct ExIrq<'a>(Irq<'a>);
#[verifier::external_type_specification]
pub struct ExError(Error);

/// What a capability names.
#[derive(Clone, Copy)]
pub enum Object<'a> {
    CapTable(&'a Table<'a>),
    Thread(&'a Thread<'a>),
    AddressSpace(&'a Space<'a>),
    /// With a label, or 0. It tells who receives a message which capability it came through.
    Endpoint(&'a Endpoint<'a>, usize),
    /// The answer that this thread waits for. There is never a second one for the same.
    Reply(&'a Thread<'a>),
    Frame(Frame),
    Notification(&'a Notification<'a>),
    Irq(&'a Irq<'a>),
    Untyped(Untyped),
}

/// Pages of memory or of a device, and where this capability has them mapped.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Frame {
    /// The physical address, and in its low bits how many pages. A slot has no room for more.
    pub(crate) pages: usize,
    /// The number of the address space, or 0 if it is not mapped. That may exist no more.
    pub(crate) space: usize,
    pub(crate) address: usize,
}

/// Memory that objects can be made of, in pages. It is in the slot itself, which is the only one
/// that has it.
// Or a capability would not be made of whole words, and each copy of one would take a call of memcpy.
#[repr(align(8))]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Untyped {
    /// The number of its first page.
    pub(crate) first: u32,
    pub(crate) pages: u32,
    /// How many from the start on have been given to objects.
    pub(crate) used: u32,
    /// How many from the start on nobody has to clear any more.
    pub(crate) cleared: u32,
}

#[derive(Clone, Copy)]
pub struct Capability<'a> {
    pub object: Object<'a>,
    /// Bits of `abi::right`.
    pub rights: u8,
}

/// Pages, by the numbers of the first and of the one behind the last.
pub ghost struct Pages {
    pub start: int,
    pub end: int,
}

impl Pages {
    pub open(crate) spec fn apart(self, other: Pages) -> bool {
        self.end <= other.start || other.end <= self.start || self.start >= self.end || other.start >= other.end
    }

    pub open(crate) spec fn within(self, other: Pages) -> bool {
        self.start >= self.end || other.start <= self.start && self.end <= other.end
    }
}

/// Where the kernel has put an object.
pub uninterp spec fn pages_of<T>(object: &T) -> Pages;

impl<'a> Object<'a> {
    pub open(crate) spec fn memory(self) -> Pages {
        match self {
            Object::CapTable(of) => pages_of(of),
            Object::Thread(of) => pages_of(of),
            Object::AddressSpace(of) => pages_of(of),
            Object::Endpoint(of, _) => pages_of(of),
            Object::Notification(of) => pages_of(of),
            Object::Frame(of) => of.memory(),
            Object::Untyped(of) => of.memory(),
            // These are no objects of their own.
            Object::Reply(_) | Object::Irq(_) => Pages { start: 0, end: 0 },
        }
    }

    /// Never of `Untyped`, which has no copies.
    pub open(crate) spec fn same(self, other: Self) -> bool {
        match (self, other) {
            (Object::CapTable(a), Object::CapTable(b)) => a == b,
            (Object::Thread(a), Object::Thread(b)) => a == b,
            (Object::AddressSpace(a), Object::AddressSpace(b)) => a == b,
            (Object::Endpoint(a, _), Object::Endpoint(b, _)) => a == b,
            (Object::Notification(a), Object::Notification(b)) => a == b,
            (Object::Irq(a), Object::Irq(b)) => a == b,
            (Object::Frame(a), Object::Frame(b)) => a.pages == b.pages,
            _ => false,
        }
    }

    pub open(crate) spec fn keeps_label(self, copy: Self) -> bool {
        match (self, copy) {
            (Object::Endpoint(_, label), Object::Endpoint(_, new)) => label != 0 ==> new == label,
            _ => true,
        }
    }
}

impl Frame {
    pub open(crate) spec fn memory(self) -> Pages {
        Pages { start: self.pages as int / 4096, end: self.pages as int / 4096 + self.pages as int % 4096 }
    }

    /// These pages, not mapped.
    pub(crate) const fn of(first: usize, pages: usize) -> (frame: Self)
        requires 1 <= pages <= 512, first * 4096 + 4096 <= usize::MAX,
        ensures frame.memory() == (Pages { start: first as int, end: first + pages }), frame.space == 0, frame.address == 0,
    {
        let physical = first * 4096;
        proof {
            assert(physical | pages == physical + pages) by (bit_vector) requires physical % 4096 == 0, pages < 4096;
        }
        Self { pages: physical | pages, space: 0, address: 0 }
    }

    pub fn physical(&self) -> (address: usize)
        ensures address == self.memory().start * 4096,
    {
        proof {
            let of = self.pages;
            assert(of & !4095 == of / 4096 * 4096) by (bit_vector);
        }
        self.pages & !4095
    }

    pub fn pages(&self) -> (pages: usize)
        ensures pages == self.memory().end - self.memory().start,
    {
        self.pages % 4096
    }

    pub(crate) fn mapped_as(self, other: Self) -> (frame: Self)
        ensures frame.pages == self.pages, frame.space == other.space, frame.address == other.address,
    {
        Self { pages: self.pages, space: other.space, address: other.address }
    }
}

impl Untyped {
    pub open(crate) spec fn memory(self) -> Pages {
        Pages { start: self.first as int, end: self.first + self.pages }
    }

    /// What has been given to objects.
    pub open(crate) spec fn given(self) -> Pages {
        Pages { start: self.first as int, end: self.first + self.used }
    }
}

impl<'a> Authority for Capability<'a> {
    open(crate) spec fn good(self) -> bool {
        match self.object {
            Object::Untyped(of) => of.used <= of.pages && of.cleared <= of.pages && of.first + of.pages <= u32::MAX,
            _ => true,
        }
    }

    open(crate) spec fn fits(self, behind: Self, descends: bool) -> bool {
        let (a, b) = (self.object, behind.object);
        match a {
            Object::Untyped(of) if descends => b.memory().within(of.given()),
            _ => {
                &&& a.same(b) || a.memory().apart(b.memory())
                &&& descends ==> a.same(b) && behind.rights & !self.rights == 0 && a.keeps_label(b)
            }
        }
    }
}

/// An answer always can be put into a slot.
pub proof fn answers_fit<'a>(before: Capability<'a>, answer: Capability<'a>)
    requires answer.object is Reply,
    ensures answer.good(), before.fits(answer, false),
{
}

/// The two rules in words of their own, of any two slots of any state that `holds` allows.
pub proof fn keeps_apart<'a>(v: Seq<Entry<Capability<'a>>>, i: int, j: int)
    requires all_fit(v), 0 <= i < j < v.len(),
    ensures
        ({
            let (a, b) = (v[i].capability, v[j].capability);
            &&& a.object.memory().apart(b.object.memory()) || a.object.same(b.object) || a.object is Untyped && below(v, i, j)
            &&& below(v, i, j) && !(a.object is Untyped) ==> a.object.same(b.object) && b.rights & !a.rights == 0
        }),
{
    two_fit(v, i, j);
}

/// What the scheduler does as `retype` makes an object.
pub trait Maker<'a, N>: Sized {
    /// Of this many pages. It says how many of them are to be cleared before.
    fn to_clear(&self, new: &N, pages: u32) -> (count: u32)
        ensures count <= pages;

    fn clear(&self, page: usize);

    fn stop(&self) -> bool;

    /// Of the pages from `first` on.
    fn make(&self, new: N, first: usize, pages: usize) -> (capability: Capability<'a>)
        requires 1 <= pages, first + pages <= u32::MAX,
        ensures
            capability.good(),
            capability.object.memory().within(Pages { start: first as int, end: first + pages }),
    ;
}

impl<'a> Slot<'a, Capability<'a>> {
    /// The endpoint or thread that it is of is to know.
    #[verifier::external_body]
    fn note_arrival(&'a self, capability: Capability<'a>) {
        self.arrived(capability);
    }

    /// Copies it to an empty slot, with a label if that is not 0.
    pub(crate) fn copy_as(&'a self, to: &'a Self, rights: u8, label: Option<usize>, Tracked(forest): Tracked<&mut Forest<'a, Capability<'a>>>) -> (result: Result<(), Error>)
        requires old(forest).holds(), old(forest).knows(self.id()), old(forest).knows(to.id()),
        ensures
            final(forest).holds(),
            forall|id| old(forest).knows(id) == #[trigger] final(forest).knows(id),
            result is Err ==> *final(forest) == *old(forest),
            result is Ok ==> ({
                let (v, w) = (old(forest)@, final(forest)@);
                let i = place(v, self.id());
                let new = w[i + 1];
                &&& listed(v, self.id()) && !listed(v, to.id())
                &&& w == v.insert(i + 1, new) && new.id == to.id() && new.depth == v[i].depth + 1
                &&& new.capability.rights == v[i].capability.rights & rights
                &&& new.capability.object.same(v[i].capability.object)
            }),
    {
        if to.is_used(Tracked(forest)) {
            return Err(Error::SlotInUse);
        }
        let Some(source) = self.capability(Tracked(forest)) else {
            return Err(Error::BadSlot);
        };
        let object = match (source.object, label) {
            (Object::Endpoint(endpoint, 0), Some(label)) if label != 0 => Object::Endpoint(endpoint, label),
            (_, Some(_)) | (Object::Reply(_) | Object::Untyped(_), None) => return Err(Error::BadArgument),
            (Object::Frame(frame), None) => Object::Frame(frame.mapped_as(Frame { pages: 0, space: 0, address: 0 })),
            (object, None) => object,
        };
        let new = Capability { object, rights: source.rights & rights };
        proof {
            forest.is_fit();
            copy_fits(forest@, place(forest@, self.id()), new, rights);
        }
        to.note_arrival(new);
        self.insert_child(to, new, Tracked(forest));
        Ok(())
    }

    /// Notes where its frame is mapped now. If it has none, nothing happens.
    pub(crate) fn set_mapping(&self, mapping: Frame, Tracked(forest): Tracked<&mut Forest<'a, Capability<'a>>>)
        requires old(forest).holds(), old(forest).knows(self.id()),
        ensures final(forest).holds(), forall|id| old(forest).knows(id) == #[trigger] final(forest).knows(id),
    {
        if let Some(Capability { object: Object::Frame(frame), rights }) = self.capability(Tracked(forest)) {
            let new = Capability { object: Object::Frame(frame.mapped_as(mapping)), rights };
            proof {
                let v = forest@;
                let i = place(v, self.id());
                forest.is_fit();
                assert forall|k: int| 0 <= k < i implies (#[trigger] v[k]).capability.fits(new, below(v, k, i)) by {
                    two_fit(v, k, i);
                }
                assert forall|k: int| i < k < v.len() implies new.fits((#[trigger] v[k]).capability, below(v, i, k)) by {
                    two_fit(v, i, k);
                }
            }
            self.set_capability(new, Tracked(forest));
        }
    }

    /// Makes an object of the memory in this slot, and puts the capability into an empty one. As
    /// it clears the memory before, it asks now and then whether to stop. It returns whether it
    /// has finished; if not, it is to be called again.
    pub(crate) fn hand_out<N, M: Maker<'a, N>>(&'a self, to: &'a Self, new: N, pages: usize, by: &M, Tracked(forest): Tracked<&mut Forest<'a, Capability<'a>>>) -> (result: Result<bool, Error>)
        requires old(forest).holds(), old(forest).knows(self.id()), old(forest).knows(to.id()),
        ensures
            final(forest).holds(),
            forall|id| old(forest).knows(id) == #[trigger] final(forest).knows(id),
            result == Ok::<bool, Error>(true) ==> ({
                // Of as many pages as were asked for, behind all that was given out before.
                let after = final(forest)@[place(final(forest)@, self.id())].capability.object;
                after matches Object::Untyped(of) && pages <= of.used
            }),
    {
        if pages == 0 {
            return Err(Error::BadArgument);
        }
        if to.is_used(Tracked(forest)) {
            return Err(Error::SlotInUse);
        }
        let Some(Capability { object: Object::Untyped(untyped), rights }) = self.capability(Tracked(forest)) else {
            return Err(Error::WrongKind);
        };
        let mut untyped = untyped;
        proof { forest.is_fit(); one_fits(forest@, place(forest@, self.id())); }
        if untyped.used > 0 && !self.has_child(Tracked(forest)) {
            untyped.used = 0;
            untyped.cleared = 0;
        }
        // Before it is cut to 32 bits.
        if pages > (untyped.pages - untyped.used) as usize {
            return Err(Error::NoMemory);
        }
        let pages = pages as u32;
        let ghost i = place(forest@, self.id());
        let used = untyped.used + pages;
        let to_clear = untyped.used + by.to_clear(&new, pages);
        let ghost given = untyped.given();
        proof {
            let v = forest@;
            assert(at(v, i, self.id()));
            assert forall|k: int| #[trigger] below(v, i, k) implies v[k].capability.object.memory().within(given) by {
                two_fit(v, i, k);
                placed(v, k);
                assert(descends(v, self.id(), v[k].id));
            }
        }
        while untyped.cleared < to_clear
            invariant
                forest.holds(), forest.knows(self.id()), forest.knows(to.id()),
                forall|id| old(forest).knows(id) == #[trigger] forest.knows(id),
                listed(forest@, self.id()), !listed(forest@, to.id()), place(forest@, self.id()) == i,
                0 <= i < forest@.len(), forest@[i].capability.rights == rights,
                reuses(forest@, i, untyped), given == untyped.given(),
                untyped.used + pages == used, used <= untyped.pages, to_clear <= used,
                untyped.first + untyped.pages <= u32::MAX, untyped.cleared <= untyped.pages,
            decreases to_clear - untyped.cleared,
        {
            by.clear((untyped.first + untyped.cleared) as usize);
            untyped.cleared = untyped.cleared + 1;
            self.write_untyped(untyped, rights, Ghost(i), Ghost(given), Tracked(forest));
            if untyped.cleared < to_clear && by.stop() {
                return Ok(false);
            }
        }
        let first = untyped.first + untyped.used;
        let ghost before = untyped;
        untyped.used = used;
        if untyped.cleared < used {
            untyped.cleared = used;
        }
        self.write_untyped(untyped, rights, Ghost(i), Ghost(given), Tracked(forest));
        let capability = by.make(new, first as usize, pages as usize);
        to.note_arrival(capability);
        proof {
            let v = forest@;
            forest.is_fit();
            made_fits(v, i, before, untyped, capability);
        }
        let ghost v = forest@;
        self.insert_child(to, capability, Tracked(forest));
        proof {
            forest.is_fit();
            assert(at(v, i, self.id()));
            assert(forest@[i] == v[i]);
            placed(forest@, i);
        }
        Ok(true)
    }

    /// All that descends from it is still to be in what it has given out.
    fn write_untyped(&'a self, untyped: Untyped, rights: u8, Ghost(i): Ghost<int>, Ghost(given): Ghost<Pages>, Tracked(forest): Tracked<&mut Forest<'a, Capability<'a>>>)
        requires
            old(forest).holds(), old(forest).knows(self.id()), listed(old(forest)@, self.id()), i == place(old(forest)@, self.id()),
            reuses(old(forest)@, i, untyped), rights == old(forest)@[i].capability.rights,
            given_within(old(forest)@, i, given),
        ensures
            final(forest).holds(),
            forall|id| old(forest).knows(id) == #[trigger] final(forest).knows(id),
            forall|id| #[trigger] listed(final(forest)@, id) == listed(old(forest)@, id),
            place(final(forest)@, self.id()) == i, final(forest)@.len() == old(forest)@.len(),
            final(forest)@[i].capability == (Capability { object: Object::Untyped(untyped), rights }),
            final(forest)@[i].id == self.id(),
            reuses(final(forest)@, i, untyped),
            given_within(final(forest)@, i, given),
    {
        let new = Capability { object: Object::Untyped(untyped), rights };
        let ghost v = forest@;
        proof {
            forest.is_fit();
            assert(at(v, i, self.id()));
            assert forall|k: int| 0 <= k < i implies (#[trigger] v[k]).capability.fits(new, below(v, k, i)) by {
                two_fit(v, k, i);
            }
            assert forall|k: int| i < k < v.len() implies new.fits((#[trigger] v[k]).capability, below(v, i, k)) by {
                two_fit(v, i, k);
            }
        }
        self.set_capability(new, Tracked(forest));
        proof {
            let w = forest@;
            forest.is_fit();
            placed(w, i);
            assert forall|k: int| 0 <= k < v.len() implies (#[trigger] v[k]).depth == (#[trigger] w[k]).depth && v[k].id == w[k].id by {}
            assert forall|k: int| #[trigger] below(w, i, k) == below(v, i, k) by { same_depths(v, w, i, k); }
            assert forall|id| #[trigger] listed(w, id) == listed(v, id) by {
                if listed(v, id) { assert(at(w, place(v, id), id)); }
                if listed(w, id) { assert(at(v, place(w, id), id)); }
            }
        }
    }
}

/// All that descends from the one at `i` is in these pages.
pub open(crate) spec fn given_within<'a>(v: Seq<Entry<Capability<'a>>>, i: int, given: Pages) -> bool {
    forall|k: int| #[trigger] below(v, i, k) ==> v[k].capability.object.memory().within(given)
}

/// Whether `untyped` can be put in the place of the one at `i`, which is of the same memory.
pub open(crate) spec fn reuses<'a>(v: Seq<Entry<Capability<'a>>>, i: int, untyped: Untyped) -> bool {
    &&& v[i].capability.object matches Object::Untyped(of) && of.first == untyped.first && of.pages == untyped.pages
    &&& untyped.used <= untyped.pages && untyped.cleared <= untyped.pages && untyped.first + untyped.pages <= u32::MAX
    &&& given_within(v, i, untyped.given())
}

proof fn copy_fits_behind<'a>(before: Capability<'a>, source: Capability<'a>, new: Capability<'a>, rights: u8, descends: bool, is_source: bool)
    requires
        if is_source { before == source } else { before.fits(source, descends) },
        source.object.same(new.object), source.object.keeps_label(new.object),
        source.object.memory() == new.object.memory(),
        new.rights == source.rights & rights,
    ensures before.fits(new, is_source || descends),
{
    let (a, b, c) = (source.rights, rights, before.rights);
    assert((a & b) & !a == 0) by (bit_vector);
    assert(a & !c == 0 ==> (a & b) & !c == 0) by (bit_vector);
}

proof fn copy_fits<'a>(v: Seq<Entry<Capability<'a>>>, i: int, new: Capability<'a>, rights: u8)
    requires
        valid(v), all_fit(v), 0 <= i < v.len(),
        v[i].capability.object.same(new.object), v[i].capability.object.keeps_label(new.object),
        v[i].capability.object.memory() == new.object.memory(),
        new.rights == v[i].capability.rights & rights,
    ensures child_fits(v, i, new),
{
    let source = v[i].capability;
    one_fits(v, i);
    assert forall|k: int| 0 <= k <= i implies (#[trigger] v[k]).capability.fits(new, k == i || below(v, k, i)) by {
        if k < i { two_fit(v, k, i); }
        copy_fits_behind(v[k].capability, source, new, rights, below(v, k, i), k == i);
    }
    assert forall|k: int| i < k < v.len() implies new.fits((#[trigger] v[k]).capability, false) by {
        two_fit(v, i, k);
    }
}

/// What is made of pages that have not been given out fits.
proof fn made_fits<'a>(v: Seq<Entry<Capability<'a>>>, i: int, before: Untyped, after: Untyped, new: Capability<'a>)
    requires
        valid(v), all_fit(v), 0 <= i < v.len(),
        v[i].capability.object == Object::Untyped(after),
        reuses(v, i, after), given_within(v, i, before.given()),
        before.first == after.first, before.used < after.used,
        new.good(),
        new.object.memory().within(Pages { start: before.first + before.used, end: after.first + after.used }),
    ensures child_fits(v, i, new),
{
    assert forall|k: int| 0 <= k <= i implies (#[trigger] v[k]).capability.fits(new, k == i || below(v, k, i)) by {
        if k < i { two_fit(v, k, i); }
    }
    assert forall|k: int| i < k < v.len() implies new.fits((#[trigger] v[k]).capability, false) by {
        two_fit(v, i, k);
        if below(v, i, k) { assert(v[k].capability.object.memory().within(before.given())); }
    }
}

} // verus!
