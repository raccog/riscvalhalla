//! What the file server does: it finds the volume on the card, and answers requests by what the label
//! that they come with stands for. A label is used once, so one that was closed never stands for
//! anything else.

#![no_std]

extern crate alloc;

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;

use abi::files::{self, DONE, Error, LAST_ROOT, LONGEST_NAME, MOST, MOST_OPEN};
use block::{BlockDevice, Partition};
use fs::{BLOCK_SIZE, Draft, FileSystem, Kind};

/// a1 to a5.
pub type Message = [usize; 5];

/// Of the partition with the volume, in the table in the first sector.
pub const PARTITION_TYPE: u8 = 0x7e;
/// The server has memory for the names of one of this size. A larger partition is no volume to it.
pub const MOST_SECTORS: u64 = (256 << 20) / 512;
/// Through all capabilities together, as each has a block in memory.
const MOST_IN_ALL: usize = 32;

/// Where the disk comes from, again after each error.
pub trait Source {
    type Disk: BlockDevice;
    fn start(&mut self) -> Result<Self::Disk, block::Error>;
}

#[derive(Debug, PartialEq, Eq)]
pub enum Problem {
    /// There is no partition for this.
    NoVolume,
    Failed,
    Damaged,
}

struct Reading {
    file: u32,
    data: Box<[u8; BLOCK_SIZE]>,
    /// Which block that is, and how much of it belongs to the file.
    block: Option<(usize, usize)>,
}

enum Thing {
    /// With what has come of a name.
    Directory(u32, Vec<u8>),
    Reading(Reading),
    Writing(Box<Draft>),
}

struct Opened {
    thing: Thing,
    /// The label of the directory by which it was opened.
    through: usize,
    read_only: bool,
    limited: bool,
}

type Volume<S> = FileSystem<Partition<<S as Source>::Disk>>;

pub struct Storage<S: Source> {
    source: S,
    /// None after an error, until the next request.
    volume: Option<Volume<S>>,
    /// Sectors of the whole card when `volume` was mounted.
    card_sectors: usize,
    opened: BTreeMap<usize, Opened>,
    /// The roots for which an error of someone else's request came between the parts of a name.
    cut_off: Vec<usize>,
    last_label: usize,
}

/// What to answer, and the label of the capability to give with it.
#[derive(Debug, PartialEq, Eq)]
pub struct Answer {
    pub message: Message,
    pub gives: Option<usize>,
}

impl Answer {
    fn new(message: Message) -> Self {
        Self {
            message,
            gives: None,
        }
    }

    fn done() -> Self {
        Self::new([DONE, 0, 0, 0, 0])
    }

    fn bytes(bytes: &[u8]) -> Self {
        let mut message = [DONE + 256 * bytes.len(), 0, 0, 0, 0];
        for (word, bytes) in message[1..].iter_mut().zip(bytes.chunks(8)) {
            let mut all = [0; 8];
            all[..bytes.len()].copy_from_slice(bytes);
            *word = usize::from_le_bytes(all);
        }
        Self::new(message)
    }
}

fn error_of(error: fs::Error) -> Error {
    match error {
        fs::Error::Device(_) | fs::Error::NeedsRemount => Error::Failed,
        fs::Error::InvalidSize | fs::Error::BadFormat | fs::Error::Corrupt => Error::Damaged,
        fs::Error::InvalidPath => Error::BadName,
        fs::Error::NotFound => Error::NotFound,
        fs::Error::AlreadyExists => Error::AlreadyExists,
        fs::Error::NotDirectory | fs::Error::IsDirectory => Error::WrongKind,
        fs::Error::NotEmpty => Error::NotEmpty,
        fs::Error::NoSpace => Error::Full,
        fs::Error::FileTooLarge => Error::TooLarge,
        fs::Error::TooDeep => Error::TooDeep,
        fs::Error::Busy => Error::Busy,
    }
}

fn kind_of(kind: Kind) -> usize {
    match kind {
        Kind::File => files::FILE,
        Kind::Directory => files::DIRECTORY,
    }
}

fn find_volume<D: BlockDevice>(mut disk: D) -> Result<Partition<D>, Problem> {
    let mut table = [0; 512];
    disk.read(0, &mut table).map_err(|_| Problem::Failed)?;
    if table[510..] != [0x55, 0xaa] {
        return Err(Problem::NoVolume);
    }
    let entries = table[446..510].as_chunks::<16>().0;
    let entry = entries.iter().find(|entry| entry[4] == PARTITION_TYPE);
    let entry = entry.ok_or(Problem::NoVolume)?;
    let number = |at: usize| {
        let bytes = [entry[at], entry[at + 1], entry[at + 2], entry[at + 3]];
        u64::from(u32::from_le_bytes(bytes))
    };
    let count = number(12).min(MOST_SECTORS);
    Partition::new(disk, number(8), count).map_err(|_| Problem::Damaged)
}

impl<S: Source> Storage<S> {
    pub fn new(source: S) -> Self {
        Self {
            source,
            volume: None,
            card_sectors: 0,
            opened: BTreeMap::new(),
            cut_off: Vec::new(),
            last_label: LAST_ROOT,
        }
    }

    /// Reads the names on the card, if that has not been done since the last error.
    pub fn start(&mut self) -> Result<(), Problem> {
        if self.volume.is_none() {
            let disk = self.source.start().map_err(|_| Problem::Failed)?;
            let sectors = disk.capacity() as usize;
            let volume = FileSystem::mount(find_volume(disk)?);
            self.volume = Some(volume.map_err(|error| match error_of(error) {
                Error::Failed => Problem::Failed,
                _ => Problem::Damaged,
            })?);
            self.card_sectors = sectors;
        }
        Ok(())
    }

    fn reset_on_error(&mut self, label: usize, error: Error) -> Error {
        if matches!(error, Error::Failed | Error::Damaged) {
            // All else is closed for good, but a root is open again at once.
            let roots = self.opened.range(..=LAST_ROOT).filter(|&(&root, opened)| {
                let Thing::Directory(_, name) = &opened.thing else {
                    return false;
                };
                root != label && !name.is_empty()
            });
            self.cut_off.extend(roots.map(|(&root, _)| root));
            self.opened.clear();
            self.volume = None;
        }
        error
    }

    pub fn is_open(&self, label: usize) -> bool {
        self.opened.contains_key(&label)
    }

    pub fn is_file(&self, label: usize) -> bool {
        matches!(
            self.opened.get(&label).map(|opened| &opened.thing),
            Some(Thing::Reading(_) | Thing::Writing(_))
        )
    }

    pub fn read_into(&mut self, label: usize, offset: usize, to: &mut [u8]) -> Result<usize, Error> {
        let result = match self.start() {
            Ok(()) => self.try_read_into(label, offset, to),
            Err(Problem::Damaged) => Err(Error::Damaged),
            Err(_) => Err(Error::Failed),
        };
        result.map_err(|error| self.reset_on_error(label, error))
    }

    fn try_read_into(&mut self, label: usize, offset: usize, to: &mut [u8]) -> Result<usize, Error> {
        let volume = self.volume.as_mut().ok_or(Error::Failed)?;
        let opened = self.opened.get_mut(&label).ok_or(Error::Closed)?;
        let Thing::Reading(reading) = &mut opened.thing else {
            return Err(Error::WrongKind);
        };
        reading.read_into(volume, offset, to)
    }

    pub fn write_from(&mut self, label: usize, bytes: &[u8]) -> Result<(), Error> {
        let result = match self.start() {
            Ok(()) => self.try_write_from(label, bytes),
            Err(Problem::Damaged) => Err(Error::Damaged),
            Err(_) => Err(Error::Failed),
        };
        result.map_err(|error| self.reset_on_error(label, error))
    }

    fn try_write_from(&mut self, label: usize, bytes: &[u8]) -> Result<(), Error> {
        let volume = self.volume.as_mut().ok_or(Error::Failed)?;
        let opened = self.opened.get_mut(&label).ok_or(Error::Closed)?;
        let Thing::Writing(draft) = &mut opened.thing else {
            return Err(Error::WrongKind);
        };
        volume.append(draft, bytes).map_err(error_of)
    }

    pub fn answer(&mut self, label: usize, message: Message) -> Answer {
        if let Some(at) = self.cut_off.iter().position(|&root| root == label) {
            // Else the rest would be taken for all of the name, which can be that of another file.
            self.cut_off.swap_remove(at);
            return Answer::new([Error::Failed as usize, 0, 0, 0, 0]);
        }
        let answer = match self.start() {
            Ok(()) => self.try_answer(label, message),
            Err(Problem::Damaged) => Err(Error::Damaged),
            Err(_) => Err(Error::Failed),
        };
        answer.unwrap_or_else(|error| {
            let error = self.reset_on_error(label, error);
            Answer::new([error as usize, 0, 0, 0, 0])
        })
    }

    fn try_answer(&mut self, label: usize, message: Message) -> Result<Answer, Error> {
        let [a1, a2, a3, ..] = message;
        let [request, count, flags] = [a1 & 0xff, a1 >> 8 & 0xff, a1 >> 16];
        let volume = self.volume.as_mut().ok_or(Error::Failed)?;
        if (1..=LAST_ROOT).contains(&label) {
            // It is always open.
            self.opened.entry(label).or_insert_with(|| Opened {
                thing: Thing::Directory(fs::ROOT, Vec::new()),
                through: 0,
                read_only: false,
                limited: false,
            });
        }
        let opened = self.opened.get_mut(&label).ok_or(Error::Closed)?;
        let all: [[u8; 8]; 4] = core::array::from_fn(|i| message[i + 1].to_le_bytes());
        let Some(bytes) = all.as_flattened().get(..count) else {
            return Ok(Answer::new([0; 5]));
        };
        if request == files::CLOSE {
            if label > LAST_ROOT {
                self.close(label);
            }
            return Ok(Answer::done());
        }
        let (directory, start) = match (&mut opened.thing, request) {
            (Thing::Directory(id, name), files::NAME..=files::VOLUME) => (*id, name),
            (Thing::Reading(reading), files::READ) => return reading.read(volume, a2),
            (Thing::Writing(draft), files::WRITE) => {
                volume.append(draft, bytes).map_err(error_of)?;
                return Ok(Answer::done());
            }
            (Thing::Writing(_), files::COMMIT) => return self.commit(label),
            (_, files::NAME..=files::VOLUME | files::READ..=files::COMMIT) => {
                return Err(Error::WrongKind);
            }
            _ => return Ok(Answer::new([0; 5])),
        };

        match request {
            files::VOLUME => {
                return Ok(Answer::new([
                    DONE,
                    self.card_sectors,
                    volume.total_blocks(),
                    volume.free_blocks(),
                    0,
                ]));
            }
            files::LIST => {
                let after = u32::try_from(a2).unwrap_or(u32::MAX);
                let entry = volume.next_entry(directory, after).map_err(error_of)?;
                return Ok(Answer::new(match entry {
                    None => [DONE, 0, 0, 0, 0],
                    Some((number, entry)) => {
                        let kind = kind_of(entry.kind);
                        [DONE, number as usize, kind, entry.size, entry.name.len()]
                    }
                }));
            }
            files::ENTRY_NAME => {
                let number = u32::try_from(a2).unwrap_or(0);
                let before = number.checked_sub(1).ok_or(Error::NotFound)?;
                let entry = volume.next_entry(directory, before).map_err(error_of)?;
                let entry = entry.filter(|&(found, _)| found == number);
                let name = entry.ok_or(Error::NotFound)?.1.name.as_bytes();
                let rest = name.get(a3..).unwrap_or_default();
                return Ok(Answer::bytes(&rest[..rest.len().min(MOST)]));
            }
            _ => {}
        }

        // Two of them, with what is between them.
        const LONGEST: usize = 2 * LONGEST_NAME + 1;
        if start.len() + bytes.len() > LONGEST {
            start.clear();
            return Err(Error::BadName);
        }
        start.extend_from_slice(bytes);
        if request == files::NAME {
            return Ok(Answer::done());
        }
        let name = core::mem::take(start);
        let name = core::str::from_utf8(&name).map_err(|_| Error::BadName)?;
        let parent = volume.path(directory);
        let path = |name: &str| match name {
            _ if name.len() > LONGEST_NAME => Err(Error::BadName),
            "" => Ok(parent.clone()),
            _ if parent == "/" => Ok(String::from("/") + name),
            _ => Ok([parent.as_str(), "/", name].concat()),
        };

        if request == files::ABOUT {
            let path = path(name)?;
            let entry = volume.metadata(&path).map_err(error_of)?;
            let message = [DONE, 0, kind_of(entry.kind), entry.size, 0];
            return Ok(Answer::new(message));
        }
        let changes = !matches!(request, files::OPEN | files::OPEN_DIRECTORY);
        if changes && opened.read_only {
            return Err(Error::ReadOnly);
        }
        let result = match request {
            files::REMOVE => volume.remove(&path(name)?),
            files::MAKE_DIRECTORY => volume.mkdir(&path(name)?),
            files::RENAME => {
                let (from, to) = name.split_once('\0').ok_or(Error::BadName)?;
                volume.rename(&path(from)?, &path(to)?)
            }
            _ => return self.open(label, request, flags, &path(name)?),
        };
        result.map(|()| Answer::done()).map_err(error_of)
    }

    fn open(
        &mut self,
        through: usize,
        request: usize,
        flags: usize,
        path: &str,
    ) -> Result<Answer, Error> {
        self.check_room(through)?;
        let volume = self.volume.as_mut().ok_or(Error::Failed)?;
        let mut size = 0;
        let thing = match request {
            files::OPEN => volume.open(path, Kind::File).map(|file| {
                size = volume.size(file);
                Thing::Reading(Reading {
                    file,
                    data: Box::new([0; BLOCK_SIZE]),
                    block: None,
                })
            }),
            files::OPEN_DIRECTORY => volume
                .open(path, Kind::Directory)
                .map(|id| Thing::Directory(id, Vec::new())),
            files::EXTEND => volume.extend(path).map(|draft| {
                size = volume.metadata(path).map_or(0, |entry| entry.size);
                Thing::Writing(Box::new(draft))
            }),
            _ => volume
                .create(path)
                .map(|draft| Thing::Writing(Box::new(draft))),
        };
        let thing = thing.map_err(error_of)?;
        self.last_label += 1;
        let opened = Opened {
            thing,
            through,
            read_only: self.opened[&through].read_only || flags & files::READ_ONLY != 0,
            limited: flags & files::LIMITED != 0,
        };
        self.opened.insert(self.last_label, opened);
        Ok(Answer {
            message: [DONE, size, 0, 0, 0],
            gives: Some(self.last_label),
        })
    }

    /// For one thing more, in all and through each limited directory that it is opened through.
    fn check_room(&self, through: usize) -> Result<(), Error> {
        let mut above = through;
        while above > LAST_ROOT {
            let directory = &self.opened[&above];
            let below = self
                .opened
                .keys()
                .filter(|&&label| self.is_below(label, above));
            if directory.limited && below.count() >= MOST_OPEN {
                return Err(Error::TooManyOpen);
            }
            above = directory.through;
        }
        if self.opened.range(LAST_ROOT + 1..).count() >= MOST_IN_ALL {
            return Err(Error::TooManyOpen);
        }
        Ok(())
    }

    /// Not of itself.
    fn is_below(&self, mut label: usize, above: usize) -> bool {
        while let Some(opened) = self.opened.get(&label) {
            label = opened.through;
            if label == above {
                return true;
            }
        }
        false
    }

    fn commit(&mut self, label: usize) -> Result<Answer, Error> {
        let volume = self.volume.as_mut().ok_or(Error::Failed)?;
        let mut opened = self.opened.remove(&label).ok_or(Error::Closed)?;
        let Thing::Writing(draft) = opened.thing else {
            unreachable!("the caller has looked")
        };
        match volume.finish(*draft) {
            Ok(()) => Ok(Answer::done()),
            Err((error, draft)) => {
                opened.thing = Thing::Writing(draft);
                self.opened.insert(label, opened);
                Err(error_of(error))
            }
        }
    }

    /// With all that was opened through it. Also for one that could not be given to anybody.
    pub fn close(&mut self, label: usize) {
        // Those that were opened later have higher labels, so none is left without what it is below.
        let mut below: Vec<_> = self.opened.keys().copied().collect();
        below.retain(|&other| other == label || self.is_below(other, label));
        for label in below.into_iter().rev() {
            let (Some(opened), Some(volume)) = (self.opened.remove(&label), &mut self.volume)
            else {
                continue;
            };
            match opened.thing {
                Thing::Directory(id, _) => volume.close(id),
                Thing::Reading(reading) => volume.close(reading.file),
                Thing::Writing(draft) => volume.forget(*draft),
            }
        }
    }

    /// Those that are free.
    pub fn free_blocks(&self) -> usize {
        self.volume.as_ref().map_or(0, FileSystem::free_blocks)
    }
}

impl Reading {
    fn read_into<D: BlockDevice>(
        &mut self,
        volume: &mut FileSystem<D>,
        offset: usize,
        to: &mut [u8],
    ) -> Result<usize, Error> {
        let mut done = 0;
        while done < to.len() {
            let at = offset + done;
            let index = at / BLOCK_SIZE;
            let length = match self.block {
                Some((block, length)) if block == index => length,
                _ => {
                    self.block = None;
                    let length = volume.read_block(self.file, index, &mut self.data);
                    let length = length.map_err(error_of)?;
                    self.block = Some((index, length));
                    length
                }
            };
            let rest = self.data[..length].get(at % BLOCK_SIZE..).unwrap_or_default();
            if rest.is_empty() {
                break;
            }
            let take = rest.len().min(to.len() - done);
            to[done..done + take].copy_from_slice(&rest[..take]);
            done += take;
        }
        Ok(done)
    }

    fn read<D: BlockDevice>(
        &mut self,
        volume: &mut FileSystem<D>,
        offset: usize,
    ) -> Result<Answer, Error> {
        let index = offset / BLOCK_SIZE;
        let length = match self.block {
            Some((block, length)) if block == index => length,
            _ => {
                self.block = None;
                let length = volume.read_block(self.file, index, &mut self.data);
                let length = length.map_err(error_of)?;
                self.block = Some((index, length));
                length
            }
        };
        let rest = self.data[..length].get(offset % BLOCK_SIZE..);
        let rest = rest.unwrap_or_default();
        Ok(Answer::bytes(&rest[..rest.len().min(MOST)]))
    }
}
