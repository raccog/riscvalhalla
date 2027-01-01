//! The network server, which has the IP stack. The frames come from the Ethernet driver, or from what
//! simulates one: it cannot tell. It waits in one place, for requests, for frames, and for the time
//! that the stack asks for.
//!
//! While frames can come, it must not print: it would then wait for the console server, which other
//! programs can keep from running for longer than the buffers last.

#![no_std]
#![no_main]

mod session;

mod ports;
#[cfg(feature = "echo")]
mod stand_in;

use core::fmt::Write;
use core::mem::MaybeUninit;

#[cfg(not(feature = "echo"))]
use abi::entropy;
use abi::{DEVICES, TIME_HZ, TIMER, console, ethernet, network, right, slot};
use frames::Shared;
#[cfg(not(feature = "echo"))]
use ip::Stack;
use ip::{Connection, FRAME, Link};
use ports::Ports;
use program::{
    Message, Received, Server, bind_thread, bytes, call, delete, exit, label, map, move_slot,
    receive_with, reply, reply_with, signal, time, words,
};
#[cfg(feature = "echo")]
use stand_in::Stack;

/// Where the capability to answer comes, one that comes with a request, one to give with an answer, and
/// from which slot on parked replies live.
const REPLY: usize = 16;
const GIVEN: usize = 17;
const NEW: usize = 18;
const WAITING: usize = 24;
/// How many answers can wait at once (slots 24..32).
const MOST_WAITING: usize = 8;
/// Maximum active per-port byte-stream sessions.
const MAX_SESSIONS: usize = 4;
/// Close an idle TCP session after 10 minutes without incoming bytes.
const IDLE_TIMEOUT_US: u64 = 10 * 60 * 1_000_000;

#[derive(Clone, Copy)]
struct Session {
    port: u16,
    conn: Connection,
    idle_at: u64,
}

#[derive(Clone, Copy)]
enum Pending {
    Accept {
        port: u16,
    },
    Read {
        port: u16,
    },
    Print {
        port: u16,
        data: [u8; console::MOST],
        count: usize,
        sent: usize,
    },
}

impl Pending {
    fn port(&self) -> u16 {
        match *self {
            Self::Accept { port } | Self::Read { port } | Self::Print { port, .. } => port,
        }
    }

    fn kind_index(&self) -> usize {
        match self {
            Self::Accept { .. } => 0,
            Self::Read { .. } => 1,
            Self::Print { .. } => 2,
        }
    }
}

/// The way to the driver.
struct Frames {
    received: frames::Consumer<'static, 32>,
    to_send: frames::Producer<'static, 10>,
}

const _: () = assert!(FRAME == frames::FRAME);

impl Link for Frames {
    fn receive(&mut self, frame: &mut [u8; FRAME]) -> Option<usize> {
        self.received.receive(frame)
    }

    fn send(&mut self, frame: &[u8]) -> bool {
        self.to_send.send(frame)
    }
}

impl Frames {
    fn tell_driver(&mut self) {
        // Both, as each forgets it then.
        if self.to_send.take_news() | self.received.take_news() {
            let _ = signal(slot::ETHERNET_NOTIFICATION, ethernet::NEWS);
        }
    }
}

/// Which requests that never wait were answered with "not now", so the SSH server wants a signal once
/// that is over.
#[derive(Default)]
struct Refused {
    accept: bool,
    read: bool,
    print: bool,
}

struct NetServer {
    link: Frames,
    ports: Ports,
    sessions: [Option<Session>; MAX_SESSIONS],
    refused: Refused,
    /// Oldest waiting requests first, each paired with its parked reply slot.
    waiting: [Option<(Pending, usize)>; MOST_WAITING],
    dirty: bool,
    /// The SSH server has more to print or read, and its next request is about to come.
    more_follows: bool,
    /// Consecutive `READ_NOW` requests served without polling the stack.
    read_burst: usize,
    /// Whether the 4 KiB shared SSH buffer page is mapped at `SSH_NET_VA`.
    ssh_buffer: bool,
}

const SSH_NET_VA: usize = DEVICES.start + frames::SIZE;

program::version!();

#[unsafe(no_mangle)]
extern "C" fn _start() -> ! {
    let ready = map(slot::FRAMES, DEVICES.start, right::READ | right::WRITE)
        .and_then(|()| bind_thread(slot::NETWORK_NOTIFICATION));
    if ready.is_err() {
        exit(2)
    }
    // SAFETY: the kernel has made it for this, and it is mapped there now.
    let shared = unsafe { Shared::at(DEVICES.start) };
    let link = Frames {
        received: frames::Consumer::new(&shared.received),
        to_send: frames::Producer::new(&shared.to_send),
    };
    let [address, ..] = ask_driver(ethernet::ADDRESS);
    let [_, _, mac @ ..] = (address as u64).to_be_bytes();
    // Before any frame can come, as this waits.
    let random = random();
    let _ = writeln!(Server, "the network server is ready");
    ask_driver(ethernet::START);
    serve(link, mac, random)
}

/// Without a driver there is no network, and whoever asks for it is to be told so.
fn ask_driver(request: usize) -> Message {
    call(slot::ETHERNET_ENDPOINT, [request, 0, 0, 0, 0]).unwrap_or_else(|_| exit(1))
}

/// For what others should not guess, such as the numbers that TCP starts from. The time will do if
/// there is nothing better, as nothing else depends on it yet.
#[cfg(not(feature = "echo"))]
fn random() -> [u8; 32] {
    match call(slot::ENTROPY_ENDPOINT, [entropy::RANDOM, 0, 0, 0, 0]) {
        Ok([32, random @ ..]) => bytes(random),
        _ => {
            let _ = writeln!(Server, "there are no random numbers");
            bytes([time(); 4])
        }
    }
}

/// What sends back test frames has no use for one.
#[cfg(feature = "echo")]
fn random() -> [u8; 32] {
    [0; 32]
}

fn serve(link: Frames, mac: [u8; 6], random: [u8; 32]) -> ! {
    // It is larger than the stack of this program.
    static mut STACK: MaybeUninit<Stack> = MaybeUninit::uninit();
    let place = &raw mut STACK;
    // SAFETY: this runs once, in the only thread.
    let stack = Stack::new_in(unsafe { &mut *place }, mac, random);
    let mut server = NetServer {
        link,
        ports: Ports::new(),
        sessions: [None; MAX_SESSIONS],
        refused: Refused::default(),
        waiting: [None; MOST_WAITING],
        dirty: false,
        more_follows: false,
        read_burst: 0,
        ssh_buffer: false,
    };
    let mut timer = None;
    loop {
        // Each poll would send what there is, however little. This is only once, as whoever said so may
        // have ended.
        if !core::mem::take(&mut server.more_follows) {
            server.read_burst = 0;
            // A frame that comes after the last poll comes with a signal, which ends the wait below.
            let now = microseconds();
            // That is for what is written or closed after this.
            server.dirty = false;
            let mut next = stack.poll(&mut server.link, now);
            server.expire_idle(stack, now);
            server.serve_waiting(stack, now);
            server.tell_ssh_server(stack);
            server.ports.tell(stack);
            if server.dirty {
                server.dirty = false;
                next = stack.poll(&mut server.link, microseconds());
            }
            let deadline = server.next_deadline(next);
            if deadline != timer {
                timer = deadline;
                let at = deadline.map_or(usize::MAX, microseconds_to_ticks);
                let _ = program::set_timer(slot::NETWORK_NOTIFICATION, at);
            }
            server.link.tell_driver();
        }
        match receive_with(slot::NETWORK_ENDPOINT, REPLY, GIVEN) {
            Ok(Received::Message(message, label)) => {
                if ports::is_request(message) {
                    server.answer_program(stack, message, label, microseconds());
                } else if let Some(answer) = server.request(stack, message, label, microseconds()) {
                    let _ = reply(REPLY, answer);
                }
                // Whatever it was, and from whomever, so that the slot is empty for the next.
                // `SSH_PORT` belongs only to the SSH server, which never sends a capability.
                if label != network::SSH_PORT {
                    let _ = delete(GIVEN);
                }
            }
            Ok(Received::Signals(signals)) => {
                if signals & TIMER != 0 {
                    timer = None;
                }
            }
            // What it needs was taken away.
            Err(_) => exit(1),
        }
    }
}

fn microseconds() -> u64 {
    (u128::from(time() as u64) * 1_000_000 / TIME_HZ as u128) as u64
}

fn microseconds_to_ticks(us: u64) -> usize {
    let ticks = (u128::from(us) * TIME_HZ as u128).div_ceil(1_000_000);
    ticks.min(usize::MAX as u128) as usize
}

fn number(answer: usize) -> Message {
    [answer, 0, 0, 0, 0]
}

fn port_from_label(label: usize) -> Option<u16> {
    (1..=usize::from(u16::MAX))
        .contains(&label)
        .then_some(label as u16)
}
