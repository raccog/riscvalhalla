//! Files, by the file server. `/` is the program's own directory, and names that do not begin with it are
//! from there too. No name leads out of it, and the server sees to that as well.

use core::sync::atomic::{AtomicUsize, Ordering::Relaxed};

use abi::files::{Error, LONGEST_NAME};
use program::files::{Directory, Reader, Writer};
pub use abi::files::Error as Refused;
pub use program::files::{Entry, Problem, Result};
use program::started::FILES;

use crate::lock::Lock;
use crate::slots;

const OWN: Directory = Directory(FILES);

/// The parts of a longer name come one after another, and those of two threads are not to be mixed.
static NAMING: Lock<()> = Lock::new(());

const BAD_NAME: Problem = Problem::Refused(Error::BadName);

/// As the file server takes them: parts with one `/` between them. It is empty for `/`.
#[derive(Clone, Copy)]
pub struct Name {
    bytes: [u8; LONGEST_NAME],
    length: usize,
}

impl Name {
    pub fn new(path: &[u8]) -> Result<Self> {
        let mut name = Self {
            bytes: [0; LONGEST_NAME],
            length: 0,
        };
        if path.is_empty() {
            return Err(Problem::Refused(Error::NotFound));
        }
        for part in path.split(|&byte| byte == b'/') {
            match part {
                b"" | b"." => continue,
                // It could only be found out what that is if there were links, but there are none, and it
                // is not to look as if something were above `/`.
                b".." => return Err(BAD_NAME),
                _ if part.contains(&0) => return Err(BAD_NAME),
                _ => {}
            }
            if name.length > 0 {
                name.add(b"/")?;
            }
            name.add(part)?;
        }
        Ok(name)
    }

    fn add(&mut self, bytes: &[u8]) -> Result<()> {
        let to = self.bytes.get_mut(self.length..self.length + bytes.len());
        to.ok_or(BAD_NAME)?.copy_from_slice(bytes);
        self.length += bytes.len();
        Ok(())
    }

    pub fn bytes(&self) -> &[u8] {
        &self.bytes[..self.length]
    }
}

/// `empty` is a slot that this can use, and has to give back after an error.
fn with_slot<T>(run: impl FnOnce(usize) -> Result<T>) -> Result<T> {
    let slot = slots::take().ok_or(Problem::Refused(Error::TooManyOpen))?;
    run(slot).inspect_err(|_| slots::give_back(slot))
}

fn no_storage(problem: Problem) -> Problem {
    match problem {
        // The shell gives no directory if there is no storage.
        Problem::Kernel(abi::Error::BadSlot) => Problem::NoStorage,
        problem => problem,
    }
}

/// Asks about this name.
fn ask<T>(run: impl FnOnce() -> Result<T>) -> Result<T> {
    NAMING.with(|()| run()).map_err(no_storage)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct About {
    pub is_directory: bool,
    pub size: usize,
}

pub fn about(name: &Name) -> Result<About> {
    let (is_directory, size) = ask(|| OWN.about(&[name.bytes()]))?;
    Ok(About { is_directory, size })
}

pub fn make_directory(name: &Name) -> Result<()> {
    ask(|| OWN.make_directory(&[name.bytes()]))
}

/// A file, or an empty directory.
pub fn remove(name: &Name) -> Result<()> {
    ask(|| OWN.remove(&[name.bytes()]))
}

pub fn rename(from: &Name, to: &Name) -> Result<()> {
    ask(|| OWN.rename(from.bytes(), to.bytes()))
}

/// A file to read. Threads can read by it at once, and each byte then goes to one of them.
pub struct Reading {
    reader: Reader,
    size: usize,
    /// What is read next.
    at: Lock<usize>,
    /// The same, for who only asks.
    seen: AtomicUsize,
}

impl Reading {
    pub fn open(name: &Name) -> Result<Self> {
        with_slot(|slot| {
            let (reader, size) = ask(|| OWN.open(&[name.bytes()], slot))?;
            Ok(Self {
                reader,
                size,
                at: Lock::new(0),
                seen: AtomicUsize::new(0),
            })
        })
    }

    pub fn size(&self) -> usize {
        self.size
    }

    pub fn position(&self) -> usize {
        self.seen.load(Relaxed)
    }

    pub fn seek(&self, to: usize) {
        self.at.with(|at| *at = to);
        self.seen.store(to, Relaxed);
    }

    /// Fills all of it, up to the end of the file. An error only counts if nothing was read before it.
    pub fn read(&self, to: &mut [u8]) -> Result<usize> {
        self.at.with(|at| {
            let mut count = 0;
            while count < to.len() && *at < self.size {
                match self.reader.read(*at, &mut to[count..]) {
                    Ok(0) => break,
                    Ok(more) => {
                        count += more;
                        *at += more;
                    }
                    Err(_) if count > 0 => break,
                    Err(problem) => return Err(problem),
                }
            }
            self.seen.store(*at, Relaxed);
            Ok(count)
        })
    }
}

impl Drop for Reading {
    fn drop(&mut self) {
        self.reader.close();
        slots::give_back(self.reader.0);
    }
}

/// A file to write, always at its end. Others see it once it is committed or dropped.
pub struct Writing {
    name: Name,
    state: Lock<State>,
}

struct State {
    /// None if all is committed.
    writer: Option<Writer>,
    size: usize,
}

impl Writing {
    /// A new, empty file, which takes the place of one with this name.
    pub fn create(name: &Name) -> Result<Self> {
        Self::open(name, 0, Directory::create)
    }

    /// The file with this name, which has this size.
    pub fn extend(name: &Name, size: usize) -> Result<Self> {
        Self::open(name, size, Directory::extend)
    }

    fn open(name: &Name, size: usize, open: Open) -> Result<Self> {
        let writer = open_writer(name, open)?;
        Ok(Self {
            name: *name,
            state: Lock::new(State {
                writer: Some(writer),
                size,
            }),
        })
    }

    pub fn size(&self) -> usize {
        self.state.with(|state| state.size)
    }

    pub fn write(&self, bytes: &[u8]) -> Result<()> {
        if bytes.is_empty() {
            return Ok(());
        }
        self.state.with(|state| {
            let writer = match state.writer {
                Some(writer) => writer,
                None => *(state.writer).insert(open_writer(&self.name, Directory::extend)?),
            };
            writer.write(bytes)?;
            state.size += bytes.len();
            Ok(())
        })
    }

    /// Once this returns, all that was written is there for good.
    pub fn commit(&self) -> Result<()> {
        self.state.with(|state| {
            if let Some(writer) = state.writer {
                writer.commit()?;
                slots::give_back(writer.0);
                state.writer = None;
            }
            Ok(())
        })
    }
}

impl Drop for Writing {
    /// Nobody hears of an error. The old file is then still there.
    fn drop(&mut self) {
        if self.commit().is_err() {
            self.state.with(|state| {
                if let Some(writer) = state.writer.take() {
                    writer.close();
                    slots::give_back(writer.0);
                }
            });
        }
    }
}

type Open = fn(Directory, &[&[u8]], usize) -> Result<Writer>;

fn open_writer(name: &Name, open: Open) -> Result<Writer> {
    with_slot(|slot| ask(|| open(OWN, &[name.bytes()], slot)))
}

/// Calls this with each entry of a directory.
pub fn list(name: &Name, mut each: impl FnMut(&Entry)) -> Result<()> {
    with_slot(|slot| {
        let directory = ask(|| OWN.open_directory(&[name.bytes()], 0, slot))?;
        let mut last = 0;
        let result = loop {
            match directory.next(last) {
                Ok(Some(entry)) => {
                    last = entry.number;
                    each(&entry);
                }
                Ok(None) => break Ok(()),
                Err(problem) => break Err(problem),
            }
        };
        program::files::close(slot);
        result?;
        slots::give_back(slot);
        Ok(())
    })
}
