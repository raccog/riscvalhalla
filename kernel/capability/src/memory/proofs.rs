//! Proofs with Kani of how memory is handed out, for any `Untyped` of any size. As for the slots, each
//! begins with any state in which `Untyped::holds`.
//!
//! What is true of every page is shown for one that can be any: the hardware here watches it.

extern crate std;

use std::boxed::Box;

use super::*;

/// How many pages at most have to be cleared in one call. More are like several calls, each of
/// which was stopped.
const TO_CLEAR: u32 = 3;

pub(crate) struct Watch {
    page: usize,
    /// Whether there may be something in it that a program wrote.
    dirty: Cell<bool>,
    /// Where an object was placed.
    placed: Cell<Option<usize>>,
}

impl Watch {
    /// That does nothing.
    pub(crate) fn none() -> Self {
        Self {
            page: 0,
            dirty: Cell::new(false),
            placed: Cell::new(None),
        }
    }
}

impl Hardware for Watch {
    fn core(&self) -> usize {
        0
    }
    fn stop_core(&self, _: usize) {}
    fn interrupt(&self, _: usize) {}
    fn unmap(&self, _: Frame, _: &Space) {}
    fn clear(&self, page: usize) {
        if page == self.page {
            self.dirty.set(false);
        }
    }
    fn place<'a, T: 'a>(&self, page: usize, value: T) -> &'a T {
        assert!(self.placed.replace(Some(page)).is_none());
        Box::leak(Box::new(value))
    }
    fn make_root(&self, page: usize) -> usize {
        page
    }
    fn leave(&self, _: &Space) {}
    fn enable(&self, _: usize) {}
    fn complete(&self, _: usize) {}
    fn disable(&self, _: usize) {}
}

impl Untyped {
    fn any() -> Self {
        let untyped = Self {
            first: kani::any(),
            pages: kani::any(),
            used: kani::any(),
            cleared: kani::any(),
        };
        kani::assume(untyped.holds());
        untyped
    }

    fn holds(&self) -> bool {
        self.first.checked_add(self.pages).is_some()
            && self.used <= self.cleared
            && self.cleared <= self.pages
    }

    /// Whether this page is among those that count as cleared, and are not given to an object.
    fn counts_as_clean(&self, page: usize) -> bool {
        let first = self.first as usize;
        (first + self.used as usize..first + self.cleared as usize).contains(&page)
    }
}

fn slot<'a>() -> &'a Slot<'a> {
    Box::leak(Box::new(Slot::EMPTY))
}

fn untyped_in(slot: &Slot) -> Untyped {
    match slot.get().map(|of| of.object) {
        Some(Object::Untyped(untyped)) => untyped,
        _ => unreachable!(),
    }
}

fn retypes(new: New<'static>) {
    let watch = Watch {
        page: kani::any(),
        dirty: Cell::new(kani::any()),
        placed: Cell::new(None),
    };
    let scheduler = Scheduler::new(watch);
    let watch = &scheduler.hardware;
    let (from, to, older) = (slot(), slot(), slot());
    let before = Untyped::any();
    kani::assume(!(before.counts_as_clean(watch.page) && watch.dirty.get()));
    let rights = kani::any();
    let object = Object::Untyped(before);
    from.create(Capability { object, rights }).unwrap();
    // Something may descend from it already. If not, all of the memory can be used again.
    let has_older = kani::any();
    if has_older {
        let object = Object::Untyped(Untyped::new(0, 1));
        from.insert_child(older, Capability { object, rights }, Tracked::assume_new());
    }
    let begin = if has_older { before.used } else { 0 };
    let cleared = if has_older || before.used == 0 {
        before.cleared
    } else {
        0
    };
    let pages: usize = kani::any();
    kani::assume(
        pages > before.pages as usize
            || begin as usize + pages <= cleared as usize + TO_CLEAR as usize,
    );
    let is_untyped = matches!(new, New::Untyped);
    let is_space = matches!(new, New::AddressSpace);
    kani::assume(!is_untyped || begin - begin.min(cleared) <= TO_CLEAR);
    let is_frame = matches!(new, New::Frame);
    let allowed = new.allows(pages);

    let result = scheduler.retype(from, to, new, pages, kani::any::<bool>);

    let after = untyped_in(from);
    assert!(after.holds());
    assert!((after.first, after.pages) == (before.first, before.pages));
    // So nothing dirty is ever taken for clean, also not after it was stopped.
    assert!(!(after.counts_as_clean(watch.page) && watch.dirty.get()));
    let fits = pages <= (before.pages - begin) as usize;
    match result {
        Ok(true) => {
            assert!(allowed && fits);
            // Behind all that older ones have, and within this memory.
            let first = (before.first + begin) as usize;
            let end = first + pages;
            assert!(after.used == begin + pages as u32);
            assert!(end <= (before.first + before.pages) as usize);
            assert!(from.raw().next.is_some_and(|of| core::ptr::eq(of, to)));
            assert!(to.raw().depth == 1);
            assert!(!has_older || to.raw().next.is_some_and(|of| core::ptr::eq(of, older)));
            let has_page = (first..end).contains(&watch.page);
            if is_untyped {
                let child = untyped_in(to);
                assert!((child.first as usize, child.pages as usize) == (first, pages));
                assert!((child.used, child.cleared) == (0, 0));
            } else if is_space {
                assert!(watch.placed.get() == Some(first));
                let Some(Object::AddressSpace(space)) = to.get().map(|of| of.object) else {
                    unreachable!()
                };
                assert!((space.next_table.get(), space.tables_end) == (first + 2, end));
                assert!(!(first..first + 2).contains(&watch.page) || !watch.dirty.get());
            } else {
                // No program sees what another had there.
                assert!(!has_page || !watch.dirty.get());
                if is_frame {
                    let Some(Object::Frame(frame)) = to.get().map(|of| of.object) else {
                        unreachable!()
                    };
                    assert!(frame.physical() == first * Frame::PAGE && frame.pages() == pages);
                    assert!(frame.mapped().is_none());
                } else {
                    assert!(watch.placed.get() == Some(first));
                }
            }
            kani::cover!(has_page && has_older);
        }
        Ok(false) => {
            assert!(allowed && fits && to.get().is_none() && watch.placed.get().is_none());
            assert!(after.used == begin && after.cleared > cleared);
            kani::cover!();
        }
        Err(error) => {
            assert!(
                error
                    == if allowed {
                        Error::NoMemory
                    } else {
                        Error::BadArgument
                    }
            );
            assert!(!(allowed && fits) && to.get().is_none() && after == before);
            kani::cover!(allowed);
        }
    }
}

macro_rules! prove {
    ($($name:ident $new:expr;)*) => {
        $(
            #[kani::proof]
            #[kani::unwind(5)]
            fn $name() {
                retypes($new);
            }
        )*
    };
}

prove! {
    makes_frames New::Frame;
    makes_untyped New::Untyped;
    makes_endpoints New::Endpoint;
    makes_notifications New::Notification;
    makes_spaces New::AddressSpace;
}

/// These are the largest, so they take the longest.
#[kani::proof]
#[kani::unwind(65)]
fn makes_tables() {
    retypes(New::CapTable);
}

/// A slot has both in one word.
#[kani::proof]
fn frames_keep_their_address_and_size() {
    let (page, pages): (usize, usize) = (kani::any(), kani::any());
    kani::assume(page <= usize::MAX / Frame::PAGE && (1..=Frame::MOST_PAGES).contains(&pages));
    let frame = Frame::new(page * Frame::PAGE, pages);
    let (space, address) = (kani::any(), kani::any());
    let mapped = frame.mapped_at(space, address);
    for frame in [frame, mapped, mapped.unmapped()] {
        assert!(frame.physical() == page * Frame::PAGE && frame.pages() == pages);
    }
    assert!(mapped.mapped() == (space != 0).then_some((space, address)));
    assert!(mapped.unmapped().mapped().is_none());
}

/// Each page is given out once, and none but its own.
#[kani::proof]
fn spaces_give_out_their_tables_once() {
    let tables: core::ops::Range<usize> = kani::any()..kani::any();
    kani::assume(tables.start <= tables.end);
    let space = Space::new(0, tables.clone());
    let taken: usize = kani::any();
    kani::assume(tables.contains(&taken) || taken == tables.end);
    space.next_table.set(taken);
    match space.take_table() {
        Ok(page) => {
            assert!(page == taken && tables.contains(&page));
            assert!(space.next_table.get() == page + 1);
        }
        Err(error) => assert!(error == Error::NoMemory && taken == tables.end),
    }
}
