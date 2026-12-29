//! Visitors, by the network server, at the TCP port of `run --port`. A program has no other, and cannot
//! visit others.
//!
//! The server never makes anybody wait, but signals one notification for the port and all its
//! connections. So one thread is only for that, from the first `bind` on: it wakes all that wait here,
//! and these ask again.

use core::sync::atomic::{
    AtomicBool, AtomicU32,
    Ordering::{Acquire, Relaxed, Release},
};

use abi::network::{Error, MOST};
use program::network::{self, Port};
pub use program::network::{Problem, Result};
use program::started::{self, PORT};

use crate::lock::Lock;
use crate::{abort, futex, slots, threads};

/// Changes with each signal of the server.
static NEWS: AtomicU32 = AtomicU32::new(0);

/// The thread and what it hears of are made once, and stay.
static BOUND: Lock<Bound> = Lock::new(Bound {
    port: None,
    is_taken: false,
});

struct Bound {
    port: Option<Port>,
    /// By a `Listener`.
    is_taken: bool,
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

/// What may wait comes back with this if it was time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failed {
    /// Not now, and the time is over.
    Time,
    /// There is no slot for another connection.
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

/// The port that the program was given, if any.
pub fn port() -> Option<u16> {
    // SAFETY: `argument` is what the program was started with.
    let port = unsafe { started::port(crate::argument()) };
    (port != 0).then_some(port)
}

/// Tells the server of its notification, puts what came of that where `argument` points, and then
/// wakes the others for ever.
extern "C" fn listen_for_news(argument: usize) {
    let answer = core::ptr::with_exposed_provenance::<Lock<Option<Result<Port>>>>(argument);
    let notification = threads::control().notification;
    let port = match slots::take() {
        Some(slot) => {
            let port = Port::with_slot(PORT, notification, slot);
            slots::give_back(slot);
            port
        }
        None => Err(Problem::Kernel(abi::Error::NoMemory)),
    };
    let is_there = port.is_ok();
    // SAFETY: `make_port` returns only once it has this answer, and to give the lock back is the last that
    // happens to it here.
    unsafe { (*answer).with(|answer| *answer = Some(port)) };
    NEWS.fetch_add(1, Release);
    futex::wake(&NEWS, usize::MAX);
    while is_there {
        if program::wait(notification).is_err() {
            abort()
        }
        NEWS.fetch_add(1, Release);
        futex::wake(&NEWS, usize::MAX);
    }
}

fn make_port() -> core::result::Result<Port, NoListener> {
    let answer = Lock::new(None);
    let argument = (&raw const answer).expose_provenance();
    let thread = threads::spawn(threads::DEFAULT_STACK, listen_for_news, argument);
    let thread = thread.map_err(|_| NoListener::NoRoom)?;
    let port: Result<Port> = loop {
        let news = NEWS.load(Acquire);
        if let Some(port) = answer.with(|answer| answer.take()) {
            break port;
        }
        futex::wait(&NEWS, news, None);
    };
    if port.is_err() {
        // It ends then, and after that nothing uses `answer` any more.
        thread.join();
    }
    port.map_err(NoListener::Problem)
}

/// Takes visitors. When it is dropped, those that come wait for the next one.
pub struct Listener(Port);

impl Listener {
    /// 0 is for whatever port there is.
    pub fn bind(number: u16) -> core::result::Result<Self, NoListener> {
        if port().is_none_or(|port| number != 0 && number != port) {
            return Err(NoListener::NotGiven);
        }
        BOUND.with(|bound| {
            if bound.is_taken {
                return Err(NoListener::Taken);
            }
            let port = match bound.port {
                Some(port) => port,
                None => *bound.port.insert(make_port()?),
            };
            bound.is_taken = true;
            Ok(Self(port))
        })
    }

    pub fn accept(&self, limit: Limit) -> core::result::Result<Connection, Failed> {
        let slot = slots::take().ok_or(Failed::NoRoom)?;
        let accepted = wait_for(limit, || self.0.accept_now(slot));
        let connection = accepted.inspect_err(|_| slots::give_back(slot))?;
        // Who has gone already has no address any more.
        let peer = connection.visitor().unwrap_or(([0; 4], 0));
        Ok(Connection {
            connection,
            slot,
            peer: (peer.0, peer.1 as u16),
            left: Lock::new(Left {
                bytes: [0; MOST],
                start: 0,
                end: 0,
            }),
            reads_no_more: AtomicBool::new(false),
            is_closed: AtomicBool::new(false),
        })
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        BOUND.with(|bound| bound.is_taken = false);
    }
}

/// What the server gave of a visitor's bytes, and nobody has read yet.
struct Left {
    bytes: [u8; MOST],
    start: usize,
    end: usize,
}

/// Several threads can use it at once.
pub struct Connection {
    connection: network::Connection,
    slot: usize,
    peer: ([u8; 4], u16),
    left: Lock<Left>,
    reads_no_more: AtomicBool,
    is_closed: AtomicBool,
}

const CLOSED: Problem = Problem::Refused(Error::Closed);

impl Connection {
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

    /// Tells the visitor that this was all. What was written is still sent. The server forgets what comes
    /// from the visitor after this too.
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
