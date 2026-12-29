//! TCP (RFC 9293) over IPv4: passive open (`listen`/`accept`), full-duplex streaming with
//! sliding windows, out-of-order reassembly, RTO retransmission, fast retransmit, zero-window
//! probing, and graceful/reset teardown. No heap allocation.

use password::Sha256;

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
const OPT_END: u8 = 0;
const OPT_NOP: u8 = 1;
const OPT_MSS: u8 = 2;

/// A validated incoming TCP segment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Segment<'a> {
    pub src_port: u16,
    pub dst_port: u16,
    pub seq: u32,
    pub ack: u32,
    pub flags: u8,
    pub window: u16,
    pub mss: Option<u16>,
    pub payload: &'a [u8],
}

impl<'a> Segment<'a> {
    /// Parses and validates a TCP segment from an IPv4 payload (header bounds and checksum).
    pub fn parse(src_ip: [u8; 4], dst_ip: [u8; 4], bytes: &'a [u8]) -> Option<Self> {
        if bytes.len() < HEADER_LEN {
            return None;
        }
        let data_offset = usize::from(bytes[12] >> 4) * 4;
        if data_offset < HEADER_LEN || data_offset > bytes.len() {
            return None;
        }
        let tcp_len = u16::try_from(bytes.len()).ok()?;
        let mut sum = Checksum::new();
        sum.add_ipv4_pseudo_header(src_ip, dst_ip, ipv4::PROTO_TCP, tcp_len);
        sum.add_bytes(bytes);
        if sum.finish() != 0 {
            return None;
        }

        let mss = parse_mss_option(&bytes[HEADER_LEN..data_offset]);
        Some(Self {
            src_port: u16::from_be_bytes([bytes[0], bytes[1]]),
            dst_port: u16::from_be_bytes([bytes[2], bytes[3]]),
            seq: u32::from_be_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]),
            ack: u32::from_be_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]),
            flags: bytes[13],
            window: u16::from_be_bytes([bytes[14], bytes[15]]),
            mss,
            payload: &bytes[data_offset..],
        })
    }

    /// Sequence space consumed by this segment (payload + SYN + FIN).
    pub fn seg_len(&self) -> u32 {
        (self.payload.len() as u32)
            .wrapping_add(u32::from(self.flags & FLAG_SYN != 0))
            .wrapping_add(u32::from(self.flags & FLAG_FIN != 0))
    }
}

fn parse_mss_option(options: &[u8]) -> Option<u16> {
    let mut at = 0;
    while at < options.len() {
        match options[at] {
            OPT_END => break,
            OPT_NOP => at += 1,
            code => {
                if at + 2 > options.len() {
                    break;
                }
                let len = usize::from(options[at + 1]);
                if len < 2 || at + len > options.len() {
                    break;
                }
                if code == OPT_MSS && len == 4 {
                    return Some(u16::from_be_bytes([options[at + 2], options[at + 3]]));
                }
                at += len;
            }
        }
    }
    None
}

/// Writes an Ethernet + IPv4 + TCP segment into `buf` and returns its total frame length.
#[allow(clippy::too_many_arguments)]
pub fn write_segment(
    buf: &mut [u8],
    dst_mac: [u8; 6],
    src_mac: [u8; 6],
    src_ip: [u8; 4],
    dst_ip: [u8; 4],
    ip_id: u16,
    src_port: u16,
    dst_port: u16,
    seq: u32,
    ack: u32,
    flags: u8,
    window: u16,
    mss_option: Option<u16>,
    payload: &[u8],
) -> Option<usize> {
    let hdr_len = HEADER_LEN + if mss_option.is_some() { 4 } else { 0 };
    let tcp_len = hdr_len.checked_add(payload.len())?;
    let tcp_len_u16 = u16::try_from(tcp_len).ok()?;
    let ip_payload = ipv4::write_frame(
        buf,
        dst_mac,
        src_mac,
        src_ip,
        dst_ip,
        ipv4::PROTO_TCP,
        ip_id,
        tcp_len,
    )?;
    ip_payload[0..2].copy_from_slice(&src_port.to_be_bytes());
    ip_payload[2..4].copy_from_slice(&dst_port.to_be_bytes());
    ip_payload[4..8].copy_from_slice(&seq.to_be_bytes());
    ip_payload[8..12].copy_from_slice(&ack.to_be_bytes());
    ip_payload[12] = ((hdr_len / 4) as u8) << 4;
    ip_payload[13] = flags;
    ip_payload[14..16].copy_from_slice(&window.to_be_bytes());
    ip_payload[16..18].copy_from_slice(&[0, 0]);
    ip_payload[18..20].copy_from_slice(&[0, 0]);
    if let Some(mss) = mss_option {
        let [hi, lo] = mss.to_be_bytes();
        ip_payload[20..24].copy_from_slice(&[OPT_MSS, 4, hi, lo]);
    }
    ip_payload[hdr_len..tcp_len].copy_from_slice(payload);

    let mut sum = Checksum::new();
    sum.add_ipv4_pseudo_header(src_ip, dst_ip, ipv4::PROTO_TCP, tcp_len_u16);
    sum.add_bytes(&ip_payload[..tcp_len]);
    let checksum = sum.finish();
    ip_payload[16..18].copy_from_slice(&checksum.to_be_bytes());
    Some(ethernet::HEADER_LEN + ipv4::HEADER_LEN + tcp_len)
}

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
    peer_mac: [u8; 6],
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

impl TcpConn {
    #[allow(clippy::too_many_arguments)]
    fn new_syn_received(
        generation: usize,
        Listener {
            port: local_port,
            for_program,
        }: Listener,
        remote_ip: [u8; 4],
        remote_port: u16,
        peer_mac: [u8; 6],
        iss: u32,
        irs: u32,
        peer_mss: u16,
    ) -> Self {
        Self {
            generation,
            local_port,
            for_program,
            remote_ip,
            remote_port,
            peer_mac,
            state: ConnState::SynReceived,
            accepted: false,
            app_closed: false,
            snd_una: iss,
            snd_nxt: iss,
            snd_wnd: 0,
            peer_mss: peer_mss.clamp(DEFAULT_PEER_MSS, MSS),
            fin_queued: false,
            tx_buf: [0; TX_BUF_SIZE],
            tx_head: 0,
            tx_len: 0,
            rcv_nxt: irs.wrapping_add(1),
            last_adv_wnd: RX_BUF_SIZE as u16,
            rx_buf: [0; RX_BUF_SIZE],
            rx_head: 0,
            rx_len: 0,
            ooo: [None; MAX_OOO],
            ooo_fin: None,
            syn_ack_needed: true,
            ack_needed: false,
            retransmit_needed: false,
            probe_needed: false,
            dup_acks: 0,
            rto: INITIAL_RTO,
            rto_at: None,
            retries: 0,
            state_timer: None,
            close_by: None,
        }
    }

    fn rcv_wnd(&self) -> u16 {
        (RX_BUF_SIZE - self.rx_len) as u16
    }

    /// Sequence number of the FIN byte when `fin_queued` is true.
    fn fin_seq(&self) -> u32 {
        self.snd_una.wrapping_add(self.tx_len as u32)
    }

    /// Whether the connection has unacknowledged data, SYN, or FIN in flight.
    fn has_in_flight(&self) -> bool {
        self.snd_nxt != self.snd_una
    }

    /// Whether this slot can be reclaimed and reused for a new connection.
    fn can_free(&self) -> bool {
        self.state == ConnState::Closed && (self.app_closed || !self.accepted)
    }

    /// Whether it was closed here, and still has to get that and what was written before to the peer.
    fn is_closing(&self) -> bool {
        matches!(
            self.state,
            ConnState::FinWait1 | ConnState::Closing | ConnState::LastAck
        )
    }

    /// When it would end by itself, if the peer has all that was sent and nothing is lost with it.
    fn finished(&self) -> Option<u64> {
        matches!(self.state, ConnState::TimeWait | ConnState::FinWait2)
            .then(|| self.state_timer.unwrap_or(0))
    }

    fn start_or_refresh_rto(&mut self, now: u64) {
        self.rto_at = Some(now.saturating_add(self.rto));
    }

    fn clear_rto(&mut self) {
        self.rto = INITIAL_RTO;
        self.rto_at = None;
        self.retries = 0;
        self.retransmit_needed = false;
        self.probe_needed = false;
    }

    fn enter_time_wait(&mut self, now: u64) {
        self.state = ConnState::TimeWait;
        self.clear_rto();
        self.state_timer = Some(now.saturating_add(TIME_WAIT_DURATION));
    }

    fn enter_closed(&mut self) {
        self.state = ConnState::Closed;
        self.fin_queued = false;
        self.tx_len = 0;
        self.syn_ack_needed = false;
        self.ack_needed = false;
        self.clear_rto();
        self.state_timer = None;
    }

    fn copy_tx_slice(&self, offset: usize, dst: &mut [u8]) {
        let len = dst.len();
        let start = (self.tx_head + offset) % TX_BUF_SIZE;
        let first = len.min(TX_BUF_SIZE - start);
        dst[..first].copy_from_slice(&self.tx_buf[start..start + first]);
        if first < len {
            dst[first..].copy_from_slice(&self.tx_buf[..len - first]);
        }
    }

    fn write_rx_at(&mut self, offset: usize, src: &[u8]) {
        let start = (self.rx_head + self.rx_len + offset) % RX_BUF_SIZE;
        let first = src.len().min(RX_BUF_SIZE - start);
        self.rx_buf[start..start + first].copy_from_slice(&src[..first]);
        if first < src.len() {
            self.rx_buf[..src.len() - first].copy_from_slice(&src[first..]);
        }
    }

    fn record_ooo(&mut self, mut start: u32, mut end: u32) -> bool {
        // Merge with any overlapping or adjacent intervals.
        loop {
            let mut merged = false;
            for slot in &mut self.ooo {
                if let Some((a, b)) = *slot
                    && seq_le(start, b)
                    && seq_le(a, end)
                {
                    if seq_lt(a, start) {
                        start = a;
                    }
                    if seq_gt(b, end) {
                        end = b;
                    }
                    *slot = None;
                    merged = true;
                }
            }
            if !merged {
                break;
            }
        }
        if let Some(slot) = self.ooo.iter_mut().find(|slot| slot.is_none()) {
            *slot = Some((start, end));
            true
        } else {
            false
        }
    }

    fn drain_contiguous_ooo(&mut self) {
        loop {
            let mut advanced = false;
            for slot in &mut self.ooo {
                if let Some((a, b)) = *slot
                    && seq_le(a, self.rcv_nxt)
                {
                    *slot = None;
                    if seq_gt(b, self.rcv_nxt) {
                        let gain = b.wrapping_sub(self.rcv_nxt) as usize;
                        self.rx_len += gain;
                        self.rcv_nxt = b;
                        advanced = true;
                    }
                }
            }
            if !advanced {
                break;
            }
        }
    }

    fn receive_data_and_fin(&mut self, seg: &Segment<'_>, now: u64) {
        let wnd = u32::from(self.rcv_wnd());
        let win_end = self.rcv_nxt.wrapping_add(wnd);
        let seg_start = seg.seq;
        let seg_end = seg.seq.wrapping_add(seg.payload.len() as u32);
        let has_fin = seg.flags & FLAG_FIN != 0;

        // Check if segment lies completely outside our receive window.
        let data_in_window = if seg.payload.is_empty() {
            seq_ge(seg_start, self.rcv_nxt) && seq_le(seg_start, win_end)
        } else {
            seq_lt(seg_start, win_end) && seq_gt(seg_end, self.rcv_nxt)
        };

        if !data_in_window {
            // Duplicate / old segment or zero-window probe: respond with ACK.
            if !seg.payload.is_empty() || has_fin {
                self.ack_needed = true;
            }
            return;
        }

        let mut fin_accepted = has_fin && seq_le(seg_end, win_end);
        if !seg.payload.is_empty() {
            let trim_start = if seq_lt(seg_start, self.rcv_nxt) {
                self.rcv_nxt
            } else {
                seg_start
            };
            let trim_end = if seq_gt(seg_end, win_end) {
                fin_accepted = false;
                win_end
            } else {
                seg_end
            };

            if seq_lt(trim_start, trim_end) {
                let src_off = trim_start.wrapping_sub(seg_start) as usize;
                let len = trim_end.wrapping_sub(trim_start) as usize;
                let dst_off = trim_start.wrapping_sub(self.rcv_nxt) as usize;
                let slice = &seg.payload[src_off..src_off + len];

                if dst_off == 0 {
                    self.write_rx_at(0, slice);
                    self.rx_len += len;
                    self.rcv_nxt = trim_end;
                    self.drain_contiguous_ooo();
                } else if self.record_ooo(trim_start, trim_end) {
                    self.write_rx_at(dst_off, slice);
                }
            }
            // ACK every received data segment (including duplicates and OOO for fast retransmit).
            self.ack_needed = true;
        }

        if fin_accepted && seq_ge(seg_end, self.rcv_nxt) {
            self.ooo_fin = Some(seg_end);
            self.ack_needed = true;
        }

        // Consume FIN once rcv_nxt catches up to it.
        if self.ooo_fin == Some(self.rcv_nxt) {
            self.ooo_fin = None;
            self.rcv_nxt = self.rcv_nxt.wrapping_add(1);
            self.ack_needed = true;
            match self.state {
                ConnState::Established => {
                    self.state = ConnState::CloseWait;
                }
                ConnState::FinWait1 => {
                    self.state = ConnState::Closing;
                }
                ConnState::FinWait2 => {
                    self.enter_time_wait(now);
                }
                _ => {}
            }
        }
    }

    fn handle_ack(&mut self, seg: &Segment<'_>, now: u64) -> bool {
        // Ignore ACKs for data we have not sent yet.
        if seq_gt(seg.ack, self.snd_nxt) {
            self.ack_needed = true;
            return false;
        }

        if seq_gt(seg.ack, self.snd_una) {
            let mut acked = seg.ack.wrapping_sub(self.snd_una) as usize;
            let data_acked = acked.min(self.tx_len);
            self.tx_head = (self.tx_head + data_acked) % TX_BUF_SIZE;
            self.tx_len -= data_acked;
            acked -= data_acked;

            let mut fin_acked = false;
            if acked > 0 && self.fin_queued {
                self.fin_queued = false;
                fin_acked = true;
            }
            self.snd_una = seg.ack;
            self.snd_wnd = seg.window;
            self.dup_acks = 0;
            self.retries = 0;
            self.rto = INITIAL_RTO;
            self.retransmit_needed = false;
            self.probe_needed = false;

            if fin_acked {
                match self.state {
                    ConnState::FinWait1 => {
                        self.state = ConnState::FinWait2;
                        self.clear_rto();
                        self.state_timer = Some(now.saturating_add(FIN_WAIT_2_TIMEOUT));
                    }
                    ConnState::Closing => {
                        self.enter_time_wait(now);
                    }
                    ConnState::LastAck => {
                        self.enter_closed();
                    }
                    _ => {}
                }
            } else if self.has_in_flight() {
                self.start_or_refresh_rto(now);
            } else {
                self.clear_rto();
                // If unsent data remains and peer window is 0, arm zero-window probe timer.
                if (self.tx_len > 0 || self.fin_queued) && self.snd_wnd == 0 {
                    self.start_or_refresh_rto(now);
                }
            }
        } else if seg.ack == self.snd_una {
            let old_wnd = self.snd_wnd;
            self.snd_wnd = seg.window;
            // Pure duplicate ACK detection for fast retransmit (RFC 5681).
            if seg.payload.is_empty()
                && seg.flags & (FLAG_SYN | FLAG_FIN) == 0
                && seg.window == old_wnd
                && self.has_in_flight()
            {
                self.dup_acks = self.dup_acks.saturating_add(1);
                if self.dup_acks == 3 {
                    self.retransmit_needed = true;
                    self.start_or_refresh_rto(now);
                }
            } else if old_wnd == 0 && seg.window > 0 {
                if self.has_in_flight() {
                    // A zero-window probe byte was dropped by the peer while its window was closed;
                    // resend it right away now that the window opened.
                    self.retransmit_needed = true;
                    self.rto = INITIAL_RTO;
                    self.retries = 0;
                    self.start_or_refresh_rto(now);
                } else {
                    self.clear_rto();
                }
            }
        }
        true
    }

    fn advance_time(&mut self, now: u64) {
        if self.is_closing() {
            let by = self
                .close_by
                .get_or_insert(now.saturating_add(CLOSE_TIMEOUT));
            if now >= *by {
                self.enter_closed();
                return;
            }
        }

        if let Some(deadline) = self.state_timer
            && now >= deadline
        {
            match self.state {
                ConnState::TimeWait | ConnState::FinWait2 => {
                    self.enter_closed();
                    return;
                }
                _ => self.state_timer = None,
            }
        }

        if let Some(deadline) = self.rto_at
            && now >= deadline
        {
            if self.retries >= MAX_RETRIES {
                self.enter_closed();
                return;
            }
            self.retries += 1;
            self.rto = (self.rto.saturating_mul(2)).min(MAX_RTO);
            self.rto_at = Some(now.saturating_add(self.rto));
            match self.state {
                ConnState::SynReceived => {
                    self.syn_ack_needed = true;
                }
                ConnState::Established
                | ConnState::CloseWait
                | ConnState::FinWait1
                | ConnState::Closing
                | ConnState::LastAck => {
                    if self.has_in_flight() {
                        self.retransmit_needed = true;
                    } else if (self.tx_len > 0 || self.fin_queued) && self.snd_wnd == 0 {
                        self.probe_needed = true;
                    }
                }
                _ => {
                    self.rto_at = None;
                }
            }
        }
    }

    fn next_timer(&self, now: u64) -> Option<u64> {
        let close_by = self.close_by.filter(|_| self.is_closing());
        [self.rto_at, self.state_timer, close_by]
            .into_iter()
            .flatten()
            .filter(|&t| t > now)
            .min()
    }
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
                     listeners: _,
                     connections: _,
                     rsts: _,
                     rst_head: _,
                     rst_len: _,
                 }: Self| ();
        // SAFETY: these are the parts of what the caller has said is valid.
        unsafe {
            (&raw mut (*place).secret).write(secret);
            (&raw mut (*place).next_generation).write(1);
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

    /// Whether `read` would return something, be it only that no more comes.
    pub fn can_read(&self, from: Connection) -> bool {
        self.conn(from).is_none_or(|conn| {
            conn.rx_len > 0
                || !matches!(
                    conn.state,
                    ConnState::Established | ConnState::FinWait1 | ConnState::FinWait2
                )
        })
    }

    /// Whether the send buffer has room. That of a connection that is closed has none.
    pub fn has_room(&self, to: Connection) -> bool {
        self.can_write(to)
            && self
                .conn(to)
                .is_some_and(|conn| conn.tx_len < TX_BUF_SIZE)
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
            ConnState::Established | ConnState::FinWait1 | ConnState::FinWait2 => None,
            _ => Some(0),
        }
    }

    /// Whether `to` is an open connection that can still accept outgoing bytes (even if its send
    /// buffer is temporarily full).
    pub fn can_write(&self, to: Connection) -> bool {
        let Some((idx, generation)) = decode_handle(to) else {
            return false;
        };
        let Some(conn) = self.connections[idx].as_ref() else {
            return false;
        };
        conn.generation == generation
            && !conn.app_closed
            && matches!(conn.state, ConnState::Established | ConnState::CloseWait)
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

    /// Ends a connection at once, so that the peer sees that something is missing.
    pub fn abort(&mut self, connection: Connection) {
        let Some(conn) = self.conn(connection) else {
            return;
        };
        let rst = (conn.state != ConnState::Closed).then_some(PendingRst {
            dst_mac: conn.peer_mac,
            dst_ip: conn.remote_ip,
            src_port: conn.local_port,
            dst_port: conn.remote_port,
            seq: conn.snd_nxt,
            ack: conn.rcv_nxt,
            flags: FLAG_RST | FLAG_ACK,
        });
        // If there is no room for it, the next segment from the peer gets one.
        if let Some(rst) = rst {
            self.enqueue_rst(rst);
        }
        if let Some((idx, _)) = decode_handle(connection) {
            self.connections[idx] = None;
        }
    }

    /// The address and port of the peer.
    pub fn peer(&self, of: Connection) -> Option<([u8; 4], u16)> {
        self.conn(of).map(|conn| (conn.remote_ip, conn.remote_port))
    }

    /// Handles an incoming validated IPv4 TCP segment addressed to our local IP.
    pub fn receive(
        &mut self,
        src_mac: [u8; 6],
        src_ip: [u8; 4],
        dst_ip: [u8; 4],
        payload: &[u8],
        now: u64,
    ) {
        let Some(seg) = Segment::parse(src_ip, dst_ip, payload) else {
            return;
        };

        // 1. Match an existing connection by 4-tuple (dst_port, src_ip, src_port).
        let existing = self.connections.iter().position(|slot| {
            slot.as_ref().is_some_and(|c| {
                c.state != ConnState::Closed
                    && c.local_port == seg.dst_port
                    && c.remote_ip == src_ip
                    && c.remote_port == seg.src_port
            })
        });

        if let Some(idx) = existing {
            // Allow a fresh SYN to supersede a TIME_WAIT connection (RFC 9293).
            if self.connections[idx].as_ref().unwrap().state == ConnState::TimeWait
                && seg.flags & (FLAG_SYN | FLAG_ACK | FLAG_RST) == FLAG_SYN
                && seq_gt(seg.seq, self.connections[idx].as_ref().unwrap().rcv_nxt)
                && let Some(listener) = self.listener(seg.dst_port)
            {
                self.connections[idx] = None;
                self.open_passive(idx, listener, src_mac, src_ip, dst_ip, &seg, now);
                return;
            }

            let rst = self.handle_existing(idx, src_mac, src_ip, &seg, now);
            if let Some(rst) = rst {
                self.enqueue_rst(rst);
            }
            if self.connections[idx].as_ref().is_some_and(TcpConn::can_free) {
                self.connections[idx] = None;
            }
            return;
        }

        // 2. No matching connection: check for passive open (SYN without ACK/RST) on a listener.
        if seg.flags & FLAG_RST != 0 {
            return;
        }
        if seg.flags & FLAG_ACK != 0 {
            self.enqueue_rst(PendingRst {
                dst_mac: src_mac,
                dst_ip: src_ip,
                src_port: seg.dst_port,
                dst_port: seg.src_port,
                seq: seg.ack,
                ack: 0,
                flags: FLAG_RST,
            });
            return;
        }
        if seg.flags & FLAG_SYN != 0
            && let Some(listener) = self.listener(seg.dst_port)
        {
            // Without a place for it, the peer tries again by itself.
            if let Some(idx) = self.alloc_slot(listener) {
                self.acknowledge_last(idx);
                self.open_passive(idx, listener, src_mac, src_ip, dst_ip, &seg, now);
            }
            return;
        }

        // Closed port (or non-SYN without ACK): respond with RST|ACK.
        self.enqueue_rst(PendingRst {
            dst_mac: src_mac,
            dst_ip: src_ip,
            src_port: seg.dst_port,
            dst_port: seg.src_port,
            seq: 0,
            ack: seg.seq.wrapping_add(seg.seg_len()),
            flags: FLAG_RST | FLAG_ACK,
        });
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

    /// Transmits pending RSTs, SYN-ACKs, retransmissions, new data, FINs, and pure ACKs.
    pub fn flush(
        &mut self,
        link: &mut impl Link,
        tx_buf: &mut [u8],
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
            if !flush_conn(conn, link, tx_buf, &mut scratch, own_mac, our_ip, ip_id, now) {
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

    pub fn is_listening(&self, port: u16) -> bool {
        self.listener(port).is_some()
    }

    fn listener(&self, port: u16) -> Option<Listener> {
        let mut all = self.listeners.iter().flatten();
        all.find(|listener| listener.port == port).copied()
    }

    /// A place for a connection to this port. If its limit is reached, or all are taken, that is one of
    /// those that count and have finished.
    fn alloc_slot(&self, to: Listener) -> Option<usize> {
        let count = |is_one: &dyn Fn(&TcpConn) -> bool| {
            self.connections
                .iter()
                .flatten()
                .filter(|conn| is_one(conn))
                .count()
        };
        if to.for_program {
            let same_port = |conn: &TcpConn| conn.local_port == to.port;
            let same_kind = |conn: &TcpConn| conn.for_program;
            if count(&same_port) >= MOST_FOR_PORT {
                return self.oldest_finished(same_port);
            }
            if count(&same_kind) >= MOST_FOR_PROGRAMS {
                return self.oldest_finished(same_kind);
            }
        }
        let free = self.connections.iter().position(Option::is_none);
        free.or_else(|| self.oldest_finished(|_| true))
    }

    /// Before the place is given to another. Else a peer that has just closed would send that again, and
    /// get a reset.
    fn acknowledge_last(&mut self, idx: usize) {
        let conn = self.connections[idx].as_ref();
        let ack = conn
            .filter(|conn| conn.ack_needed)
            .map(|conn| PendingRst {
                dst_mac: conn.peer_mac,
                dst_ip: conn.remote_ip,
                src_port: conn.local_port,
                dst_port: conn.remote_port,
                seq: conn.snd_nxt,
                ack: conn.rcv_nxt,
                flags: FLAG_ACK,
            });
        if let Some(ack) = ack {
            self.enqueue_rst(ack);
        }
    }

    fn oldest_finished(&self, is_one: impl Fn(&TcpConn) -> bool) -> Option<usize> {
        let connections = self.connections.iter().enumerate();
        connections
            .filter_map(|(idx, slot)| {
                let conn = slot.as_ref().filter(|conn| is_one(conn))?;
                // First those where the peer has closed too.
                Some((conn.state != ConnState::TimeWait, conn.finished()?, idx))
            })
            .min()
            .map(|(_, _, idx)| idx)
    }

    /// Not a part of its callers, as the connection is on the stack before it is in its place.
    #[allow(clippy::too_many_arguments)]
    #[inline(never)]
    fn open_passive(
        &mut self,
        idx: usize,
        listener: Listener,
        src_mac: [u8; 6],
        src_ip: [u8; 4],
        dst_ip: [u8; 4],
        seg: &Segment<'_>,
        now: u64,
    ) {
        let generation = self.next_generation;
        self.next_generation = self.next_generation.wrapping_add(1).max(1);
        let iss = self.initial_sequence((dst_ip, seg.dst_port), (src_ip, seg.src_port), now);
        let peer_mss = seg.mss.unwrap_or(DEFAULT_PEER_MSS);
        let mut conn = TcpConn::new_syn_received(
            generation,
            listener,
            src_ip,
            seg.src_port,
            src_mac,
            iss,
            seg.seq,
            peer_mss,
        );
        conn.snd_wnd = seg.window;
        self.connections[idx] = Some(conn);
    }

    fn handle_existing(
        &mut self,
        idx: usize,
        src_mac: [u8; 6],
        src_ip: [u8; 4],
        seg: &Segment<'_>,
        now: u64,
    ) -> Option<PendingRst> {
        let conn = self.connections[idx].as_mut().unwrap();
        conn.peer_mac = src_mac;

        // 1. Handle RST (validate sequence number falls in receive window).
        if seg.flags & FLAG_RST != 0 {
            let win_end = conn.rcv_nxt.wrapping_add(u32::from(conn.rcv_wnd()));
            if seq_ge(seg.seq, conn.rcv_nxt) && seq_le(seg.seq, win_end) {
                conn.enter_closed();
            }
            return None;
        }

        // 2. State-specific handling.
        match conn.state {
            ConnState::SynReceived => {
                // Duplicate SYN from peer -> resend SYN-ACK.
                if seg.flags & FLAG_SYN != 0 && seg.flags & FLAG_ACK == 0 {
                    if seg.seq.wrapping_add(1) == conn.rcv_nxt {
                        conn.syn_ack_needed = true;
                    }
                    return None;
                }
                if seg.flags & FLAG_ACK == 0 {
                    return None;
                }
                let expected_ack = conn.snd_una.wrapping_add(1);
                if seg.ack != expected_ack {
                    return Some(PendingRst {
                        dst_mac: src_mac,
                        dst_ip: src_ip,
                        src_port: seg.dst_port,
                        dst_port: seg.src_port,
                        seq: seg.ack,
                        ack: 0,
                        flags: FLAG_RST,
                    });
                }
                // Handshake complete!
                conn.snd_una = expected_ack;
                conn.snd_nxt = expected_ack;
                conn.snd_wnd = seg.window;
                conn.syn_ack_needed = false;
                conn.clear_rto();
                conn.state = ConnState::Established;
                // Process any payload or FIN carried on the completing ACK.
                if !seg.payload.is_empty() || seg.flags & FLAG_FIN != 0 {
                    conn.receive_data_and_fin(seg, now);
                }
                None
            }
            ConnState::TimeWait => {
                // Re-ACK any duplicate FIN or in-window segment and refresh TIME_WAIT.
                if seg.flags & FLAG_FIN != 0 || !seg.payload.is_empty() {
                    conn.ack_needed = true;
                    conn.state_timer = Some(now.saturating_add(TIME_WAIT_DURATION));
                }
                None
            }
            ConnState::Established
            | ConnState::CloseWait
            | ConnState::FinWait1
            | ConnState::FinWait2
            | ConnState::Closing
            | ConnState::LastAck => {
                // Unexpected SYN inside an open connection -> challenge ACK (RFC 5961).
                if seg.flags & FLAG_SYN != 0 {
                    conn.ack_needed = true;
                    return None;
                }
                if seg.flags & FLAG_ACK == 0 {
                    return None;
                }
                if !conn.handle_ack(seg, now) {
                    return None;
                }
                if matches!(
                    conn.state,
                    ConnState::Established | ConnState::FinWait1 | ConnState::FinWait2
                ) {
                    conn.receive_data_and_fin(seg, now);
                }
                None
            }
            ConnState::Closed => None,
        }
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

/// Flushes all pending segments for a single connection. Returns `false` if `link.send` ran out of
/// room.
#[allow(clippy::too_many_arguments)]
fn flush_conn(
    conn: &mut TcpConn,
    link: &mut impl Link,
    tx_buf: &mut [u8],
    scratch: &mut [u8; MSS as usize],
    own_mac: [u8; 6],
    our_ip: [u8; 4],
    ip_id: &mut u16,
    now: u64,
) -> bool {
    // 1. SYN-ACK (initial or retransmit).
    if conn.state == ConnState::SynReceived && conn.syn_ack_needed {
        let wnd = conn.rcv_wnd();
        let Some(len) = write_segment(
            tx_buf,
            conn.peer_mac,
            own_mac,
            our_ip,
            conn.remote_ip,
            *ip_id,
            conn.local_port,
            conn.remote_port,
            conn.snd_una,
            conn.rcv_nxt,
            FLAG_SYN | FLAG_ACK,
            wnd,
            Some(MSS),
            &[],
        ) else {
            return true;
        };
        if !link.send(&tx_buf[..len]) {
            return false;
        }
        *ip_id = ip_id.wrapping_add(1);
        conn.syn_ack_needed = false;
        conn.last_adv_wnd = wnd;
        conn.snd_nxt = conn.snd_una.wrapping_add(1);
        if conn.rto_at.is_none() {
            conn.start_or_refresh_rto(now);
        }
        return true;
    }

    // 2. Retransmit the oldest unacknowledged segment (RTO or 3 dup-ACK fast retransmit).
    if conn.retransmit_needed && conn.has_in_flight() {
        let in_flight_seq = conn.snd_nxt.wrapping_sub(conn.snd_una) as usize;
        let data_len = conn
            .tx_len
            .min(in_flight_seq)
            .min(usize::from(conn.peer_mss));
        let send_fin = conn.fin_queued
            && data_len == conn.tx_len
            && seq_gt(conn.snd_nxt, conn.fin_seq());
        let mut flags = FLAG_ACK;
        if data_len > 0 && data_len == conn.tx_len {
            flags |= FLAG_PSH;
        }
        if send_fin {
            flags |= FLAG_FIN;
        }
        conn.copy_tx_slice(0, &mut scratch[..data_len]);
        let wnd = conn.rcv_wnd();
        let Some(len) = write_segment(
            tx_buf,
            conn.peer_mac,
            own_mac,
            our_ip,
            conn.remote_ip,
            *ip_id,
            conn.local_port,
            conn.remote_port,
            conn.snd_una,
            conn.rcv_nxt,
            flags,
            wnd,
            None,
            &scratch[..data_len],
        ) else {
            return true;
        };
        if !link.send(&tx_buf[..len]) {
            return false;
        }
        *ip_id = ip_id.wrapping_add(1);
        conn.retransmit_needed = false;
        conn.ack_needed = false;
        conn.last_adv_wnd = wnd;
    }

    // 3. Zero-window probe (1 byte of unsent data when peer window is 0).
    if conn.probe_needed && !conn.has_in_flight() && conn.snd_wnd == 0 && conn.tx_len > 0 {
        conn.copy_tx_slice(0, &mut scratch[..1]);
        let wnd = conn.rcv_wnd();
        let Some(len) = write_segment(
            tx_buf,
            conn.peer_mac,
            own_mac,
            our_ip,
            conn.remote_ip,
            *ip_id,
            conn.local_port,
            conn.remote_port,
            conn.snd_una,
            conn.rcv_nxt,
            FLAG_ACK,
            wnd,
            None,
            &scratch[..1],
        ) else {
            return true;
        };
        if !link.send(&tx_buf[..len]) {
            return false;
        }
        *ip_id = ip_id.wrapping_add(1);
        conn.probe_needed = false;
        conn.ack_needed = false;
        conn.last_adv_wnd = wnd;
        // Advance snd_nxt by 1 so an ACK for the probed byte is accepted properly.
        conn.snd_nxt = conn.snd_una.wrapping_add(1);
    }

    // 4. Send new data (and FIN once all buffered data is sent) within the peer's window.
    if matches!(
        conn.state,
        ConnState::Established
            | ConnState::CloseWait
            | ConnState::FinWait1
            | ConnState::Closing
            | ConnState::LastAck
    ) {
        loop {
            let in_flight = conn.snd_nxt.wrapping_sub(conn.snd_una) as usize;
            let data_in_flight = in_flight.min(conn.tx_len);
            let unsent = conn.tx_len - data_in_flight;
            let fin_unsent = conn.fin_queued && conn.snd_nxt == conn.fin_seq();
            let eff_wnd = usize::from(conn.snd_wnd).saturating_sub(data_in_flight);

            let data_len = unsent.min(eff_wnd).min(usize::from(conn.peer_mss));
            let send_fin = conn.fin_queued
                && (data_in_flight + data_len == conn.tx_len)
                && (fin_unsent || (data_len > 0 && seq_le(conn.snd_nxt, conn.fin_seq())));

            if data_len == 0 && !send_fin {
                // Arm zero-window probe timer if data is waiting on a closed peer window.
                if unsent > 0 && conn.snd_wnd == 0 && !conn.has_in_flight() && conn.rto_at.is_none()
                {
                    conn.start_or_refresh_rto(now);
                }
                break;
            }

            let mut flags = FLAG_ACK;
            if data_len > 0 && data_in_flight + data_len == conn.tx_len {
                flags |= FLAG_PSH;
            }
            if send_fin {
                flags |= FLAG_FIN;
            }
            conn.copy_tx_slice(data_in_flight, &mut scratch[..data_len]);
            let wnd = conn.rcv_wnd();
            let Some(len) = write_segment(
                tx_buf,
                conn.peer_mac,
                own_mac,
                our_ip,
                conn.remote_ip,
                *ip_id,
                conn.local_port,
                conn.remote_port,
                conn.snd_nxt,
                conn.rcv_nxt,
                flags,
                wnd,
                None,
                &scratch[..data_len],
            ) else {
                break;
            };
            if !link.send(&tx_buf[..len]) {
                return false;
            }
            *ip_id = ip_id.wrapping_add(1);
            conn.snd_nxt = conn
                .snd_nxt
                .wrapping_add(data_len as u32 + u32::from(send_fin));
            conn.ack_needed = false;
            conn.last_adv_wnd = wnd;
            if conn.rto_at.is_none() {
                conn.start_or_refresh_rto(now);
            }
        }
    }

    // 5. Pure ACK if nothing above already carried one.
    if conn.ack_needed {
        let wnd = conn.rcv_wnd();
        let Some(len) = write_segment(
            tx_buf,
            conn.peer_mac,
            own_mac,
            our_ip,
            conn.remote_ip,
            *ip_id,
            conn.local_port,
            conn.remote_port,
            conn.snd_nxt,
            conn.rcv_nxt,
            FLAG_ACK,
            wnd,
            None,
            &[],
        ) else {
            return true;
        };
        if !link.send(&tx_buf[..len]) {
            return false;
        }
        *ip_id = ip_id.wrapping_add(1);
        conn.ack_needed = false;
        conn.last_adv_wnd = wnd;
    }

    true
}

fn encode_handle(idx: usize, generation: usize) -> Connection {
    Connection((generation << 8) | idx)
}

fn decode_handle(handle: Connection) -> Option<(usize, usize)> {
    let idx = handle.0 & 0xff;
    let generation = handle.0 >> 8;
    (idx < MAX_CONNECTIONS && generation != 0).then_some((idx, generation))
}
