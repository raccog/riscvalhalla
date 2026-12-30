use super::*;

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
