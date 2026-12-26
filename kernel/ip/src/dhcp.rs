//! DHCP client (RFC 2131 / RFC 2132) over UDP/IPv4.
//!
//! Acquires an IPv4 lease via DISCOVER -> OFFER -> REQUEST -> ACK, retries with exponential
//! backoff when answers are lost, ignores repeated or mismatched answers, and handles T1 renewal,
//! T2 rebinding, NAKs, and lease expiration.

use crate::ethernet::BROADCAST as ETH_BROADCAST;
use crate::{ipv4, udp};

/// Standard DHCP server and client UDP ports.
pub const SERVER_PORT: u16 = 67;
pub const CLIENT_PORT: u16 = 68;

/// Length of a DHCP message we transmit (236-byte BOOTP header + 4-byte cookie + 60-byte options),
/// matching BOOTP's 300-byte minimum and `rtl/fpga/netboot.c`.
pub const MESSAGE_LEN: usize = 300;

/// Initial retransmission delay in microseconds (1 second).
pub const INITIAL_RETRY: u64 = 1_000_000;

/// Maximum retransmission delay in microseconds (32 seconds).
pub const MAX_RETRY: u64 = 32_000_000;

/// Maximum REQUEST attempts before falling back to DISCOVER.
pub const MAX_REQUEST_ATTEMPTS: u8 = 4;

/// Default lease duration if the server omits Option 51 (1 hour).
pub const DEFAULT_LEASE_SECS: u32 = 3600;

const OP_REQUEST: u8 = 1;
const OP_REPLY: u8 = 2;
const HTYPE_ETHERNET: u8 = 1;
const HLEN_MAC: u8 = 6;
const FLAG_BROADCAST: u16 = 0x8000;
const MAGIC_COOKIE: [u8; 4] = [0x63, 0x82, 0x53, 0x63];
const OPTIONS_OFFSET: usize = 240;

const OPT_PAD: u8 = 0;
const OPT_SUBNET_MASK: u8 = 1;
const OPT_ROUTER: u8 = 3;
const OPT_REQUESTED_IP: u8 = 50;
const OPT_LEASE_TIME: u8 = 51;
const OPT_MSG_TYPE: u8 = 53;
const OPT_SERVER_ID: u8 = 54;
const OPT_PARAM_LIST: u8 = 55;
const OPT_RENEWAL_TIME: u8 = 58;
const OPT_REBINDING_TIME: u8 = 59;
const OPT_END: u8 = 255;

const MSG_DISCOVER: u8 = 1;
const MSG_OFFER: u8 = 2;
const MSG_REQUEST: u8 = 3;
const MSG_ACK: u8 = 5;
const MSG_NAK: u8 = 6;

const IP_UNSPECIFIED: [u8; 4] = [0, 0, 0, 0];
const IP_BROADCAST: [u8; 4] = [255, 255, 255, 255];

/// An active DHCP lease.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Lease {
    pub ip: [u8; 4],
    pub subnet_mask: Option<[u8; 4]>,
    pub router: Option<[u8; 4]>,
    pub server_id: [u8; 4],
    pub server_mac: [u8; 6],
    pub renew_at: u64,
    pub rebind_at: u64,
    pub expires_at: u64,
}

/// Addressing and payload details for an outgoing DHCP message.
#[derive(Clone, Copy, Debug)]
pub struct Outgoing {
    pub dst_mac: [u8; 6],
    pub src_ip: [u8; 4],
    pub dst_ip: [u8; 4],
    kind: OutgoingKind,
    xid: u32,
    secs: u16,
    flags: u16,
    ciaddr: [u8; 4],
}

#[derive(Clone, Copy, Debug)]
enum OutgoingKind {
    Discover,
    RequestSelecting {
        requested_ip: [u8; 4],
        server_id: [u8; 4],
    },
    RequestRenewOrRebind,
}

impl Outgoing {
    /// Writes the complete Ethernet + IPv4 + UDP + DHCP frame into `buf` and returns its byte
    /// length.
    pub fn write_frame(&self, buf: &mut [u8], own_mac: [u8; 6], ip_id: u16) -> Option<usize> {
        let udp_len = udp::HEADER_LEN + MESSAGE_LEN;
        let ip_payload = ipv4::write_frame(
            buf,
            self.dst_mac,
            own_mac,
            self.src_ip,
            self.dst_ip,
            ipv4::PROTO_UDP,
            ip_id,
            udp_len,
        )?;
        let dhcp_buf = &mut ip_payload[udp::HEADER_LEN..udp_len];
        dhcp_buf.fill(0);
        dhcp_buf[0] = OP_REQUEST;
        dhcp_buf[1] = HTYPE_ETHERNET;
        dhcp_buf[2] = HLEN_MAC;
        dhcp_buf[3] = 0;
        dhcp_buf[4..8].copy_from_slice(&self.xid.to_be_bytes());
        dhcp_buf[8..10].copy_from_slice(&self.secs.to_be_bytes());
        dhcp_buf[10..12].copy_from_slice(&self.flags.to_be_bytes());
        dhcp_buf[12..16].copy_from_slice(&self.ciaddr);
        dhcp_buf[28..34].copy_from_slice(&own_mac);
        dhcp_buf[236..240].copy_from_slice(&MAGIC_COOKIE);

        let mut at = OPTIONS_OFFSET;
        let mut push = |bytes: &[u8]| {
            dhcp_buf[at..at + bytes.len()].copy_from_slice(bytes);
            at += bytes.len();
        };
        match self.kind {
            OutgoingKind::Discover => {
                push(&[OPT_MSG_TYPE, 1, MSG_DISCOVER]);
                push(&[
                    OPT_PARAM_LIST,
                    3,
                    OPT_SUBNET_MASK,
                    OPT_ROUTER,
                    OPT_LEASE_TIME,
                ]);
            }
            OutgoingKind::RequestSelecting {
                requested_ip,
                server_id,
            } => {
                push(&[OPT_MSG_TYPE, 1, MSG_REQUEST]);
                push(&[OPT_REQUESTED_IP, 4]);
                push(&requested_ip);
                push(&[OPT_SERVER_ID, 4]);
                push(&server_id);
                push(&[
                    OPT_PARAM_LIST,
                    3,
                    OPT_SUBNET_MASK,
                    OPT_ROUTER,
                    OPT_LEASE_TIME,
                ]);
            }
            OutgoingKind::RequestRenewOrRebind => {
                push(&[OPT_MSG_TYPE, 1, MSG_REQUEST]);
                push(&[
                    OPT_PARAM_LIST,
                    3,
                    OPT_SUBNET_MASK,
                    OPT_ROUTER,
                    OPT_LEASE_TIME,
                ]);
            }
        }
        dhcp_buf[at] = OPT_END;

        udp::finish(
            ip_payload,
            self.src_ip,
            self.dst_ip,
            CLIENT_PORT,
            SERVER_PORT,
            MESSAGE_LEN,
        )?;
        Some(crate::ethernet::HEADER_LEN + ipv4::HEADER_LEN + udp_len)
    }
}

/// Parsed fields of an incoming DHCP server reply.
#[derive(Clone, Copy, Debug)]
struct Reply {
    xid: u32,
    yiaddr: [u8; 4],
    chaddr: [u8; 6],
    msg_type: u8,
    server_id: Option<[u8; 4]>,
    subnet_mask: Option<[u8; 4]>,
    router: Option<[u8; 4]>,
    lease_secs: Option<u32>,
    t1_secs: Option<u32>,
    t2_secs: Option<u32>,
}

impl Reply {
    fn parse(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < OPTIONS_OFFSET {
            return None;
        }
        if bytes[0] != OP_REPLY
            || bytes[1] != HTYPE_ETHERNET
            || bytes[2] != HLEN_MAC
            || bytes[236..240] != MAGIC_COOKIE
        {
            return None;
        }
        let xid = u32::from_be_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
        let yiaddr = bytes[16..20].try_into().ok()?;
        let chaddr = bytes[28..34].try_into().ok()?;

        let mut msg_type = None;
        let mut server_id = None;
        let mut subnet_mask = None;
        let mut router = None;
        let mut lease_secs = None;
        let mut t1_secs = None;
        let mut t2_secs = None;

        let mut at = OPTIONS_OFFSET;
        while at < bytes.len() {
            let code = bytes[at];
            if code == OPT_PAD {
                at += 1;
                continue;
            }
            if code == OPT_END {
                break;
            }
            if at + 2 > bytes.len() {
                return None;
            }
            let len = usize::from(bytes[at + 1]);
            let start = at + 2;
            let end = start + len;
            if end > bytes.len() {
                return None;
            }
            let data = &bytes[start..end];
            match code {
                OPT_MSG_TYPE if len == 1 => msg_type = Some(data[0]),
                OPT_SERVER_ID if len == 4 => server_id = data.try_into().ok(),
                OPT_SUBNET_MASK if len == 4 => subnet_mask = data.try_into().ok(),
                OPT_ROUTER if len >= 4 && len.is_multiple_of(4) => {
                    router = data[..4].try_into().ok();
                }
                OPT_LEASE_TIME if len == 4 => {
                    lease_secs = Some(u32::from_be_bytes([data[0], data[1], data[2], data[3]]));
                }
                OPT_RENEWAL_TIME if len == 4 => {
                    t1_secs = Some(u32::from_be_bytes([data[0], data[1], data[2], data[3]]));
                }
                OPT_REBINDING_TIME if len == 4 => {
                    t2_secs = Some(u32::from_be_bytes([data[0], data[1], data[2], data[3]]));
                }
                _ => {}
            }
            at = end;
        }

        Some(Self {
            xid,
            yiaddr,
            chaddr,
            msg_type: msg_type?,
            server_id,
            subnet_mask,
            router,
            lease_secs,
            t1_secs,
            t2_secs,
        })
    }
}

enum State {
    Idle,
    Discovering {
        xid: u32,
        started_at: Option<u64>,
        next_send: Option<u64>,
        retry_delay: u64,
    },
    Requesting {
        xid: u32,
        offered_ip: [u8; 4],
        server_id: [u8; 4],
        server_mac: [u8; 6],
        started_at: u64,
        next_send: u64,
        retry_delay: u64,
        attempts: u8,
    },
    Bound(Lease),
    Renewing {
        lease: Lease,
        xid: u32,
        started_at: u64,
        next_send: u64,
        retry_delay: u64,
    },
    Rebinding {
        lease: Lease,
        xid: u32,
        started_at: u64,
        next_send: u64,
        retry_delay: u64,
    },
}

/// DHCP client state machine.
pub struct Dhcp {
    rng: u64,
    state: State,
}

impl Dhcp {
    /// Creates a DHCP client. If `enabled` is true, starts in `Discovering`; otherwise `Idle`.
    pub fn new(mac: [u8; 6], random: u64, enabled: bool) -> Self {
        let mac_mix = u64::from_be_bytes([0, 0, mac[0], mac[1], mac[2], mac[3], mac[4], mac[5]]);
        let mut client = Self {
            rng: random ^ mac_mix ^ 0x9e37_79b9_7f4a_7c15,
            state: State::Idle,
        };
        if enabled {
            client.start();
        }
        client
    }

    /// Starts (or restarts) DHCP discovery.
    pub fn start(&mut self) {
        let xid = self.next_xid();
        self.state = State::Discovering {
            xid,
            started_at: None,
            next_send: None,
            retry_delay: INITIAL_RETRY,
        };
    }

    /// Disables DHCP (e.g., when a static address is set).
    pub fn stop(&mut self) {
        self.state = State::Idle;
    }

    /// The current active lease, if bound, renewing, or rebinding.
    pub fn lease(&self) -> Option<&Lease> {
        match &self.state {
            State::Bound(lease)
            | State::Renewing { lease, .. }
            | State::Rebinding { lease, .. } => Some(lease),
            _ => None,
        }
    }

    /// Processes an incoming DHCP reply payload. Returns `Some(new_address)` when the configured
    /// IPv4 address changes (including `Some(None)` on NAK).
    pub fn receive(
        &mut self,
        src_mac: [u8; 6],
        src_ip: [u8; 4],
        payload: &[u8],
        own_mac: [u8; 6],
        now: u64,
    ) -> Option<Option<[u8; 4]>> {
        let reply = Reply::parse(payload)?;
        if reply.chaddr != own_mac {
            return None;
        }
        match self.state {
            State::Discovering { xid, .. } => {
                if reply.xid != xid || reply.msg_type != MSG_OFFER {
                    return None;
                }
                if !ipv4::is_unicast(reply.yiaddr) {
                    return None;
                }
                let server_id = reply
                    .server_id
                    .filter(|&ip| ipv4::is_unicast(ip))
                    .or_else(|| ipv4::is_unicast(src_ip).then_some(src_ip))?;
                self.state = State::Requesting {
                    xid,
                    offered_ip: reply.yiaddr,
                    server_id,
                    server_mac: src_mac,
                    started_at: now,
                    next_send: now,
                    retry_delay: INITIAL_RETRY,
                    attempts: 0,
                };
                None
            }
            State::Requesting {
                xid,
                server_id,
                server_mac,
                ..
            } => {
                if reply.xid != xid {
                    return None;
                }
                match reply.msg_type {
                    MSG_ACK => {
                        let lease =
                            build_lease(&reply, server_id, src_ip, server_mac, src_mac, now)?;
                        let ip = lease.ip;
                        self.state = State::Bound(lease);
                        Some(Some(ip))
                    }
                    MSG_NAK => {
                        self.start();
                        None
                    }
                    _ => None,
                }
            }
            State::Renewing { lease, xid, .. } | State::Rebinding { lease, xid, .. } => {
                if reply.xid != xid {
                    return None;
                }
                match reply.msg_type {
                    MSG_ACK => {
                        let old_ip = lease.ip;
                        let new_lease = build_lease(
                            &reply,
                            lease.server_id,
                            src_ip,
                            lease.server_mac,
                            src_mac,
                            now,
                        )?;
                        let new_ip = new_lease.ip;
                        self.state = State::Bound(new_lease);
                        (new_ip != old_ip).then_some(Some(new_ip))
                    }
                    MSG_NAK => {
                        self.start();
                        Some(None)
                    }
                    _ => None,
                }
            }
            State::Idle | State::Bound(_) => None,
        }
    }

    /// Advances time-based state transitions (request timeout, T1 renew, T2 rebind, lease expiry).
    /// Returns `true` if the lease expired and the local IP must be cleared.
    pub fn advance_time(&mut self, now: u64) -> bool {
        match self.state {
            State::Requesting {
                next_send,
                attempts,
                ..
            } if attempts >= MAX_REQUEST_ATTEMPTS && now >= next_send => {
                self.start();
                false
            }
            State::Bound(lease) if now >= lease.expires_at => {
                self.start();
                true
            }
            State::Bound(lease) if now >= lease.rebind_at => {
                let xid = self.next_xid();
                self.state = State::Rebinding {
                    lease,
                    xid,
                    started_at: now,
                    next_send: now,
                    retry_delay: INITIAL_RETRY,
                };
                false
            }
            State::Bound(lease) if now >= lease.renew_at => {
                let xid = self.next_xid();
                self.state = State::Renewing {
                    lease,
                    xid,
                    started_at: now,
                    next_send: now,
                    retry_delay: INITIAL_RETRY,
                };
                false
            }
            State::Renewing { lease, .. } if now >= lease.expires_at => {
                self.start();
                true
            }
            State::Renewing { lease, .. } if now >= lease.rebind_at => {
                let xid = self.next_xid();
                self.state = State::Rebinding {
                    lease,
                    xid,
                    started_at: now,
                    next_send: now,
                    retry_delay: INITIAL_RETRY,
                };
                false
            }
            State::Rebinding { lease, .. } if now >= lease.expires_at => {
                self.start();
                true
            }
            _ => false,
        }
    }

    /// Returns the DHCP message due to be transmitted at time `now`, if any.
    /// Call `on_sent(now)` once the frame has actually been handed to the link.
    pub fn next_outgoing(&self, now: u64) -> Option<Outgoing> {
        match self.state {
            State::Discovering {
                xid,
                started_at,
                next_send,
                ..
            } => {
                if next_send.is_some_and(|t| now < t) {
                    return None;
                }
                let secs = elapsed_secs(started_at.unwrap_or(now), now);
                Some(Outgoing {
                    dst_mac: ETH_BROADCAST,
                    src_ip: IP_UNSPECIFIED,
                    dst_ip: IP_BROADCAST,
                    kind: OutgoingKind::Discover,
                    xid,
                    secs,
                    flags: FLAG_BROADCAST,
                    ciaddr: IP_UNSPECIFIED,
                })
            }
            State::Requesting {
                xid,
                offered_ip,
                server_id,
                started_at,
                next_send,
                attempts,
                ..
            } => {
                if attempts >= MAX_REQUEST_ATTEMPTS || now < next_send {
                    return None;
                }
                Some(Outgoing {
                    dst_mac: ETH_BROADCAST,
                    src_ip: IP_UNSPECIFIED,
                    dst_ip: IP_BROADCAST,
                    kind: OutgoingKind::RequestSelecting {
                        requested_ip: offered_ip,
                        server_id,
                    },
                    xid,
                    secs: elapsed_secs(started_at, now),
                    flags: FLAG_BROADCAST,
                    ciaddr: IP_UNSPECIFIED,
                })
            }
            State::Renewing {
                lease,
                xid,
                started_at,
                next_send,
                ..
            } => {
                if now < next_send {
                    return None;
                }
                let unicast = crate::ethernet::is_unicast(lease.server_mac);
                Some(Outgoing {
                    dst_mac: if unicast {
                        lease.server_mac
                    } else {
                        ETH_BROADCAST
                    },
                    src_ip: lease.ip,
                    dst_ip: if unicast {
                        lease.server_id
                    } else {
                        IP_BROADCAST
                    },
                    kind: OutgoingKind::RequestRenewOrRebind,
                    xid,
                    secs: elapsed_secs(started_at, now),
                    flags: if unicast { 0 } else { FLAG_BROADCAST },
                    ciaddr: lease.ip,
                })
            }
            State::Rebinding {
                lease,
                xid,
                started_at,
                next_send,
                ..
            } => {
                if now < next_send {
                    return None;
                }
                Some(Outgoing {
                    dst_mac: ETH_BROADCAST,
                    src_ip: lease.ip,
                    dst_ip: IP_BROADCAST,
                    kind: OutgoingKind::RequestRenewOrRebind,
                    xid,
                    secs: elapsed_secs(started_at, now),
                    flags: FLAG_BROADCAST,
                    ciaddr: lease.ip,
                })
            }
            State::Idle | State::Bound(_) => None,
        }
    }

    /// Updates retry timers after the message from `next_outgoing` was successfully transmitted.
    pub fn on_sent(&mut self, now: u64) {
        match &mut self.state {
            State::Discovering {
                started_at,
                next_send,
                retry_delay,
                ..
            } => {
                if started_at.is_none() {
                    *started_at = Some(now);
                }
                *next_send = Some(now.saturating_add(*retry_delay));
                *retry_delay = (*retry_delay).saturating_mul(2).min(MAX_RETRY);
            }
            State::Requesting {
                next_send,
                retry_delay,
                attempts,
                ..
            } => {
                *attempts += 1;
                *next_send = now.saturating_add(*retry_delay);
                *retry_delay = (*retry_delay).saturating_mul(2).min(MAX_RETRY);
            }
            State::Renewing {
                next_send,
                retry_delay,
                ..
            }
            | State::Rebinding {
                next_send,
                retry_delay,
                ..
            } => {
                *next_send = now.saturating_add(*retry_delay);
                *retry_delay = (*retry_delay).saturating_mul(2).min(MAX_RETRY);
            }
            State::Idle | State::Bound(_) => {}
        }
    }

    /// Earliest future timestamp at which `poll` must be called again for DHCP.
    pub fn next_timer(&self, now: u64) -> Option<u64> {
        let candidate = match self.state {
            State::Idle => None,
            State::Discovering { next_send, .. } => next_send,
            State::Requesting { next_send, .. } => Some(next_send),
            State::Bound(lease) => Some(lease.renew_at),
            State::Renewing {
                lease, next_send, ..
            } => Some(earliest_future(now, next_send, lease.rebind_at)?),
            State::Rebinding {
                lease, next_send, ..
            } => Some(earliest_future(now, next_send, lease.expires_at)?),
        };
        candidate.filter(|&t| t > now)
    }

    fn next_xid(&mut self) -> u32 {
        // SplitMix64 step for well-distributed non-zero transaction IDs.
        self.rng = self.rng.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.rng;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^= z >> 31;
        let xid = (z as u32) ^ ((z >> 32) as u32);
        if xid == 0 { 1 } else { xid }
    }
}

fn build_lease(
    reply: &Reply,
    fallback_server_id: [u8; 4],
    src_ip: [u8; 4],
    fallback_mac: [u8; 6],
    src_mac: [u8; 6],
    now: u64,
) -> Option<Lease> {
    if !ipv4::is_unicast(reply.yiaddr) {
        return None;
    }
    let server_id = reply
        .server_id
        .filter(|&ip| ipv4::is_unicast(ip))
        .or_else(|| ipv4::is_unicast(src_ip).then_some(src_ip))
        .unwrap_or(fallback_server_id);
    let server_mac = if crate::ethernet::is_unicast(src_mac) {
        src_mac
    } else {
        fallback_mac
    };
    let lease_secs = match reply.lease_secs {
        Some(0) | None => DEFAULT_LEASE_SECS,
        Some(secs) => secs,
    };
    let t1_secs = reply
        .t1_secs
        .filter(|&s| s > 0 && s <= lease_secs)
        .unwrap_or((lease_secs / 2).max(1));
    let t2_secs = reply
        .t2_secs
        .filter(|&s| s >= t1_secs && s <= lease_secs)
        .unwrap_or((u64::from(lease_secs) * 7 / 8).max(u64::from(t1_secs)) as u32);

    let to_us = |secs: u32| u64::from(secs).saturating_mul(1_000_000);
    Some(Lease {
        ip: reply.yiaddr,
        subnet_mask: reply.subnet_mask,
        router: reply.router,
        server_id,
        server_mac,
        renew_at: now.saturating_add(to_us(t1_secs)),
        rebind_at: now.saturating_add(to_us(t2_secs)),
        expires_at: now.saturating_add(to_us(lease_secs)),
    })
}

fn elapsed_secs(started_at: u64, now: u64) -> u16 {
    (now.saturating_sub(started_at) / 1_000_000).min(u64::from(u16::MAX)) as u16
}

fn earliest_future(now: u64, a: u64, b: u64) -> Option<u64> {
    match (a > now, b > now) {
        (true, true) => Some(a.min(b)),
        (true, false) => Some(a),
        (false, true) => Some(b),
        (false, false) => None,
    }
}
