//! Address Resolution Protocol (RFC 826) for IPv4 over Ethernet.
//!
//! Handles incoming ARP requests and replies, maintains a fixed-size neighbor cache with
//! expiration, queues replies when the link has no room, and resolves unknown IPv4 addresses by
//! sending timed ARP requests.

use crate::Link;
use crate::ethernet::{self, BROADCAST, ETHERTYPE_ARP, ETHERTYPE_IPV4};

/// Length of an IPv4-over-Ethernet ARP packet.
pub const PACKET_LEN: usize = 28;

/// Length of a complete Ethernet + ARP frame, without CRC or link padding.
pub const FRAME_LEN: usize = ethernet::HEADER_LEN + PACKET_LEN;

/// How long a learned ARP entry stays fresh, in microseconds (60 seconds).
pub const CACHE_TTL: u64 = 60_000_000;

/// Interval between repeated ARP requests for an unresolved IP, in microseconds (1 second).
pub const RETRY_INTERVAL: u64 = 1_000_000;

/// Total ARP request attempts before giving up on resolving an IP.
pub const MAX_ATTEMPTS: u8 = 3;

const HTYPE_ETHERNET: u16 = 1;
const HLEN_MAC: u8 = 6;
const PLEN_IPV4: u8 = 4;

const CACHE_SIZE: usize = 16;
const PENDING_SIZE: usize = 4;
const REPLY_QUEUE_SIZE: usize = 8;

/// An ARP operation code.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Operation {
    Request,
    Reply,
}

impl Operation {
    fn from_u16(value: u16) -> Option<Self> {
        match value {
            1 => Some(Self::Request),
            2 => Some(Self::Reply),
            _ => None,
        }
    }

    fn to_u16(self) -> u16 {
        match self {
            Self::Request => 1,
            Self::Reply => 2,
        }
    }
}

/// A parsed IPv4-over-Ethernet ARP packet.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Packet {
    pub operation: Operation,
    pub sender_mac: [u8; 6],
    pub sender_ip: [u8; 4],
    pub target_mac: [u8; 6],
    pub target_ip: [u8; 4],
}

impl Packet {
    /// Parses an IPv4-over-Ethernet ARP packet from an Ethernet payload. Trailing padding is
    /// ignored.
    pub fn parse(payload: &[u8]) -> Option<Self> {
        if payload.len() < PACKET_LEN {
            return None;
        }
        let htype = u16::from_be_bytes([payload[0], payload[1]]);
        let ptype = u16::from_be_bytes([payload[2], payload[3]]);
        let hlen = payload[4];
        let plen = payload[5];
        if htype != HTYPE_ETHERNET
            || ptype != ETHERTYPE_IPV4
            || hlen != HLEN_MAC
            || plen != PLEN_IPV4
        {
            return None;
        }
        let operation = Operation::from_u16(u16::from_be_bytes([payload[6], payload[7]]))?;
        Some(Self {
            operation,
            sender_mac: payload[8..14].try_into().ok()?,
            sender_ip: payload[14..18].try_into().ok()?,
            target_mac: payload[18..24].try_into().ok()?,
            target_ip: payload[24..28].try_into().ok()?,
        })
    }

    /// Writes this ARP packet into `buf` and returns the number of bytes written.
    pub fn write(&self, buf: &mut [u8]) -> Option<usize> {
        if buf.len() < PACKET_LEN {
            return None;
        }
        buf[0..2].copy_from_slice(&HTYPE_ETHERNET.to_be_bytes());
        buf[2..4].copy_from_slice(&ETHERTYPE_IPV4.to_be_bytes());
        buf[4] = HLEN_MAC;
        buf[5] = PLEN_IPV4;
        buf[6..8].copy_from_slice(&self.operation.to_u16().to_be_bytes());
        buf[8..14].copy_from_slice(&self.sender_mac);
        buf[14..18].copy_from_slice(&self.sender_ip);
        buf[18..24].copy_from_slice(&self.target_mac);
        buf[24..28].copy_from_slice(&self.target_ip);
        Some(PACKET_LEN)
    }
}

/// Writes an Ethernet II header and ARP packet into `buf`, returning `FRAME_LEN`.
pub fn write_frame(buf: &mut [u8], dst: [u8; 6], src: [u8; 6], packet: &Packet) -> Option<usize> {
    let payload = ethernet::write_header(buf, dst, src, ETHERTYPE_ARP)?;
    packet.write(payload)?;
    Some(FRAME_LEN)
}

/// Aligned scratch buffer for sending ARP frames quickly through the Ethernet driver.
#[repr(align(8))]
struct FrameBuf([u8; FRAME_LEN]);

#[derive(Clone, Copy)]
struct CacheEntry {
    ip: [u8; 4],
    mac: [u8; 6],
    updated_at: u64,
}

#[derive(Clone, Copy)]
struct PendingRequest {
    ip: [u8; 4],
    next_send: u64,
    attempts: u8,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct QueuedReply {
    target_mac: [u8; 6],
    target_ip: [u8; 4],
}

/// ARP state: neighbor cache, pending outgoing resolutions, and queued replies.
pub struct Arp {
    cache: [Option<CacheEntry>; CACHE_SIZE],
    pending: [Option<PendingRequest>; PENDING_SIZE],
    replies: [Option<QueuedReply>; REPLY_QUEUE_SIZE],
    reply_head: usize,
    reply_len: usize,
}

impl Default for Arp {
    fn default() -> Self {
        Self::new()
    }
}

impl Arp {
    pub const fn new() -> Self {
        Self {
            cache: [None; CACHE_SIZE],
            pending: [None; PENDING_SIZE],
            replies: [None; REPLY_QUEUE_SIZE],
            reply_head: 0,
            reply_len: 0,
        }
    }

    /// Clears queued replies (and pending requests when no local IP is configured).
    pub fn on_address_change(&mut self, own_ip: Option<[u8; 4]>) {
        self.replies = [None; REPLY_QUEUE_SIZE];
        self.reply_head = 0;
        self.reply_len = 0;
        if own_ip.is_none() {
            self.pending = [None; PENDING_SIZE];
        }
    }

    /// Looks up a fresh cached MAC address for `ip` at time `now`.
    pub fn lookup(&self, ip: [u8; 4], now: u64) -> Option<[u8; 6]> {
        self.cache.iter().flatten().find_map(|entry| {
            (entry.ip == ip && now.saturating_sub(entry.updated_at) < CACHE_TTL)
                .then_some(entry.mac)
        })
    }

    /// Returns the cached MAC for `ip` if fresh; otherwise schedules an ARP request to resolve it
    /// (sent on the next `flush`/`poll`).
    pub fn resolve(
        &mut self,
        ip: [u8; 4],
        own_ip: Option<[u8; 4]>,
        now: u64,
    ) -> Option<[u8; 6]> {
        if let Some(mac) = self.lookup(ip, now) {
            return Some(mac);
        }
        if !is_cacheable_ip(ip, own_ip) {
            return None;
        }
        if self.pending.iter().flatten().any(|entry| entry.ip == ip) {
            return None;
        }
        let request = PendingRequest {
            ip,
            next_send: now,
            attempts: 0,
        };
        if let Some(slot) = self.pending.iter_mut().find(|slot| slot.is_none()) {
            *slot = Some(request);
            return None;
        }
        // Evict the oldest pending resolution (most attempts, then earliest deadline).
        let oldest = self
            .pending
            .iter()
            .enumerate()
            .max_by_key(|(_, slot)| {
                let p = slot.unwrap();
                (p.attempts, u64::MAX - p.next_send)
            })
            .map(|(i, _)| i);
        if let Some(i) = oldest {
            self.pending[i] = Some(request);
        }
        None
    }

    /// Processes an incoming ARP payload per RFC 826.
    pub fn receive(
        &mut self,
        payload: &[u8],
        own_mac: [u8; 6],
        own_ip: Option<[u8; 4]>,
        now: u64,
    ) {
        let Some(packet) = Packet::parse(payload) else {
            return;
        };
        if !ethernet::is_unicast(packet.sender_mac) || packet.sender_mac == own_mac {
            return;
        }

        let cacheable_sender = is_cacheable_ip(packet.sender_ip, own_ip);
        let merged = if cacheable_sender {
            self.update_fresh(packet.sender_ip, packet.sender_mac, now)
        } else {
            false
        };
        if merged {
            self.clear_pending(packet.sender_ip);
        }

        let Some(our_ip) = own_ip else {
            return;
        };
        if packet.target_ip != our_ip {
            return;
        }

        if cacheable_sender && !merged {
            self.upsert(packet.sender_ip, packet.sender_mac, now);
        }
        if cacheable_sender {
            self.clear_pending(packet.sender_ip);
        }

        if packet.operation == Operation::Request {
            self.enqueue_reply(QueuedReply {
                target_mac: packet.sender_mac,
                target_ip: packet.sender_ip,
            });
        }
    }

    /// Sends any queued ARP replies in FIFO order while the link has room.
    pub fn flush_replies(
        &mut self,
        link: &mut impl Link,
        own_mac: [u8; 6],
        own_ip: Option<[u8; 4]>,
    ) {
        let Some(our_ip) = own_ip else {
            return;
        };
        let mut buf = FrameBuf([0; FRAME_LEN]);
        while self.reply_len > 0 {
            let reply = self.replies[self.reply_head].unwrap();
            let packet = Packet {
                operation: Operation::Reply,
                sender_mac: own_mac,
                sender_ip: our_ip,
                target_mac: reply.target_mac,
                target_ip: reply.target_ip,
            };
            write_frame(&mut buf.0, reply.target_mac, own_mac, &packet);
            if !link.send(&buf.0) {
                return;
            }
            self.replies[self.reply_head] = None;
            self.reply_head = (self.reply_head + 1) % REPLY_QUEUE_SIZE;
            self.reply_len -= 1;
        }
    }

    /// Expires timed-out ARP resolutions and sends any due ARP requests while the link has room.
    pub fn flush_requests(
        &mut self,
        link: &mut impl Link,
        own_mac: [u8; 6],
        own_ip: Option<[u8; 4]>,
        now: u64,
    ) {
        for slot in &mut self.pending {
            if let Some(pending) = slot
                && pending.attempts >= MAX_ATTEMPTS
                && now >= pending.next_send
            {
                *slot = None;
            }
        }

        let Some(our_ip) = own_ip else {
            return;
        };
        // Wait for queued replies to clear before using TX slots for requests.
        if self.reply_len > 0 {
            return;
        }

        let mut buf = FrameBuf([0; FRAME_LEN]);
        for slot in &mut self.pending {
            let Some(pending) = slot else {
                continue;
            };
            if now < pending.next_send || pending.attempts >= MAX_ATTEMPTS {
                continue;
            }
            let packet = Packet {
                operation: Operation::Request,
                sender_mac: own_mac,
                sender_ip: our_ip,
                target_mac: [0; 6],
                target_ip: pending.ip,
            };
            write_frame(&mut buf.0, BROADCAST, own_mac, &packet);
            if !link.send(&buf.0) {
                return;
            }
            pending.attempts += 1;
            pending.next_send = now.saturating_add(RETRY_INTERVAL);
        }
    }

    /// Earliest future timestamp at which `poll` must be called again for pending ARP retries or
    /// timeouts.
    pub fn next_timer(&self, own_ip: Option<[u8; 4]>, now: u64) -> Option<u64> {
        own_ip?;
        self.pending
            .iter()
            .flatten()
            .filter(|pending| pending.next_send > now)
            .map(|pending| pending.next_send)
            .min()
    }

    /// Updates an existing fresh cache entry in place (RFC 826 merge rule).
    fn update_fresh(&mut self, ip: [u8; 4], mac: [u8; 6], now: u64) -> bool {
        for entry in self.cache.iter_mut().flatten() {
            if entry.ip == ip && now.saturating_sub(entry.updated_at) < CACHE_TTL {
                entry.mac = mac;
                entry.updated_at = now;
                return true;
            }
        }
        false
    }

    /// Inserts or refreshes a cache entry, reusing any matching, empty, expired, or oldest slot.
    fn upsert(&mut self, ip: [u8; 4], mac: [u8; 6], now: u64) {
        let new_entry = CacheEntry {
            ip,
            mac,
            updated_at: now,
        };
        // Reuse an existing (possibly expired) slot for the same IP to prevent duplicates.
        if let Some(slot) = self
            .cache
            .iter_mut()
            .find(|slot| slot.is_some_and(|entry| entry.ip == ip))
        {
            *slot = Some(new_entry);
            return;
        }
        // Prefer an empty slot.
        if let Some(slot) = self.cache.iter_mut().find(|slot| slot.is_none()) {
            *slot = Some(new_entry);
            return;
        }
        // Next prefer an expired slot.
        if let Some(slot) = self.cache.iter_mut().find(|slot| {
            slot.is_some_and(|entry| now.saturating_sub(entry.updated_at) >= CACHE_TTL)
        }) {
            *slot = Some(new_entry);
            return;
        }
        // Otherwise evict the oldest entry.
        if let Some(slot) = self
            .cache
            .iter_mut()
            .min_by_key(|slot| slot.unwrap().updated_at)
        {
            *slot = Some(new_entry);
        }
    }

    fn clear_pending(&mut self, ip: [u8; 4]) {
        for slot in &mut self.pending {
            if slot.is_some_and(|pending| pending.ip == ip) {
                *slot = None;
            }
        }
    }

    fn enqueue_reply(&mut self, reply: QueuedReply) {
        // Deduplicate identical pending replies.
        for offset in 0..self.reply_len {
            let index = (self.reply_head + offset) % REPLY_QUEUE_SIZE;
            if self.replies[index] == Some(reply) {
                return;
            }
        }
        if self.reply_len == REPLY_QUEUE_SIZE {
            return;
        }
        let tail = (self.reply_head + self.reply_len) % REPLY_QUEUE_SIZE;
        self.replies[tail] = Some(reply);
        self.reply_len += 1;
    }
}

/// Whether `ip` is a valid unicast peer IPv4 address suitable for caching or resolution.
fn is_cacheable_ip(ip: [u8; 4], own_ip: Option<[u8; 4]>) -> bool {
    ip != [0, 0, 0, 0]
        && ip != [255, 255, 255, 255]
        && ip[0] != 127
        && ip[0] & 0xf0 != 0xe0
        && Some(ip) != own_ip
}
