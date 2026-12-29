//! Visitors from the network, by the network server. A port and a connection are capabilities, each in a
//! slot that the program chooses. abi::network has the requests.
//!
//! `now` in a name is that it never waits, and returns `None` for "not now". Then the notification gets
//! the signal `PORT_NEWS` once it is worth asking again, so a program that serves several visitors asks
//! for all of them, and waits in one place. The others wait by themselves. They forget what other
//! signals come meanwhile, so whoever uses the timer too should use the first kind.

use core::fmt;

use abi::network::*;
use abi::{right, slots};

use crate::{Message, bind_thread, bytes, call_with, delete, wait, words};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Problem {
    /// There is none, or no network server any more. Or the program was not given a port.
    NoNetwork,
    Refused(Error),
    Kernel(abi::Error),
}

impl From<abi::Error> for Problem {
    fn from(error: abi::Error) -> Self {
        match error {
            abi::Error::Gone | abi::Error::BadSlot => Self::NoNetwork,
            error => Self::Kernel(error),
        }
    }
}

impl fmt::Display for Problem {
    fn fmt(&self, to: &mut fmt::Formatter<'_>) -> fmt::Result {
        to.write_str(match self {
            Self::NoNetwork => "there is no network",
            Self::Kernel(error) => {
                return write!(to, "the network server cannot be asked: {error:?}");
            }
            Self::Refused(error) => match error {
                Error::Closed => "the connection is closed",
                Error::Busy => "that port is in use",
                Error::TooMany => "too many ports are open",
                Error::BadPort => "a port is a number from 1 to 65535",
                Error::WrongKind => "that is not for this",
            },
        })
    }
}

pub type Result<T> = core::result::Result<T, Problem>;

/// What is said after DONE, and how many bytes or ports it has. None for NOT_NOW.
fn ask(slot: usize, message: Message, slots: usize) -> Result<Option<(Message, usize)>> {
    let answer = call_with(slot, message, slots)?;
    match answer[0] & 0xff {
        DONE => Ok(Some((answer, answer[0] >> 8))),
        NOT_NOW => Ok(None),
        code => {
            let error = code.checked_sub(Error::Closed as usize);
            let error = error.and_then(|at| Error::ALL.get(at));
            // It does not know the request.
            Err(
                error.map_or(Problem::Kernel(abi::Error::BadArgument), |&error| {
                    Problem::Refused(error)
                }),
            )
        }
    }
}

fn number(request: usize) -> Message {
    [request, 0, 0, 0, 0]
}

/// For the shell, which has a capability to open ports in the slot `opener`. This one is for a program,
/// and comes into the slot `to`.
pub fn listen(opener: usize, port: usize, to: usize) -> Result<()> {
    ask(opener, [LISTEN, port, 0, 0, 0], slots(0, to)).map(|_| ())
}

/// The ports that something listens on, and how many these are.
pub fn ports(opener: usize) -> Result<([usize; 4], usize)> {
    let answer = ask(opener, number(PORTS), 0)?;
    let ([_, ports @ ..], count) = answer.unwrap_or(([0; 5], 0));
    Ok((ports, count.min(ports.len())))
}

/// Closes the port or the connection in this slot, and empties the slot. All connections of a port are
/// aborted. To one that is closed itself, what was written is still sent.
pub fn close(slot: usize) {
    // It may be closed already.
    let _ = ask(slot, number(CLOSE), 0);
    let _ = delete(slot);
}

/// A port that the program was given, and the notification by which it hears of news.
#[derive(Clone, Copy)]
pub struct Port {
    slot: usize,
    notification: usize,
}

impl Port {
    /// The thread is bound to the notification from here on. Slot 15 has to be empty, and is again after
    /// this.
    pub fn new(slot: usize, notification: usize) -> Result<Self> {
        let port = Self::with_slot(slot, notification, 15)?;
        bind_thread(notification).map_err(Problem::Kernel)?;
        Ok(port)
    }

    /// For a thread that is bound to the notification already. The slot `empty` is empty again after
    /// this.
    pub fn with_slot(slot: usize, notification: usize, empty: usize) -> Result<Self> {
        // The server gets no right to wait for it.
        crate::copy(empty, notification, right::SIGNAL).map_err(Problem::Kernel)?;
        let told = ask(slot, number(TELL), slots(empty, 0));
        let _ = delete(empty);
        told?;
        Ok(Self { slot, notification })
    }

    /// A visitor who has come, into the slot `to`, which has to be empty.
    pub fn accept_now(self, to: usize) -> Result<Option<Connection>> {
        let connection = Connection {
            slot: to,
            notification: self.notification,
        };
        Ok(ask(self.slot, number(ACCEPT), slots(0, to))?.map(|_| connection))
    }

    pub fn accept(self, to: usize) -> Result<Connection> {
        until(self.notification, || self.accept_now(to))
    }
}

/// Asks again whenever there is news.
fn until<T>(notification: usize, mut ask: impl FnMut() -> Result<Option<T>>) -> Result<T> {
    loop {
        if let Some(answer) = ask()? {
            return Ok(answer);
        }
        wait(notification).map_err(Problem::Kernel)?;
    }
}

/// A visitor.
#[derive(Clone, Copy)]
pub struct Connection {
    slot: usize,
    notification: usize,
}

impl Connection {
    /// Up to 32 bytes at once. Returns how many there were, and 0 if the visitor sends no more.
    pub fn read_now(self, to: &mut [u8; MOST]) -> Result<Option<usize>> {
        let Some(([_, words @ ..], count)) = ask(self.slot, number(READ), 0)? else {
            return Ok(None);
        };
        *to = bytes(words);
        Ok(Some(count.min(MOST)))
    }

    pub fn read(self, to: &mut [u8; MOST]) -> Result<usize> {
        until(self.notification, || self.read_now(to))
    }

    /// Of 1 to 32 bytes. Returns how many there was room for. With `more`, the program goes on with
    /// writing at once, so nothing has to be sent yet. Whoever has a lot to send is much faster by that.
    pub fn write_now(self, bytes: &[u8], more: bool) -> Result<Option<usize>> {
        let request = if more { WRITE_PART } else { WRITE };
        let [a2, a3, a4, a5] = words(bytes);
        let message = [request + 256 * bytes.len(), a2, a3, a4, a5];
        Ok(ask(self.slot, message, 0)?.map(|(_, count)| count))
    }

    /// Any number of bytes.
    pub fn write(self, mut bytes: &[u8]) -> Result<()> {
        while !bytes.is_empty() {
            let (part, rest) = bytes.split_at(bytes.len().min(MOST));
            let more = !rest.is_empty();
            let count = until(self.notification, || self.write_now(part, more))?;
            bytes = &bytes[count..];
        }
        Ok(())
    }

    /// The other end's address and port.
    pub fn visitor(self) -> Result<([u8; 4], usize)> {
        let answer = ask(self.slot, number(VISITOR), 0)?;
        let ([_, address, port, ..], _) = answer.unwrap_or_default();
        Ok(((address as u32).to_be_bytes(), port))
    }

    /// The same as `close`, but the slot is not empty after it.
    pub fn finish(self) {
        let _ = ask(self.slot, number(CLOSE), 0);
    }

    /// What was written is still sent.
    pub fn close(self) {
        close(self.slot);
    }

    /// Ends it at once, so that the visitor sees that something is missing.
    pub fn abort(self) {
        let _ = ask(self.slot, number(ABORT), 0);
        let _ = delete(self.slot);
    }
}
