//! The IP stack: `Link` below, and the functions of `Stack` for the network server above. None of
//! them may wait, as the server waits for everything in one place. Times are in microseconds.

#![cfg_attr(not(test), no_std)]

use core::mem::MaybeUninit;

pub mod arp;
pub mod checksum;
pub mod dhcp;
pub mod ethernet;
#[cfg(test)]
mod fake;
pub mod icmp;
pub mod ipv4;
mod link;
pub mod tcp;
#[cfg(test)]
mod tests;
pub mod udp;

pub use link::{Buffer, FRAME, Link};

/// Optional fixed IPv4 address set at build time (e.g. `IP_ADDRESS=10.1.2.77`). When unset, the
/// stack acquires an address via DHCP.
const FIXED_ADDRESS: Option<[u8; 4]> = match option_env!("IP_ADDRESS") {
    None => None,
    Some(text) => match parse_ipv4(text) {
        Some(address) => Some(address),
        None => panic!("IP_ADDRESS is not a valid IPv4 address"),
    },
};

/// Names an open connection.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Connection(pub usize);

pub struct Stack {
    mac: [u8; 6],
    address: Option<[u8; 4]>,
    ip_id: u16,
    arp: arp::Arp,
    dhcp: dhcp::Dhcp,
    tcp: tcp::Tcp,
    frame: Buffer,
    tx: Buffer,
    tx_len: usize,
}

// Most of it is the buffers of TCP. The network server has it in its .bss.
const _: () = assert!(size_of::<Stack>() <= 80 * 1024);

impl Stack {
    /// Fills `place`, as it is larger than the stack of a program. Any function that returned it would have
    /// it there, and copies too.
    ///
    /// Others must not guess `random`. They may work out its first 8 bytes, from the IDs in what is
    /// sent, so the rest is for the numbers that TCP starts from.
    pub fn new_in(place: &mut MaybeUninit<Self>, mac: [u8; 6], random: [u8; 32]) -> &mut Self {
        let (ids, secret) = random.split_first_chunk().unwrap();
        let ids = u64::from_le_bytes(*ids);
        let this = place.as_mut_ptr();
        // Whoever adds a field has to add it below too.
        let _ = |Self {
                     mac: _,
                     address: _,
                     ip_id: _,
                     arp: _,
                     dhcp: _,
                     tcp: _,
                     frame: _,
                     tx: _,
                     tx_len: _,
                 }: Self| ();
        // SAFETY: there is room for it, and this fills all fields.
        unsafe {
            (&raw mut (*this).mac).write(mac);
            (&raw mut (*this).address).write(FIXED_ADDRESS);
            (&raw mut (*this).ip_id).write(ids as u16);
            (&raw mut (*this).arp).write(arp::Arp::new());
            (&raw mut (*this).dhcp).write(dhcp::Dhcp::new(mac, ids, FIXED_ADDRESS.is_none()));
            tcp::Tcp::write_to(&raw mut (*this).tcp, secret.try_into().unwrap());
            (&raw mut (*this).frame).write(Buffer([0; FRAME]));
            (&raw mut (*this).tx).write(Buffer([0; FRAME]));
            (&raw mut (*this).tx_len).write(0);
            place.assume_init_mut()
        }
    }

    /// The same where there is a large stack, for tests on the host.
    pub fn new(mac: [u8; 6], random: [u8; 32]) -> Self {
        let mut place = MaybeUninit::uninit();
        Self::new_in(&mut place, mac, random);
        // SAFETY: that has filled it.
        unsafe { place.assume_init() }
    }

    /// Creates a stack with a fixed IPv4 address (DHCP disabled).
    pub fn with_address(mac: [u8; 6], random: [u8; 32], address: [u8; 4]) -> Self {
        let mut stack = Self::new(mac, random);
        stack.set_address(Some(address));
        stack
    }

    /// Sets a static IPv4 address (or clears it) and stops DHCP.
    pub fn set_address(&mut self, address: Option<[u8; 4]>) {
        self.dhcp.stop();
        self.apply_address(address);
    }

    /// Starts (or restarts) DHCP address acquisition.
    pub fn start_dhcp(&mut self) {
        self.apply_address(None);
        self.dhcp.start();
    }

    /// Handles every frame that has come, and sends what is due. Returns the time at which it has
    /// to be called again even if nothing comes.
    pub fn poll(&mut self, link: &mut impl Link, now: u64) -> Option<u64> {
        self.flush_tx(link);
        self.arp.flush_replies(link, self.mac, self.address);
        // All have to be taken, or the driver runs out of buffers.
        while let Some(length) = link.receive(&mut self.frame.0) {
            self.handle_frame(length, now);
            self.flush_tx(link);
            self.arp.flush_replies(link, self.mac, self.address);
        }
        if self.dhcp.advance_time(now) {
            self.apply_address(None);
        }
        self.tcp.advance_time(now);
        self.flush_dhcp(link, now);
        if self.tx_len == 0 {
            self.tcp.flush(
                link,
                &mut self.tx.0,
                self.mac,
                self.address,
                &mut self.ip_id,
                now,
            );
        }
        if self.tx_len == 0 {
            self.arp.flush_requests(link, self.mac, self.address, now);
        }
        earliest(
            earliest(
                self.arp.next_timer(self.address, now),
                self.dhcp.next_timer(now),
            ),
            self.tcp.next_timer(now),
        )
    }

    /// The board's IP address, once it has one.
    pub fn address(&self) -> Option<[u8; 4]> {
        self.address
    }

    /// Subnet mask learned from DHCP, if any.
    pub fn subnet_mask(&self) -> Option<[u8; 4]> {
        self.dhcp.lease().and_then(|lease| lease.subnet_mask)
    }

    /// Default gateway learned from DHCP, if any.
    pub fn router(&self) -> Option<[u8; 4]> {
        self.dhcp.lease().and_then(|lease| lease.router)
    }

    /// Looks up a fresh ARP cache entry for `ip` at time `now`.
    pub fn arp_lookup(&self, ip: [u8; 4], now: u64) -> Option<[u8; 6]> {
        self.arp.lookup(ip, now)
    }

    /// Returns the cached MAC for `ip` if fresh, or queues an ARP request to be sent on the next
    /// `poll`.
    pub fn arp_resolve(&mut self, ip: [u8; 4], now: u64) -> Option<[u8; 6]> {
        self.arp.resolve(ip, self.address, now)
    }

    /// Returns false if there is no room for another port.
    pub fn listen(&mut self, port: u16) -> bool {
        self.tcp.listen(port)
    }

    /// The same for a program: its visitors cannot take all connections. Returns false also if something
    /// listens there already.
    pub fn listen_for_program(&mut self, port: u16) -> bool {
        self.tcp.listen_for_program(port)
    }

    pub fn is_listening(&self, port: u16) -> bool {
        self.tcp.is_listening(port)
    }

    /// Takes no more connections to this port, and aborts those that are open.
    pub fn unlisten(&mut self, port: u16) {
        self.tcp.unlisten(port);
    }

    /// The ports that something listens on.
    pub fn ports(&self) -> impl Iterator<Item = u16> {
        self.tcp.ports()
    }

    /// An open connection to this port that was not returned before.
    pub fn accept(&mut self, port: u16) -> Option<Connection> {
        self.tcp.accept(port)
    }

    /// Whether `accept` would return a connection.
    pub fn is_waiting(&self, port: u16) -> bool {
        self.tcp.is_waiting(port)
    }

    /// Whether `read` would not return None.
    pub fn can_read(&self, from: Connection) -> bool {
        self.tcp.can_read(from)
    }

    /// Whether `write` would take at least a byte.
    pub fn has_room(&self, to: Connection) -> bool {
        self.tcp.has_room(to)
    }

    /// None if nothing has come yet. Some(0) once the other end has closed or is lost.
    pub fn read(&mut self, from: Connection, bytes: &mut [u8]) -> Option<usize> {
        self.tcp.read(from, bytes)
    }

    /// Whether `to` is still open for writing (distinguishes a full send buffer from a closed
    /// connection when `write` returns 0).
    pub fn can_write(&self, to: Connection) -> bool {
        self.tcp.can_write(to)
    }

    /// Returns how many bytes it had room for.
    pub fn write(&mut self, to: Connection, bytes: &[u8]) -> usize {
        self.tcp.write(to, bytes)
    }

    /// Sends what was written before, and then closes.
    pub fn close(&mut self, connection: Connection) {
        self.tcp.close(connection);
    }

    /// Ends it at once. The other end sees that something is missing.
    pub fn abort(&mut self, connection: Connection) {
        self.tcp.abort(connection);
    }

    /// The address and port of the other end.
    pub fn peer(&self, of: Connection) -> Option<([u8; 4], u16)> {
        self.tcp.peer(of)
    }

    fn apply_address(&mut self, address: Option<[u8; 4]>) {
        if self.address != address {
            self.address = address;
            self.tx_len = 0;
            self.arp.on_address_change(address);
            self.tcp.on_address_change();
        }
    }

    fn flush_tx(&mut self, link: &mut impl Link) {
        if self.tx_len > 0 && link.send(&self.tx.0[..self.tx_len]) {
            self.tx_len = 0;
        }
    }

    fn flush_dhcp(&mut self, link: &mut impl Link, now: u64) {
        if self.tx_len > 0 {
            return;
        }
        let Some(outgoing) = self.dhcp.next_outgoing(now) else {
            return;
        };
        let ip_id = self.ip_id;
        let Some(len) = outgoing.write_frame(&mut self.tx.0, self.mac, ip_id) else {
            return;
        };
        if link.send(&self.tx.0[..len]) {
            self.ip_id = self.ip_id.wrapping_add(1);
            self.dhcp.on_sent(now);
        }
    }

    fn handle_frame(&mut self, length: usize, now: u64) {
        let Some(frame) = ethernet::Frame::parse(&self.frame.0[..length]) else {
            return;
        };
        if !ethernet::is_for(frame.dst, self.mac) {
            return;
        }
        let dst_mac = frame.dst;
        let src_mac = frame.src;
        match frame.ethertype {
            ethernet::ETHERTYPE_ARP => {
                self.arp.receive(frame.payload, self.mac, self.address, now);
            }
            ethernet::ETHERTYPE_IPV4 => {
                self.handle_ipv4(dst_mac, src_mac, length, now);
            }
            _ => {}
        }
    }

    fn handle_ipv4(&mut self, dst_mac: [u8; 6], src_mac: [u8; 6], frame_len: usize, now: u64) {
        if !ethernet::is_unicast(src_mac) || src_mac == self.mac {
            return;
        }
        let Some(packet) = ipv4::Packet::parse(&self.frame.0[ethernet::HEADER_LEN..frame_len])
        else {
            return;
        };
        match packet.protocol {
            ipv4::PROTO_ICMP => {
                let Some(our_ip) = self.address else {
                    return;
                };
                if packet.dst != our_ip || !ipv4::is_unicast(packet.src) || packet.src == our_ip {
                    return;
                }
                let Some(icmp::Packet::EchoRequest { id, seq, data }) =
                    icmp::Packet::parse(packet.payload)
                else {
                    return;
                };
                if self.tx_len > 0 {
                    return;
                }
                let Some(icmp_len) = icmp::HEADER_LEN.checked_add(data.len()) else {
                    return;
                };
                let ip_id = self.ip_id;
                self.ip_id = self.ip_id.wrapping_add(1);
                let reply = icmp::Packet::EchoReply { id, seq, data };
                let Some(ip_payload) = ipv4::write_frame(
                    &mut self.tx.0,
                    src_mac,
                    self.mac,
                    our_ip,
                    packet.src,
                    ipv4::PROTO_ICMP,
                    ip_id,
                    icmp_len,
                ) else {
                    return;
                };
                if reply.write(ip_payload).is_some() {
                    self.tx_len = ethernet::HEADER_LEN + ipv4::HEADER_LEN + icmp_len;
                }
            }
            ipv4::PROTO_UDP => {
                let Some(datagram) = udp::Packet::parse(packet.src, packet.dst, packet.payload)
                else {
                    return;
                };
                if datagram.src_port == dhcp::SERVER_PORT && datagram.dst_port == dhcp::CLIENT_PORT
                {
                    let for_us = packet.dst == [255, 255, 255, 255]
                        || Some(packet.dst) == self.address
                        || (self.address.is_none() && dst_mac == self.mac);
                    if for_us
                        && let Some(new_addr) = self.dhcp.receive(
                            src_mac,
                            packet.src,
                            datagram.payload,
                            self.mac,
                            now,
                        )
                    {
                        self.apply_address(new_addr);
                    }
                }
            }
            ipv4::PROTO_TCP => {
                let Some(our_ip) = self.address else {
                    return;
                };
                if packet.dst != our_ip || !ipv4::is_unicast(packet.src) || packet.src == our_ip {
                    return;
                }
                self.tcp
                    .receive(src_mac, packet.src, our_ip, packet.payload, now);
            }
            _ => {}
        }
    }
}

fn earliest(a: Option<u64>, b: Option<u64>) -> Option<u64> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
}

/// Parses a dotted-quad IPv4 address (`a.b.c.d`).
const fn parse_ipv4(text: &str) -> Option<[u8; 4]> {
    let bytes = text.as_bytes();
    let mut octets = [0u8; 4];
    let mut part = 0;
    let mut value: u16 = 0;
    let mut digits = 0;
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'.' {
            if digits == 0 || part >= 3 {
                return None;
            }
            octets[part] = value as u8;
            part += 1;
            value = 0;
            digits = 0;
        } else if b.is_ascii_digit() {
            value = value * 10 + (b - b'0') as u16;
            if value > 255 || (digits > 0 && value < 10) {
                return None;
            }
            digits += 1;
        } else {
            return None;
        }
        i += 1;
    }
    if part != 3 || digits == 0 {
        return None;
    }
    octets[3] = value as u8;
    Some(octets)
}
