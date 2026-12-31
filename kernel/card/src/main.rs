//! The driver of the SD card: it reads and writes sectors for the file server, by memory that the two
//! share. It knows nothing of what is in them. `sd` has how a card is talked to.
//!
//! It makes no use of the controller's interrupt, as that comes for every few bytes.

#![no_std]
#![no_main]

use abi::{DEVICES, TIME_HZ, card, right, slot};
use block::{BlockDevice, Error, Sector};
use program::{Message, Received, bind_thread, exit, map, receive, reply, set_timer, time, wait};
use sd::{Card, Host};

/// Where the capability to answer comes.
const REPLY: usize = 16;
const SHARED: usize = DEVICES.start + (4 << 10);

struct Board;

impl Host for Board {
    #[inline(always)]
    fn read(&mut self, register: usize) -> u32 {
        // SAFETY: the controller is mapped there, and only this uses it.
        unsafe { ((DEVICES.start + register) as *const u32).read_volatile() }
    }

    #[inline(always)]
    fn write(&mut self, register: usize, value: u32) {
        // SAFETY: as above.
        unsafe { ((DEVICES.start + register) as *mut u32).write_volatile(value) }
    }

    fn time(&mut self) -> usize {
        const { assert!(TIME_HZ.is_multiple_of(100_000)) };
        time() * 10 / (TIME_HZ / 100_000)
    }

    fn sleep(&mut self) {
        let _ = set_timer(slot::CARD_NOTIFICATION, time() + TIME_HZ / 1000);
        let _ = wait(slot::CARD_NOTIFICATION);
    }
}

program::version!();

#[unsafe(no_mangle)]
extern "C" fn _start() -> ! {
    let both = right::READ | right::WRITE;
    let ready = map(slot::CARD, DEVICES.start, both)
        .and_then(|()| map(slot::SECTORS, SHARED, both))
        .and_then(|()| bind_thread(slot::CARD_NOTIFICATION));
    if ready.is_err() {
        exit(2)
    }
    let mut card = Card::new(Board);
    // All calls end with `Gone` then.
    if card.start() == Err(Error::NoDevice) {
        exit(0)
    }
    loop {
        match receive(slot::CARD_ENDPOINT, REPLY) {
            Ok(Received::Message(message, _)) => {
                let _ = reply(REPLY, answer(&mut card, message));
            }
            // Of the timer, when nothing waits for it any more.
            Ok(Received::Signals(_)) => {}
            // What it needs was taken away.
            Err(_) => exit(1),
        }
    }
}

fn answer(card: &mut Card<Board>, [request, sector, count, ..]: Message) -> Message {
    let sector = sector as u64;
    let count = count.min(card::MOST);
    let result = match request {
        card::START => {
            let started = match card.is_lost() {
                true => card.start(),
                false => Ok(()),
            };
            let status = if started.is_ok() { card::DONE } else { 0 };
            return [status, card.capacity() as usize, 0, 0, 0];
        }
        card::READ | card::WRITE => {
            // SAFETY: they are mapped there, and the file server does not use them while it waits for this
            // answer. If it did, there would be only wrong bytes, not wrong addresses.
            let shared = unsafe { core::slice::from_raw_parts_mut(SHARED as *mut Sector, count) };
            match request {
                card::READ => card.read_all(sector, shared),
                _ => card.write_all(sector, shared),
            }
        }
        card::FLUSH => card.flush(),
        _ => return [0; 5],
    };
    let status = match result {
        Ok(()) => card::DONE,
        Err(Error::Media) => card::MEDIA,
        Err(_) => 0,
    };
    [status, 0, 0, 0, 0]
}
