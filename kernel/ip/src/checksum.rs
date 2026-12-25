//! RFC 1071 Internet checksum, shared by IPv4, ICMP, UDP, and TCP.

/// Incremental 16-bit one's-complement checksum accumulator.
#[derive(Clone, Copy, Default, Debug)]
pub struct Checksum {
    sum: u32,
    odd: bool,
}

impl Checksum {
    pub const fn new() -> Self {
        Self { sum: 0, odd: false }
    }

    /// Feeds a byte slice into the checksum. Odd-length slices are handled across calls.
    pub fn add_bytes(&mut self, mut bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        if self.odd {
            self.sum += u32::from(bytes[0]);
            bytes = &bytes[1..];
            self.odd = false;
        }
        let mut chunks = bytes.chunks_exact(2);
        for chunk in &mut chunks {
            self.sum += u32::from(u16::from_be_bytes([chunk[0], chunk[1]]));
        }
        if let [last] = chunks.remainder() {
            self.sum += u32::from(*last) << 8;
            self.odd = true;
        }
    }

    /// Feeds a big-endian 16-bit word (aligned to the current stream position).
    pub fn add_u16(&mut self, value: u16) {
        self.add_bytes(&value.to_be_bytes());
    }

    /// Feeds the 12-byte IPv4 pseudo-header used by UDP and TCP checksums.
    pub fn add_ipv4_pseudo_header(&mut self, src: [u8; 4], dst: [u8; 4], protocol: u8, len: u16) {
        self.add_bytes(&src);
        self.add_bytes(&dst);
        self.add_bytes(&[0, protocol]);
        self.add_u16(len);
    }

    /// Folds carries and returns the one's-complement checksum.
    pub fn finish(self) -> u16 {
        let mut sum = self.sum;
        while sum >> 16 != 0 {
            sum = (sum & 0xffff) + (sum >> 16);
        }
        !(sum as u16)
    }
}

/// Computes the RFC 1071 Internet checksum of `bytes`.
///
/// For a valid header or message that already includes its checksum field, this returns `0`.
pub fn compute(bytes: &[u8]) -> u16 {
    let mut c = Checksum::new();
    c.add_bytes(bytes);
    c.finish()
}
