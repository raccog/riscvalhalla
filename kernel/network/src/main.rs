//! The network server, which has the IP stack. The frames come from the Ethernet driver, or from what
//! simulates one: it cannot tell. It waits in one place, for requests, for frames, and for the time
//! that the stack asks for.
//!
//! While frames can come, it must not print: it would then wait for the console server, which other
//! programs can keep from running for longer than the buffers last.

#![no_std]
#![no_main]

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
    /// The SSH server has more to print, and its next request is about to come.
    more_follows: bool,
}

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
    };
    let mut timer = None;
    loop {
        // Each poll would send what there is, however little. This is only once, as whoever said so may
        // have ended.
        if !core::mem::take(&mut server.more_follows) {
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
                    server.answer_program(stack, message, label);
                } else if let Some(answer) = server.request(stack, message, label, microseconds()) {
                    let _ = reply(REPLY, answer);
                }
                // Whatever it was, and from whomever, so that the slot is empty for the next.
                let _ = delete(GIVEN);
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

impl NetServer {
    fn session_index(&self, port: u16) -> Option<usize> {
        self.sessions
            .iter()
            .position(|slot| slot.is_some_and(|s| s.port == port))
    }

    fn insert_session(&mut self, session: Session) -> bool {
        if let Some(slot) = self.sessions.iter_mut().find(|slot| slot.is_none()) {
            *slot = Some(session);
            true
        } else {
            false
        }
    }

    fn expire_idle(&mut self, stack: &mut Stack, now: u64) {
        for slot in &mut self.sessions {
            if let Some(session) = *slot
                && now >= session.idle_at
            {
                stack.close(session.conn);
                *slot = None;
                self.dirty = true;
            }
        }
    }

    fn next_deadline(&self, stack_next: Option<u64>) -> Option<u64> {
        let idle = self
            .sessions
            .iter()
            .flatten()
            .map(|session| session.idle_at)
            .min();
        match (stack_next, idle) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    fn has_waiting(&self, port: u16, kind_index: usize) -> bool {
        self.waiting
            .iter()
            .flatten()
            .any(|(req, _)| req.port() == port && req.kind_index() == kind_index)
    }

    /// Of the requests that programs have for ports and connections.
    fn answer_program(&mut self, stack: &mut Stack, message: Message, by: usize) {
        let answer = self.ports.answer(stack, message, by, GIVEN);
        self.more_follows = answer.more_follows;
        let Some(new) = answer.gives else {
            let _ = reply(REPLY, answer.message);
            return;
        };
        let given = label(NEW, slot::NETWORK_ENDPOINT, right::SEND, new)
            .and_then(|_| reply_with(REPLY, answer.message, NEW));
        if given.is_err() {
            // Who asked has ended meanwhile.
            let _ = self.ports.close(stack, new, true);
        }
        // The one that was given stays.
        let _ = delete(NEW);
    }

    /// Handles an incoming message. Returns `Some(answer)` to reply immediately, or `None` if the
    /// reply capability was parked in `self.waiting`.
    fn request(
        &mut self,
        stack: &mut Stack,
        [request, rest @ ..]: Message,
        label: usize,
        now: u64,
    ) -> Option<Message> {
        match (request % 256, request / 256) {
            (console::LABEL, 0) => Some(number(label)),
            (network::ADDRESS, 0) => {
                let address = stack.address().map_or(0, u32::from_be_bytes);
                Some(number(address as usize))
            }
            (network::COUNTERS, 0) => Some(ask_driver(ethernet::COUNTERS)),
            // Only in the kernels that test, as anybody can ask for it.
            (network::FAULT, 0) if option_env!("SCENARIO").is_some() => {
                // SAFETY: there is nothing, so this traps, which is what it is for.
                Some([unsafe { core::ptr::read_volatile(core::ptr::without_provenance(8)) }; 5])
            }
            (console::CLOSE, 0) => {
                let Some(port) = port_from_label(label) else {
                    return Some(number(0));
                };
                if let Some(idx) = self.session_index(port) {
                    let session = self.sessions[idx].take().unwrap();
                    stack.close(session.conn);
                    self.dirty = true;
                }
                Some(number(1))
            }
            (console::ACCEPT, 0) => {
                let Some(port) = port_from_label(label) else {
                    return Some(number(0));
                };
                if !stack.listen(port) {
                    return Some(number(0));
                }
                let mut pending = Pending::Accept { port };
                if !self.has_waiting(port, pending.kind_index())
                    && let Some(answer) = self.try_pending(stack, &mut pending, now)
                {
                    return Some(answer);
                }
                self.park(pending)
            }
            (console::READ, 0) => {
                let Some(port) = port_from_label(label) else {
                    return Some(number(0));
                };
                let mut pending = Pending::Read { port };
                if !self.has_waiting(port, pending.kind_index())
                    && let Some(answer) = self.try_pending(stack, &mut pending, now)
                {
                    return Some(answer);
                }
                self.park(pending)
            }
            (console::PRINT, count @ 1..=console::MOST) => {
                let Some(port) = port_from_label(label) else {
                    return Some(number(0));
                };
                let mut pending = Pending::Print {
                    port,
                    data: bytes(rest),
                    count,
                    sent: 0,
                };
                if !self.has_waiting(port, pending.kind_index())
                    && let Some(answer) = self.try_pending(stack, &mut pending, now)
                {
                    return Some(answer);
                }
                self.park(pending)
            }
            // One program can be told of news, and this is its port.
            (console::ACCEPT_NOW, 0) if label == network::SSH_PORT => {
                let port = label as u16;
                let accepted = stack.listen(port)
                    && self.session_index(port).is_none()
                    && self.accept(stack, port, now) == Some(true);
                self.refused.accept = !accepted;
                Some(number(accepted.into()))
            }
            (console::READ_NOW, 0) if label == network::SSH_PORT => {
                let answer = self.read(stack, label as u16, now);
                self.refused.read = answer.is_none();
                Some(match answer {
                    None => number(0),
                    Some([0, ..]) => number(console::ENDED),
                    Some(answer) => answer,
                })
            }
            (kind @ (console::PRINT_NOW | console::PRINT_PART), count @ 1..=console::MOST)
                if label == network::SSH_PORT =>
            {
                let wrote = self.write(stack, label as u16, &bytes(rest)[..count]);
                self.more_follows = kind == console::PRINT_PART && wrote == Some(count);
                self.refused.print = wrote.is_some_and(|wrote| wrote < count);
                Some(number(wrote.unwrap_or(console::ENDED)))
            }
            _ => Some(number(0)),
        }
    }

    /// Signals once for all that is not refused any more.
    fn tell_ssh_server(&mut self, stack: &Stack) {
        const PORT: u16 = network::SSH_PORT as u16;
        let session = self.session_index(PORT).and_then(|at| self.sessions[at]);
        // Whoever has no connection any more is to hear of that too.
        let (can_read, can_print) = session.map_or((true, true), |session| {
            let conn = session.conn;
            let lost = !stack.can_write(conn);
            (stack.can_read(conn), stack.has_room(conn) || lost)
        });
        let refused = &mut self.refused;
        let news = (refused.accept && session.is_none() && stack.is_waiting(PORT))
            || (refused.read && can_read)
            || (refused.print && can_print);
        if news {
            *refused = Refused::default();
            let _ = signal(slot::SSH_NOTIFICATION, network::SSH_NEWS);
        }
    }

    /// None if nobody has come, and false if there is no room for one who has.
    fn accept(&mut self, stack: &mut Stack, port: u16, now: u64) -> Option<bool> {
        let conn = stack.accept(port)?;
        let has_room = self.insert_session(Session {
            port,
            conn,
            idle_at: now.saturating_add(IDLE_TIMEOUT_US),
        });
        if !has_room {
            stack.close(conn);
            self.dirty = true;
        }
        Some(has_room)
    }

    /// The answer to `READ`, or None if nothing has come yet.
    fn read(&mut self, stack: &mut Stack, port: u16, now: u64) -> Option<Message> {
        let Some(idx) = self.session_index(port) else {
            return Some(number(0));
        };
        let conn = self.sessions[idx].unwrap().conn;
        let mut buf = [0u8; console::MOST];
        let count = stack.read(conn, &mut buf)?;
        if count == 0 {
            return Some(number(0));
        }
        self.sessions[idx].as_mut().unwrap().idle_at = now.saturating_add(IDLE_TIMEOUT_US);
        self.dirty = true;
        let [a, b, c, d] = words(&buf);
        Some([count, a, b, c, d])
    }

    /// How many bytes there was room for, or None if the connection has ended.
    fn write(&mut self, stack: &mut Stack, port: u16, data: &[u8]) -> Option<usize> {
        let conn = self.sessions[self.session_index(port)?].unwrap().conn;
        if !stack.can_write(conn) {
            return None;
        }
        let wrote = stack.write(conn, data);
        self.dirty |= wrote > 0;
        Some(wrote)
    }

    fn park(&mut self, pending: Pending) -> Option<Message> {
        let Some(place) = self.waiting.iter().position(Option::is_none) else {
            return Some(number(0));
        };
        let in_use = |slot: &usize| self.waiting.iter().flatten().any(|(_, by)| by == slot);
        let Some(slot) = (WAITING..WAITING + MOST_WAITING).find(|slot| !in_use(slot)) else {
            return Some(number(0));
        };
        if move_slot(slot, REPLY).is_err() {
            return Some(number(0));
        }
        self.waiting[place] = Some((pending, slot));
        None
    }

    /// Tries to advance or complete a single request. Returns `Some(answer)` when ready to reply.
    fn try_pending(
        &mut self,
        stack: &mut Stack,
        pending: &mut Pending,
        now: u64,
    ) -> Option<Message> {
        match pending {
            Pending::Accept { port } => {
                let port = *port;
                if self.session_index(port).is_some() {
                    return None;
                }
                // `nc` echoes locally, so the shell does not echo back.
                let has_room = self.accept(stack, port, now)?;
                Some(number(if has_room { console::SHOWS_ITSELF } else { 0 }))
            }
            Pending::Read { port } => self.read(stack, *port, now),
            Pending::Print {
                port,
                data,
                count,
                sent,
            } => {
                let Some(wrote) = self.write(stack, *port, &data[*sent..*count]) else {
                    return Some(number(0));
                };
                *sent += wrote;
                if *sent == *count {
                    Some(number(*count))
                } else {
                    None
                }
            }
        }
    }

    fn serve_waiting(&mut self, stack: &mut Stack, now: u64) {
        let mut kept = [None; MOST_WAITING];
        let mut kept_len = 0;
        // Track (port, kind) pairs that are blocked so later queued requests on the same port keep
        // their FIFO order.
        let mut blocked: [(u16, usize); MOST_WAITING] = [(0, 0); MOST_WAITING];
        let mut blocked_len = 0;

        for (mut pending, slot) in core::mem::replace(&mut self.waiting, [None; MOST_WAITING])
            .into_iter()
            .flatten()
        {
            let key = (pending.port(), pending.kind_index());
            let is_blocked = blocked[..blocked_len].contains(&key);
            if !is_blocked && let Some(answer) = self.try_pending(stack, &mut pending, now) {
                let _ = reply(slot, answer);
                continue;
            }
            if !is_blocked {
                blocked[blocked_len] = key;
                blocked_len += 1;
            }
            kept[kept_len] = Some((pending, slot));
            kept_len += 1;
        }
        self.waiting = kept;
    }
}
