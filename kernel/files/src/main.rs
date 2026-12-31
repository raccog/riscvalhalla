//! The file server. `storage` has what it does, and `fs` the filesystem. Here are its capabilities, and
//! how it gets to the card: by calls to the driver, and memory that the two share.

#![no_std]
#![no_main]

use abi::files::{self, BUFFER_SIZE, DONE, Error as FileError};
use abi::{DEVICES, TAGGED, card, kind, right, slot};
use block::{BlockDevice, Error, Sector};
use program::memory::Allocator;
use program::{
    Message, Received, call, delete, exit, label, map, move_slot, receive_with, reply, reply_with,
    retype, unmap,
};
use storage::{Problem, Source, Storage};

/// Where the capability to answer comes, one to give before that, and one accepted with `SET_BUFFER`.
const REPLY: usize = 16;
const GIVEN: usize = 17;
const RECEIVED_CAP: usize = 18;
/// Slots for the parts of the heap.
const HEAP_PARTS: core::ops::Range<usize> = 32..36;
/// Up to 3 concurrent client-supplied 4 KiB bulk buffers, spaced by 512 KiB (Frame::MOST_PAGES)
/// inside `DEVICES` so even a maximal multi-page frame cannot overlap another buffer or the heap.
const MAX_BUFFERS: usize = 3;
const BUFFER_SLOT_BASE: usize = 36;
const BUFFER_VA_BASE: usize = DEVICES.start + (512 << 10);
const BUFFER_VA_STRIDE: usize = 512 << 10;

const SHARED: usize = DEVICES.start;
const HEAP: usize = DEVICES.end;
/// The kernel can do nothing else while it maps so many.
const PAGES_AT_ONCE: usize = 128;
const PAGE: usize = 4096;

/// The names of a full volume take 1.4 MiB of it.
#[global_allocator]
// SAFETY: `map_heap` maps it before anything is allocated, and nothing else is there.
static ALLOCATOR: Allocator = unsafe {
    Allocator::at(
        HEAP,
        HEAP_PARTS.end.abs_diff(HEAP_PARTS.start) * PAGES_AT_ONCE * PAGE,
    )
};

program::version!();

struct Driver;

struct Card {
    sectors: u64,
}

fn ask(message: Message) -> Result<Message, Error> {
    match call(slot::CARD_ENDPOINT, message) {
        Ok(answer) if answer[0] == card::DONE => Ok(answer),
        Ok(answer) if answer[0] == card::MEDIA => Err(Error::Media),
        Ok(_) => Err(Error::Io),
        // For good, as nobody starts the driver again.
        Err(_) => exit(1),
    }
}

impl Source for Driver {
    type Disk = Card;

    fn start(&mut self) -> Result<Card, Error> {
        let answer = ask([card::START, 0, 0, 0, 0])?;
        Ok(Card {
            sectors: answer[1] as u64,
        })
    }
}

/// The driver uses it only while this waits for an answer.
fn shared(count: usize) -> &'static mut [Sector] {
    assert!(count <= card::MOST);
    // SAFETY: it is mapped there for good, and nobody keeps this.
    unsafe { core::slice::from_raw_parts_mut(SHARED as *mut Sector, count) }
}

impl BlockDevice for Card {
    fn capacity(&self) -> u64 {
        self.sectors
    }

    fn read(&mut self, sector: u64, data: &mut Sector) -> Result<(), Error> {
        self.read_all(sector, core::slice::from_mut(data))
    }

    fn write(&mut self, sector: u64, data: &Sector) -> Result<(), Error> {
        self.write_all(sector, core::slice::from_ref(data))
    }

    fn read_all(&mut self, sector: u64, data: &mut [Sector]) -> Result<(), Error> {
        for (at, part) in (sector as usize..)
            .step_by(card::MOST)
            .zip(data.chunks_mut(card::MOST))
        {
            ask([card::READ, at, part.len(), 0, 0])?;
            part.copy_from_slice(shared(part.len()));
        }
        Ok(())
    }

    fn write_all(&mut self, sector: u64, data: &[Sector]) -> Result<(), Error> {
        for (at, part) in (sector as usize..)
            .step_by(card::MOST)
            .zip(data.chunks(card::MOST))
        {
            shared(part.len()).copy_from_slice(part);
            ask([card::WRITE, at, part.len(), 0, 0])?;
        }
        Ok(())
    }

    fn flush(&mut self) -> Result<(), Error> {
        ask([card::FLUSH, 0, 0, 0, 0]).map(|_| ())
    }
}

fn map_heap() -> Result<(), abi::Error> {
    let addresses = (HEAP..).step_by(PAGES_AT_ONCE * PAGE);
    for (part, address) in HEAP_PARTS.zip(addresses) {
        retype(slot::FILES_MEMORY, kind::FRAME, part, PAGES_AT_ONCE)?;
        map(part, address, right::READ | right::WRITE | TAGGED)?;
    }
    Ok(())
}

#[unsafe(no_mangle)]
extern "C" fn _start() -> ! {
    let ready = map(slot::SECTORS, SHARED, right::READ | right::WRITE).and_then(|()| map_heap());
    if ready.is_err() {
        exit(2)
    }
    let mut storage = Storage::new(Driver);
    let mut buffers = Buffers::new();
    // Whoever asks before that waits. If this ends, all calls end with `Gone`.
    if storage.start() == Err(Problem::NoVolume) {
        exit(0)
    }
    loop {
        match receive_with(slot::FILES_ENDPOINT, REPLY, RECEIVED_CAP) {
            Ok(Received::Message(message, label)) => {
                serve(&mut storage, &mut buffers, message, label);
                let _ = delete(RECEIVED_CAP);
            }
            Ok(Received::Signals(_)) => {}
            // What it needs was taken away.
            Err(_) => exit(1),
        }
    }
}

struct Buffers {
    owners: [Option<usize>; MAX_BUFFERS],
}

impl Buffers {
    const fn new() -> Self {
        Self {
            owners: [None; MAX_BUFFERS],
        }
    }

    fn va(index: usize) -> usize {
        BUFFER_VA_BASE + index * BUFFER_VA_STRIDE
    }

    fn slot(index: usize) -> usize {
        BUFFER_SLOT_BASE + index
    }

    fn find(&self, label: usize) -> Option<usize> {
        self.owners.iter().position(|&owner| owner == Some(label))
    }

    fn slice(&self, index: usize, count: usize) -> &'static mut [u8] {
        assert!(count <= BUFFER_SIZE);
        // SAFETY: slot `index` is mapped READ|WRITE for at least 4 KiB while owned, and the client
        // waits synchronously for our reply.
        unsafe { core::slice::from_raw_parts_mut(Self::va(index) as *mut u8, count) }
    }

    fn release(&mut self, index: usize) {
        if self.owners[index].take().is_some() {
            let slot = Self::slot(index);
            let _ = unmap(slot);
            let _ = delete(slot);
        }
    }

    fn reap(&mut self, storage: &Storage<Driver>) {
        for index in 0..MAX_BUFFERS {
            if let Some(owner) = self.owners[index]
                && !storage.is_open(owner)
            {
                self.release(index);
            }
        }
    }

    fn attach(&mut self, storage: &Storage<Driver>, owner: usize) -> Result<(), FileError> {
        if !storage.is_file(owner) {
            return Err(FileError::WrongKind);
        }
        if let Some(existing) = self.find(owner) {
            self.release(existing);
        }
        let Some(index) = self.owners.iter().position(Option::is_none) else {
            return Err(FileError::TooManyOpen);
        };
        let slot = Self::slot(index);
        if move_slot(slot, RECEIVED_CAP).is_err() {
            return Err(FileError::WrongKind);
        }
        if map(slot, Self::va(index), right::READ | right::WRITE).is_err() {
            let _ = delete(slot);
            return Err(FileError::WrongKind);
        }
        self.owners[index] = Some(owner);
        Ok(())
    }
}

fn serve(storage: &mut Storage<Driver>, buffers: &mut Buffers, message: Message, of: usize) {
    let request = message[0] & 0xff;
    match request {
        files::SET_BUFFER => {
            let code = match buffers.attach(storage, of) {
                Ok(()) => DONE,
                Err(error) => error as usize,
            };
            let _ = reply(REPLY, [code, 0, 0, 0, 0]);
            return;
        }
        files::READ_BUFFER => {
            let answer = match buffers.find(of) {
                None => [FileError::WrongKind as usize, 0, 0, 0, 0],
                Some(index) => {
                    let count = message[2].min(BUFFER_SIZE);
                    let buf = buffers.slice(index, count);
                    match storage.read_into(of, message[1], buf) {
                        Ok(read) => [DONE, read, 0, 0, 0],
                        Err(error) => [error as usize, 0, 0, 0, 0],
                    }
                }
            };
            let _ = reply(REPLY, answer);
            buffers.reap(storage);
            return;
        }
        files::WRITE_BUFFER => {
            let answer = match buffers.find(of) {
                None => [FileError::WrongKind as usize, 0, 0, 0, 0],
                Some(index) => {
                    let count = message[1].min(BUFFER_SIZE);
                    let buf = buffers.slice(index, count);
                    match storage.write_from(of, buf) {
                        Ok(()) => [DONE, 0, 0, 0, 0],
                        Err(error) => [error as usize, 0, 0, 0, 0],
                    }
                }
            };
            let _ = reply(REPLY, answer);
            buffers.reap(storage);
            return;
        }
        _ => {}
    }
    let answer = storage.answer(of, message);
    let Some(new) = answer.gives else {
        let _ = reply(REPLY, answer.message);
        buffers.reap(storage);
        return;
    };
    let given = label(GIVEN, slot::FILES_ENDPOINT, right::SEND, new)
        .and_then(|_| reply_with(REPLY, answer.message, GIVEN));
    if given.is_err() {
        // Who asked has ended meanwhile.
        storage.close(new);
    }
    // The one that was given stays.
    let _ = delete(GIVEN);
    buffers.reap(storage);
}
