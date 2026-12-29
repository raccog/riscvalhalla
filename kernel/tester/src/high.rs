//! Memory with tags that is so high that these are in another part of the table of tags than those of
//! an image. The program has no others. In the end it is stopped for a wrong tag.

use core::fmt::Write;

use abi::{Error, TAGGED, kind, pages_for_tags, right, slot};
use program::{Server, delete, exit, map, map_into, retype, tags};

use crate::settle;

const FRAME: usize = 16;
const OTHER_FRAME: usize = 17;
const MEMORY: usize = 18;
const SPACE: usize = 19;

const PAGE: usize = 4096;
/// A page of a page table's highest level but one has the tags of this much.
const PART: usize = 32 << 30;
const HERE: usize = PART + (8 << 30);
const RIGHTS: u8 = right::READ | right::WRITE | TAGGED;

/// Maps two pages, of which the second is the first of another part, into a new address space that has
/// this many pages for their tags.
fn map_across(pages: usize) -> Result<(), Error> {
    assert_eq!(retype(slot::UNTYPED, kind::UNTYPED, MEMORY, 16), Ok(()));
    // Two for itself, and two tables of two levels for the pages.
    let made = retype(MEMORY, kind::ADDRESS_SPACE, SPACE, 6 + pages);
    assert_eq!(made, Ok(()));
    assert_eq!(retype(MEMORY, kind::FRAME, OTHER_FRAME, 2), Ok(()));
    let mapped = map_into(SPACE, OTHER_FRAME, PART - PAGE, RIGHTS);
    for slot in [OTHER_FRAME, SPACE, MEMORY] {
        assert_eq!(delete(slot), Ok(0));
    }
    mapped
}

pub fn first() -> ! {
    assert_eq!(tags::random(), None);
    assert_eq!(retype(slot::UNTYPED, kind::FRAME, FRAME, 1), Ok(()));
    assert_eq!(map(FRAME, HERE, RIGHTS), Ok(()));
    let has_tagging = tags::random().is_some();
    let enough = pages_for_tags(PART - PAGE, PART + PAGE);
    assert_eq!(map_across(enough), Ok(()));
    if !has_tagging {
        let _ = writeln!(Server, "there is no memory tagging");
        exit(0)
    }
    assert_eq!(map_across(enough - 1), Err(Error::NoMemory));

    let right = tags::with_tag(HERE as *mut usize, 5);
    // SAFETY: it is mapped, and only pointers with this tag are used from here on.
    unsafe {
        tags::set(right, PAGE);
        right.write_volatile(1);
    }
    let _ = writeln!(Server, "high memory has tags");
    // The console server runs in between, and the core has to check the tags again after that.
    settle();
    assert!(
        tags::random().is_some(),
        "the tags are not checked any more"
    );
    // SAFETY: the same.
    assert_eq!(unsafe { right.read_volatile() }, 1);
    // SAFETY: it only reads.
    let read = unsafe { tags::with_tag(right, 6).read_volatile() };
    let _ = writeln!(Server, "a wrong tag has read {read}");
    exit(1)
}
