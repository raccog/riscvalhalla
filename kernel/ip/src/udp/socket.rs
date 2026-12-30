//! Non-blocking UDP sockets over IPv4 with per-socket receive queues and ARP-backed send queue.
//! No heap allocation, initialized in place.

use crate::arp::Arp;
use crate::{Link, ethernet, ipv4, udp};

/// Maximum number of concurrently open UDP sockets.
pub const MAX_SOCKETS: usize = 4;

/// Maximum unfragmented UDP payload over 1500-byte Ethernet MTU (1500 - 20 IPv4 - 8 UDP).
pub const MAX_PAYLOAD: usize = 1472;

/// Queued incoming datagrams per UDP socket.
pub const RX_QUEUE_SIZE: usize = 2;

/// Shared outgoing datagram queue (holds packets until link TX room or ARP resolution completes).
pub const TX_QUEUE_SIZE: usize = 4;

/// How long an outgoing datagram waits for ARP resolution before being dropped (3.5 seconds).
pub const ARP_TIMEOUT: u64 = 3_500_000;

/// Ephemeral local port range (RFC 6335).
const EPHEMERAL_START: u16 = 49152;
const EPHEMERAL_COUNT: u16 = 16384;

/// Names an open UDP socket.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct UdpSocket(pub usize);

struct RxDatagram {
    src_ip: [u8; 4],
    src_port: u16,
    len: u16,
    data: [u8; MAX_PAYLOAD],
}

struct SocketSlot {
    /// 0 when unused.
    generation: usize,
    local_port: u16,
    rx: [RxDatagram; RX_QUEUE_SIZE],
    rx_head: usize,
    rx_len: usize,
}

struct PendingTx {
    active: bool,
    socket_idx: usize,
    generation: usize,
    src_port: u16,
    dst_ip: [u8; 4],
    dst_port: u16,
    next_hop: [u8; 4],
    expires_at: u64,
    len: u16,
    data: [u8; MAX_PAYLOAD],
}

/// UDP socket table and outgoing datagram queue.
pub struct Udp {
    next_generation: usize,
    next_ephemeral: u16,
    sockets: [SocketSlot; MAX_SOCKETS],
    tx_queue: [PendingTx; TX_QUEUE_SIZE],
}

impl Udp {
    /// Initializes `place` in place without staging large buffers on the caller's stack.
    ///
    /// # Safety
    ///
    /// `place` must be valid for writes.
    pub(crate) unsafe fn write_to(place: *mut Self, seed: u16) {
        let ephemeral = EPHEMERAL_START + (seed % EPHEMERAL_COUNT);
        // SAFETY: all fields in `Udp` (integers, bools, and arrays thereof) are valid when zeroed;
        // `generation == 0` and `active == false` mark every slot unused.
        unsafe {
            place.write_bytes(0, 1);
            (&raw mut (*place).next_generation).write(1);
            (&raw mut (*place).next_ephemeral).write(ephemeral);
        }
    }

    /// Drops queued outgoing datagrams when the local IPv4 address changes or is lost.
    pub fn on_address_change(&mut self) {
        for slot in &mut self.tx_queue {
            slot.active = false;
        }
    }

    /// Whether any open UDP socket is bound to `port`.
    pub fn is_port_in_use(&self, port: u16) -> bool {
        self.sockets
            .iter()
            .any(|slot| slot.generation != 0 && slot.local_port == port)
    }

    /// Opens a UDP socket bound to `port` (or an ephemeral port if `port == 0`).
    /// `is_port_blocked` rejects ports reserved by other subsystems (e.g. DHCP or active DNS).
    pub fn bind(
        &mut self,
        port: u16,
        is_port_blocked: impl Fn(u16) -> bool,
    ) -> Option<UdpSocket> {
        let idx = self.sockets.iter().position(|slot| slot.generation == 0)?;
        let local_port = if port == 0 {
            self.alloc_ephemeral_port(is_port_blocked)?
        } else {
            if is_port_blocked(port) || self.is_port_in_use(port) {
                return None;
            }
            port
        };
        let generation = self.next_generation;
        self.next_generation = self.next_generation.wrapping_add(1).max(1);
        let slot = &mut self.sockets[idx];
        slot.generation = generation;
        slot.local_port = local_port;
        slot.rx_head = 0;
        slot.rx_len = 0;
        Some(encode_handle(idx, generation))
    }

    /// The local port bound to `socket`.
    pub fn local_port(&self, socket: UdpSocket) -> Option<u16> {
        self.slot(socket).map(|slot| slot.local_port)
    }

    /// Whether `socket` is open and the outgoing UDP queue has room.
    pub fn can_send(&self, socket: UdpSocket) -> bool {
        self.slot(socket).is_some() && self.tx_queue.iter().any(|slot| !slot.active)
    }

    /// Queues an outgoing datagram from `socket` to `(dst_ip, dst_port)` via `next_hop`.
    /// Returns `false` if the socket is invalid, payload exceeds `MAX_PAYLOAD`, `dst_port == 0`,
    /// or the outgoing queue is full.
    #[allow(clippy::too_many_arguments)]
    pub fn send(
        &mut self,
        socket: UdpSocket,
        dst_ip: [u8; 4],
        dst_port: u16,
        next_hop: [u8; 4],
        payload: &[u8],
        now: u64,
    ) -> bool {
        if dst_port == 0 || payload.len() > MAX_PAYLOAD {
            return false;
        }
        let Some((idx, generation)) = decode_handle(socket) else {
            return false;
        };
        let sock = &self.sockets[idx];
        if sock.generation != generation {
            return false;
        }
        let src_port = sock.local_port;
        let Some(tx) = self.tx_queue.iter_mut().find(|slot| !slot.active) else {
            return false;
        };
        tx.active = true;
        tx.socket_idx = idx;
        tx.generation = generation;
        tx.src_port = src_port;
        tx.dst_ip = dst_ip;
        tx.dst_port = dst_port;
        tx.next_hop = next_hop;
        tx.expires_at = now.saturating_add(ARP_TIMEOUT);
        tx.len = payload.len() as u16;
        tx.data[..payload.len()].copy_from_slice(payload);
        true
    }

    /// Whether `socket` has at least one received datagram ready to read.
    pub fn can_recv(&self, socket: UdpSocket) -> bool {
        self.slot(socket).is_some_and(|slot| slot.rx_len > 0)
    }

    /// Pops the oldest received datagram for `socket`, copying up to `buf.len()` bytes into `buf`.
    /// Returns `Some((src_ip, src_port, copied_len))`, or `None` if no datagram is queued.
    pub fn recv(&mut self, socket: UdpSocket, buf: &mut [u8]) -> Option<([u8; 4], u16, usize)> {
        let slot = self.slot_mut(socket)?;
        if slot.rx_len == 0 {
            return None;
        }
        let dgram = &slot.rx[slot.rx_head];
        let src_ip = dgram.src_ip;
        let src_port = dgram.src_port;
        let count = usize::from(dgram.len).min(buf.len());
        buf[..count].copy_from_slice(&dgram.data[..count]);
        slot.rx_head = (slot.rx_head + 1) % RX_QUEUE_SIZE;
        slot.rx_len -= 1;
        Some((src_ip, src_port, count))
    }

    /// Closes `socket` and discards any queued received or pending outgoing datagrams for it.
    pub fn close(&mut self, socket: UdpSocket) {
        let Some((idx, generation)) = decode_handle(socket) else {
            return;
        };
        let slot = &mut self.sockets[idx];
        if slot.generation != generation {
            return;
        }
        slot.generation = 0;
        slot.local_port = 0;
        slot.rx_head = 0;
        slot.rx_len = 0;
        for tx in &mut self.tx_queue {
            if tx.active && tx.socket_idx == idx && tx.generation == generation {
                tx.active = false;
            }
        }
    }

    /// Delivers a validated incoming UDP datagram to the matching bound socket, if any.
    /// Returns `true` if a socket matched `dst_port`.
    pub fn receive(
        &mut self,
        src_ip: [u8; 4],
        src_port: u16,
        dst_port: u16,
        payload: &[u8],
    ) -> bool {
        let Some(slot) = self
            .sockets
            .iter_mut()
            .find(|slot| slot.generation != 0 && slot.local_port == dst_port)
        else {
            return false;
        };
        if payload.len() > MAX_PAYLOAD || slot.rx_len >= RX_QUEUE_SIZE {
            return true;
        }
        let tail = (slot.rx_head + slot.rx_len) % RX_QUEUE_SIZE;
        let dgram = &mut slot.rx[tail];
        dgram.src_ip = src_ip;
        dgram.src_port = src_port;
        dgram.len = payload.len() as u16;
        dgram.data[..payload.len()].copy_from_slice(payload);
        slot.rx_len += 1;
        true
    }

    /// Flushes queued outgoing UDP datagrams once their next-hop MAC is resolved via ARP.
    #[allow(clippy::too_many_arguments)]
    pub fn flush(
        &mut self,
        link: &mut impl Link,
        tx_buf: &mut [u8],
        arp: &mut Arp,
        own_mac: [u8; 6],
        own_ip: Option<[u8; 4]>,
        ip_id: &mut u16,
        now: u64,
    ) {
        let Some(our_ip) = own_ip else {
            return;
        };
        for tx in &mut self.tx_queue {
            if !tx.active {
                continue;
            }
            if now >= tx.expires_at {
                tx.active = false;
                continue;
            }
            let dst_mac = if tx.dst_ip == [255, 255, 255, 255] {
                Some(ethernet::BROADCAST)
            } else {
                arp.resolve(tx.next_hop, Some(our_ip), now)
            };
            let Some(dst_mac) = dst_mac else {
                continue;
            };
            let payload_len = usize::from(tx.len);
            let udp_len = udp::HEADER_LEN + payload_len;
            let Some(ip_payload) = ipv4::write_frame(
                tx_buf,
                dst_mac,
                own_mac,
                our_ip,
                tx.dst_ip,
                ipv4::PROTO_UDP,
                *ip_id,
                udp_len,
            ) else {
                tx.active = false;
                continue;
            };
            if udp::write(
                ip_payload,
                our_ip,
                tx.dst_ip,
                tx.src_port,
                tx.dst_port,
                &tx.data[..payload_len],
            )
            .is_none()
            {
                tx.active = false;
                continue;
            }
            let frame_len = ethernet::HEADER_LEN + ipv4::HEADER_LEN + udp_len;
            if !link.send(&tx_buf[..frame_len]) {
                return;
            }
            *ip_id = ip_id.wrapping_add(1);
            tx.active = false;
        }
    }

    /// Earliest future timestamp at which `poll` must be called again to expire unresolved TX slots.
    pub fn next_timer(&self, now: u64) -> Option<u64> {
        self.tx_queue
            .iter()
            .filter(|tx| tx.active && tx.expires_at > now)
            .map(|tx| tx.expires_at)
            .min()
    }

    fn alloc_ephemeral_port(&mut self, is_port_blocked: impl Fn(u16) -> bool) -> Option<u16> {
        for _ in 0..EPHEMERAL_COUNT {
            let port = self.next_ephemeral;
            let next_offset = (port - EPHEMERAL_START + 1) % EPHEMERAL_COUNT;
            self.next_ephemeral = EPHEMERAL_START + next_offset;
            if !is_port_blocked(port) && !self.is_port_in_use(port) {
                return Some(port);
            }
        }
        None
    }

    fn slot(&self, handle: UdpSocket) -> Option<&SocketSlot> {
        let (idx, generation) = decode_handle(handle)?;
        let slot = &self.sockets[idx];
        (slot.generation == generation).then_some(slot)
    }

    fn slot_mut(&mut self, handle: UdpSocket) -> Option<&mut SocketSlot> {
        let (idx, generation) = decode_handle(handle)?;
        let slot = &mut self.sockets[idx];
        (slot.generation == generation).then_some(slot)
    }
}

fn encode_handle(idx: usize, generation: usize) -> UdpSocket {
    UdpSocket((generation << 8) | idx)
}

fn decode_handle(handle: UdpSocket) -> Option<(usize, usize)> {
    let idx = handle.0 & 0xff;
    let generation = handle.0 >> 8;
    (idx < MAX_SOCKETS && generation != 0).then_some((idx, generation))
}
