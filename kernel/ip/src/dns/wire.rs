//! RFC 1035 DNS wire format encoding and parsing (IPv4 A queries, compression pointers, CNAMEs).

/// Standard DNS UDP port.
pub const SERVER_PORT: u16 = 53;

/// Fixed DNS header length in bytes.
pub const HEADER_LEN: usize = 12;

/// Maximum domain name length without trailing root dot (RFC 1035).
pub const MAX_NAME_LEN: usize = 253;

/// Maximum single label length (RFC 1035).
pub const MAX_LABEL_LEN: usize = 63;

/// Standard DNS UDP payload limit (RFC 1035).
pub const MAX_UDP_LEN: usize = 512;

/// DNS record types and classes.
pub const TYPE_A: u16 = 1;
pub const TYPE_CNAME: u16 = 5;
pub const CLASS_IN: u16 = 1;

const FLAG_QR: u16 = 0x8000;
const FLAG_OPCODE_MASK: u16 = 0x7800;
const FLAG_TC: u16 = 0x0200;
const FLAG_RD: u16 = 0x0100;
const FLAG_RCODE_MASK: u16 = 0x000f;

const RCODE_NO_ERROR: u16 = 0;
const RCODE_NXDOMAIN: u16 = 3;

const MAX_POINTER_HOPS: usize = 16;
const MAX_CNAME_HOPS: usize = 4;

/// Outcome of parsing a DNS response that matched our transaction ID and question.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParsedResponse {
    Address { ip: [u8; 4], ttl_secs: u32 },
    NotFound,
    NoRecords,
    Truncated,
    ServerFailure,
}

/// Validates and normalizes a domain name to lowercase ASCII without a trailing dot.
/// Returns the normalized length in `out`, or `None` if invalid.
pub fn normalize_name(name: &str, out: &mut [u8; MAX_NAME_LEN]) -> Option<usize> {
    let raw = name.as_bytes();
    let trimmed = raw.strip_suffix(b".").unwrap_or(raw);
    if trimmed.is_empty() || trimmed.len() > MAX_NAME_LEN {
        return None;
    }
    let mut label_len = 0usize;
    for (i, &b) in trimmed.iter().enumerate() {
        if b == b'.' {
            if label_len == 0 || label_len > MAX_LABEL_LEN {
                return None;
            }
            out[i] = b'.';
            label_len = 0;
        } else if b.is_ascii_alphanumeric() || b == b'-' || b == b'_' {
            label_len += 1;
            if label_len > MAX_LABEL_LEN {
                return None;
            }
            out[i] = b.to_ascii_lowercase();
        } else {
            return None;
        }
    }
    if label_len == 0 || label_len > MAX_LABEL_LEN {
        return None;
    }
    Some(trimmed.len())
}

/// Encodes a standard recursive IPv4 `A` query for `normalized_name` into `buf`.
/// Returns the encoded DNS message length.
pub fn encode_query(buf: &mut [u8], id: u16, normalized_name: &[u8]) -> Option<usize> {
    // Wire QNAME has 1 length byte before each label plus trailing 0x00 root byte:
    // total QNAME length = normalized_name.len() + 2.
    let total = HEADER_LEN
        .checked_add(normalized_name.len())?
        .checked_add(2)?
        .checked_add(4)?;
    if normalized_name.is_empty() || total > MAX_UDP_LEN || buf.len() < total {
        return None;
    }

    buf[0..2].copy_from_slice(&id.to_be_bytes());
    buf[2..4].copy_from_slice(&FLAG_RD.to_be_bytes());
    buf[4..6].copy_from_slice(&1u16.to_be_bytes()); // QDCOUNT = 1
    buf[6..8].copy_from_slice(&0u16.to_be_bytes()); // ANCOUNT = 0
    buf[8..10].copy_from_slice(&0u16.to_be_bytes()); // NSCOUNT = 0
    buf[10..12].copy_from_slice(&0u16.to_be_bytes()); // ARCOUNT = 0

    let mut at = HEADER_LEN;
    for label in normalized_name.split(|&b| b == b'.') {
        if label.is_empty() || label.len() > MAX_LABEL_LEN {
            return None;
        }
        buf[at] = label.len() as u8;
        at += 1;
        buf[at..at + label.len()].copy_from_slice(label);
        at += label.len();
    }
    buf[at] = 0;
    at += 1;
    buf[at..at + 2].copy_from_slice(&TYPE_A.to_be_bytes());
    at += 2;
    buf[at..at + 2].copy_from_slice(&CLASS_IN.to_be_bytes());
    at += 2;
    Some(at)
}

/// Decodes a possibly compressed RFC 1035 name starting at `start` within `msg` into lowercase ASCII
/// in `out` (without trailing dot). Returns `Some((decoded_len, next_offset))`.
pub fn decode_name(
    msg: &[u8],
    start: usize,
    out: &mut [u8; MAX_NAME_LEN],
) -> Option<(usize, usize)> {
    let mut pos = start;
    let mut next_offset = None;
    let mut out_len = 0usize;
    let mut hops = 0usize;

    loop {
        let len_byte = *msg.get(pos)?;
        if len_byte == 0 {
            let end = next_offset.unwrap_or(pos + 1);
            return Some((out_len, end));
        }
        match len_byte & 0xc0 {
            0x00 => {
                let label_len = usize::from(len_byte);
                let label_start = pos + 1;
                let label_end = label_start.checked_add(label_len)?;
                let label = msg.get(label_start..label_end)?;
                if out_len > 0 {
                    if out_len >= MAX_NAME_LEN {
                        return None;
                    }
                    out[out_len] = b'.';
                    out_len += 1;
                }
                if out_len.checked_add(label_len)? > MAX_NAME_LEN {
                    return None;
                }
                for &b in label {
                    out[out_len] = b.to_ascii_lowercase();
                    out_len += 1;
                }
                pos = label_end;
            }
            0xc0 => {
                let second = *msg.get(pos + 1)?;
                let ptr = usize::from(u16::from_be_bytes([len_byte & 0x3f, second]));
                if ptr >= msg.len() {
                    return None;
                }
                hops += 1;
                if hops > MAX_POINTER_HOPS {
                    return None;
                }
                if next_offset.is_none() {
                    next_offset = Some(pos + 2);
                }
                pos = ptr;
            }
            _ => return None,
        }
    }
}

/// Parses a DNS response packet for `expected_id` and `expected_name` (already normalized lowercase).
/// Returns `None` if the packet is malformed, is not a response, or does not match the query.
pub fn parse_response(
    msg: &[u8],
    expected_id: u16,
    expected_name: &[u8],
) -> Option<ParsedResponse> {
    if msg.len() < HEADER_LEN {
        return None;
    }
    let id = u16::from_be_bytes([msg[0], msg[1]]);
    let flags = u16::from_be_bytes([msg[2], msg[3]]);
    if id != expected_id || flags & FLAG_QR == 0 || flags & FLAG_OPCODE_MASK != 0 {
        return None;
    }

    let qdcount = u16::from_be_bytes([msg[4], msg[5]]);
    let ancount = u16::from_be_bytes([msg[6], msg[7]]);
    if qdcount != 1 {
        return None;
    }

    let mut name_buf = [0u8; MAX_NAME_LEN];
    let (qname_len, after_qname) = decode_name(msg, HEADER_LEN, &mut name_buf)?;
    if &name_buf[..qname_len] != expected_name {
        return None;
    }
    if after_qname + 4 > msg.len() {
        return None;
    }
    let qtype = u16::from_be_bytes([msg[after_qname], msg[after_qname + 1]]);
    let qclass = u16::from_be_bytes([msg[after_qname + 2], msg[after_qname + 3]]);
    if qtype != TYPE_A || qclass != CLASS_IN {
        return None;
    }

    let rcode = flags & FLAG_RCODE_MASK;
    if rcode == RCODE_NXDOMAIN {
        return Some(ParsedResponse::NotFound);
    }
    if rcode != RCODE_NO_ERROR {
        return Some(ParsedResponse::ServerFailure);
    }

    let answers_start = after_qname + 4;
    let mut target = [0u8; MAX_NAME_LEN];
    let mut target_len = expected_name.len();
    target[..target_len].copy_from_slice(expected_name);
    let mut cname_buf = [0u8; MAX_NAME_LEN];
    let mut min_ttl = u32::MAX;

    // Scan answers up to MAX_CNAME_HOPS + 1 times so out-of-order CNAME + A records still resolve.
    for _ in 0..=MAX_CNAME_HOPS {
        let mut at = answers_start;
        let mut followed_cname = false;

        for _ in 0..ancount {
            let (rr_name_len, after_name) = decode_name(msg, at, &mut name_buf)?;
            if after_name + 10 > msg.len() {
                return None;
            }
            let rtype = u16::from_be_bytes([msg[after_name], msg[after_name + 1]]);
            let rclass = u16::from_be_bytes([msg[after_name + 2], msg[after_name + 3]]);
            let ttl_secs = u32::from_be_bytes([
                msg[after_name + 4],
                msg[after_name + 5],
                msg[after_name + 6],
                msg[after_name + 7],
            ]);
            let rdlength = usize::from(u16::from_be_bytes([
                msg[after_name + 8],
                msg[after_name + 9],
            ]));
            let rdata_start = after_name + 10;
            let rdata_end = rdata_start.checked_add(rdlength)?;
            if rdata_end > msg.len() {
                return None;
            }

            if rclass == CLASS_IN && name_buf[..rr_name_len] == target[..target_len] {
                if rtype == TYPE_A && rdlength == 4 {
                    let ip = [
                        msg[rdata_start],
                        msg[rdata_start + 1],
                        msg[rdata_start + 2],
                        msg[rdata_start + 3],
                    ];
                    return Some(ParsedResponse::Address {
                        ip,
                        ttl_secs: ttl_secs.min(min_ttl),
                    });
                }
                if rtype == TYPE_CNAME {
                    let (cname_len, cname_end) = decode_name(msg, rdata_start, &mut cname_buf)?;
                    if cname_end == rdata_end
                        && cname_len > 0
                        && cname_buf[..cname_len] != target[..target_len]
                    {
                        target[..cname_len].copy_from_slice(&cname_buf[..cname_len]);
                        target_len = cname_len;
                        min_ttl = min_ttl.min(ttl_secs);
                        followed_cname = true;
                    }
                }
            }
            at = rdata_end;
        }

        if !followed_cname {
            break;
        }
    }

    if flags & FLAG_TC != 0 {
        Some(ParsedResponse::Truncated)
    } else {
        Some(ParsedResponse::NoRecords)
    }
}
