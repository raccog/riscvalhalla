//! What came over SSH, by `put`. With an SD card that is on it, programs in the directory `programs`.
//! Without one, programs stay in this shell's memory until the kernel starts again.

use core::fmt::Write;

use abi::files::Error as FileError;
use abi::{Error, kind, right, slot};
use loader::PAGE;
use program::files::{self, Directory, Problem};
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

/// The root of what is on the card, and a slot for a file that is open only for one command.
pub const ROOT: Directory = Directory(slot::FILES);
pub const FILE: usize = 58;
/// Shared 4 KiB buffer frame for bulk transfers with the file server (allocated on first use).
pub const FILE_BUFFER: usize = 55;
pub const FILE_BUF_VA: usize = abi::DEVICES.start + (1 << 20) + abi::files::BUFFER_SIZE;
const PROGRAMS: &[u8] = b"programs/";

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
    /// Whether `FILE_BUFFER` has been allocated and mapped at `FILE_BUF_VA`.
    has_file_buffer: bool,
}

impl Sent {
    pub const fn new() -> Self {
        Self {
            places: [const { None }; FRAMES.len()],
            has_pages: [false; FRAMES.len()],
            has_file_buffer: false,
        }
    }

    pub fn ensure_file_buffer(&mut self) -> bool {
        if !self.has_file_buffer {
            if retype(slot::MEMORY, kind::FRAME, FILE_BUFFER, 1).is_err() {
                return false;
            }
            if map(FILE_BUFFER, FILE_BUF_VA, right::READ | right::WRITE).is_err() {
                let _ = program::delete(FILE_BUFFER);
                return false;
            }
            self.has_file_buffer = true;
        }
        true
    }

    fn place_of(&self, name: &[u8]) -> Option<usize> {
        let is_it = |place: &Option<Named>| place.as_ref().is_some_and(|it| it.name() == name);
        self.places.iter().position(is_it)
    }

    /// The file of a program, first of those on the card. It says so if that has a problem.
    pub fn find(&mut self, name: &[u8]) -> Option<&[u8]> {
        if !is_name(name) {
            return None;
        }
        match ROOT.open(&[PROGRAMS, name], FILE) {
            Ok((file, size)) => {
                let read = self.load(file, size);
                file.close();
                let (place, size) = read?;
                // SAFETY: as in `in_memory`.
                Some(unsafe { core::slice::from_raw_parts(address_of(place) as *const u8, size) })
            }
            Err(Problem::NoStorage | Problem::Refused(FileError::NotFound)) => self.in_memory(name),
            Err(problem) => {
                let _ = writeln!(Server, "{problem}");
                None
            }
        }
    }

    /// Reads a file from the card into the place that is free. Returns that, and its size.
    fn load(&mut self, file: files::Reader, size: usize) -> Option<(usize, usize)> {
        if size > LONGEST {
            let _ = writeln!(Server, "it is larger than {} KiB", LONGEST >> 10);
            return None;
        }
        let bulk = self.ensure_file_buffer() && file.attach_buffer(FILE_BUFFER).is_ok();
        let (place, bytes) = self.free()?;
        let mut at = 0;
        while at < size {
            let read = if bulk {
                let want = (size - at).min(abi::files::BUFFER_SIZE);
                match file.read_buffer(at, want) {
                    Ok(count @ 1..) => {
                        // SAFETY: `FILE_BUF_VA` is mapped READ|WRITE and `files` finished writing.
                        let src = unsafe {
                            core::slice::from_raw_parts(FILE_BUF_VA as *const u8, count)
                        };
                        bytes[at..at + count].copy_from_slice(src);
                        Ok(count)
                    }
                    other => other,
                }
            } else {
                file.read(at, &mut bytes[at..size])
            };
            match read {
                Ok(count @ 1..) => at += count,
                Ok(0) => return None,
                Err(problem) => {
                    let _ = writeln!(Server, "{problem}");
                    return None;
                }
            }
        }
        Some((place, size))
    }

    /// The place that no program has, and its bytes. It says so if there is no memory.
    fn free(&mut self) -> Option<(usize, &mut [u8])> {
        let place = self.places.iter().position(Option::is_none);
        let place = place.expect("there are never more than MOST");
        match self.bytes_of(place) {
            Ok(bytes) => Some((place, bytes)),
            Err(why) => {
                let _ = writeln!(Server, "the kernel gives no memory: {why:?}");
                None
            }
        }
    }

    fn in_memory(&self, name: &[u8]) -> Option<&[u8]> {
        let place = self.place_of(name)?;
        let size = self.places[place].as_ref()?.size;
        // SAFETY: `bytes_of` has mapped it for good, and only what that returns writes there, which nobody
        // can have for as long as this is borrowed.
        Some(unsafe { core::slice::from_raw_parts(address_of(place) as *const u8, size) })
    }

    fn bytes_of(&mut self, place: usize) -> Result<&mut [u8], Error> {
        let address = address_of(place);
        if !self.has_pages[place] {
            let slot = FRAMES[place];
            retype(slot::MEMORY, kind::FRAME, slot, PAGES_AT_ONCE)?;
            map(slot, address, right::READ | right::WRITE)?;
            self.has_pages[place] = true;
        }
        // SAFETY: as in `in_memory`.
        Ok(unsafe { core::slice::from_raw_parts_mut(address as *mut u8, LONGEST) })
    }

    /// Their names and files.
    pub fn list(&self) -> impl Iterator<Item = (&str, &[u8])> {
        let names = self.places.iter().flatten().map(Named::name);
        names.filter_map(|name| Some((core::str::from_utf8(name).ok()?, self.in_memory(name)?)))
    }

    /// Returns whether there was one.
    pub fn drop(&mut self, name: &[u8]) -> files::Result<bool> {
        if !is_name(name) {
            return Ok(false);
        }
        match ROOT.remove(&[PROGRAMS, name]) {
            Ok(()) => return Ok(true),
            Err(Problem::NoStorage | Problem::Refused(FileError::NotFound)) => {}
            Err(problem) => return Err(problem),
        }
        let place = self.place_of(name);
        if let Some(place) = place {
            self.places[place] = None;
        }
        Ok(place.is_some())
    }

    /// Takes all that the visitor sends as a program with this name, or as any file if the name begins
    /// with a slash. Until it is complete, and a program one that can be started, nothing changes for
    /// those that are there. Returns whether it is now.
    pub fn put(&mut self, terminal: &mut Terminal, name: &[u8]) -> Result<bool, Ended> {
        if !terminal.is_commanded {
            let _ = writeln!(Server, "put works only as: ssh ADDRESS put NAME < FILE");
            return Ok(false);
        }
        if let Some(path) = name.strip_prefix(b"/") {
            return self.put_file(terminal, path);
        }
        if !is_name(name) {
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
        let has_card = match ROOT.next(0) {
            Ok(_) => true,
            Err(Problem::NoStorage) => false,
            Err(problem) => {
                let _ = writeln!(Server, "{problem}");
                return Ok(false);
            }
        };
        let old = self.place_of(name);
        if !has_card && old.is_none() && self.places.iter().flatten().count() == MOST {
            let _ = writeln!(
                Server,
                "there are {MOST} programs already; drop removes one"
            );
            return Ok(false);
        }
        let use_buf = has_card && self.ensure_file_buffer();
        let Some((free, bytes)) = self.free() else {
            return Ok(false);
        };
        let mut size = 0;
        let fits = receive(terminal, |new| {
            let to = bytes.get_mut(size..size + new.len());
            size += new.len();
            to.map(|to| to.copy_from_slice(new)).is_some()
        })?;
        if !fits {
            let _ = writeln!(Server, "it is larger than {} KiB", LONGEST >> 10);
            return Ok(false);
        }
        if let Err(why) = run::check(&bytes[..size]) {
            let _ = writeln!(
                Server,
                "{size} bytes came, which cannot be started: {why:?}"
            );
            return Ok(false);
        }
        if has_card {
            if let Err(problem) = save(name, &bytes[..size], use_buf) {
                let _ = writeln!(Server, "{problem}");
                return Ok(false);
            }
        } else {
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
        }
        let _ = writeln!(Server, "{size} bytes, for run");
        Ok(true)
    }

    /// Straight to the card, as it can be larger than there is memory for.
    fn put_file(&mut self, terminal: &mut Terminal, path: &[u8]) -> Result<bool, Ended> {
        let mut size = 0;
        let mut written = ROOT.create(&[path], FILE).map(|_| ());
        if written.is_ok() {
            let file = files::Writer(FILE);
            let bulk = self.ensure_file_buffer() && file.attach_buffer(FILE_BUFFER).is_ok();
            let received = if bulk {
                let mut filled = 0usize;
                let received = receive(terminal, |mut new| {
                    while !new.is_empty() {
                        let space = abi::files::BUFFER_SIZE - filled;
                        let take = new.len().min(space);
                        // SAFETY: `FILE_BUF_VA` is mapped READ|WRITE and not in use by `files`.
                        unsafe {
                            core::slice::from_raw_parts_mut(
                                (FILE_BUF_VA + filled) as *mut u8,
                                take,
                            )
                            .copy_from_slice(&new[..take]);
                        }
                        filled += take;
                        size += take;
                        new = &new[take..];
                        if filled == abi::files::BUFFER_SIZE {
                            written = file.write_buffer(filled);
                            filled = 0;
                            if written.is_err() {
                                return false;
                            }
                        }
                    }
                    true
                });
                if received.is_ok() && written.is_ok() && filled > 0 {
                    written = file.write_buffer(filled);
                }
                received
            } else {
                receive(terminal, |new| {
                    size += new.len();
                    written = file.write(new);
                    written.is_ok()
                })
            };
            if received.is_ok() && written.is_ok() {
                written = file.commit();
            }
            if received.is_err() || written.is_err() {
                // Not a part of it.
                file.close();
            }
            received?;
        }
        let _ = match written {
            Ok(()) => writeln!(Server, "{size} bytes"),
            Err(problem) => writeln!(Server, "{problem}"),
        };
        Ok(written.is_ok())
    }
}

const fn address_of(place: usize) -> usize {
    HERE + place * LONGEST
}

/// Of a program.
fn is_name(name: &[u8]) -> bool {
    let allowed = |&byte: &u8| byte.is_ascii_alphanumeric() || b"-_.".contains(&byte);
    (1..=LONGEST_NAME).contains(&name.len()) && name.iter().all(allowed)
}

/// In the root, if it is not there.
pub fn make_directory(name: &[u8]) -> files::Result<()> {
    match ROOT.make_directory(&[name]) {
        Err(Problem::Refused(FileError::AlreadyExists)) => Ok(()),
        made => made,
    }
}

/// Writes a program to the card. An old one is there until the new one is complete.
fn save(name: &[u8], bytes: &[u8], has_file_buffer: bool) -> files::Result<()> {
    make_directory(b"programs")?;
    let file = ROOT.create(&[PROGRAMS, name], FILE)?;
    let written = if has_file_buffer && file.attach_buffer(FILE_BUFFER).is_ok() {
        let mut res = Ok(());
        for chunk in bytes.chunks(abi::files::BUFFER_SIZE) {
            // SAFETY: `FILE_BUF_VA` is mapped READ|WRITE and not in use by `files`.
            unsafe {
                core::slice::from_raw_parts_mut(FILE_BUF_VA as *mut u8, chunk.len())
                    .copy_from_slice(chunk);
            }
            res = file.write_buffer(chunk.len());
            if res.is_err() {
                break;
            }
        }
        res.and_then(|()| file.commit())
    } else {
        file.write(bytes).and_then(|()| file.commit())
    };
    if written.is_err() {
        file.close();
    }
    written
}

/// Goes on with the list of programs, by those on the card.
pub fn list_saved() {
    const DIRECTORY: usize = 59;
    let Ok(directory) = ROOT.open_directory(&[b"programs"], 0, DIRECTORY) else {
        return;
    };
    let mut number = 0;
    while let Ok(Some(entry)) = directory.next(number) {
        number = entry.number;
        if is_name(entry.name()) {
            let name = entry.name().escape_ascii();
            let _ = write!(Server, ", {name} ({} bytes, on the card)", entry.size);
        }
    }
    files::close(DIRECTORY);
}

/// Until nothing more comes, or `take` returns false, which this returns then. It goes past
/// `Terminal::typed`, where a byte 3 is Ctrl-C.
fn receive(terminal: &mut Terminal, mut take: impl FnMut(&[u8]) -> bool) -> Result<bool, Ended> {
    if terminal.inbox.is_idle() {
        if terminal.has_buffer() {
            loop {
                let Some(bytes) = terminal.read_buffer(abi::console::BUFFER)? else {
                    return Ok(true);
                };
                if !take(bytes) {
                    return Ok(false);
                }
            }
        }
        // No courier thread is reading for a commanded session; read directly from the endpoint.
        loop {
            match program::call(slot::ENDPOINT, [abi::console::READ, 0, 0, 0, 0]) {
                Ok([abi::console::INPUT_OVER, ..]) => {
                    terminal.input_over = true;
                    return Ok(true);
                }
                Ok([count @ 1..=abi::console::MOST, words @ ..]) => {
                    let bytes = program::bytes(words);
                    if !take(&bytes[..count]) {
                        return Ok(false);
                    }
                }
                _ => return Err(Ended),
            }
        }
    }
    loop {
        terminal.inbox.read_on();
        match terminal.inbox.next() {
            Event::Typed(_, 0) => return Err(Ended),
            Event::Typed(bytes, count) => {
                if !take(&bytes[..count]) {
                    return Ok(false);
                }
            }
            Event::InputOver => {
                terminal.input_over = true;
                return Ok(true);
            }
            // There is no program.
            Event::Asked(_) | Event::Ended => {}
        }
    }
}
