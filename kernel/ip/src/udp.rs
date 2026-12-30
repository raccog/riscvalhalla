//! UDP datagrams (RFC 768) and non-blocking UDP sockets over IPv4.

mod socket;

pub use socket::*;

use crate::checksum::Checksum;
use crate::ipv4;

/// Length of a UDP header: source port, destination port, length, and checksum.
pub const HEADER_LEN: usize = 8;

/// A validated UDP datagram.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Packet<'a> {
    pub src_port: u16,
    pub dst_port: u16,
    pub payload: &'a [u8],
}

impl<'a> Packet<'a> {
    /// Parses and validates a UDP datagram from an IPv4 payload.
    ///
    /// Drops datagrams that are shorter than 8 bytes, declare a length `< 8` or greater than the
    /// IPv4 payload, or carry a non-zero checksum that does not verify against the IPv4
    /// pseudo-header.
    pub fn parse(src_ip: [u8; 4], dst_ip: [u8; 4], bytes: &'a [u8]) -> Option<Self> {
        if bytes.len() < HEADER_LEN {
            return None;
        }
        let src_port = u16::from_be_bytes([bytes[0], bytes[1]]);
        let dst_port = u16::from_be_bytes([bytes[2], bytes[3]]);
        let length = usize::from(u16::from_be_bytes([bytes[4], bytes[5]]));
        if length < HEADER_LEN || length > bytes.len() {
            return None;
        }
        let datagram = &bytes[..length];
        let rx_checksum = u16::from_be_bytes([datagram[6], datagram[7]]);
        if rx_checksum != 0 {
            let mut sum = Checksum::new();
            sum.add_ipv4_pseudo_header(src_ip, dst_ip, ipv4::PROTO_UDP, length as u16);
            sum.add_bytes(datagram);
            if sum.finish() != 0 {
                return None;
            }
        }
        Some(Self {
            src_port,
            dst_port,
            payload: &datagram[HEADER_LEN..],
        })
    }
}

/// Writes a UDP header and payload (with IPv4 pseudo-header checksum) into `buf`, returning the
/// total UDP length.
#[allow(clippy::too_many_arguments)]
pub fn write(
    buf: &mut [u8],
    src_ip: [u8; 4],
    dst_ip: [u8; 4],
    src_port: u16,
    dst_port: u16,
    payload: &[u8],
) -> Option<usize> {
    let total = HEADER_LEN.checked_add(payload.len())?;
    let total_u16 = u16::try_from(total).ok()?;
    if buf.len() < total {
        return None;
    }
    buf[0..2].copy_from_slice(&src_port.to_be_bytes());
    buf[2..4].copy_from_slice(&dst_port.to_be_bytes());
    buf[4..6].copy_from_slice(&total_u16.to_be_bytes());
    buf[6..8].copy_from_slice(&[0, 0]);
    buf[HEADER_LEN..total].copy_from_slice(payload);
    let mut sum = Checksum::new();
    sum.add_ipv4_pseudo_header(src_ip, dst_ip, ipv4::PROTO_UDP, total_u16);
    sum.add_bytes(&buf[..total]);
    let checksum = match sum.finish() {
        0 => 0xffff,
        nonzero => nonzero,
    };
    buf[6..8].copy_from_slice(&checksum.to_be_bytes());
    Some(total)
}

/// Writes a UDP header into `buf` after the caller has already filled `buf[HEADER_LEN..total]`
/// with the payload, computing the checksum in place.
pub fn finish(
    buf: &mut [u8],
    src_ip: [u8; 4],
    dst_ip: [u8; 4],
    src_port: u16,
    dst_port: u16,
    payload_len: usize,
) -> Option<usize> {
    let total = HEADER_LEN.checked_add(payload_len)?;
    let total_u16 = u16::try_from(total).ok()?;
    if buf.len() < total {
        return None;
    }
    buf[0..2].copy_from_slice(&src_port.to_be_bytes());
    buf[2..4].copy_from_slice(&dst_port.to_be_bytes());
    buf[4..6].copy_from_slice(&total_u16.to_be_bytes());
    buf[6..8].copy_from_slice(&[0, 0]);
    let mut sum = Checksum::new();
    sum.add_ipv4_pseudo_header(src_ip, dst_ip, ipv4::PROTO_UDP, total_u16);
    sum.add_bytes(&buf[..total]);
    let checksum = match sum.finish() {
        0 => 0xffff,
        nonzero => nonzero,
    };
    buf[6..8].copy_from_slice(&checksum.to_be_bytes());
    Some(total)
}
