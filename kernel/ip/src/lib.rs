//! The IP stack: `Link` below, and the functions of `Stack` for the network server above. None of
//! them may wait, as the server waits for everything in one place. Times are in microseconds.

#![cfg_attr(not(test), no_std)]

pub mod arp;
pub mod ethernet;
#[cfg(test)]
mod fake;
mod link;
#[cfg(test)]
mod tests;

pub use link::{Buffer, FRAME, Link};

/// Optional fixed IPv4 address set at build time (e.g. `IP_ADDRESS=10.1.2.77`), until DHCP is
/// implemented.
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
    arp: arp::Arp,
    frame: Buffer,
}

impl Stack {
    /// So far `random` is only the time since the start, so others may guess it.
    pub fn new(mac: [u8; 6], _random: u64) -> Self {
        Self {
            mac,
            address: FIXED_ADDRESS,
            arp: arp::Arp::new(),
            frame: Buffer([0; FRAME]),
        }
    }

    /// Creates a stack with a fixed IPv4 address.
    pub fn with_address(mac: [u8; 6], random: u64, address: [u8; 4]) -> Self {
        let mut stack = Self::new(mac, random);
        stack.set_address(Some(address));
        stack
    }

    /// Sets or clears the board's IPv4 address.
    pub fn set_address(&mut self, address: Option<[u8; 4]>) {
        if self.address != address {
            self.address = address;
            self.arp.on_address_change(address);
        }
    }

    /// Handles every frame that has come, and sends what is due. Returns the time at which it has
    /// to be called again even if nothing comes.
    pub fn poll(&mut self, link: &mut impl Link, now: u64) -> Option<u64> {
        self.arp.flush_replies(link, self.mac, self.address);
        // All have to be taken, or the driver runs out of buffers.
        while let Some(length) = link.receive(&mut self.frame.0) {
            self.handle_frame(length, now);
            self.arp.flush_replies(link, self.mac, self.address);
        }
        self.arp.flush_requests(link, self.mac, self.address, now);
        self.arp.next_timer(self.address, now)
    }

    /// The board's IP address, once it has one.
    pub fn address(&self) -> Option<[u8; 4]> {
        self.address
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
    pub fn listen(&mut self, _port: u16) -> bool {
        false
    }

    /// An open connection to this port that was not returned before.
    pub fn accept(&mut self, _port: u16) -> Option<Connection> {
        None
    }

    /// None if nothing has come yet. Some(0) once the other end has closed or is lost.
    pub fn read(&mut self, _from: Connection, _bytes: &mut [u8]) -> Option<usize> {
        Some(0)
    }

    /// Returns how many bytes it had room for.
    pub fn write(&mut self, _to: Connection, _bytes: &[u8]) -> usize {
        0
    }

    /// Sends what was written before, and then closes.
    pub fn close(&mut self, _connection: Connection) {}

    fn handle_frame(&mut self, length: usize, now: u64) {
        let Some(frame) = ethernet::Frame::parse(&self.frame.0[..length]) else {
            return;
        };
        if !ethernet::is_for(frame.dst, self.mac) {
            return;
        }
        if frame.ethertype == ethernet::ETHERTYPE_ARP {
            self.arp.receive(frame.payload, self.mac, self.address, now);
        }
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
