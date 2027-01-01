//! What programs have of the network: listening ports (`run --port`), client-network capabilities
//! (`run --net`), TCP connections (inbound and outbound), UDP sockets, and DNS queries. Each is a
//! label of the server's endpoint, used once, so a capability to what was closed is good for
//! nothing any more. No request waits. After "not now" the port's or client's notification gets a
//! signal, so nothing that a program does or leaves can hold up the server.

use abi::network::{self, *};
use abi::{kind, right, slot};
use ip::dns::{MAX_NAME_LEN, MAX_QUERIES};
use ip::tcp::{MAX_LISTENERS, MOST_FOR_PROGRAMS};
use ip::udp::{MAX_PAYLOAD as UDP_MAX_PAYLOAD, MAX_SOCKETS as MAX_UDP_SOCKETS};
use ip::{Connection, DnsError, DnsQuery, DnsResult, UdpSocket};
#[cfg(not(feature = "echo"))]
use ip::Stack;
use program::{Message, bytes, delete, inspect, move_slot, signal, words};

#[cfg(feature = "echo")]
use crate::stand_in::Stack;

/// Maximum concurrent client-network capabilities (`run --net`).
const MAX_CLIENTS: usize = 4;

/// The slots of the ports' and clients' notifications in the network server's capability table.
const NOTIFICATIONS: usize = 48;
const CLIENT_NOTIFICATIONS: usize = NOTIFICATIONS + MAX_LISTENERS;

/// They all have to fit into the answer to `PORTS`, and notifications must not overlap
/// `ENTROPY_ENDPOINT` (slot 56).
const _: () = assert!(MAX_LISTENERS <= 4);
const _: () = assert!(CLIENT_NOTIFICATIONS + MAX_CLIENTS <= slot::ENTROPY_ENDPOINT);

/// Staging buffers in `.bss` (the network server is single-threaded) so `Ports` stays small on the
/// stack. Indexed by `UdpHandle` slot (`0..MAX_UDP_SOCKETS`) and `Client` slot (`0..MAX_CLIENTS`).
static mut UDP_TX: [[u8; UDP_MAX_PAYLOAD]; MAX_UDP_SOCKETS] =
    [[0; UDP_MAX_PAYLOAD]; MAX_UDP_SOCKETS];
static mut UDP_RX: [[u8; UDP_MAX_PAYLOAD]; MAX_UDP_SOCKETS] =
    [[0; UDP_MAX_PAYLOAD]; MAX_UDP_SOCKETS];
static mut DNS_NAMES: [[u8; MAX_NAME_LEN]; MAX_CLIENTS] = [[0; MAX_NAME_LEN]; MAX_CLIENTS];

/// SAFETY: single-threaded network server; caller must not alias `at` simultaneously.
unsafe fn udp_tx(at: usize) -> &'static mut [u8; UDP_MAX_PAYLOAD] {
    unsafe { &mut *(&raw mut UDP_TX).cast::<[u8; UDP_MAX_PAYLOAD]>().add(at) }
}

/// SAFETY: single-threaded network server; caller must not alias `at` simultaneously.
unsafe fn udp_rx(at: usize) -> &'static mut [u8; UDP_MAX_PAYLOAD] {
    unsafe { &mut *(&raw mut UDP_RX).cast::<[u8; UDP_MAX_PAYLOAD]>().add(at) }
}

/// SAFETY: single-threaded network server; caller must not alias `at` simultaneously.
unsafe fn dns_name_buf(at: usize) -> &'static mut [u8; MAX_NAME_LEN] {
    unsafe { &mut *(&raw mut DNS_NAMES).cast::<[u8; MAX_NAME_LEN]>().add(at) }
}

#[derive(Clone, Copy)]
struct Port {
    label: usize,
    port: u16,
    /// Whether it has a notification.
    can_be_told: bool,
    /// Answered with "not now" for a visitor.
    wants_visitor: bool,
}

#[derive(Clone, Copy)]
struct Client {
    label: usize,
    /// Whether it has a notification.
    can_be_told: bool,
    /// Length of the domain name currently staged in `DNS_NAMES[at]`.
    name_len: usize,
}

#[derive(Clone, Copy)]
struct Visitor {
    label: usize,
    /// The label of the owning `Port` or `Client`.
    owner: usize,
    conn: Connection,
    wants_connect: bool,
    wants_bytes: bool,
    wants_room: bool,
}

#[derive(Clone, Copy)]
struct UdpHandle {
    label: usize,
    /// The label of the owning `Client`.
    owner: usize,
    socket: UdpSocket,
    tx_len: usize,
    rx_len: usize,
    rx_offset: usize,
    wants_recv: bool,
    wants_send: bool,
}

#[derive(Clone, Copy)]
struct DnsHandle {
    label: usize,
    /// The label of the owning `Client`.
    owner: usize,
    query: DnsQuery,
    wants_result: bool,
}

pub struct Ports {
    ports: [Option<Port>; MAX_LISTENERS],
    clients: [Option<Client>; MAX_CLIENTS],
    visitors: [Option<Visitor>; MOST_FOR_PROGRAMS],
    udp_sockets: [Option<UdpHandle>; MAX_UDP_SOCKETS],
    dns_queries: [Option<DnsHandle>; MAX_QUERIES],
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

fn map_dns_error(error: DnsError) -> Error {
    match error {
        DnsError::InvalidName => Error::BadName,
        DnsError::NoServer => Error::NoAddress,
        DnsError::TooMany => Error::TooMany,
        DnsError::NotFound | DnsError::NoRecords => Error::NotFound,
        DnsError::Timeout => Error::Timeout,
        DnsError::ServerFailure | DnsError::Truncated => Error::Failed,
    }
}

/// Whether the message is for this, or for the rest of the server.
pub fn is_request([request, ..]: Message) -> bool {
    let code = request % 256;
    (LISTEN..=PORTS).contains(&code) || (OPEN_CLIENT..=DNS_POLL).contains(&code)
}

impl Ports {
    pub const fn new() -> Self {
        Self {
            ports: [None; MAX_LISTENERS],
            clients: [None; MAX_CLIENTS],
            visitors: [None; MOST_FOR_PROGRAMS],
            udp_sockets: [None; MAX_UDP_SOCKETS],
            dns_queries: [None; MAX_QUERIES],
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
        now: u64,
    ) -> Answer {
        self.try_answer(stack, message, label, given, now)
            .unwrap_or_else(|error| number(error as usize).into())
    }

    fn try_answer(
        &mut self,
        stack: &mut Stack,
        [request, data @ ..]: Message,
        label: usize,
        given: usize,
        now: u64,
    ) -> Result<Answer, Error> {
        match (request % 256, request / 256) {
            (LISTEN, 0) if label == OPENER => self.listen(stack, data[0]),
            (OPEN_CLIENT, 0) if label == OPENER => self.open_client(),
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
            (TELL, 0) => self.tell_slot(label, given),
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
                    owner: label,
                    conn,
                    wants_connect: false,
                    wants_bytes: false,
                    wants_room: false,
                });
                Ok(Answer {
                    gives: Some(new),
                    ..number(DONE).into()
                })
            }
            (CONNECT, 0) => self.connect(stack, label, data[0], data[1], now),
            (CONNECTED, 0) => {
                let visitor = self.visitor(label)?;
                let conn = visitor.conn;
                if stack.is_connecting(conn) {
                    visitor.wants_connect = true;
                    return Ok(number(NOT_NOW).into());
                }
                visitor.wants_connect = false;
                if stack.is_connected(conn) {
                    let local_port = stack.local_port(conn).unwrap_or(0);
                    Ok([DONE, local_port.into(), 0, 0, 0].into())
                } else {
                    Err(Error::Closed)
                }
            }
            (READ, 0) => self.read_handle(stack, label),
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
            (UDP_BIND, 0) => self.udp_bind(stack, label, data[0]),
            (UDP_SEND_PART, count @ 1..=MOST) => self.udp_send_part(label, &bytes(data)[..count]),
            (UDP_SEND, count @ 0..=UDP_INLINE) => self.udp_send(stack, label, data, count, now),
            (UDP_RECV, 0) => self.udp_recv(stack, label),
            (DNS_NAME, count @ 1..=MOST) => self.dns_name(label, &bytes(data)[..count]),
            (DNS_RESOLVE, count @ 0..=MOST) => {
                self.dns_resolve(stack, label, &bytes(data)[..count], now)
            }
            (DNS_POLL, 0) => self.dns_poll(stack, label),
            (CLOSE | ABORT, 0) => {
                self.close(stack, label, request == ABORT)?;
                Ok(number(DONE).into())
            }
            (LISTEN | OPEN_CLIENT | PORTS, 0) => Err(Error::WrongKind),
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

    fn open_client(&mut self) -> Result<Answer, Error> {
        let at = self
            .clients
            .iter()
            .position(Option::is_none)
            .ok_or(Error::TooMany)?;
        let label = self.new_label();
        self.clients[at] = Some(Client {
            label,
            can_be_told: false,
            name_len: 0,
        });
        Ok(Answer {
            gives: Some(label),
            ..number(DONE).into()
        })
    }

    fn tell_slot(&mut self, label: usize, given: usize) -> Result<Answer, Error> {
        let (to, is_client, at) = if let Some(at) = self.find_port(label) {
            (NOTIFICATIONS + at, false, at)
        } else if let Some(at) = self.find_client(label) {
            (CLIENT_NOTIFICATIONS + at, true, at)
        } else {
            return Err(self.missing_error(label));
        };
        let is_one = |found| {
            found & 0xff == kind::NOTIFICATION && (found >> 8) as u8 & right::SIGNAL != 0
        };
        if !inspect(given).is_ok_and(is_one) {
            return Err(Error::WrongKind);
        }
        // There may be one from before.
        let _ = delete(to);
        let moved = move_slot(to, given).is_ok();
        if is_client {
            self.clients[at].as_mut().unwrap().can_be_told = moved;
        } else {
            self.ports[at].as_mut().unwrap().can_be_told = moved;
        }
        Ok(number(DONE).into())
    }

    fn connect(
        &mut self,
        stack: &mut Stack,
        label: usize,
        address: usize,
        port: usize,
        now: u64,
    ) -> Result<Answer, Error> {
        let _ = self.client(label)?;
        let ip = u32::try_from(address)
            .map(u32::to_be_bytes)
            .map_err(|_| Error::BadAddress)?;
        let port = u16::try_from(port)
            .ok()
            .filter(|&p| p != 0)
            .ok_or(Error::BadPort)?;
        if stack.address().is_none() {
            return Err(Error::NoAddress);
        }
        if stack.next_hop(ip).is_none() {
            return Err(Error::BadAddress);
        }
        let at = self
            .visitors
            .iter()
            .position(Option::is_none)
            .ok_or(Error::TooMany)?;
        let conn = stack
            .connect_for_program(ip, port, now)
            .ok_or(Error::TooMany)?;
        let local_port = stack.local_port(conn).unwrap_or(0);
        let new = self.new_label();
        self.visitors[at] = Some(Visitor {
            label: new,
            owner: label,
            conn,
            wants_connect: false,
            wants_bytes: false,
            wants_room: false,
        });
        Ok(Answer {
            gives: Some(new),
            message: [DONE, local_port.into(), 0, 0, 0],
            more_follows: false,
        })
    }

    fn read_handle(&mut self, stack: &mut Stack, label: usize) -> Result<Answer, Error> {
        if let Some(at) = self.find_udp(label) {
            let handle = self.udp_sockets[at].as_mut().unwrap();
            let mut buffer = [0; MOST];
            let remaining = handle.rx_len.saturating_sub(handle.rx_offset);
            let count = remaining.min(MOST);
            if count > 0 {
                // SAFETY: single-threaded network server; `at` uniquely owns `UDP_RX[at]`.
                let rx = unsafe { udp_rx(at) };
                buffer[..count].copy_from_slice(&rx[handle.rx_offset..handle.rx_offset + count]);
                handle.rx_offset += count;
            }
            let [a, b, c, d] = words(&buffer);
            return Ok([DONE + 256 * count, a, b, c, d].into());
        }
        let visitor = self.visitor(label)?;
        let mut buffer = [0; MOST];
        let count = stack.read(visitor.conn, &mut buffer);
        visitor.wants_bytes = count.is_none();
        let [a, b, c, d] = words(&buffer);
        Ok(count
            .map_or(number(NOT_NOW), |count| [DONE + 256 * count, a, b, c, d])
            .into())
    }

    fn udp_bind(&mut self, stack: &mut Stack, label: usize, port: usize) -> Result<Answer, Error> {
        let _ = self.client(label)?;
        let port = u16::try_from(port).map_err(|_| Error::BadPort)?;
        let at = self
            .udp_sockets
            .iter()
            .position(Option::is_none)
            .ok_or(Error::TooMany)?;
        let socket = stack
            .udp_bind(port)
            .ok_or(if port != 0 { Error::Busy } else { Error::TooMany })?;
        let bound = stack.udp_local_port(socket).unwrap_or(port);
        let new = self.new_label();
        self.udp_sockets[at] = Some(UdpHandle {
            label: new,
            owner: label,
            socket,
            tx_len: 0,
            rx_len: 0,
            rx_offset: 0,
            wants_recv: false,
            wants_send: false,
        });
        Ok(Answer {
            gives: Some(new),
            message: [DONE, bound.into(), 0, 0, 0],
            more_follows: false,
        })
    }

    fn udp_send_part(&mut self, label: usize, part: &[u8]) -> Result<Answer, Error> {
        let at = self.udp(label)?;
        let handle = self.udp_sockets[at].as_mut().unwrap();
        let Some(new_len) = handle.tx_len.checked_add(part.len()) else {
            handle.tx_len = 0;
            return Err(Error::TooLarge);
        };
        if new_len > UDP_MAX_PAYLOAD {
            handle.tx_len = 0;
            return Err(Error::TooLarge);
        }
        // SAFETY: single-threaded network server; `at` uniquely owns `UDP_TX[at]`.
        let tx = unsafe { udp_tx(at) };
        tx[handle.tx_len..new_len].copy_from_slice(part);
        handle.tx_len = new_len;
        Ok(Answer {
            more_follows: true,
            ..number(DONE).into()
        })
    }

    fn udp_send(
        &mut self,
        stack: &mut Stack,
        label: usize,
        data: [usize; 4],
        inline_len: usize,
        now: u64,
    ) -> Result<Answer, Error> {
        let at = self.udp(label)?;
        let handle = self.udp_sockets[at].as_mut().unwrap();
        let dst_ip = match u32::try_from(data[0]) {
            Ok(addr) => addr.to_be_bytes(),
            Err(_) => {
                handle.tx_len = 0;
                return Err(Error::BadAddress);
            }
        };
        let Some(dst_port) = u16::try_from(data[1]).ok().filter(|&p| p != 0) else {
            handle.tx_len = 0;
            return Err(Error::BadPort);
        };
        let total = match handle.tx_len.checked_add(inline_len) {
            Some(total) if total <= UDP_MAX_PAYLOAD => total,
            _ => {
                handle.tx_len = 0;
                return Err(Error::TooLarge);
            }
        };
        if stack.address().is_none() {
            handle.tx_len = 0;
            return Err(Error::NoAddress);
        }
        if dst_ip != [255, 255, 255, 255] && stack.next_hop(dst_ip).is_none() {
            handle.tx_len = 0;
            return Err(Error::BadAddress);
        }
        if !stack.udp_can_send(handle.socket) {
            handle.wants_send = true;
            return Ok(number(NOT_NOW).into());
        }
        handle.wants_send = false;
        // SAFETY: single-threaded network server; `at` uniquely owns `UDP_TX[at]`.
        let tx = unsafe { udp_tx(at) };
        if inline_len > 0 {
            let inline = bytes([data[2], data[3], 0, 0]);
            tx[handle.tx_len..total].copy_from_slice(&inline[..inline_len]);
        }
        let sent = stack.udp_send(handle.socket, dst_ip, dst_port, &tx[..total], now);
        handle.tx_len = 0;
        if !sent {
            return Err(Error::BadAddress);
        }
        Ok(number(DONE + 256 * total).into())
    }

    fn udp_recv(&mut self, stack: &mut Stack, label: usize) -> Result<Answer, Error> {
        let at = self.udp(label)?;
        let handle = self.udp_sockets[at].as_mut().unwrap();
        // SAFETY: single-threaded network server; `at` uniquely owns `UDP_RX[at]`.
        let rx = unsafe { udp_rx(at) };
        let Some((src_ip, src_port, len)) = stack.udp_recv(handle.socket, rx) else {
            handle.wants_recv = true;
            return Ok(number(NOT_NOW).into());
        };
        handle.wants_recv = false;
        handle.rx_len = len;
        handle.rx_offset = 0;
        let addr = u32::from_be_bytes(src_ip) as usize;
        Ok([DONE + 256 * len, addr, src_port.into(), 0, 0].into())
    }

    fn dns_name(&mut self, label: usize, part: &[u8]) -> Result<Answer, Error> {
        let at = self.client(label)?;
        let client = self.clients[at].as_mut().unwrap();
        let Some(new_len) = client.name_len.checked_add(part.len()) else {
            client.name_len = 0;
            return Err(Error::TooLarge);
        };
        if new_len > MAX_NAME_LEN {
            client.name_len = 0;
            return Err(Error::TooLarge);
        }
        // SAFETY: single-threaded network server; `at` uniquely owns `DNS_NAMES[at]`.
        let buf = unsafe { dns_name_buf(at) };
        buf[client.name_len..new_len].copy_from_slice(part);
        client.name_len = new_len;
        Ok(Answer {
            more_follows: true,
            ..number(DONE).into()
        })
    }

    fn dns_resolve(
        &mut self,
        stack: &mut Stack,
        label: usize,
        tail: &[u8],
        now: u64,
    ) -> Result<Answer, Error> {
        let at = self.client(label)?;
        let client = self.clients[at].as_mut().unwrap();
        let total = match client.name_len.checked_add(tail.len()) {
            Some(total) if total <= MAX_NAME_LEN => total,
            _ => {
                client.name_len = 0;
                return Err(Error::TooLarge);
            }
        };
        // SAFETY: single-threaded network server; `at` uniquely owns `DNS_NAMES[at]`.
        let buf = unsafe { dns_name_buf(at) };
        if !tail.is_empty() {
            buf[client.name_len..total].copy_from_slice(tail);
        }
        client.name_len = 0;
        let name = core::str::from_utf8(&buf[..total]).map_err(|_| Error::BadName)?;
        let slot_idx = self
            .dns_queries
            .iter()
            .position(Option::is_none)
            .ok_or(Error::TooMany)?;
        let query = stack.dns_resolve(name, now).map_err(map_dns_error)?;
        let new = self.new_label();
        self.dns_queries[slot_idx] = Some(DnsHandle {
            label: new,
            owner: label,
            query,
            wants_result: false,
        });
        Ok(Answer {
            gives: Some(new),
            ..number(DONE).into()
        })
    }

    fn dns_poll(&mut self, stack: &mut Stack, label: usize) -> Result<Answer, Error> {
        let at = self.dns(label)?;
        let query = self.dns_queries[at].as_ref().unwrap().query;
        match stack.dns_take(query) {
            None => {
                if stack.dns_status(query) == Some(DnsResult::Pending) {
                    self.dns_queries[at].as_mut().unwrap().wants_result = true;
                    Ok(number(NOT_NOW).into())
                } else {
                    self.dns_queries[at] = None;
                    Err(Error::Closed)
                }
            }
            Some(Ok(ip)) => {
                self.dns_queries[at] = None;
                let addr = u32::from_be_bytes(ip) as usize;
                Ok([DONE, addr, 0, 0, 0].into())
            }
            Some(Err(err)) => {
                self.dns_queries[at] = None;
                Err(map_dns_error(err))
            }
        }
    }

    fn is_live_any(&self, label: usize) -> bool {
        self.find_port(label).is_some()
            || self.find_client(label).is_some()
            || self.visitors.iter().flatten().any(|it| it.label == label)
            || self.find_udp(label).is_some()
            || self.find_dns(label).is_some()
    }

    /// Why nothing of the expected kind has this label.
    fn missing_error(&self, label: usize) -> Error {
        match label <= OPENER || self.is_live_any(label) {
            true => Error::WrongKind,
            false => Error::Closed,
        }
    }

    fn find_port(&self, label: usize) -> Option<usize> {
        self.ports
            .iter()
            .position(|it| it.is_some_and(|it| it.label == label))
    }

    fn find_client(&self, label: usize) -> Option<usize> {
        self.clients
            .iter()
            .position(|it| it.is_some_and(|it| it.label == label))
    }

    fn find_udp(&self, label: usize) -> Option<usize> {
        self.udp_sockets
            .iter()
            .position(|it| it.is_some_and(|it| it.label == label))
    }

    fn find_dns(&self, label: usize) -> Option<usize> {
        self.dns_queries
            .iter()
            .position(|it| it.is_some_and(|it| it.label == label))
    }

    /// Where the port with this label is.
    fn port(&self, label: usize) -> Result<usize, Error> {
        self.find_port(label)
            .ok_or_else(|| self.missing_error(label))
    }

    fn client(&self, label: usize) -> Result<usize, Error> {
        self.find_client(label)
            .ok_or_else(|| self.missing_error(label))
    }

    fn udp(&self, label: usize) -> Result<usize, Error> {
        self.find_udp(label)
            .ok_or_else(|| self.missing_error(label))
    }

    fn dns(&self, label: usize) -> Result<usize, Error> {
        self.find_dns(label)
            .ok_or_else(|| self.missing_error(label))
    }

    fn visitor(&mut self, label: usize) -> Result<&mut Visitor, Error> {
        let error = self.missing_error(label);
        self.visitors
            .iter_mut()
            .flatten()
            .find(|it| it.label == label)
            .ok_or(error)
    }

    /// Closes a port, a client (with all its outbound TCP connections, UDP sockets, and DNS
    /// queries), a TCP connection, a UDP socket, or a DNS query.
    pub fn close(&mut self, stack: &mut Stack, label: usize, abort: bool) -> Result<(), Error> {
        if let Some(at) = self.find_port(label) {
            let port = self.ports[at].take().unwrap();
            stack.unlisten(port.port);
            let _ = delete(NOTIFICATIONS + at);
            for place in &mut self.visitors {
                place.take_if(|visitor| visitor.owner == label);
            }
            return Ok(());
        }
        if let Some(at) = self.find_client(label) {
            self.clients[at] = None;
            let _ = delete(CLIENT_NOTIFICATIONS + at);
            for place in &mut self.visitors {
                if let Some(visitor) = place.take_if(|v| v.owner == label) {
                    stack.abort(visitor.conn);
                }
            }
            for place in &mut self.udp_sockets {
                if let Some(udp) = place.take_if(|u| u.owner == label) {
                    stack.udp_close(udp.socket);
                }
            }
            for place in &mut self.dns_queries {
                if let Some(dns) = place.take_if(|d| d.owner == label) {
                    stack.dns_cancel(dns.query);
                }
            }
            return Ok(());
        }
        if let Some(at) = self.find_udp(label) {
            let udp = self.udp_sockets[at].take().unwrap();
            stack.udp_close(udp.socket);
            return Ok(());
        }
        if let Some(at) = self.find_dns(label) {
            let dns = self.dns_queries[at].take().unwrap();
            stack.dns_cancel(dns.query);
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
                if visitor.owner != port.label {
                    continue;
                }
                news |= Self::poll_visitor_news(stack, visitor);
            }
            if news {
                // The program may have ended.
                let _ = signal(NOTIFICATIONS + at, PORT_NEWS);
            }
        }
        for (at, client) in self.clients.iter_mut().enumerate() {
            let Some(client) = client.as_mut().filter(|client| client.can_be_told) else {
                continue;
            };
            let mut news = false;
            for visitor in self.visitors.iter_mut().flatten() {
                if visitor.owner != client.label {
                    continue;
                }
                news |= Self::poll_visitor_news(stack, visitor);
            }
            for udp in self.udp_sockets.iter_mut().flatten() {
                if udp.owner != client.label {
                    continue;
                }
                let recv = udp.wants_recv && stack.udp_can_recv(udp.socket);
                let send = udp.wants_send && stack.udp_can_send(udp.socket);
                udp.wants_recv &= !recv;
                udp.wants_send &= !send;
                news |= recv || send;
            }
            for dns in self.dns_queries.iter_mut().flatten() {
                if dns.owner != client.label {
                    continue;
                }
                let done = dns.wants_result
                    && !matches!(stack.dns_status(dns.query), Some(DnsResult::Pending));
                dns.wants_result &= !done;
                news |= done;
            }
            if news {
                let _ = signal(CLIENT_NOTIFICATIONS + at, CLIENT_NEWS);
            }
        }
    }

    fn poll_visitor_news(stack: &Stack, visitor: &mut Visitor) -> bool {
        let conn = visitor.conn;
        let connect = visitor.wants_connect && !stack.is_connecting(conn);
        let bytes = visitor.wants_bytes && stack.can_read(conn);
        // That there is nobody any more is news too.
        let room = visitor.wants_room && (stack.has_room(conn) || !stack.can_write(conn));
        visitor.wants_connect &= !connect;
        visitor.wants_bytes &= !bytes;
        visitor.wants_room &= !room;
        connect || bytes || room
    }
}
