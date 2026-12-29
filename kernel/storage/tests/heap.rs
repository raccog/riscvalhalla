//! The server with no more memory than it has on the board, while a program fills the largest volume.
//! It is alone in this file, as all that the server does here gets its memory from the one heap.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::{Cell, RefCell, UnsafeCell};
use std::rc::Rc;

use abi::files::*;
use block::{BlockDevice, Error as DiskError, Partition, Sector};
use fs::FileSystem;
use heap::{Heap, Tags};
use storage::{Message, PARTITION_TYPE, Source, Storage};

/// As in `files/src/main.rs`.
const HEAP: usize = 2 << 20;
const START: u64 = 8;
const SECTORS: u64 = (256 << 20) / 512;
const SHELL: usize = 1;

struct NoTags;

// SAFETY: it does nothing.
unsafe impl Tags for NoTags {
    fn random(&self) -> usize {
        0
    }

    unsafe fn set(&self, _: *mut u8, _: usize) {}
}

#[repr(align(4096))]
struct Memory(UnsafeCell<[u8; HEAP]>);
static MEMORY: Memory = Memory(UnsafeCell::new([0; HEAP]));
// SAFETY: only `ALLOCATOR` uses it, for the one thread that runs the server.
unsafe impl Sync for Memory {}

thread_local! {
    static IS_SERVER: Cell<bool> = const { Cell::new(false) };
}

/// That of the server while it answers, and otherwise the system's.
struct Allocator(UnsafeCell<Heap<NoTags>>);
#[global_allocator]
// SAFETY: the memory is only for this.
static ALLOCATOR: Allocator = Allocator(UnsafeCell::new(unsafe {
    Heap::new(MEMORY.0.get().cast(), HEAP, NoTags)
}));
// SAFETY: only the one thread that runs the server uses the heap.
unsafe impl Sync for Allocator {}

// SAFETY: each piece goes back to where it is from.
unsafe impl GlobalAlloc for Allocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        match IS_SERVER.get() {
            // SAFETY: see above.
            true => unsafe { (*self.0.get()).allocate(layout) },
            // SAFETY: the caller's.
            false => unsafe { System.alloc(layout) },
        }
    }

    unsafe fn dealloc(&self, memory: *mut u8, layout: Layout) {
        let start = MEMORY.0.get().addr();
        match (start..start + HEAP).contains(&memory.addr()) {
            // SAFETY: see above.
            true => unsafe { (*self.0.get()).free(memory) },
            // SAFETY: the caller's.
            false => unsafe { System.dealloc(memory, layout) },
        }
    }
}

#[derive(Clone)]
struct Disk(Rc<RefCell<Vec<Sector>>>);

impl BlockDevice for Disk {
    fn capacity(&self) -> u64 {
        START + SECTORS
    }

    fn read(&mut self, sector: u64, data: &mut Sector) -> Result<(), DiskError> {
        *data = self.0.borrow()[sector as usize];
        Ok(())
    }

    fn write(&mut self, sector: u64, data: &Sector) -> Result<(), DiskError> {
        self.0.borrow_mut()[sector as usize] = *data;
        Ok(())
    }

    fn flush(&mut self) -> Result<(), DiskError> {
        Ok(())
    }
}

impl Source for Disk {
    type Disk = Self;

    fn start(&mut self) -> Result<Self, DiskError> {
        Ok(self.clone())
    }
}

fn disk() -> Disk {
    let mut sectors = vec![[0; 512]; (START + SECTORS) as usize];
    let entry = &mut sectors[0][446..462];
    entry[4] = PARTITION_TYPE;
    entry[8..12].copy_from_slice(&(START as u32).to_le_bytes());
    entry[12..].copy_from_slice(&(SECTORS as u32).to_le_bytes());
    sectors[0][510..].copy_from_slice(&[0x55, 0xaa]);
    let disk = Disk(Rc::new(RefCell::new(sectors)));
    FileSystem::format(Partition::new(disk.clone(), START, SECTORS).unwrap()).unwrap();
    disk
}

struct Server(Storage<Disk>);

impl Server {
    fn ask(&mut self, label: usize, request: usize, bytes: &[u8]) -> Result<Option<usize>, Error> {
        let mut message: Message = [request + 256 * bytes.len(), 0, 0, 0, 0];
        for (i, &byte) in bytes.iter().enumerate() {
            message[1 + i / 8] |= usize::from(byte) << (8 * (i % 8));
        }
        IS_SERVER.set(true);
        let answer = self.0.answer(label, message);
        IS_SERVER.set(false);
        match answer.message[0] & 0xff {
            DONE => Ok(answer.gives),
            error => Err(Error::ALL[error - 2]),
        }
    }

    fn named(&mut self, request: usize, name: &str) -> Result<usize, Error> {
        let (first, last) = name.as_bytes().split_at(MOST);
        self.ask(SHELL, NAME, first)?;
        Ok(self.ask(SHELL, request, last)?.unwrap())
    }

    fn put(&mut self, name: &str, size: usize) -> Result<(), Error> {
        let file = self.named(CREATE, name)?;
        let written = (0..size / MOST)
            .try_for_each(|_| self.ask(file, WRITE, &[7; MOST]).map(drop))
            .and_then(|()| self.ask(file, COMMIT, &[]).map(drop));
        if written.is_err() {
            self.ask(file, CLOSE, &[])?;
        }
        written
    }
}

/// A block of a file is in memory only until the file is finished, and what is known of the file is so
/// for good. That must not break up the memory, or there is no place for the next block.
#[test]
fn fills_a_volume() {
    let disk = disk();
    let mut server = Server(Storage::new(disk.clone()));
    let name = |i: usize| format!("{i:056}");
    let count = (0..)
        .find(|&i| match server.put(&name(i), 4096) {
            Ok(()) => false,
            Err(Error::Full) => true,
            Err(error) => panic!("{error:?} for file {i}"),
        })
        .unwrap();
    // As many as the volume has places for.
    assert_eq!(count, 4096);
    // It can still have as many open as it lets anyone have.
    let opened = (0..).find_map(|i| server.named(OPEN, &name(i)).err());
    assert_eq!(opened, Some(Error::TooManyOpen));
}
