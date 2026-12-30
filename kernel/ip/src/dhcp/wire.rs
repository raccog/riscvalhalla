use super::*;

const OP_REQUEST: u8 = 1;
const OP_REPLY: u8 = 2;
const HTYPE_ETHERNET: u8 = 1;
const HLEN_MAC: u8 = 6;
pub(super) const FLAG_BROADCAST: u16 = 0x8000;
const MAGIC_COOKIE: [u8; 4] = [0x63, 0x82, 0x53, 0x63];
const OPTIONS_OFFSET: usize = 240;

const OPT_PAD: u8 = 0;
const OPT_SUBNET_MASK: u8 = 1;
const OPT_ROUTER: u8 = 3;
const OPT_DNS: u8 = 6;
const OPT_REQUESTED_IP: u8 = 50;
const OPT_LEASE_TIME: u8 = 51;
const OPT_MSG_TYPE: u8 = 53;
const OPT_SERVER_ID: u8 = 54;
const OPT_PARAM_LIST: u8 = 55;
const OPT_RENEWAL_TIME: u8 = 58;
const OPT_REBINDING_TIME: u8 = 59;
const OPT_END: u8 = 255;

pub(super) const MSG_DISCOVER: u8 = 1;
pub(super) const MSG_OFFER: u8 = 2;
pub(super) const MSG_REQUEST: u8 = 3;
pub(super) const MSG_ACK: u8 = 5;
pub(super) const MSG_NAK: u8 = 6;

pub(super) const IP_UNSPECIFIED: [u8; 4] = [0, 0, 0, 0];
pub(super) const IP_BROADCAST: [u8; 4] = [255, 255, 255, 255];

/// An active DHCP lease.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Lease {
    pub ip: [u8; 4],
    pub subnet_mask: Option<[u8; 4]>,
    pub router: Option<[u8; 4]>,
    pub dns: Option<[u8; 4]>,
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
    pub(super) kind: OutgoingKind,
    pub(super) xid: u32,
    pub(super) secs: u16,
    pub(super) flags: u16,
    pub(super) ciaddr: [u8; 4],
}

#[derive(Clone, Copy, Debug)]
pub(super) enum OutgoingKind {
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
                    4,
                    OPT_SUBNET_MASK,
                    OPT_ROUTER,
                    OPT_DNS,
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
                    4,
                    OPT_SUBNET_MASK,
                    OPT_ROUTER,
                    OPT_DNS,
                    OPT_LEASE_TIME,
                ]);
            }
            OutgoingKind::RequestRenewOrRebind => {
                push(&[OPT_MSG_TYPE, 1, MSG_REQUEST]);
                push(&[
                    OPT_PARAM_LIST,
                    4,
                    OPT_SUBNET_MASK,
                    OPT_ROUTER,
                    OPT_DNS,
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
pub(super) struct Reply {
    pub(super) xid: u32,
    pub(super) yiaddr: [u8; 4],
    pub(super) chaddr: [u8; 6],
    pub(super) msg_type: u8,
    pub(super) server_id: Option<[u8; 4]>,
    pub(super) subnet_mask: Option<[u8; 4]>,
    pub(super) router: Option<[u8; 4]>,
    pub(super) dns: Option<[u8; 4]>,
    pub(super) lease_secs: Option<u32>,
    pub(super) t1_secs: Option<u32>,
    pub(super) t2_secs: Option<u32>,
}

impl Reply {
    pub(super) fn parse(bytes: &[u8]) -> Option<Self> {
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
        let mut dns = None;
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
                OPT_DNS if len >= 4 && len.is_multiple_of(4) => {
                    dns = data
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .copied()
                        .find(|&ip| ipv4::is_unicast(ip));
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
            dns,
            lease_secs,
            t1_secs,
            t2_secs,
        })
    }
}
