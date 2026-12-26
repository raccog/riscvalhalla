//! ICMP echo request and reply (RFC 792).

use crate::checksum;

/// Length of an ICMP echo header: type, code, checksum, identifier, and sequence number.
pub const HEADER_LEN: usize = 8;

/// ICMP message types.
pub const TYPE_ECHO_REPLY: u8 = 0;
pub const TYPE_ECHO_REQUEST: u8 = 8;

/// A parsed ICMP echo message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Packet<'a> {
    EchoRequest {
        id: u16,
        seq: u16,
        data: &'a [u8],
    },
    EchoReply {
        id: u16,
        seq: u16,
        data: &'a [u8],
    },
}

impl<'a> Packet<'a> {
    /// Parses and validates an ICMP echo message. Drops messages that are too short, fail their
    /// checksum, have a non-zero code, or are not echo requests/replies.
    pub fn parse(bytes: &'a [u8]) -> Option<Self> {
        if bytes.len() < HEADER_LEN {
            return None;
        }
        if checksum::compute(bytes) != 0 {
            return None;
        }
        let kind = bytes[0];
        let code = bytes[1];
        if code != 0 {
            return None;
        }
        let id = u16::from_be_bytes([bytes[4], bytes[5]]);
        let seq = u16::from_be_bytes([bytes[6], bytes[7]]);
        let data = &bytes[HEADER_LEN..];
        match kind {
            TYPE_ECHO_REQUEST => Some(Self::EchoRequest { id, seq, data }),
            TYPE_ECHO_REPLY => Some(Self::EchoReply { id, seq, data }),
            _ => None,
        }
    }

    /// Writes this ICMP message (with its checksum) into `buf` and returns its byte length.
    pub fn write(&self, buf: &mut [u8]) -> Option<usize> {
        let (kind, id, seq, data) = match *self {
            Self::EchoRequest { id, seq, data } => (TYPE_ECHO_REQUEST, id, seq, data),
            Self::EchoReply { id, seq, data } => (TYPE_ECHO_REPLY, id, seq, data),
        };
        let len = HEADER_LEN.checked_add(data.len())?;
        if buf.len() < len {
            return None;
        }
        buf[0] = kind;
        buf[1] = 0;
        buf[2..4].copy_from_slice(&[0, 0]);
        buf[4..6].copy_from_slice(&id.to_be_bytes());
        buf[6..8].copy_from_slice(&seq.to_be_bytes());
        buf[HEADER_LEN..len].copy_from_slice(data);
        let sum = checksum::compute(&buf[..len]);
        buf[2..4].copy_from_slice(&sum.to_be_bytes());
        Some(len)
    }
}
