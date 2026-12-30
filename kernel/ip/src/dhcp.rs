//! DHCP client (RFC 2131 / RFC 2132) over UDP/IPv4.
//!
//! Acquires an IPv4 lease via DISCOVER -> OFFER -> REQUEST -> ACK, retries with exponential
//! backoff when answers are lost, ignores repeated or mismatched answers, and handles T1 renewal,
//! T2 rebinding, NAKs, and lease expiration.

mod lease;
mod wire;

use lease::*;
pub use wire::*;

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
