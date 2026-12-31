//! The entropy server: it takes the samples of the ring oscillators from the device, and answers with
//! random numbers. `random` has the tests and the hashes. The device has no interrupt, so this looks
//! at it every 10 ms, and its buffer lasts for 44. If this is late, samples are left out, which does
//! no harm.

#![no_std]
#![no_main]

use abi::{DEVICES, TIME_HZ, entropy, right, slot};
use program::{
    Message, Received, bind_thread, exit, map, receive, reply, set_timer, time, wait, words,
};
use random::{Block, Source};

/// Where the capability to answer comes.
const REPLY: usize = 16;

/// The device's registers (rtl/soc/entropy.sv).
#[repr(C)]
struct Registers {
    control: u64,
    interval: u64,
    select: u64,
    status: u64,
    data: u64,
}
const INTERVAL: u64 = 8192;
const ALL_RINGS: u64 = 8;
const ON: u64 = 1;
const READY: u64 = 1;

struct Server {
    registers: *mut Registers,
    /// What has come of the next block.
    block: Block,
    count: usize,
    source: Source,
}

program::version!();

#[unsafe(no_mangle)]
extern "C" fn _start() -> ! {
    let ready = map(slot::ENTROPY, DEVICES.start, right::READ | right::WRITE)
        .and_then(|()| bind_thread(slot::ENTROPY_NOTIFICATION));
    if ready.is_err() {
        exit(2)
    }
    let mut server = Server {
        registers: DEVICES.start as *mut Registers,
        block: [0; 8],
        count: 0,
        source: Source::new(),
    };
    server.turn_on();
    // Whoever asks before that waits.
    while !server.source.is_ready() {
        set_next_timer();
        if wait(slot::ENTROPY_NOTIFICATION).is_err() {
            exit(1)
        }
        server.take_samples();
    }
    set_next_timer();
    loop {
        match receive(slot::ENTROPY_ENDPOINT, REPLY) {
            Ok(Received::Message(message, _)) => {
                server.take_samples();
                let _ = reply(REPLY, server.answer(message));
            }
            Ok(Received::Signals(_)) => {
                server.take_samples();
                set_next_timer();
            }
            // What it needs was taken away.
            Err(_) => exit(1),
        }
    }
}

fn set_next_timer() {
    let _ = set_timer(slot::ENTROPY_NOTIFICATION, time() + TIME_HZ / 100);
}

impl Server {
    fn turn_on(&mut self) {
        // SAFETY: the device is mapped there, and only this uses it.
        unsafe {
            (&raw mut (*self.registers).interval).write_volatile(INTERVAL);
            (&raw mut (*self.registers).select).write_volatile(ALL_RINGS);
            (&raw mut (*self.registers).control).write_volatile(ON);
        }
    }

    fn take_samples(&mut self) {
        // SAFETY: as above.
        while unsafe { (&raw const (*self.registers).status).read_volatile() } & READY != 0 {
            // SAFETY: as above.
            self.block[self.count] = unsafe { (&raw const (*self.registers).data).read_volatile() };
            self.count += 1;
            if self.count == self.block.len() {
                self.source.add(&self.block);
                self.count = 0;
            }
        }
    }

    fn answer(&mut self, [request, ..]: Message) -> Message {
        match request {
            entropy::RANDOM => self.source.random().map_or([0; 5], |bytes| {
                let [a2, a3, a4, a5] = words(&bytes);
                [bytes.len(), a2, a3, a4, a5]
            }),
            entropy::STATUS => [1, self.source.good_rings(), random::RINGS, random::FEWEST, 0],
            _ => [0; 5],
        }
    }
}
