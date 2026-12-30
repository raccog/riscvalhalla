//! TCP (RFC 9293) over IPv4: passive open (`listen`/`accept`), active open (`connect`),
//! full-duplex streaming with sliding windows, out-of-order reassembly, RTO retransmission, fast
//! retransmit, zero-window probing, and graceful/reset teardown. No heap allocation.

mod connection;
mod receive;
mod segment;
mod transmit;

pub use segment::*;
use transmit::flush_conn;

use password::Sha256;

use crate::arp::Arp;
use crate::checksum::Checksum;
use crate::{Connection, Link, ethernet, ipv4};

/// Minimum TCP header length without options.
pub const HEADER_LEN: usize = 20;

/// Maximum segment size advertised over 1500-byte Ethernet MTU (1500 - 20 IPv4 - 20 TCP).
pub const MSS: u16 = 1460;

/// Default peer MSS if the peer omits the MSS option (RFC 879).
pub const DEFAULT_PEER_MSS: u16 = 536;

/// TCP flag bits.
pub const FLAG_FIN: u8 = 0x01;
pub const FLAG_SYN: u8 = 0x02;
pub const FLAG_RST: u8 = 0x04;
pub const FLAG_PSH: u8 = 0x08;
pub const FLAG_ACK: u8 = 0x10;

/// Maximum listening ports.
pub const MAX_LISTENERS: usize = 4;

/// Maximum concurrent TCP connections.
pub const MAX_CONNECTIONS: usize = 8;

/// How many of them can be for one port of a program, and for all such ports together. So whoever visits
/// a program, the ports of the system have the rest, or silent visitors of a web server would lock
/// everybody out of SSH.
pub const MOST_FOR_PORT: usize = 4;
pub const MOST_FOR_PROGRAMS: usize = 6;

/// Per-connection receive buffer size.
pub const RX_BUF_SIZE: usize = 3072;

/// Per-connection send buffer size: four full segments.
pub const TX_BUF_SIZE: usize = 4 * MSS as usize;

/// Initial retransmission timeout in microseconds (250 ms).
pub const INITIAL_RTO: u64 = 250_000;

/// Maximum retransmission timeout in microseconds (8 s).
pub const MAX_RTO: u64 = 8_000_000;

/// Maximum consecutive retransmissions before declaring the peer lost.
pub const MAX_RETRIES: u8 = 8;

/// Duration spent in TIME_WAIT in microseconds (2 s).
pub const TIME_WAIT_DURATION: u64 = 2_000_000;

/// Idle timeout in FIN_WAIT_2 in microseconds (30 s).
pub const FIN_WAIT_2_TIMEOUT: u64 = 30_000_000;

/// How long a connection that was closed here can take to send what is left, in microseconds (60 s). A
/// peer that takes nothing, but still answers, would else keep its place for good.
pub const CLOSE_TIMEOUT: u64 = 60_000_000;

const MAX_OOO: usize = 4;
/// Enough for all connections of a port at once.
const MAX_PENDING_RSTS: usize = 8;
/// Ephemeral local port range for outbound connections (RFC 6335).
const EPHEMERAL_START: u16 = 49152;
const EPHEMERAL_COUNT: u16 = 16384;
#[inline]
fn seq_lt(a: u32, b: u32) -> bool {
    (a.wrapping_sub(b) as i32) < 0
}

#[inline]
fn seq_le(a: u32, b: u32) -> bool {
    (a.wrapping_sub(b) as i32) <= 0
}

#[inline]
fn seq_gt(a: u32, b: u32) -> bool {
    (a.wrapping_sub(b) as i32) > 0
}

#[inline]
fn seq_ge(a: u32, b: u32) -> bool {
    (a.wrapping_sub(b) as i32) >= 0
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ConnState {
    SynSent,
    SynReceived,
    Established,
    CloseWait,
    FinWait1,
    FinWait2,
    Closing,
    LastAck,
    TimeWait,
    Closed,
}

#[derive(Clone, Copy)]
struct PendingRst {
    dst_mac: [u8; 6],
    dst_ip: [u8; 4],
    src_port: u16,
    dst_port: u16,
    seq: u32,
    ack: u32,
    flags: u8,
}

struct TcpConn {
    generation: usize,
    local_port: u16,
    for_program: bool,
    remote_ip: [u8; 4],
    remote_port: u16,
    next_hop: [u8; 4],
    peer_mac: Option<[u8; 6]>,
    state: ConnState,
    accepted: bool,
    app_closed: bool,

    // Send state.
    snd_una: u32,
    snd_nxt: u32,
    snd_wnd: u16,
    peer_mss: u16,
    fin_queued: bool,
    tx_buf: [u8; TX_BUF_SIZE],
    tx_head: usize,
    tx_len: usize,

    // Receive state (in-order data at rx_head..rx_head+rx_len; OOO bytes sit directly ahead).
    rcv_nxt: u32,
    last_adv_wnd: u16,
    rx_buf: [u8; RX_BUF_SIZE],
    rx_head: usize,
    rx_len: usize,
    ooo: [Option<(u32, u32)>; MAX_OOO],
    ooo_fin: Option<u32>,

    // Transmission & timer flags.
    syn_needed: bool,
    syn_ack_needed: bool,
    ack_needed: bool,
    retransmit_needed: bool,
    probe_needed: bool,
    dup_acks: u8,
    rto: u64,
    rto_at: Option<u64>,
    retries: u8,
    state_timer: Option<u64>,
    /// When it is given up, after `close`.
    close_by: Option<u64>,
}

/// A port that takes connections.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Listener {
    port: u16,
    /// Whether `MOST_FOR_PORT` and `MOST_FOR_PROGRAMS` are for it.
    for_program: bool,
}

/// TCP protocol state: listening ports, active connections, and pending RSTs.
pub struct Tcp {
    secret: [u8; 24],
    next_generation: usize,
    next_ephemeral: u16,
    listeners: [Option<Listener>; MAX_LISTENERS],
    connections: [Option<TcpConn>; MAX_CONNECTIONS],
    rsts: [Option<PendingRst>; MAX_PENDING_RSTS],
    rst_head: usize,
    rst_len: usize,
}

impl Tcp {
    /// Fills `place`. `secret` is for the initial sequence numbers.
    ///
    /// # Safety
    ///
    /// `place` has to be valid for writes.
    pub(crate) unsafe fn write_to(place: *mut Self, secret: [u8; 24]) {
        // Whoever adds a field has to add it below too.
        let _ = |Self {
                     secret: _,
                     next_generation: _,
                     next_ephemeral: _,
                     listeners: _,
                     connections: _,
                     rsts: _,
                     rst_head: _,
                     rst_len: _,
                 }: Self| ();
        let ephemeral_seed = u16::from_le_bytes([secret[0], secret[1]]) % EPHEMERAL_COUNT;
        // SAFETY: these are the parts of what the caller has said is valid.
        unsafe {
            (&raw mut (*place).secret).write(secret);
            (&raw mut (*place).next_generation).write(1);
            (&raw mut (*place).next_ephemeral).write(EPHEMERAL_START + ephemeral_seed);
            (&raw mut (*place).listeners).write([None; MAX_LISTENERS]);
            // One by one, and each is only its tag.
            let connections = (&raw mut (*place).connections).cast::<Option<TcpConn>>();
            for i in 0..MAX_CONNECTIONS {
                connections.add(i).write(None);
            }
            (&raw mut (*place).rsts).write([None; MAX_PENDING_RSTS]);
            (&raw mut (*place).rst_head).write(0);
            (&raw mut (*place).rst_len).write(0);
        }
    }

    /// Aborts all active connections when the local IPv4 address changes or is lost.
    pub fn on_address_change(&mut self) {
        self.rsts = [None; MAX_PENDING_RSTS];
        self.rst_head = 0;
        self.rst_len = 0;
        for slot in &mut self.connections {
            if let Some(conn) = slot {
                conn.enter_closed();
                if conn.can_free() {
                    *slot = None;
                }
            }
        }
    }

    /// Starts listening on `port`. Returns `false` if `port == 0` or no listener slot is free.
    pub fn listen(&mut self, port: u16) -> bool {
        self.is_listening(port) || self.add_listener(port, false)
    }

    /// The same for a program, whose visitors cannot take all connections. Returns `false` also if
    /// something listens there already.
    pub fn listen_for_program(&mut self, port: u16) -> bool {
        !self.is_listening(port) && self.add_listener(port, true)
    }

    fn add_listener(&mut self, port: u16, for_program: bool) -> bool {
        let free = self.listeners.iter_mut().find(|slot| slot.is_none());
        match free {
            Some(slot) if port != 0 => {
                *slot = Some(Listener { port, for_program });
                true
            }
            _ => false,
        }
    }

    /// Ends that, and aborts all connections to the port. Those that were closed already still send what
    /// they have.
    pub fn unlisten(&mut self, port: u16) {
        for slot in &mut self.listeners {
            slot.take_if(|listener| listener.port == port);
        }
        for idx in 0..MAX_CONNECTIONS {
            let conn = self.connections[idx].as_ref();
            if let Some(conn) = conn.filter(|conn| conn.local_port == port && !conn.app_closed) {
                self.abort(encode_handle(idx, conn.generation));
            }
        }
    }

    /// The ports that something listens on.
    pub fn ports(&self) -> impl Iterator<Item = u16> {
        self.listeners
            .iter()
            .flatten()
            .map(|listener| listener.port)
    }

    /// Returns an established (or peer-closed with buffered data) connection to `port` that has
    /// not been returned by `accept` before.
    pub fn accept(&mut self, port: u16) -> Option<Connection> {
        for (idx, slot) in self.connections.iter_mut().enumerate() {
            if let Some(conn) = slot
                && conn.local_port == port
                && !conn.accepted
                && matches!(conn.state, ConnState::Established | ConnState::CloseWait)
            {
                conn.accepted = true;
                return Some(encode_handle(idx, conn.generation));
            }
        }
        None
    }

    /// Whether `accept` would return a connection.
    pub fn is_waiting(&self, port: u16) -> bool {
        self.connections.iter().flatten().any(|conn| {
            conn.local_port == port
                && !conn.accepted
                && matches!(conn.state, ConnState::Established | ConnState::CloseWait)
        })
    }

    /// Initiates an outbound TCP connection (active open) to `(remote_ip, remote_port)`.
    #[allow(clippy::too_many_arguments)]
    pub fn connect(
        &mut self,
        our_ip: [u8; 4],
        remote_ip: [u8; 4],
        remote_port: u16,
        next_hop: [u8; 4],
        peer_mac: Option<[u8; 6]>,
        for_program: bool,
        now: u64,
    ) -> Option<Connection> {
        if remote_port == 0 || !ipv4::is_unicast(remote_ip) || remote_ip == our_ip {
            return None;
        }
        let local_port = self.alloc_ephemeral_port()?;
        let idx = self.alloc_outbound_slot(for_program)?;
        self.acknowledge_last(idx);
        let generation = self.next_generation;
        self.next_generation = self.next_generation.wrapping_add(1).max(1);
        let iss = self.initial_sequence((our_ip, local_port), (remote_ip, remote_port), now);
        self.open_active(
            idx,
            generation,
            local_port,
            for_program,
            remote_ip,
            remote_port,
            next_hop,
            peer_mac,
            iss,
            now,
        );
        Some(encode_handle(idx, generation))
    }

    /// Whether an outbound connection is still completing its TCP handshake.
    pub fn is_connecting(&self, handle: Connection) -> bool {
        self.conn(handle)
            .is_some_and(|conn| matches!(conn.state, ConnState::SynSent | ConnState::SynReceived))
    }

    /// Whether the connection has completed its handshake and is open (or peer-closed with unread
    /// data).
    pub fn is_connected(&self, handle: Connection) -> bool {
        self.conn(handle)
            .is_some_and(|conn| matches!(conn.state, ConnState::Established | ConnState::CloseWait))
    }

    /// The local TCP port bound to this connection.
    pub fn local_port(&self, handle: Connection) -> Option<u16> {
        self.conn(handle).map(|conn| conn.local_port)
    }

    /// Whether `read` would return something, be it only that no more comes.
    pub fn can_read(&self, from: Connection) -> bool {
        self.conn(from).is_none_or(|conn| {
            conn.rx_len > 0
                || !matches!(
                    conn.state,
                    ConnState::SynSent
                        | ConnState::SynReceived
                        | ConnState::Established
                        | ConnState::FinWait1
                        | ConnState::FinWait2
                )
        })
    }

    /// Whether the send buffer has room. That of a connection that is closed or still connecting
    /// has none.
    pub fn has_room(&self, to: Connection) -> bool {
        self.conn(to).is_some_and(|conn| {
            matches!(conn.state, ConnState::Established | ConnState::CloseWait)
                && conn.tx_len < TX_BUF_SIZE
        })
    }

    /// Reads received in-order bytes into `bytes`. Returns `None` if open with no bytes yet, or
    /// `Some(0)` once the peer has closed (or the connection is lost) and all buffered bytes have
    /// been drained.
    pub fn read(&mut self, from: Connection, bytes: &mut [u8]) -> Option<usize> {
        let Some(conn) = self.conn_mut(from) else {
            return Some(0);
        };
        if conn.rx_len > 0 {
            let n = conn.rx_len.min(bytes.len());
            let first = n.min(RX_BUF_SIZE - conn.rx_head);
            bytes[..first].copy_from_slice(&conn.rx_buf[conn.rx_head..conn.rx_head + first]);
            if first < n {
                bytes[first..n].copy_from_slice(&conn.rx_buf[..n - first]);
            }
            conn.rx_head = (conn.rx_head + n) % RX_BUF_SIZE;
            conn.rx_len -= n;

            // Send an immediate window update if we previously advertised a small/zero window and
            // now have meaningful room again.
            let new_wnd = conn.rcv_wnd();
            let threshold = (conn.peer_mss as usize).min(RX_BUF_SIZE / 2) as u16;
            if conn.last_adv_wnd < threshold
                && new_wnd >= threshold
                && matches!(
                    conn.state,
                    ConnState::Established | ConnState::FinWait1 | ConnState::FinWait2
                )
            {
                conn.ack_needed = true;
            }
            return Some(n);
        }
        match conn.state {
            ConnState::SynSent
            | ConnState::SynReceived
            | ConnState::Established
            | ConnState::FinWait1
            | ConnState::FinWait2 => None,
            _ => Some(0),
        }
    }

    /// Whether `to` is an open (or connecting) connection that has not been closed (distinguishes
    /// a full send buffer or in-progress handshake from a closed connection when `write` returns 0).
    pub fn can_write(&self, to: Connection) -> bool {
        let Some((idx, generation)) = decode_handle(to) else {
            return false;
        };
        let Some(conn) = self.connections[idx].as_ref() else {
            return false;
        };
        conn.generation == generation
            && !conn.app_closed
            && matches!(
                conn.state,
                ConnState::SynSent
                    | ConnState::SynReceived
                    | ConnState::Established
                    | ConnState::CloseWait
            )
    }

    /// Queues as many bytes from `bytes` as fit in the send buffer, returning the count accepted.
    pub fn write(&mut self, to: Connection, bytes: &[u8]) -> usize {
        let Some(conn) = self.conn_mut(to) else {
            return 0;
        };
        if !matches!(conn.state, ConnState::Established | ConnState::CloseWait) {
            return 0;
        }
        let room = TX_BUF_SIZE - conn.tx_len;
        let n = bytes.len().min(room);
        if n == 0 {
            return 0;
        }
        let start = (conn.tx_head + conn.tx_len) % TX_BUF_SIZE;
        let first = n.min(TX_BUF_SIZE - start);
        conn.tx_buf[start..start + first].copy_from_slice(&bytes[..first]);
        if first < n {
            conn.tx_buf[..n - first].copy_from_slice(&bytes[first..n]);
        }
        conn.tx_len += n;
        n
    }

    /// Finishes sending any buffered bytes and initiates a graceful TCP close.
    pub fn close(&mut self, connection: Connection) {
        let Some((idx, generation)) = decode_handle(connection) else {
            return;
        };
        let Some(conn) = self.connections[idx].as_mut() else {
            return;
        };
        if conn.generation != generation || conn.app_closed {
            return;
        }
        conn.app_closed = true;
        match conn.state {
            ConnState::SynSent => {
                conn.enter_closed();
                self.connections[idx] = None;
            }
            ConnState::Established => {
                conn.fin_queued = true;
                conn.state = ConnState::FinWait1;
            }
            ConnState::CloseWait => {
                conn.fin_queued = true;
                conn.state = ConnState::LastAck;
            }
            ConnState::Closed => {
                self.connections[idx] = None;
            }
            _ => {}
        }
    }

    /// Advances all connection timers and frees expired/completed slots.
    pub fn advance_time(&mut self, now: u64) {
        for slot in &mut self.connections {
            if let Some(conn) = slot {
                conn.advance_time(now);
                if conn.can_free() {
                    *slot = None;
                }
            }
        }
    }

    /// Transmits pending RSTs, SYNs, SYN-ACKs, retransmissions, new data, FINs, and pure ACKs.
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

        // 1. Pending RSTs.
        while self.rst_len > 0 {
            let rst = self.rsts[self.rst_head].unwrap();
            let Some(len) = write_segment(
                tx_buf,
                rst.dst_mac,
                own_mac,
                our_ip,
                rst.dst_ip,
                *ip_id,
                rst.src_port,
                rst.dst_port,
                rst.seq,
                rst.ack,
                rst.flags,
                0,
                None,
                &[],
            ) else {
                return;
            };
            if !link.send(&tx_buf[..len]) {
                return;
            }
            *ip_id = ip_id.wrapping_add(1);
            self.rsts[self.rst_head] = None;
            self.rst_head = (self.rst_head + 1) % MAX_PENDING_RSTS;
            self.rst_len -= 1;
        }

        // 2. Active connections.
        let mut scratch = [0u8; MSS as usize];
        for slot in &mut self.connections {
            let Some(conn) = slot else {
                continue;
            };
            if !flush_conn(
                conn,
                link,
                tx_buf,
                &mut scratch,
                arp,
                own_mac,
                our_ip,
                ip_id,
                now,
            ) {
                return;
            }
        }
    }

    /// Earliest future timestamp at which `poll` must be called again for TCP timers.
    pub fn next_timer(&self, now: u64) -> Option<u64> {
        self.connections
            .iter()
            .flatten()
            .filter_map(|conn| conn.next_timer(now))
            .min()
    }

    fn conn(&self, handle: Connection) -> Option<&TcpConn> {
        let (idx, generation) = decode_handle(handle)?;
        let conn = self.connections[idx].as_ref()?;
        (conn.generation == generation && !conn.app_closed).then_some(conn)
    }

    fn conn_mut(&mut self, handle: Connection) -> Option<&mut TcpConn> {
        let (idx, generation) = decode_handle(handle)?;
        let conn = self.connections[idx].as_mut()?;
        (conn.generation == generation && !conn.app_closed).then_some(conn)
    }

    fn enqueue_rst(&mut self, rst: PendingRst) {
        if self.rst_len == MAX_PENDING_RSTS {
            return;
        }
        let tail = (self.rst_head + self.rst_len) % MAX_PENDING_RSTS;
        self.rsts[tail] = Some(rst);
        self.rst_len += 1;
    }

    /// As RFC 6528 has it: a clock of 4 us, from a start that is different for every pair of ends and
    /// that nobody can tell without the secret, whatever other connections they have seen.
    fn initial_sequence(&self, here: ([u8; 4], u16), there: ([u8; 4], u16), now: u64) -> u32 {
        let mut hash = Sha256::new();
        hash.add(&self.secret);
        for (address, port) in [here, there] {
            hash.add(&address);
            hash.add(&port.to_be_bytes());
        }
        let start = u32::from_be_bytes(*hash.finish().first_chunk().unwrap());
        start.wrapping_add((now / 4) as u32)
    }
}

fn encode_handle(idx: usize, generation: usize) -> Connection {
    Connection((generation << 8) | idx)
}

fn decode_handle(handle: Connection) -> Option<(usize, usize)> {
    let idx = handle.0 & 0xff;
    let generation = handle.0 >> 8;
    (idx < MAX_CONNECTIONS && generation != 0).then_some((idx, generation))
}
