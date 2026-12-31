//! Requests as programs send them, to the server with a disk in memory.

use std::cell::RefCell;
use std::rc::Rc;

use abi::files::*;
use block::{BlockDevice, Error as DiskError, Partition, Sector};
use fs::FileSystem;
use storage::{Message, PARTITION_TYPE, Problem, Source, Storage};

const START: u64 = 100;
const SECTORS: u64 = 4096;
const SHELL: usize = 1;

#[derive(Default)]
struct Slot {
    sectors: Vec<Sector>,
    is_out: bool,
    /// The disk gives errors from this write on.
    writes_left: Option<usize>,
}

#[derive(Clone, Default)]
struct Disk(Rc<RefCell<Slot>>);

impl BlockDevice for Disk {
    fn capacity(&self) -> u64 {
        self.0.borrow().sectors.len() as u64
    }

    fn read(&mut self, sector: u64, data: &mut Sector) -> Result<(), DiskError> {
        let slot = self.0.borrow();
        if slot.is_out {
            return Err(DiskError::Io);
        }
        *data = slot.sectors[sector as usize];
        Ok(())
    }

    fn write(&mut self, sector: u64, data: &Sector) -> Result<(), DiskError> {
        let mut slot = self.0.borrow_mut();
        if slot.is_out || slot.writes_left == Some(0) {
            return Err(DiskError::Io);
        }
        slot.writes_left = slot.writes_left.map(|left| left - 1);
        slot.sectors[sector as usize] = *data;
        Ok(())
    }

    fn flush(&mut self) -> Result<(), DiskError> {
        match self.0.borrow().is_out {
            true => Err(DiskError::Io),
            false => Ok(()),
        }
    }
}

impl Source for Disk {
    type Disk = Self;

    fn start(&mut self) -> Result<Self, DiskError> {
        match self.0.borrow().is_out {
            true => Err(DiskError::NoDevice),
            false => Ok(self.clone()),
        }
    }
}

fn disk() -> Disk {
    let disk = Disk::default();
    let mut sectors = vec![[0; 512]; (START + SECTORS) as usize];
    // Behind another partition.
    sectors[0][446 + 4] = 0x7f;
    let entry = &mut sectors[0][462..478];
    entry[4] = PARTITION_TYPE;
    entry[8..12].copy_from_slice(&(START as u32).to_le_bytes());
    entry[12..].copy_from_slice(&(SECTORS as u32).to_le_bytes());
    sectors[0][510..].copy_from_slice(&[0x55, 0xaa]);
    disk.0.borrow_mut().sectors = sectors;
    FileSystem::format(Partition::new(disk.clone(), START, SECTORS).unwrap()).unwrap();
    disk
}

struct Server {
    storage: Storage<Disk>,
    disk: Disk,
}

type Answer<T> = Result<T, Error>;

fn message(request: usize, bytes: &[u8]) -> Message {
    let mut message = [request + 256 * bytes.len(), 0, 0, 0, 0];
    for (i, &byte) in bytes.iter().enumerate() {
        message[1 + i / 8] |= usize::from(byte) << (8 * (i % 8));
    }
    message
}

fn bytes(message: Message) -> Vec<u8> {
    let all: Vec<u8> = message[1..]
        .iter()
        .flat_map(|word| word.to_le_bytes())
        .collect();
    all[..message[0] >> 8].to_vec()
}

impl Server {
    fn new() -> Self {
        let disk = disk();
        Self {
            storage: Storage::new(disk.clone()),
            disk,
        }
    }

    fn ask(&mut self, label: usize, message: Message) -> Answer<(Message, Option<usize>)> {
        let answer = self.storage.answer(label, message);
        match answer.message[0] & 0xff {
            0 => panic!("no request: {message:?}"),
            DONE => Ok((answer.message, answer.gives)),
            error => Err(Error::ALL[error - 2]),
        }
    }

    fn named(
        &mut self,
        label: usize,
        request: usize,
        name: &str,
    ) -> Answer<(Message, Option<usize>)> {
        let mut parts = name.as_bytes().chunks(MOST).peekable();
        while let Some(part) = parts.next() {
            if parts.peek().is_none() {
                return self.ask(label, with_flags(message(request & 0xff, part), request));
            }
            self.ask(label, message(NAME, part))?;
        }
        self.ask(label, message(request, b""))
    }

    fn open(&mut self, label: usize, request: usize, name: &str) -> Answer<usize> {
        let (_, given) = self.named(label, request, name)?;
        Ok(given.expect("it gives a capability"))
    }

    fn change(&mut self, label: usize, request: usize, name: &str) -> Answer<()> {
        let (_, given) = self.named(label, request, name)?;
        assert_eq!(given, None);
        Ok(())
    }

    fn write(&mut self, label: usize, bytes: &[u8]) -> Answer<()> {
        for part in bytes.chunks(MOST) {
            self.ask(label, message(WRITE, part))?;
        }
        Ok(())
    }

    fn end(&mut self, label: usize, request: usize) -> Answer<()> {
        self.ask(label, message(request, b"")).map(|_| ())
    }

    fn put(&mut self, label: usize, name: &str, bytes: &[u8]) -> Answer<()> {
        let file = self.open(label, CREATE, name)?;
        self.write(file, bytes)?;
        self.end(file, COMMIT)
    }

    fn read_from(&mut self, file: usize, mut at: usize) -> Answer<Vec<u8>> {
        let mut all = Vec::new();
        loop {
            let part = bytes(self.ask(file, [READ, at, 0, 0, 0])?.0);
            if part.is_empty() {
                return Ok(all);
            }
            at += part.len();
            all.extend(part);
        }
    }

    fn cat(&mut self, label: usize, name: &str) -> Answer<Vec<u8>> {
        let file = self.open(label, OPEN, name)?;
        let all = self.read_from(file, 0)?;
        self.end(file, CLOSE)?;
        Ok(all)
    }

    fn list(&mut self, label: usize) -> Answer<Vec<(String, usize, usize)>> {
        let mut found = Vec::new();
        let mut number = 0;
        loop {
            let ([_, next, kind, size, length], _) = self.ask(label, [LIST, number, 0, 0, 0])?;
            if next == 0 {
                return Ok(found);
            }
            number = next;
            let mut name = Vec::new();
            while name.len() < length {
                let part = self.ask(label, [ENTRY_NAME, number, name.len(), 0, 0])?;
                name.extend(bytes(part.0));
            }
            found.push((String::from_utf8(name).unwrap(), kind, size));
        }
    }
}

fn with_flags(mut message: Message, request: usize) -> Message {
    message[0] += request >> 16 << 16;
    message
}

fn data(size: usize) -> Vec<u8> {
    (0..size).map(|i| (i * 7 + (i >> 8)) as u8).collect()
}

const DIRECTORY_TO_READ: usize = OPEN_DIRECTORY + (READ_ONLY << 16);
const LIMITED_DIRECTORY: usize = OPEN_DIRECTORY + (LIMITED << 16);

#[test]
fn files_and_directories() {
    let mut server = Server::new();
    let free = {
        server.storage.start().unwrap();
        server.storage.free_blocks()
    };
    assert_eq!(server.list(SHELL), Ok(vec![]));
    assert_eq!(server.change(SHELL, MAKE_DIRECTORY, "programs"), Ok(()));
    // More than a request has, twice.
    let long = format!("programs/{}", "n".repeat(56));
    for size in [0, 1, 31, 32, 33, 4096, 4097, 70_000] {
        assert_eq!(server.put(SHELL, &long, &data(size)), Ok(()));
        assert_eq!(server.cat(SHELL, &long), Ok(data(size)));
    }
    assert_eq!(server.put(SHELL, "notes", b"abc"), Ok(()));
    let listed = vec![("programs".into(), DIRECTORY, 0), ("notes".into(), FILE, 3)];
    assert_eq!(server.list(SHELL), Ok(listed));

    let more = server.open(SHELL, EXTEND, "notes").unwrap();
    server.write(more, b"def").unwrap();
    assert_eq!(server.cat(SHELL, "notes"), Ok(b"abc".into()), "not yet");
    server.end(more, COMMIT).unwrap();
    assert_eq!(server.cat(SHELL, "notes"), Ok(b"abcdef".into()));
    assert_eq!(server.end(more, COMMIT), Err(Error::Closed));

    let about = |server: &mut Server, name: &str| {
        let (answer, gives) = server.named(SHELL, ABOUT, name)?;
        assert_eq!((answer[1], gives), (0, None));
        Ok((answer[2], answer[3]))
    };
    assert_eq!(about(&mut server, "notes"), Ok((FILE, 6)));
    assert_eq!(about(&mut server, &long), Ok((FILE, 70_000)));
    assert_eq!(about(&mut server, "programs"), Ok((DIRECTORY, 0)));
    assert_eq!(about(&mut server, ""), Ok((DIRECTORY, 0)));
    assert_eq!(about(&mut server, "none"), Err(Error::NotFound));
    assert_eq!(about(&mut server, "notes/x"), Err(Error::WrongKind));

    let to_directory = server.change(SHELL, RENAME, "notes\0programs");
    assert_eq!(to_directory, Err(Error::WrongKind));
    // A file takes the place of another, unless somebody reads that.
    server.put(SHELL, "new", b"new").unwrap();
    let reads = server.open(SHELL, OPEN, "notes").unwrap();
    let replaces = |server: &mut Server| server.change(SHELL, RENAME, "new\0notes");
    assert_eq!(replaces(&mut server), Err(Error::Busy));
    server.end(reads, CLOSE).unwrap();
    assert_eq!(replaces(&mut server), Ok(()));
    assert_eq!(server.cat(SHELL, "notes"), Ok(b"new".into()));
    assert_eq!(server.cat(SHELL, "new"), Err(Error::NotFound));
    let other = format!("programs/{}", "m".repeat(56));
    assert_eq!(
        server.change(SHELL, RENAME, &format!("{long}\0{other}")),
        Ok(())
    );
    assert_eq!(
        server.change(SHELL, REMOVE, "programs"),
        Err(Error::NotEmpty)
    );
    let directory = server.open(SHELL, OPEN_DIRECTORY, "programs").unwrap();
    assert_eq!(server.list(directory).unwrap()[0].0, "m".repeat(56));
    server.change(directory, REMOVE, &"m".repeat(56)).unwrap();
    assert_eq!(server.change(SHELL, REMOVE, "programs"), Err(Error::Busy));
    server.end(directory, CLOSE).unwrap();
    server.change(SHELL, REMOVE, "programs").unwrap();
    server.change(SHELL, REMOVE, "notes").unwrap();
    assert_eq!(server.storage.free_blocks(), free);
}

#[test]
fn nothing_above_a_directory_has_a_name() {
    let mut server = Server::new();
    server.change(SHELL, MAKE_DIRECTORY, "data").unwrap();
    server.change(SHELL, MAKE_DIRECTORY, "data/a").unwrap();
    server.put(SHELL, "secret", b"x").unwrap();
    let own = server.open(SHELL, LIMITED_DIRECTORY, "data/a").unwrap();
    for name in [
        "../a",
        "..",
        "/secret",
        "/",
        ".",
        "a//b",
        "a/",
        "/data/a",
        "\0",
        "secret\0b",
    ] {
        for request in [
            OPEN,
            OPEN_DIRECTORY,
            CREATE,
            EXTEND,
            REMOVE,
            MAKE_DIRECTORY,
            ABOUT,
        ] {
            let answer = server.named(own, request, name).err();
            assert!(
                matches!(answer, Some(Error::BadName | Error::NotFound)),
                "{name:?} {answer:?}"
            );
        }
    }
    assert_eq!(server.cat(own, "secret"), Err(Error::NotFound));
    for name in ["x\0../../secret", "../../secret\0x", "\0x", "x\0"] {
        let answer = server.change(own, RENAME, name);
        assert!(matches!(
            answer,
            Err(Error::BadName | Error::NotFound | Error::AlreadyExists)
        ));
    }
    // It cannot remove itself either.
    assert_eq!(server.named(own, REMOVE, "").err(), Some(Error::Busy));
    server.put(own, "secret", b"y").unwrap();
    assert_eq!(server.cat(SHELL, "data/a/secret"), Ok(b"y".into()));
    assert_eq!(server.cat(SHELL, "secret"), Ok(b"x".into()));
    // No label that was never given is good for anything.
    for label in [0, LAST_ROOT + 1000, usize::MAX] {
        assert_eq!(server.list(label), Err(Error::Closed));
    }
}

#[test]
fn a_directory_to_read_only() {
    let mut server = Server::new();
    server.change(SHELL, MAKE_DIRECTORY, "a").unwrap();
    server.change(SHELL, MAKE_DIRECTORY, "a/b").unwrap();
    server.put(SHELL, "a/b/c", b"abc").unwrap();
    let a = server.open(SHELL, DIRECTORY_TO_READ, "a").unwrap();
    // What is opened through it is so too, whatever is asked for.
    let b = server.open(a, OPEN_DIRECTORY, "b").unwrap();
    for (directory, name) in [(a, "b/c"), (b, "c")] {
        assert_eq!(server.cat(directory, name), Ok(b"abc".into()));
        for request in [CREATE, EXTEND, REMOVE, MAKE_DIRECTORY] {
            assert_eq!(
                server.named(directory, request, name).err(),
                Some(Error::ReadOnly)
            );
        }
        let names = format!("{name}\0d");
        assert_eq!(
            server.change(directory, RENAME, &names),
            Err(Error::ReadOnly)
        );
    }
}

#[test]
fn what_is_closed_stays_closed() {
    let mut server = Server::new();
    server.storage.start().unwrap();
    server.change(SHELL, MAKE_DIRECTORY, "a").unwrap();
    server.put(SHELL, "a/file", b"abc").unwrap();
    let free = server.storage.free_blocks();
    let a = server.open(SHELL, OPEN_DIRECTORY, "a").unwrap();
    let inner = server.open(a, OPEN_DIRECTORY, "").unwrap();
    let reading = server.open(inner, OPEN, "file").unwrap();
    let writing = server.open(inner, CREATE, "new").unwrap();
    server.write(writing, &data(20_000)).unwrap();
    assert!(server.storage.free_blocks() < free);
    let apart = server.open(SHELL, OPEN, "a/file").unwrap();
    // All that was opened through it, by however many others.
    server.end(a, CLOSE).unwrap();
    for label in [a, inner, reading, writing] {
        assert_eq!(
            server.ask(label, [READ, 0, 0, 0, 0]).err(),
            Some(Error::Closed)
        );
    }
    assert_eq!(
        server.storage.free_blocks(),
        free,
        "the new file is forgotten"
    );
    assert_eq!(server.cat(SHELL, "a/new"), Err(Error::NotFound));
    assert_eq!(server.read_from(apart, 1), Ok(b"bc".into()));
    server.end(apart, CLOSE).unwrap();
    // The same file again has another label.
    let again = server.open(SHELL, OPEN, "a/file").unwrap();
    assert_eq!(server.read_from(apart, 0), Err(Error::Closed));
    assert_eq!(server.read_from(again, 0), Ok(b"abc".into()));
    // The root cannot be closed.
    server.end(SHELL, CLOSE).unwrap();
    assert_eq!(server.list(SHELL).unwrap().len(), 1);
}

#[test]
fn what_is_open_stays_as_it_is() {
    let mut server = Server::new();
    server.put(SHELL, "file", b"old").unwrap();
    let reading = server.open(SHELL, OPEN, "file").unwrap();
    let writing = server.open(SHELL, CREATE, "file").unwrap();
    server.write(writing, b"new").unwrap();
    assert_eq!(server.end(writing, COMMIT), Err(Error::Busy));
    assert_eq!(server.change(SHELL, REMOVE, "file"), Err(Error::Busy));
    assert_eq!(server.read_from(reading, 0), Ok(b"old".into()));
    server.end(reading, CLOSE).unwrap();
    server.end(writing, COMMIT).unwrap();
    assert_eq!(server.cat(SHELL, "file"), Ok(b"new".into()));
}

#[test]
fn each_capability_is_for_one_kind() {
    let mut server = Server::new();
    server.put(SHELL, "file", b"abc").unwrap();
    let reading = server.open(SHELL, OPEN, "file").unwrap();
    let writing = server.open(SHELL, CREATE, "new").unwrap();
    assert_eq!(server.write(reading, b"x"), Err(Error::WrongKind));
    assert_eq!(server.end(reading, COMMIT), Err(Error::WrongKind));
    assert_eq!(server.read_from(writing, 0), Err(Error::WrongKind));
    assert_eq!(server.read_from(SHELL, 0), Err(Error::WrongKind));
    assert_eq!(server.open(reading, OPEN, "file"), Err(Error::WrongKind));
    assert_eq!(
        server.open(SHELL, OPEN_DIRECTORY, "file"),
        Err(Error::WrongKind)
    );
    assert_eq!(server.open(SHELL, OPEN, ""), Err(Error::WrongKind));
    // These are none, or say that more bytes come than can.
    for message in [
        [0; 5],
        [13, 0, 0, 0, 0],
        [99, 0, 0, 0, 0],
        [OPEN + 256 * 33, 0, 0, 0, 0],
    ] {
        assert_eq!(server.storage.answer(SHELL, message).message, [0; 5]);
    }
    assert_eq!(server.read_from(reading, usize::MAX - 5000), Ok(vec![]));
}

#[test]
fn only_so_many_are_open() {
    let mut server = Server::new();
    server.put(SHELL, "file", b"abc").unwrap();
    server.change(SHELL, MAKE_DIRECTORY, "a").unwrap();
    server.put(SHELL, "a/file", b"abc").unwrap();
    let own = server.open(SHELL, LIMITED_DIRECTORY, "a").unwrap();
    // Not even through another directory that has no limit.
    let inner = server.open(own, OPEN_DIRECTORY, "").unwrap();
    let files: Vec<_> = (1..MOST_OPEN)
        .map(|_| server.open(inner, OPEN, "file").unwrap())
        .collect();
    for directory in [own, inner] {
        assert_eq!(
            server.open(directory, OPEN, "file"),
            Err(Error::TooManyOpen)
        );
    }
    server.end(files[0], CLOSE).unwrap();
    server.open(own, OPEN, "file").unwrap();
    // The shell has room meanwhile, but not without an end.
    let mut count = 0;
    while server.open(SHELL, OPEN, "file").is_ok() {
        count += 1;
    }
    assert_eq!(count, 32 - 1 - MOST_OPEN);
}

#[test]
fn names_are_gathered_for_each() {
    let mut server = Server::new();
    server.put(SHELL, "ab", b"1").unwrap();
    server.put(SHELL, "xb", b"2").unwrap();
    server.ask(SHELL, message(NAME, b"a")).unwrap();
    server.ask(SHELL + 1, message(NAME, b"x")).unwrap();
    assert_eq!(server.cat(SHELL, "b"), Ok(b"1".into()));
    assert_eq!(server.cat(SHELL + 1, "b"), Ok(b"2".into()));
    // Too long a one is forgotten.
    let long = "n".repeat(LONGEST_NAME + 1);
    assert_eq!(server.cat(SHELL, &long), Err(Error::BadName));
    assert_eq!(server.cat(SHELL, &long.repeat(3)), Err(Error::BadName));
    assert_eq!(server.cat(SHELL, "ab"), Ok(b"1".into()));
}

#[test]
fn a_full_volume() {
    let mut server = Server::new();
    server.put(SHELL, "old", &data(100_000)).unwrap();
    let free = server.storage.free_blocks();
    let file = server.open(SHELL, CREATE, "old").unwrap();
    assert_eq!(
        server.write(file, &data(free * 4096 + 5000)),
        Err(Error::Full)
    );
    assert_eq!(server.end(file, COMMIT), Err(Error::Full));
    server.end(file, CLOSE).unwrap();
    assert_eq!(server.storage.free_blocks(), free);
    assert_eq!(server.cat(SHELL, "old"), Ok(data(100_000)));
}

#[test]
fn a_card_that_comes_back() {
    let mut server = Server::new();
    server.put(SHELL, "file", &data(10_000)).unwrap();
    let reading = server.open(SHELL, OPEN, "file").unwrap();
    server.ask(reading, [READ, 0, 0, 0, 0]).unwrap();
    server.disk.0.borrow_mut().is_out = true;
    // What is in memory can still be had.
    assert!(server.ask(reading, [READ, 32, 0, 0, 0]).is_ok());
    assert_eq!(server.read_from(reading, 5000), Err(Error::Failed));
    assert_eq!(server.list(SHELL), Err(Error::Failed));
    server.disk.0.borrow_mut().is_out = false;
    assert_eq!(server.read_from(reading, 0), Err(Error::Closed));
    assert_eq!(server.cat(SHELL, "file"), Ok(data(10_000)));
}

/// The first part of a name is forgotten then. The rest alone must not be taken for the name.
#[test]
fn an_error_between_the_parts_of_a_name() {
    let (first, last) = ("directory/", "file");
    let name = [first, last].concat();
    let mut server = Server::new();
    server.change(SHELL, MAKE_DIRECTORY, "directory").unwrap();
    server.put(SHELL, &name, b"1").unwrap();
    server.put(SHELL, last, b"2").unwrap();
    server.ask(SHELL, message(NAME, first.as_bytes())).unwrap();
    server.disk.0.borrow_mut().is_out = true;
    // The second time it fails as it cannot start the card, and nothing is open any more.
    for _ in 0..2 {
        let failed = server.put(SHELL + 1, "other", b"3");
        assert_eq!(failed, Err(Error::Failed));
    }
    server.disk.0.borrow_mut().is_out = false;
    server.put(SHELL + 1, "other", b"3").unwrap();
    let remove = || message(REMOVE, last.as_bytes());
    assert_eq!(server.ask(SHELL, remove()), Err(Error::Failed));
    assert_eq!(server.cat(SHELL, &name), Ok(b"1".into()));
    assert_eq!(server.cat(SHELL, last), Ok(b"2".into()));
    // Only that one is refused.
    server.ask(SHELL, remove()).unwrap();
    assert_eq!(server.cat(SHELL, last), Err(Error::NotFound));
}

/// After an error at each write of a new file in turn, there is the old one or the new one.
#[test]
fn errors_at_each_write() {
    let mut seen = [0; 2];
    for writes in 0.. {
        let mut server = Server::new();
        server.put(SHELL, "file", &data(9000)).unwrap();
        server.disk.0.borrow_mut().writes_left = Some(writes);
        let result = server.put(SHELL, "file", &data(60_000));
        server.disk.0.borrow_mut().writes_left = None;
        let found = server.cat(SHELL, "file").unwrap();
        seen[usize::from(found == data(60_000))] += 1;
        assert!(found == data(60_000) || found == data(9000), "{writes}");
        if result.is_ok() {
            break;
        }
        assert_eq!(result, Err(Error::Failed));
    }
    assert!(seen[0] > 15 && seen[1] > 1, "{seen:?}");
}

#[test]
fn cards_without_a_volume() {
    let start = |change: fn(&mut Vec<Sector>)| {
        let disk = disk();
        change(&mut disk.0.borrow_mut().sectors);
        Storage::new(disk).start()
    };
    assert_eq!(start(|_| {}), Ok(()));
    assert_eq!(
        start(|sectors| sectors[0] = [0; 512]),
        Err(Problem::NoVolume)
    );
    assert_eq!(
        start(|sectors| sectors[0][466] = 0x83),
        Err(Problem::NoVolume)
    );
    assert_eq!(
        start(|sectors| sectors[100] = [0; 512]),
        Err(Problem::Damaged)
    );
    assert_eq!(
        start(|sectors| sectors.truncate(4000)),
        Err(Problem::Damaged)
    );
}

#[test]
fn nothing_is_lost_in_the_long_run() {
    let mut server = Server::new();
    server.storage.start().unwrap();
    server.change(SHELL, MAKE_DIRECTORY, "a").unwrap();
    let free = server.storage.free_blocks();
    for round in 0..1000 {
        server
            .put(SHELL, "a/file", &data(round * 31 % 9000))
            .unwrap();
        let own = server.open(SHELL, LIMITED_DIRECTORY, "a").unwrap();
        server.open(own, OPEN, "file").unwrap();
        let writing = server.open(own, CREATE, "other").unwrap();
        server.write(writing, &data(5000)).unwrap();
        server.end(own, CLOSE).unwrap();
        server.change(SHELL, REMOVE, "a/file").unwrap();
    }
    assert_eq!(server.storage.free_blocks(), free);
}

#[test]
fn reports_volume_sizes() {
    let mut server = Server::new();
    let ([_, card_sectors, total_blocks, free_blocks, _], gives) =
        server.ask(SHELL, [VOLUME, 0, 0, 0, 0]).unwrap();
    assert_eq!(gives, None);
    assert_eq!(card_sectors, 4196);
    assert_eq!(total_blocks, 512);
    assert_eq!(free_blocks, server.storage.free_blocks());

    server.put(SHELL, "note", &data(10_000)).unwrap();
    let ([_, _, total_after, free_after, _], _) =
        server.ask(SHELL, [VOLUME, 0, 0, 0, 0]).unwrap();
    assert_eq!(total_after, total_blocks);
    assert!(free_after < free_blocks);

    // Not on a file.
    let file = server.open(SHELL, OPEN, "note").unwrap();
    assert_eq!(
        server.ask(file, [VOLUME, 0, 0, 0, 0]),
        Err(Error::WrongKind)
    );
}
