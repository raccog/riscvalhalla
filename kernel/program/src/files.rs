//! Files, by the file server. A directory and an open file are capabilities, each in a slot that the
//! program chooses. abi::files has the requests.

use core::fmt;

use abi::files::*;
use abi::slots;

use crate::{Message, bytes, call_with, delete, words};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Problem {
    /// There is no card, or no file server any more.
    NoStorage,
    Refused(Error),
    Kernel(abi::Error),
}

impl From<abi::Error> for Problem {
    fn from(error: abi::Error) -> Self {
        match error {
            abi::Error::Gone => Self::NoStorage,
            error => Self::Kernel(error),
        }
    }
}

impl fmt::Display for Problem {
    fn fmt(&self, to: &mut fmt::Formatter<'_>) -> fmt::Result {
        let text = match self {
            Self::NoStorage => "there is no storage",
            Self::Kernel(error) => return write!(to, "the file server cannot be asked: {error:?}"),
            Self::Refused(error) => match error {
                Error::Closed => "that is closed",
                Error::Failed => "the card cannot be read or written",
                Error::Damaged => "the card has no good volume",
                Error::NotFound => "there is no such file or directory",
                Error::BadName => "that cannot be a name",
                Error::WrongKind => "that is not a file, or not a directory",
                Error::ReadOnly => "that can only be read",
                Error::Busy => "that is in use",
                Error::AlreadyExists => "there is something with that name",
                Error::NotEmpty => "the directory is not empty",
                Error::Full => "the card is full",
                Error::TooLarge => "a file cannot be that large",
                Error::TooManyOpen => "too many files are open",
                Error::TooDeep => "directories cannot be that deep",
            },
        };
        to.write_str(text)
    }
}

pub type Result<T> = core::result::Result<T, Problem>;

/// What is said after DONE.
fn ask(slot: usize, message: Message, accept: usize) -> Result<(Message, usize)> {
    let answer = call_with(slot, message, slots(0, accept))?;
    match answer[0] & 0xff {
        DONE => Ok((answer, (answer[0] >> 8).min(MOST))),
        code => {
            let error = code.checked_sub(Error::Closed as usize);
            let error = error.and_then(|at| Error::ALL.get(at));
            // It does not know the request.
            Err(
                error.map_or(Problem::Kernel(abi::Error::BadArgument), |&error| {
                    Problem::Refused(error)
                }),
            )
        }
    }
}

fn with_bytes(request: usize, bytes: &[u8]) -> Message {
    let [a2, a3, a4, a5] = words(bytes);
    [request + 256 * bytes.len(), a2, a3, a4, a5]
}

fn copy_bytes(message: Message, count: usize, to: &mut [u8]) -> usize {
    let [_, words @ ..] = message;
    let count = count.min(to.len());
    to[..count].copy_from_slice(&bytes(words)[..count]);
    count
}

/// Closes what is in this slot, and empties it.
pub fn close(slot: usize) {
    // It may be closed already.
    let _ = ask(slot, [CLOSE, 0, 0, 0, 0], 0);
    let _ = delete(slot);
}

/// By the capability in its slot.
#[derive(Clone, Copy)]
pub struct Directory(pub usize);

/// Sizes of the card and mounted volume, from `Directory::volume`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Volume {
    pub card_sectors: usize,
    pub total_blocks: usize,
    pub free_blocks: usize,
}

#[derive(Clone, Copy)]
pub struct Entry {
    /// With this, `next` has the one behind it.
    pub number: usize,
    pub is_directory: bool,
    pub size: usize,
    name: [u8; 56],
    length: usize,
}

impl Entry {
    pub fn name(&self) -> &[u8] {
        &self.name[..self.length]
    }
}

impl Directory {
    /// The name is all these together. What is given goes into the slot `accept`, which has to be empty.
    fn ask(self, request: usize, flags: usize, name: &[&[u8]], accept: usize) -> Result<usize> {
        self.ask_all(request, flags, name, accept)
            .map(|answer| answer[1])
    }

    fn ask_all(
        self,
        request: usize,
        flags: usize,
        name: &[&[u8]],
        accept: usize,
    ) -> Result<Message> {
        let mut part = [0; MOST];
        let mut count = 0;
        for &byte in name.iter().copied().flatten() {
            if count == MOST {
                ask(self.0, with_bytes(NAME, &part), 0)?;
                count = 0;
            }
            part[count] = byte;
            count += 1;
        }
        let mut message = with_bytes(request, &part[..count]);
        message[0] += flags << 16;
        ask(self.0, message, accept).map(|(answer, _)| answer)
    }

    /// Whether what has this name is a directory, and the size of a file.
    pub fn about(self, name: &[&[u8]]) -> Result<(bool, usize)> {
        let [_, _, kind, size, _] = self.ask_all(ABOUT, 0, name, 0)?;
        Ok((kind == DIRECTORY, size))
    }

    /// Returns a file to read, and its size.
    pub fn open(self, name: &[&[u8]], to: usize) -> Result<(Reader, usize)> {
        let size = self.ask(OPEN, 0, name, to)?;
        Ok((Reader(to), size))
    }

    /// The flags are `READ_ONLY` and `LIMITED`.
    pub fn open_directory(self, name: &[&[u8]], flags: usize, to: usize) -> Result<Directory> {
        self.ask(OPEN_DIRECTORY, flags, name, to)?;
        Ok(Directory(to))
    }

    /// A new file, which takes the place of an old one when it is complete.
    pub fn create(self, name: &[&[u8]], to: usize) -> Result<Writer> {
        self.ask(CREATE, 0, name, to)?;
        Ok(Writer(to))
    }

    /// The same, but it begins as the one that is there.
    pub fn extend(self, name: &[&[u8]], to: usize) -> Result<Writer> {
        self.ask(EXTEND, 0, name, to)?;
        Ok(Writer(to))
    }

    pub fn remove(self, name: &[&[u8]]) -> Result<()> {
        self.ask(REMOVE, 0, name, 0).map(|_| ())
    }

    pub fn rename(self, from: &[u8], to: &[u8]) -> Result<()> {
        self.ask(RENAME, 0, &[from, b"\0", to], 0).map(|_| ())
    }

    pub fn make_directory(self, name: &[&[u8]]) -> Result<()> {
        self.ask(MAKE_DIRECTORY, 0, name, 0).map(|_| ())
    }

    /// Sizes of the card and its mounted volume.
    pub fn volume(self) -> Result<Volume> {
        let ([_, card_sectors, total_blocks, free_blocks, _], _) =
            ask(self.0, [VOLUME, 0, 0, 0, 0], 0)?;
        Ok(Volume {
            card_sectors,
            total_blocks,
            free_blocks,
        })
    }

    /// The entry behind the one with this number, where 0 is before the first.
    pub fn next(self, after: usize) -> Result<Option<Entry>> {
        let ([_, number, kind, size, length], _) = ask(self.0, [LIST, after, 0, 0, 0], 0)?;
        if number == 0 {
            return Ok(None);
        }
        let mut name = [0; 56];
        let mut at = 0;
        while at < length.min(name.len()) {
            let (part, count) = ask(self.0, [ENTRY_NAME, number, at, 0, 0], 0)?;
            if count == 0 {
                break;
            }
            at += copy_bytes(part, count, &mut name[at..]);
        }
        Ok(Some(Entry {
            number,
            is_directory: kind == DIRECTORY,
            size,
            name,
            length: at,
        }))
    }
}

/// A file to read.
#[derive(Clone, Copy)]
pub struct Reader(pub usize);

impl Reader {
    /// Up to 32 bytes at once. Returns how many there were, and 0 at the end of the file.
    pub fn read(self, offset: usize, to: &mut [u8]) -> Result<usize> {
        let (answer, count) = ask(self.0, [READ, offset, 0, 0, 0], 0)?;
        Ok(copy_bytes(answer, count, to))
    }

    /// Attaches a 4 KiB `FRAME` capability for bulk `read_buffer` transfers.
    pub fn attach_buffer(self, frame: usize) -> Result<()> {
        let answer = call_with(self.0, [SET_BUFFER, 0, 0, 0, 0], slots(frame, 0))?;
        match answer[0] & 0xff {
            DONE => Ok(()),
            code => Err(problem_of(code)),
        }
    }

    /// Reads up to `count` bytes (`<= BUFFER_SIZE`) at `offset` into the attached buffer.
    pub fn read_buffer(self, offset: usize, count: usize) -> Result<usize> {
        let ([_, read, ..], _) = ask(self.0, [READ_BUFFER, offset, count, 0, 0], 0)?;
        Ok(read)
    }

    pub fn close(self) {
        close(self.0);
    }
}

/// A file that nobody else sees yet. If it is closed without `commit`, nobody ever does.
#[derive(Clone, Copy)]
pub struct Writer(pub usize);

impl Writer {
    pub fn write(self, bytes: &[u8]) -> Result<()> {
        for part in bytes.chunks(MOST) {
            ask(self.0, with_bytes(WRITE, part), 0)?;
        }
        Ok(())
    }

    /// Attaches a 4 KiB `FRAME` capability for bulk `write_buffer` transfers.
    pub fn attach_buffer(self, frame: usize) -> Result<()> {
        let answer = call_with(self.0, [SET_BUFFER, 0, 0, 0, 0], slots(frame, 0))?;
        match answer[0] & 0xff {
            DONE => Ok(()),
            code => Err(problem_of(code)),
        }
    }

    /// Appends `count` bytes (`<= BUFFER_SIZE`) from the attached buffer.
    pub fn write_buffer(self, count: usize) -> Result<()> {
        ask(self.0, [WRITE_BUFFER, count, 0, 0, 0], 0).map(|_| ())
    }

    /// Once this returns, the file is there for good, also if the power fails.
    pub fn commit(self) -> Result<()> {
        ask(self.0, [COMMIT, 0, 0, 0, 0], 0)?;
        let _ = delete(self.0);
        Ok(())
    }

    pub fn close(self) {
        close(self.0);
    }
}

fn problem_of(code: usize) -> Problem {
    let error = code.checked_sub(Error::Closed as usize);
    let error = error.and_then(|at| Error::ALL.get(at));
    error.map_or(Problem::Kernel(abi::Error::BadArgument), |&error| {
        Problem::Refused(error)
    })
}
