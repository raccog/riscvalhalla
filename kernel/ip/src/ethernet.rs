//! Ethernet II framing, without the trailing CRC.

/// Length of an Ethernet II header: destination MAC, source MAC, and EtherType.
pub const HEADER_LEN: usize = 14;

/// The Ethernet broadcast address.
pub const BROADCAST: [u8; 6] = [0xff; 6];

/// EtherType for IPv4.
pub const ETHERTYPE_IPV4: u16 = 0x0800;

/// EtherType for ARP.
pub const ETHERTYPE_ARP: u16 = 0x0806;

/// A parsed Ethernet II frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Frame<'a> {
    pub dst: [u8; 6],
    pub src: [u8; 6],
    pub ethertype: u16,
    pub payload: &'a [u8],
}

impl<'a> Frame<'a> {
    /// Parses an Ethernet II header and returns the remaining payload.
    pub fn parse(bytes: &'a [u8]) -> Option<Self> {
        if bytes.len() < HEADER_LEN {
            return None;
        }
        let dst = bytes[0..6].try_into().ok()?;
        let src = bytes[6..12].try_into().ok()?;
        let ethertype = u16::from_be_bytes([bytes[12], bytes[13]]);
        Some(Self {
            dst,
            src,
            ethertype,
            payload: &bytes[HEADER_LEN..],
        })
    }
}

/// Writes an Ethernet II header at the start of `buf` and returns the slice for the payload.
pub fn write_header(
    buf: &mut [u8],
    dst: [u8; 6],
    src: [u8; 6],
    ethertype: u16,
) -> Option<&mut [u8]> {
    if buf.len() < HEADER_LEN {
        return None;
    }
    buf[0..6].copy_from_slice(&dst);
    buf[6..12].copy_from_slice(&src);
    buf[12..14].copy_from_slice(&ethertype.to_be_bytes());
    Some(&mut buf[HEADER_LEN..])
}

/// Whether `dst` is addressed to `own` or broadcast to everyone.
pub fn is_for(dst: [u8; 6], own: [u8; 6]) -> bool {
    dst == own || dst == BROADCAST
}

/// Whether `mac` is a usable unicast host address (non-zero and not multicast/broadcast).
pub fn is_unicast(mac: [u8; 6]) -> bool {
    mac != [0; 6] && mac[0] & 1 == 0
}
