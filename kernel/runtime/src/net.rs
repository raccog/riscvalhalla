//! Networking by the network server: visitors on the TCP port of `run --port`, and outbound TCP,
//! UDP, and DNS through the client capability of `run --net`.
//!
//! The server never makes anybody wait, but signals one notification for all network capabilities
//! of this program. One background thread waits for that notification from the first network call
//! on and wakes all threads parked in `wait_for`.

use core::sync::atomic::{
    AtomicBool, AtomicU32,
    Ordering::{Acquire, Relaxed, Release},
};

use abi::network::{Error, MOST, UDP_INLINE};
pub use abi::network::Error as Refused;
use program::network::{self, Client, Port};
pub use program::network::{Problem, Result};
use program::started::{self, CLIENT, PORT};

use crate::lock::Lock;
use crate::{abort, futex, slots, threads};

/// Changes with each signal of the server.
static NEWS: AtomicU32 = AtomicU32::new(0);

/// Serializes multi-message `DNS_NAME` + `DNS_RESOLVE` sequences on the shared `CLIENT` capability.
static DNS_LOCK: Lock<()> = Lock::new(());

/// The news thread's notification and registered network capabilities, created once and kept.
static STATE: Lock<State> = Lock::new(State {
    notification: None,
    port: None,
    port_taken: false,
    client: None,
});

struct State {
    notification: Option<usize>,
    port: Option<Port>,
    /// Held by an active `Listener`.
    port_taken: bool,
    client: Option<Client>,
}

/// Why there is no `Listener`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoListener {
    /// The program was not given this port, or none.
    NotGiven,
    /// There is one already.
    Taken,
    /// There is no thread or slot left for it.
    NoRoom,
    Problem(Problem),
}

/// What may wait comes back with this if it failed or timed out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failed {
    /// The program was not started with `run --net`.
    NotGiven,
    /// Not now, and the time is over.
    Time,
    /// There is no thread or slot left for another handle.
    NoRoom,
    Problem(Problem),
}

impl From<Problem> for Failed {
    fn from(problem: Problem) -> Self {
        Self::Problem(problem)
    }
}

/// How long something may wait.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Limit {
    No,
    /// As `program::time` has it.
    Until(usize),
    /// Not at all.
    Now,
}

/// Asks again whenever there is news.
fn wait_for<T>(
    limit: Limit,
    mut ask: impl FnMut() -> Result<Option<T>>,
) -> core::result::Result<T, Failed> {
    loop {
        // What comes after this is noticed, as the number is another one then.
        let news = NEWS.load(Acquire);
        if let Some(answer) = ask()? {
            return Ok(answer);
        }
        let until = match limit {
            Limit::Now => return Err(Failed::Time),
            Limit::No => None,
            Limit::Until(until) => Some(until),
        };
        if until.is_some_and(|until| program::time() >= until) {
            return Err(Failed::Time);
        }
        futex::wait(&NEWS, news, until);
    }
}

/// The port that the program was given via `run --port`, if any.
pub fn port() -> Option<u16> {
    // SAFETY: `argument` is what the program was started with.
    let port = unsafe { started::port(crate::argument()) };
    (port != 0).then_some(port)
}

/// Whether the program was given client networking via `run --net`.
pub fn has_client() -> bool {
    program::inspect(CLIENT).is_ok()
}

/// Runs on the single background network-news thread: publishes its notification slot and then
/// wakes waiters on every signal from the network server.
extern "C" fn listen_for_news(argument: usize) {
    let answer = core::ptr::with_exposed_provenance::<Lock<Option<usize>>>(argument);
    let notification = threads::control().notification;
    // SAFETY: `start_news_thread` waits until `answer` is filled, and releasing the lock is the
    // last access here.
    unsafe { (*answer).with(|slot| *slot = Some(notification)) };
    NEWS.fetch_add(1, Release);
    futex::wake(&NEWS, usize::MAX);
    loop {
        if program::wait(notification).is_err() {
            abort()
        }
        NEWS.fetch_add(1, Release);
        futex::wake(&NEWS, usize::MAX);
    }
}

/// Starts the shared background news thread if needed, returning its notification slot.
fn ensure_notification(state: &mut State) -> Option<usize> {
    if let Some(notification) = state.notification {
        return Some(notification);
    }
    let answer = Lock::new(None);
    let argument = (&raw const answer).expose_provenance();
    let _thread = threads::spawn(threads::DEFAULT_STACK, listen_for_news, argument).ok()?;
    let notification = loop {
        let news = NEWS.load(Acquire);
        if let Some(notification) = answer.with(|slot| slot.take()) {
            break notification;
        }
        futex::wait(&NEWS, news, None);
    };
    state.notification = Some(notification);
    Some(notification)
}

fn get_client() -> core::result::Result<Client, Failed> {
    if !has_client() {
        return Err(Failed::NotGiven);
    }
    STATE.with(|state| {
        if let Some(client) = state.client {
            return Ok(client);
        }
        let notification = ensure_notification(state).ok_or(Failed::NoRoom)?;
        let temp = slots::take().ok_or(Failed::NoRoom)?;
        let client = Client::with_slot(CLIENT, notification, temp);
        slots::give_back(temp);
        let client = client?;
        state.client = Some(client);
        Ok(client)
    })
}

/// Takes visitors. When it is dropped, those that come wait for the next one.
pub struct Listener(Port);

impl Listener {
    /// 0 is for whatever port there is.
    pub fn bind(number: u16) -> core::result::Result<Self, NoListener> {
        if port().is_none_or(|port| number != 0 && number != port) {
            return Err(NoListener::NotGiven);
        }
        STATE.with(|state| {
            if state.port_taken {
                return Err(NoListener::Taken);
            }
            let port = match state.port {
                Some(port) => port,
                None => {
                    let notification = ensure_notification(state).ok_or(NoListener::NoRoom)?;
                    let temp = slots::take().ok_or(NoListener::NoRoom)?;
                    let port = Port::with_slot(PORT, notification, temp);
                    slots::give_back(temp);
                    let port = port.map_err(NoListener::Problem)?;
                    *state.port.insert(port)
                }
            };
            state.port_taken = true;
            Ok(Self(port))
        })
    }

    pub fn accept(&self, limit: Limit) -> core::result::Result<Connection, Failed> {
        let slot = slots::take().ok_or(Failed::NoRoom)?;
        let accepted = wait_for(limit, || self.0.accept_now(slot));
        let connection = accepted.inspect_err(|_| slots::give_back(slot))?;
        // Who has gone already has no address any more.
        let peer = connection.visitor().unwrap_or(([0; 4], 0));
        Ok(Connection::new(
            connection,
            slot,
            port().unwrap_or(0),
            (peer.0, peer.1 as u16),
        ))
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        STATE.with(|state| state.port_taken = false);
    }
}

/// What the server gave of a peer's bytes, and nobody has read yet.
struct Left {
    bytes: [u8; MOST],
    start: usize,
    end: usize,
}

/// A TCP connection (accepted from `Listener` or opened via `Connection::connect`).
/// Several threads can use it at once.
pub struct Connection {
    connection: network::Connection,
    slot: usize,
    local_port: u16,
    peer: ([u8; 4], u16),
    left: Lock<Left>,
    reads_no_more: AtomicBool,
    is_closed: AtomicBool,
}

const CLOSED: Problem = Problem::Refused(Error::Closed);

impl Connection {
    fn new(
        connection: network::Connection,
        slot: usize,
        local_port: u16,
        peer: ([u8; 4], u16),
    ) -> Self {
        Self {
            connection,
            slot,
            local_port,
            peer,
            left: Lock::new(Left {
                bytes: [0; MOST],
                start: 0,
                end: 0,
            }),
            reads_no_more: AtomicBool::new(false),
            is_closed: AtomicBool::new(false),
        }
    }

    /// Opens an outbound TCP connection to `(ip, port)` via `run --net`.
    pub fn connect(
        ip: [u8; 4],
        port: u16,
        limit: Limit,
    ) -> core::result::Result<Self, Failed> {
        let client = get_client()?;
        let slot = slots::take().ok_or(Failed::NoRoom)?;
        let (connection, local_port) = match client.connect_now(ip, port, slot) {
            Ok(started) => started,
            Err(problem) => {
                slots::give_back(slot);
                return Err(Failed::Problem(problem));
            }
        };
        let connected = wait_for(limit, || connection.connected_now());
        match connected {
            Ok(bound_port) => {
                let local_port = if bound_port != 0 {
                    bound_port
                } else {
                    local_port
                };
                Ok(Self::new(connection, slot, local_port, (ip, port)))
            }
            Err(failed) => {
                connection.close();
                slots::give_back(slot);
                Err(failed)
            }
        }
    }

    pub fn local_port(&self) -> u16 {
        self.local_port
    }

    pub fn peer(&self) -> ([u8; 4], u16) {
        self.peer
    }

    /// As much as there is, but at least one byte. None are that no more will come.
    pub fn read(&self, to: &mut [u8], limit: Limit) -> core::result::Result<usize, Failed> {
        self.look(to, limit, true)
    }

    /// The same, but the next one gets these too. There can be more than this says.
    pub fn peek(&self, to: &mut [u8], limit: Limit) -> core::result::Result<usize, Failed> {
        self.look(to, limit, false)
    }

    fn look(
        &self,
        to: &mut [u8],
        limit: Limit,
        takes: bool,
    ) -> core::result::Result<usize, Failed> {
        if to.is_empty() {
            return Ok(0);
        }
        wait_for(limit, || {
            self.left.with(|left| {
                let mut count = 0;
                while count < to.len() {
                    if left.start == left.end {
                        if self.reads_no_more.load(Relaxed) {
                            break;
                        }
                        match self.connection.read_now(&mut left.bytes) {
                            Ok(Some(0)) => break,
                            Ok(Some(more)) => (left.start, left.end) = (0, more),
                            // The next one says that again.
                            _ if count > 0 => break,
                            Ok(None) => return Ok(None),
                            Err(problem) => return Err(problem),
                        }
                    }
                    let bytes = &left.bytes[left.start..left.end];
                    let more = bytes.len().min(to.len() - count);
                    to[count..][..more].copy_from_slice(&bytes[..more]);
                    count += more;
                    if !takes {
                        break;
                    }
                    left.start += more;
                }
                Ok(Some(count))
            })
        })
    }

    /// Returns how many bytes there was room for, which are all if there is time for that.
    pub fn write(&self, bytes: &[u8], limit: Limit) -> core::result::Result<usize, Failed> {
        let mut count = 0;
        while count < bytes.len() {
            let rest = &bytes[count..];
            let part = &rest[..rest.len().min(MOST)];
            // The server waits with a packet that is not full only if more comes at once. If it has no
            // room for that, it does not wait either.
            let more = rest.len() > part.len();
            let wrote = wait_for(limit, || {
                if self.is_closed.load(Relaxed) {
                    return Err(CLOSED);
                }
                self.connection.write_now(part, more)
            });
            match wrote {
                Ok(wrote) => count += wrote,
                Err(_) if count > 0 => break,
                Err(failed) => return Err(failed),
            }
        }
        Ok(count)
    }

    /// Reads end as if no more came.
    pub fn stop_reading(&self) {
        self.reads_no_more.store(true, Relaxed);
        self.wake();
    }

    /// Tells the peer that this was all. What was written is still sent. The server forgets what comes
    /// from the peer after this too.
    pub fn close(&self) -> Result<()> {
        self.reads_no_more.store(true, Relaxed);
        if self.is_closed.swap(true, Relaxed) {
            return Err(CLOSED);
        }
        self.connection.finish();
        self.wake();
        Ok(())
    }

    /// Those that wait for it now.
    fn wake(&self) {
        NEWS.fetch_add(1, Release);
        futex::wake(&NEWS, usize::MAX);
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        // It is closed, or this closes it. The slot is empty after that.
        self.connection.close();
        slots::give_back(self.slot);
    }
}

/// A bound UDP socket via `run --net`. Several threads can use it at once.
pub struct UdpSocket {
    socket: network::UdpSocket,
    slot: usize,
    local_port: u16,
    send_lock: Lock<()>,
    recv_lock: Lock<()>,
}

impl UdpSocket {
    /// Binds to `port` (0 for an ephemeral port).
    pub fn bind(port: u16) -> core::result::Result<Self, Failed> {
        let client = get_client()?;
        let slot = slots::take().ok_or(Failed::NoRoom)?;
        let (socket, local_port) = match client.udp_bind(port, slot) {
            Ok(bound) => bound,
            Err(problem) => {
                slots::give_back(slot);
                return Err(Failed::Problem(problem));
            }
        };
        Ok(Self {
            socket,
            slot,
            local_port,
            send_lock: Lock::new(()),
            recv_lock: Lock::new(()),
        })
    }

    pub fn local_port(&self) -> u16 {
        self.local_port
    }

    pub fn send_to(
        &self,
        dst_ip: [u8; 4],
        dst_port: u16,
        payload: &[u8],
        limit: Limit,
    ) -> core::result::Result<usize, Failed> {
        self.send_lock.with(|()| {
            let split = payload.len().saturating_sub(UDP_INLINE);
            let (prefix, tail) = payload.split_at(split);
            if !prefix.is_empty() {
                self.socket.stage(prefix)?;
            }
            let result = wait_for(limit, || self.socket.flush_now(dst_ip, dst_port, tail));
            if result == Err(Failed::Time) && !prefix.is_empty() {
                // Reset the server's staged TX buffer so a future `send_to` starts clean.
                let _ = self.socket.flush_now([0; 4], 0, &[]);
            }
            result
        })
    }

    pub fn recv_from(
        &self,
        to: &mut [u8],
        limit: Limit,
    ) -> core::result::Result<([u8; 4], u16, usize), Failed> {
        self.recv_lock
            .with(|()| wait_for(limit, || self.socket.recv_now(to)))
    }
}

impl Drop for UdpSocket {
    fn drop(&mut self) {
        self.socket.close();
        slots::give_back(self.slot);
    }
}

/// Resolves a hostname (or IPv4 literal) to an IPv4 address via `run --net`.
pub fn resolve(host: &str) -> core::result::Result<[u8; 4], Failed> {
    let client = get_client()?;
    let slot = slots::take().ok_or(Failed::NoRoom)?;
    let query = match DNS_LOCK.with(|()| client.dns_resolve_now(host.as_bytes(), slot)) {
        Ok(query) => query,
        Err(problem) => {
            slots::give_back(slot);
            return Err(Failed::Problem(problem));
        }
    };
    let result = wait_for(Limit::No, || query.poll_now());
    // `poll_now` deletes `slot` on completion (success or error).
    slots::give_back(slot);
    result
}
