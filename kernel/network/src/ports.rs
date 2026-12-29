//! What programs have of the network: ports, and connections to those. Each is a label of the server's
//! endpoint, used once, so a capability to what was closed is good for nothing any more. No request
//! waits. After "not now" the port's notification gets a signal, so nothing that a program does or
//! leaves can hold up the server.

use abi::network::{self, *};
use abi::{kind, right};
use ip::Connection;
#[cfg(not(feature = "echo"))]
use ip::Stack;
use ip::tcp::{MAX_LISTENERS, MOST_FOR_PROGRAMS};
use program::{Message, bytes, delete, inspect, move_slot, signal, words};

#[cfg(feature = "echo")]
use crate::stand_in::Stack;

/// The slots of the ports' notifications.
const NOTIFICATIONS: usize = 48;

/// They all have to fit into the answer to `PORTS`.
const _: () = assert!(MAX_LISTENERS <= 4);

#[derive(Clone, Copy)]
struct Port {
    label: usize,
    port: u16,
    /// Whether it has a notification.
    can_be_told: bool,
    /// These were answered with "not now", here and for a visitor.
    wants_visitor: bool,
}

#[derive(Clone, Copy)]
struct Visitor {
    label: usize,
    /// The label of the port.
    port: usize,
    conn: Connection,
    wants_bytes: bool,
    wants_room: bool,
}

pub struct Ports {
    ports: [Option<Port>; MAX_LISTENERS],
    visitors: [Option<Visitor>; MOST_FOR_PROGRAMS],
    last_label: usize,
}

pub struct Answer {
    pub message: Message,
    /// The label of a new capability, to give with it.
    pub gives: Option<usize>,
    /// The next request is about to bring more to send.
    pub more_follows: bool,
}

impl From<Message> for Answer {
    fn from(message: Message) -> Self {
        Self {
            message,
            gives: None,
            more_follows: false,
        }
    }
}

fn number(number: usize) -> Message {
    [number, 0, 0, 0, 0]
}

/// Whether the message is for this, or for the rest of the server.
pub fn is_request([request, ..]: Message) -> bool {
    (LISTEN..=PORTS).contains(&(request % 256))
}

impl Ports {
    pub const fn new() -> Self {
        Self {
            ports: [None; MAX_LISTENERS],
            visitors: [None; MOST_FOR_PROGRAMS],
            last_label: OPENER,
        }
    }

    fn new_label(&mut self) -> usize {
        self.last_label += 1;
        self.last_label
    }

    /// The slot `given` may have a capability that came with the request.
    pub fn answer(
        &mut self,
        stack: &mut Stack,
        message: Message,
        label: usize,
        given: usize,
    ) -> Answer {
        self.try_answer(stack, message, label, given)
            .unwrap_or_else(|error| number(error as usize).into())
    }

    fn try_answer(
        &mut self,
        stack: &mut Stack,
        [request, data @ ..]: Message,
        label: usize,
        given: usize,
    ) -> Result<Answer, Error> {
        match (request % 256, request / 256) {
            (LISTEN, 0) if label == OPENER => self.listen(stack, data[0]),
            (PORTS, 0) if label == OPENER => {
                let mut ports = [0; 4];
                let mut count = 0;
                for port in stack.ports() {
                    ports[count] = port.into();
                    count += 1;
                }
                let [a, b, c, d] = ports;
                Ok([DONE + 256 * count, a, b, c, d].into())
            }
            (TELL, 0) => {
                let at = self.port(label)?;
                let to = NOTIFICATIONS + at;
                let is_one = |found| {
                    found & 0xff == kind::NOTIFICATION && (found >> 8) as u8 & right::SIGNAL != 0
                };
                if !inspect(given).is_ok_and(is_one) {
                    return Err(Error::WrongKind);
                }
                // There may be one from before.
                let _ = delete(to);
                let moved = move_slot(to, given);
                self.ports[at].as_mut().unwrap().can_be_told = moved.is_ok();
                Ok(number(DONE).into())
            }
            (ACCEPT, 0) => {
                let at = self.port(label)?;
                let new = self.new_label();
                let port = self.ports[at].as_mut().unwrap();
                // The stack has no more connections for programs than there are places here.
                let place = self.visitors.iter_mut().find(|place| place.is_none());
                let conn = place.and_then(|place| Some((place, stack.accept(port.port)?)));
                port.wants_visitor = conn.is_none();
                let Some((place, conn)) = conn else {
                    return Ok(number(NOT_NOW).into());
                };
                *place = Some(Visitor {
                    label: new,
                    port: label,
                    conn,
                    wants_bytes: false,
                    wants_room: false,
                });
                Ok(Answer {
                    gives: Some(new),
                    ..number(DONE).into()
                })
            }
            (READ, 0) => {
                let visitor = self.visitor(label)?;
                let mut buffer = [0; MOST];
                let count = stack.read(visitor.conn, &mut buffer);
                visitor.wants_bytes = count.is_none();
                let [a, b, c, d] = words(&buffer);
                Ok(count
                    .map_or(number(NOT_NOW), |count| [DONE + 256 * count, a, b, c, d])
                    .into())
            }
            (kind @ (WRITE | WRITE_PART), count @ 1..=MOST) => {
                let visitor = self.visitor(label)?;
                if !stack.can_write(visitor.conn) {
                    return Err(Error::Closed);
                }
                let wrote = stack.write(visitor.conn, &bytes(data)[..count]);
                visitor.wants_room = wrote < count;
                Ok(Answer {
                    more_follows: kind == WRITE_PART && wrote == count,
                    ..number(match wrote {
                        0 => NOT_NOW,
                        _ => DONE + 256 * wrote,
                    })
                    .into()
                })
            }
            (VISITOR, 0) => {
                let conn = self.visitor(label)?.conn;
                let (address, port) = stack.peer(conn).ok_or(Error::Closed)?;
                let address = u32::from_be_bytes(address) as usize;
                Ok([DONE, address, port.into(), 0, 0].into())
            }
            (CLOSE | ABORT, 0) => {
                self.close(stack, label, request == ABORT)?;
                Ok(number(DONE).into())
            }
            (LISTEN | PORTS, 0) => Err(Error::WrongKind),
            _ => Ok(number(0).into()),
        }
    }

    fn listen(&mut self, stack: &mut Stack, port: usize) -> Result<Answer, Error> {
        let port = u16::try_from(port).ok().filter(|&port| port != 0);
        let port = port.ok_or(Error::BadPort)?;
        // These two are taken even before anybody listens there.
        if [network::SSH_PORT, network::SHELL_PORT].contains(&port.into())
            || stack.is_listening(port)
        {
            return Err(Error::Busy);
        }
        let label = self.new_label();
        let place = self.ports.iter_mut().find(|place| place.is_none());
        let place = place.ok_or(Error::TooMany)?;
        if !stack.listen_for_program(port) {
            return Err(Error::TooMany);
        }
        *place = Some(Port {
            label,
            port,
            can_be_told: false,
            wants_visitor: false,
        });
        Ok(Answer {
            gives: Some(label),
            ..number(DONE).into()
        })
    }

    /// Why nothing of the kind has this label.
    fn no_such(label: usize, is_other_kind: bool) -> Error {
        match label <= OPENER || is_other_kind {
            true => Error::WrongKind,
            false => Error::Closed,
        }
    }

    /// Where the port with this label is.
    fn port(&self, label: usize) -> Result<usize, Error> {
        let is_visitor = || self.visitors.iter().flatten().any(|it| it.label == label);
        let found = (self.ports.iter()).position(|it| it.is_some_and(|it| it.label == label));
        found.ok_or_else(|| Self::no_such(label, is_visitor()))
    }

    fn visitor(&mut self, label: usize) -> Result<&mut Visitor, Error> {
        let is_port = self.ports.iter().flatten().any(|it| it.label == label);
        let found = self.visitors.iter_mut().flatten();
        let found = found.into_iter().find(|it| it.label == label);
        found.ok_or(Self::no_such(label, is_port))
    }

    /// A port, with all its connections, or one of these.
    pub fn close(&mut self, stack: &mut Stack, label: usize, abort: bool) -> Result<(), Error> {
        if let Ok(at) = self.port(label) {
            let port = self.ports[at].take().unwrap();
            stack.unlisten(port.port);
            let _ = delete(NOTIFICATIONS + at);
            for place in &mut self.visitors {
                place.take_if(|visitor| visitor.port == label);
            }
            return Ok(());
        }
        let conn = self.visitor(label)?.conn;
        match abort {
            true => stack.abort(conn),
            false => stack.close(conn),
        }
        for place in &mut self.visitors {
            place.take_if(|visitor| visitor.label == label);
        }
        Ok(())
    }

    /// Signals to each program for which something works now that did not before.
    pub fn tell(&mut self, stack: &Stack) {
        for (at, port) in self.ports.iter_mut().enumerate() {
            let Some(port) = port.as_mut().filter(|port| port.can_be_told) else {
                continue;
            };
            let mut news = port.wants_visitor && stack.is_waiting(port.port);
            port.wants_visitor &= !news;
            for visitor in self.visitors.iter_mut().flatten() {
                if visitor.port != port.label {
                    continue;
                }
                let conn = visitor.conn;
                let bytes = visitor.wants_bytes && stack.can_read(conn);
                // That there is nobody any more is news too.
                let room = visitor.wants_room && (stack.has_room(conn) || !stack.can_write(conn));
                visitor.wants_bytes &= !bytes;
                visitor.wants_room &= !room;
                news |= bytes || room;
            }
            if news {
                // The program may have ended.
                let _ = signal(NOTIFICATIONS + at, PORT_NEWS);
            }
        }
    }
}
