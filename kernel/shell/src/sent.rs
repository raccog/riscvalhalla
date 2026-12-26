//! Programs that came over SSH, by `put`. They stay in this shell's memory until the kernel starts
//! again.

use core::fmt::Write;

use abi::{Error, kind, right, slot};
use loader::PAGE;
use program::{Server, map, retype};

use crate::inbox::Event;
use crate::run;
use crate::terminal::{Ended, Terminal};

/// Slots of the shell, each for the pages of one place.
const FRAMES: [usize; 8] = [13, 14, 15, 19, 28, 29, 30, 31];
/// In each of them. The kernel can do nothing else while it maps them.
const PAGES_AT_ONCE: usize = 128;
/// Of the shell's memory, which `run` leaves for this.
pub const PAGES: usize = FRAMES.len() * PAGES_AT_ONCE;

/// Where they are, behind the addresses at which `run` has a program's pages.
const HERE: usize = abi::DEVICES.end;
const LONGEST: usize = PAGES_AT_ONCE * PAGE;
/// One place is always free, for the next to come: only a whole program takes that of another.
const MOST: usize = FRAMES.len() - 1;
const LONGEST_NAME: usize = 16;

struct Named {
    name: [u8; LONGEST_NAME],
    name_length: usize,
    size: usize,
}

impl Named {
    fn name(&self) -> &[u8] {
        &self.name[..self.name_length]
    }
}

pub struct Sent {
    places: [Option<Named>; FRAMES.len()],
    /// Those that have pages. They get them for the first program that comes, as it takes the kernel a
    /// while to clear so many, and the serial shell never needs them.
    has_pages: [bool; FRAMES.len()],
}

impl Sent {
    pub const fn new() -> Self {
        Self {
            places: [const { None }; FRAMES.len()],
            has_pages: [false; FRAMES.len()],
        }
    }

    fn place_of(&self, name: &[u8]) -> Option<usize> {
        let is_it = |place: &Option<Named>| place.as_ref().is_some_and(|it| it.name() == name);
        self.places.iter().position(is_it)
    }

    pub fn find(&self, name: &[u8]) -> Option<&[u8]> {
        let place = self.place_of(name)?;
        let size = self.places[place].as_ref()?.size;
        // SAFETY: `bytes_of` has mapped it for good, and only what that returns writes there, which nobody
        // can have for as long as this is borrowed.
        Some(unsafe { core::slice::from_raw_parts((HERE + place * LONGEST) as *const u8, size) })
    }

    fn bytes_of(&mut self, place: usize) -> Result<&mut [u8], Error> {
        let address = HERE + place * LONGEST;
        if !self.has_pages[place] {
            let slot = FRAMES[place];
            retype(slot::MEMORY, kind::FRAME, slot, PAGES_AT_ONCE)?;
            map(slot, address, right::READ | right::WRITE)?;
            self.has_pages[place] = true;
        }
        // SAFETY: as in `find`.
        Ok(unsafe { core::slice::from_raw_parts_mut(address as *mut u8, LONGEST) })
    }

    /// Their names and files.
    pub fn list(&self) -> impl Iterator<Item = (&str, &[u8])> {
        let names = self.places.iter().flatten().map(Named::name);
        names.filter_map(|name| Some((core::str::from_utf8(name).ok()?, self.find(name)?)))
    }

    /// Returns whether there was one.
    pub fn drop(&mut self, name: &[u8]) -> bool {
        let place = self.place_of(name);
        if let Some(place) = place {
            self.places[place] = None;
        }
        place.is_some()
    }

    /// Takes all that the visitor sends as a program with this name. Until it is complete, and one
    /// that can be started, nothing changes for those that are there. Returns whether it is now.
    pub fn put(&mut self, terminal: &mut Terminal, name: &[u8]) -> Result<bool, Ended> {
        if !terminal.is_commanded {
            let _ = writeln!(Server, "put works only as: ssh ADDRESS put NAME < FILE");
            return Ok(false);
        }
        let allowed = |&byte: &u8| byte.is_ascii_alphanumeric() || b"-_.".contains(&byte);
        if !(1..=LONGEST_NAME).contains(&name.len()) || !name.iter().all(allowed) {
            let _ = writeln!(
                Server,
                "a name has 1 to {LONGEST_NAME} letters, digits, or - _ ."
            );
            return Ok(false);
        }
        if run::in_image(name).is_some() {
            let _ = writeln!(Server, "the kernel has a program with that name");
            return Ok(false);
        }
        let old = self.place_of(name);
        if old.is_none() && self.places.iter().flatten().count() == MOST {
            let _ = writeln!(
                Server,
                "there are {MOST} programs already; drop removes one"
            );
            return Ok(false);
        }
        let Some(free) = self.places.iter().position(Option::is_none) else {
            unreachable!("there are never more than MOST")
        };
        let bytes = match self.bytes_of(free) {
            Ok(bytes) => bytes,
            Err(why) => {
                let _ = writeln!(Server, "the kernel gives no memory: {why:?}");
                return Ok(false);
            }
        };
        let Some(size) = receive(terminal, bytes)? else {
            let _ = writeln!(Server, "it is larger than {} KiB", LONGEST >> 10);
            return Ok(false);
        };
        if let Err(why) = run::check(&bytes[..size]) {
            let _ = writeln!(
                Server,
                "{size} bytes came, which cannot be started: {why:?}"
            );
            return Ok(false);
        }
        if let Some(old) = old {
            self.places[old] = None;
        }
        let mut named = Named {
            name: [0; LONGEST_NAME],
            name_length: name.len(),
            size,
        };
        named.name[..name.len()].copy_from_slice(name);
        self.places[free] = Some(named);
        let _ = writeln!(Server, "{size} bytes, for run");
        Ok(true)
    }
}

/// Until nothing more comes. Returns how much it was, or None if that is more than there is room for.
/// It goes past `Terminal::typed`, where a byte 3 is Ctrl-C.
fn receive(terminal: &mut Terminal, to: &mut [u8]) -> Result<Option<usize>, Ended> {
    let mut size = 0;
    loop {
        terminal.inbox.read_on();
        match terminal.inbox.next() {
            Event::Typed(_, 0) => return Err(Ended),
            Event::Typed(bytes, count) => {
                let Some(to) = to.get_mut(size..size + count) else {
                    return Ok(None);
                };
                to.copy_from_slice(&bytes[..count]);
                size += count;
            }
            Event::InputOver => {
                terminal.input_over = true;
                return Ok(Some(size));
            }
            // There is no program.
            Event::Asked(_) | Event::Ended => {}
        }
    }
}
