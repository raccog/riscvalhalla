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
                Error::TooMany => "too many network handles are open",
                Error::BadPort => "a port is a number from 1 to 65535",
                Error::WrongKind => "that is not for this",
                Error::BadAddress => "that address cannot be reached",
                Error::NoAddress => "the board has no network address yet",
                Error::TooLarge => "that message or name is too long",
                Error::BadName => "that is not a valid domain name",
                Error::NotFound => "that domain name was not found",
                Error::Timeout => "the network request timed out",
                Error::Failed => "the network request failed",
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

/// For the shell: opens a client-network capability (`run --net`) into slot `to`.
pub fn open_client(opener: usize, to: usize) -> Result<()> {
    ask(opener, number(OPEN_CLIENT), slots(0, to)).map(|_| ())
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

    /// Whether an outbound connection has finished its TCP handshake. Returns `Ok(None)` while
    /// still connecting, `Ok(Some(local_port))` once connected, or `Err(Closed)` if refused/lost.
    pub fn connected_now(self) -> Result<Option<u16>> {
        Ok(ask(self.slot, number(CONNECTED), 0)?.map(|(answer, _)| answer[1] as u16))
    }

    /// Waits until an outbound connection's TCP handshake completes, returning its local port.
    pub fn connected(self) -> Result<u16> {
        until(self.notification, || self.connected_now())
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

/// A client-network capability (`run --net`) for outbound TCP, UDP, and DNS.
#[derive(Clone, Copy)]
pub struct Client {
    slot: usize,
    notification: usize,
}

impl Client {
    /// Registers `notification` and binds the current thread to it. Slot 15 must be empty.
    pub fn new(slot: usize, notification: usize) -> Result<Self> {
        let client = Self::with_slot(slot, notification, 15)?;
        bind_thread(notification).map_err(Problem::Kernel)?;
        Ok(client)
    }

    /// For a thread already bound to `notification`. Slot `empty` is empty again afterward.
    pub fn with_slot(slot: usize, notification: usize, empty: usize) -> Result<Self> {
        crate::copy(empty, notification, right::SIGNAL).map_err(Problem::Kernel)?;
        let told = ask(slot, number(TELL), slots(empty, 0));
        let _ = delete(empty);
        told?;
        Ok(Self { slot, notification })
    }

    /// Starts an outbound TCP connection to `(ip, port)`, placing its capability in empty slot
    /// `to`. Returns the connection handle and its ephemeral local port.
    pub fn connect_now(self, ip: [u8; 4], port: u16, to: usize) -> Result<(Connection, u16)> {
        let addr = u32::from_be_bytes(ip) as usize;
        let answer = ask(self.slot, [CONNECT, addr, port.into(), 0, 0], slots(0, to))?;
        let local_port = answer.map_or(0, |(msg, _)| msg[1] as u16);
        let conn = Connection {
            slot: to,
            notification: self.notification,
        };
        Ok((conn, local_port))
    }

    /// Connects via TCP to `(ip, port)` and waits until the handshake completes.
    pub fn connect(self, ip: [u8; 4], port: u16, to: usize) -> Result<Connection> {
        let (conn, _) = self.connect_now(ip, port, to)?;
        match conn.connected() {
            Ok(_) => Ok(conn),
            Err(problem) => {
                conn.close();
                Err(problem)
            }
        }
    }

    /// Binds a UDP socket to `port` (0 for an ephemeral port), placing its capability in empty
    /// slot `to`. Returns the socket and its bound local port.
    pub fn udp_bind(self, port: u16, to: usize) -> Result<(UdpSocket, u16)> {
        let answer = ask(self.slot, [UDP_BIND, port.into(), 0, 0, 0], slots(0, to))?;
        let bound = answer.map_or(port, |(msg, _)| msg[1] as u16);
        let sock = UdpSocket {
            slot: to,
            notification: self.notification,
        };
        Ok((sock, bound))
    }

    /// Starts a DNS `A` query for `name`, placing the query capability in empty slot `to`.
    pub fn dns_resolve_now(self, mut name: &[u8], to: usize) -> Result<DnsQuery> {
        while name.len() > MOST {
            let (part, rest) = name.split_at(MOST);
            let [a2, a3, a4, a5] = words(part);
            ask(self.slot, [DNS_NAME + 256 * part.len(), a2, a3, a4, a5], 0)?;
            name = rest;
        }
        let [a2, a3, a4, a5] = words(name);
        ask(
            self.slot,
            [DNS_RESOLVE + 256 * name.len(), a2, a3, a4, a5],
            slots(0, to),
        )?;
        Ok(DnsQuery {
            slot: to,
            notification: self.notification,
        })
    }

    /// Resolves `name` to an IPv4 address using temporary empty slot `scratch_slot`.
    pub fn resolve(self, name: &[u8], scratch_slot: usize) -> Result<[u8; 4]> {
        let query = self.dns_resolve_now(name, scratch_slot)?;
        query.wait()
    }
}

/// A bound UDP socket capability.
#[derive(Clone, Copy)]
pub struct UdpSocket {
    slot: usize,
    notification: usize,
}

impl UdpSocket {
    /// Appends bytes (in `MOST`-byte chunks) to the socket's staged outgoing datagram.
    pub fn stage(self, mut bytes: &[u8]) -> Result<()> {
        while !bytes.is_empty() {
            let (part, rest) = bytes.split_at(bytes.len().min(MOST));
            let [a2, a3, a4, a5] = words(part);
            ask(
                self.slot,
                [UDP_SEND_PART + 256 * part.len(), a2, a3, a4, a5],
                0,
            )?;
            bytes = rest;
        }
        Ok(())
    }

    /// Sends the staged outgoing datagram plus `tail` (`<= UDP_INLINE` bytes) to `(dst_ip, dst_port)`.
    /// Returns `Ok(None)` if the outgoing queue is full (leaving the staged prefix intact to retry).
    pub fn flush_now(
        self,
        dst_ip: [u8; 4],
        dst_port: u16,
        tail: &[u8],
    ) -> Result<Option<usize>> {
        let addr = u32::from_be_bytes(dst_ip) as usize;
        let [a4, a5, ..] = words(tail);
        let msg = [
            UDP_SEND + 256 * tail.len(),
            addr,
            dst_port.into(),
            a4,
            a5,
        ];
        Ok(ask(self.slot, msg, 0)?.map(|(_, len)| len))
    }

    /// Sends a complete UDP datagram of up to 1,472 bytes to `(dst_ip, dst_port)`.
    pub fn send(self, dst_ip: [u8; 4], dst_port: u16, payload: &[u8]) -> Result<usize> {
        let split = payload.len().saturating_sub(UDP_INLINE);
        let (prefix, tail) = payload.split_at(split);
        if !prefix.is_empty() {
            self.stage(prefix)?;
        }
        until(self.notification, || self.flush_now(dst_ip, dst_port, tail))
    }

    /// Pops and reads the next incoming datagram into `to`, returning `None` if none is waiting.
    /// Returns `Some((src_ip, src_port, copied_len))`.
    pub fn recv_now(self, to: &mut [u8]) -> Result<Option<([u8; 4], u16, usize)>> {
        let Some(([_, addr, port, ..], total_len)) = ask(self.slot, number(UDP_RECV), 0)? else {
            return Ok(None);
        };
        let mut copied = 0usize;
        let mut remaining = total_len;
        while remaining > 0 && copied < to.len() {
            let Some(([_, w @ ..], count)) = ask(self.slot, number(READ), 0)? else {
                break;
            };
            if count == 0 {
                break;
            }
            let chunk = bytes(w);
            let n = count.min(MOST).min(to.len() - copied);
            to[copied..copied + n].copy_from_slice(&chunk[..n]);
            copied += n;
            remaining = remaining.saturating_sub(count.min(MOST));
        }
        Ok(Some(((addr as u32).to_be_bytes(), port as u16, copied)))
    }

    /// Waits for and reads the next incoming UDP datagram into `to`.
    pub fn recv(self, to: &mut [u8]) -> Result<([u8; 4], u16, usize)> {
        until(self.notification, || self.recv_now(to))
    }

    /// Closes the UDP socket and empties its capability slot.
    pub fn close(self) {
        close(self.slot);
    }
}

/// An in-flight DNS query capability.
#[derive(Clone, Copy)]
pub struct DnsQuery {
    slot: usize,
    notification: usize,
}

impl DnsQuery {
    /// Checks whether the DNS query has completed. On completion (success or error), frees its
    /// capability slot.
    pub fn poll_now(self) -> Result<Option<[u8; 4]>> {
        match ask(self.slot, number(DNS_POLL), 0) {
            Ok(None) => Ok(None),
            Ok(Some(([_, addr, ..], _))) => {
                let _ = delete(self.slot);
                Ok(Some((addr as u32).to_be_bytes()))
            }
            Err(problem) => {
                let _ = delete(self.slot);
                Err(problem)
            }
        }
    }

    /// Waits for the DNS query to complete and frees its capability slot.
    pub fn wait(self) -> Result<[u8; 4]> {
        until(self.notification, || self.poll_now())
    }

    /// Cancels the DNS query and empties its capability slot.
    pub fn cancel(self) {
        close(self.slot);
    }
}
