//! IPv4 framing (RFC 791), without fragment reassembly.

use crate::checksum;
use crate::ethernet::{self, ETHERTYPE_IPV4};

/// Standard IPv4 header length without options.
pub const HEADER_LEN: usize = 20;

/// Default time-to-live for outgoing packets.
pub const DEFAULT_TTL: u8 = 64;

/// IPv4 protocol numbers.
pub const PROTO_ICMP: u8 = 1;
pub const PROTO_TCP: u8 = 6;
pub const PROTO_UDP: u8 = 17;

/// Mask for the More Fragments flag (bit 13) and Fragment Offset (bits 12..0).
const FRAGMENT_MASK: u16 = 0x3fff;

/// A validated, unfragmented IPv4 packet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Packet<'a> {
    pub id: u16,
    pub ttl: u8,
    pub protocol: u8,
    pub src: [u8; 4],
    pub dst: [u8; 4],
    pub payload: &'a [u8],
}

impl<'a> Packet<'a> {
    /// Parses and validates an IPv4 packet from an Ethernet payload.
    ///
    /// Drops packets with wrong version, invalid header or total length, bad header checksum, or
    /// any fragmentation (MF set or non-zero fragment offset). Trailing link padding beyond
    /// `total_len` is stripped from `payload`.
    pub fn parse(bytes: &'a [u8]) -> Option<Self> {
        if bytes.len() < HEADER_LEN {
            return None;
        }
        let version = bytes[0] >> 4;
        let ihl = usize::from(bytes[0] & 0x0f) * 4;
        if version != 4 || ihl < HEADER_LEN || ihl > bytes.len() {
            return None;
        }
        let total_len = usize::from(u16::from_be_bytes([bytes[2], bytes[3]]));
        if total_len < ihl || total_len > bytes.len() {
            return None;
        }
        if checksum::compute(&bytes[..ihl]) != 0 {
            return None;
        }
        let flags_and_offset = u16::from_be_bytes([bytes[6], bytes[7]]);
        if flags_and_offset & FRAGMENT_MASK != 0 {
            return None;
        }
        Some(Self {
            id: u16::from_be_bytes([bytes[4], bytes[5]]),
            ttl: bytes[8],
            protocol: bytes[9],
            src: bytes[12..16].try_into().ok()?,
            dst: bytes[16..20].try_into().ok()?,
            payload: &bytes[ihl..total_len],
        })
    }
}

/// Writes a 20-byte IPv4 header with its checksum into `buf` and returns the slice for the payload.
pub fn write_header(
    buf: &mut [u8],
    src: [u8; 4],
    dst: [u8; 4],
    protocol: u8,
    id: u16,
    payload_len: usize,
) -> Option<&mut [u8]> {
    let total_len = HEADER_LEN.checked_add(payload_len)?;
    let total_len_u16 = u16::try_from(total_len).ok()?;
    if buf.len() < total_len {
        return None;
    }
    buf[0] = 0x45; // Version 4, IHL 5 (20 bytes)
    buf[1] = 0; // DSCP / ECN
    buf[2..4].copy_from_slice(&total_len_u16.to_be_bytes());
    buf[4..6].copy_from_slice(&id.to_be_bytes());
    buf[6..8].copy_from_slice(&0u16.to_be_bytes()); // Flags & Fragment Offset
    buf[8] = DEFAULT_TTL;
    buf[9] = protocol;
    buf[10..12].copy_from_slice(&[0, 0]);
    buf[12..16].copy_from_slice(&src);
    buf[16..20].copy_from_slice(&dst);
    let sum = checksum::compute(&buf[..HEADER_LEN]);
    buf[10..12].copy_from_slice(&sum.to_be_bytes());
    Some(&mut buf[HEADER_LEN..total_len])
}

/// Writes an Ethernet II header and IPv4 header into `buf`, returning the payload slice.
#[allow(clippy::too_many_arguments)]
pub fn write_frame<'a>(
    buf: &'a mut [u8],
    dst_mac: [u8; 6],
    src_mac: [u8; 6],
    src_ip: [u8; 4],
    dst_ip: [u8; 4],
    protocol: u8,
    id: u16,
    payload_len: usize,
) -> Option<&'a mut [u8]> {
    let eth_payload = ethernet::write_header(buf, dst_mac, src_mac, ETHERTYPE_IPV4)?;
    write_header(eth_payload, src_ip, dst_ip, protocol, id, payload_len)
}

/// Whether `ip` is a valid unicast host address (not unspecified, broadcast, loopback, or
/// multicast).
pub fn is_unicast(ip: [u8; 4]) -> bool {
    ip != [0, 0, 0, 0]
        && ip != [255, 255, 255, 255]
        && ip[0] != 127
        && ip[0] & 0xf0 != 0xe0
}

/// Whether `a` and `b` lie in the same IPv4 subnet under `mask`.
pub fn same_subnet(a: [u8; 4], b: [u8; 4], mask: [u8; 4]) -> bool {
    (a[0] & mask[0]) == (b[0] & mask[0])
        && (a[1] & mask[1]) == (b[1] & mask[1])
        && (a[2] & mask[2]) == (b[2] & mask[2])
        && (a[3] & mask[3]) == (b[3] & mask[3])
}

/// Selects the next-hop IPv4 address for a unicast destination `dst` from `own_ip`.
///
/// When `subnet_mask` is known and `dst` lies outside our subnet, returns `router` (or `None` if
/// no valid unicast router is configured). Without a subnet mask, treats `dst` as on-link.
pub fn next_hop(
    own_ip: [u8; 4],
    subnet_mask: Option<[u8; 4]>,
    router: Option<[u8; 4]>,
    dst: [u8; 4],
) -> Option<[u8; 4]> {
    if !is_unicast(dst) || dst == own_ip {
        return None;
    }
    match subnet_mask {
        Some(mask) if !same_subnet(own_ip, dst, mask) => {
            router.filter(|&gw| is_unicast(gw) && gw != own_ip)
        }
        _ => Some(dst),
    }
}
