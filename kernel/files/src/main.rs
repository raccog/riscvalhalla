//! The file server. `storage` has what it does, and `fs` the filesystem. Here are its capabilities, and
//! how it gets to the card: by calls to the driver, and memory that the two share.

#![no_std]
#![no_main]

use abi::{DEVICES, TAGGED, card, kind, right, slot};
use block::{BlockDevice, Error, Sector};
use program::memory::Allocator;
use program::{
    Message, Received, call, delete, exit, label, map, receive, reply, reply_with, retype,
};
use storage::{Problem, Source, Storage};

/// Where the capability to answer comes, and one to give before that.
const REPLY: usize = 16;
const GIVEN: usize = 17;
/// Slots for the parts of the heap.
const HEAP_PARTS: core::ops::Range<usize> = 32..36;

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
    // Whoever asks before that waits. If this ends, all calls end with `Gone`.
    if storage.start() == Err(Problem::NoVolume) {
        exit(0)
    }
    loop {
        match receive(slot::FILES_ENDPOINT, REPLY) {
            Ok(Received::Message(message, label)) => serve(&mut storage, message, label),
            Ok(Received::Signals(_)) => {}
            // What it needs was taken away.
            Err(_) => exit(1),
        }
    }
}

fn serve(storage: &mut Storage<Driver>, message: Message, of: usize) {
    let answer = storage.answer(of, message);
    let Some(new) = answer.gives else {
        let _ = reply(REPLY, answer.message);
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
}
