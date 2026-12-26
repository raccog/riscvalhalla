//! What is kept of a password: a salt, and a hash of both that takes a while. It is PBKDF2 with
//! HMAC and SHA-256 (RFC 8018, RFC 2104 and FIPS 180-4), for one block of output.

#![no_std]

#[cfg(test)]
extern crate std;

/// Enough for a password that is long and random, and none is enough for another kind.
pub const ROUNDS: usize = 1000;
/// In characters, so that it is one of the first kind.
pub const SHORTEST: usize = 16;
/// In bytes, as the shell has room for this.
pub const LONGEST: usize = 256;

pub type Hash = [u8; 32];

#[derive(Clone, Copy, Debug)]
pub struct Kept {
    pub salt: [u8; 16],
    pub hash: Hash,
}

impl Kept {
    pub fn new(password: &[u8], salt: [u8; 16]) -> Self {
        let hash = pbkdf2(password, &salt, ROUNDS);
        Self { salt, hash }
    }

    /// Takes the same time wherever they differ.
    pub fn is(&self, password: &[u8]) -> bool {
        let hash = pbkdf2(password, &self.salt, ROUNDS);
        let bits = hash.iter().zip(&self.hash).map(|(a, b)| a ^ b);
        core::hint::black_box(bits.fold(0, |all, bits| all | bits)) == 0
    }
}

fn pbkdf2(password: &[u8], salt: &[u8], rounds: usize) -> Hash {
    let hmac = Hmac::new(password);
    let mut last = hmac.of(&[salt, &1u32.to_be_bytes()]);
    let mut all = last;
    for _ in 1..rounds {
        last = hmac.of(&[&last]);
        all.iter_mut()
            .zip(last)
            .for_each(|(all, last)| *all ^= last);
    }
    all
}

/// Both hashes, as they are after the key.
struct Hmac {
    inner: Sha256,
    outer: Sha256,
}

impl Hmac {
    fn new(key: &[u8]) -> Self {
        let mut block = [0; BLOCK];
        if key.len() > BLOCK {
            block[..32].copy_from_slice(&sha256(&[key]));
        } else {
            block[..key.len()].copy_from_slice(key);
        }
        let start = |pad: u8| {
            let mut hash = Sha256::new();
            hash.add(&block.map(|byte| byte ^ pad));
            hash
        };
        Self {
            inner: start(0x36),
            outer: start(0x5c),
        }
    }

    fn of(&self, parts: &[&[u8]]) -> Hash {
        let mut inner = self.inner.clone();
        parts.iter().for_each(|part| inner.add(part));
        let mut outer = self.outer.clone();
        outer.add(&inner.finish());
        outer.finish()
    }
}

/// HMAC with SHA-256, for keys that are made from a secret.
pub fn hmac(key: &[u8], message: &[u8]) -> Hash {
    Hmac::new(key).of(&[message])
}

fn sha256(parts: &[&[u8]]) -> Hash {
    let mut hash = Sha256::new();
    parts.iter().for_each(|part| hash.add(part));
    hash.finish()
}

const BLOCK: usize = 64;

/// `add` what is to be hashed, in any number of parts, and then `finish`.
#[derive(Clone)]
pub struct Sha256 {
    state: [u32; 8],
    block: [u8; BLOCK],
    /// Of all bytes so far. Those that fill no block are in `block`.
    length: usize,
}

/// The first bits of the fractions of the roots of the first primes: square roots for the state,
/// and cube roots for the rounds.
const START: [u32; 8] = [
    0x6a09_e667,
    0xbb67_ae85,
    0x3c6e_f372,
    0xa54f_f53a,
    0x510e_527f,
    0x9b05_688c,
    0x1f83_d9ab,
    0x5be0_cd19,
];
const K: [u32; 64] = [
    0x428a_2f98,
    0x7137_4491,
    0xb5c0_fbcf,
    0xe9b5_dba5,
    0x3956_c25b,
    0x59f1_11f1,
    0x923f_82a4,
    0xab1c_5ed5,
    0xd807_aa98,
    0x1283_5b01,
    0x2431_85be,
    0x550c_7dc3,
    0x72be_5d74,
    0x80de_b1fe,
    0x9bdc_06a7,
    0xc19b_f174,
    0xe49b_69c1,
    0xefbe_4786,
    0x0fc1_9dc6,
    0x240c_a1cc,
    0x2de9_2c6f,
    0x4a74_84aa,
    0x5cb0_a9dc,
    0x76f9_88da,
    0x983e_5152,
    0xa831_c66d,
    0xb003_27c8,
    0xbf59_7fc7,
    0xc6e0_0bf3,
    0xd5a7_9147,
    0x06ca_6351,
    0x1429_2967,
    0x27b7_0a85,
    0x2e1b_2138,
    0x4d2c_6dfc,
    0x5338_0d13,
    0x650a_7354,
    0x766a_0abb,
    0x81c2_c92e,
    0x9272_2c85,
    0xa2bf_e8a1,
    0xa81a_664b,
    0xc24b_8b70,
    0xc76c_51a3,
    0xd192_e819,
    0xd699_0624,
    0xf40e_3585,
    0x106a_a070,
    0x19a4_c116,
    0x1e37_6c08,
    0x2748_774c,
    0x34b0_bcb5,
    0x391c_0cb3,
    0x4ed8_aa4a,
    0x5b9c_ca4f,
    0x682e_6ff3,
    0x748f_82ee,
    0x78a5_636f,
    0x84c8_7814,
    0x8cc7_0208,
    0x90be_fffa,
    0xa450_6ceb,
    0xbef9_a3f7,
    0xc671_78f2,
];

impl Default for Sha256 {
    fn default() -> Self {
        Self::new()
    }
}

impl Sha256 {
    pub fn new() -> Self {
        Self {
            state: START,
            block: [0; BLOCK],
            length: 0,
        }
    }

    pub fn add(&mut self, mut bytes: &[u8]) {
        while !bytes.is_empty() {
            let at = self.length % BLOCK;
            let (now, later) = bytes.split_at(bytes.len().min(BLOCK - at));
            self.block[at..at + now.len()].copy_from_slice(now);
            self.length += now.len();
            if self.length.is_multiple_of(BLOCK) {
                self.compress();
            }
            bytes = later;
        }
    }

    /// Adds a one, zeroes, and the length in bits at the end of a block.
    pub fn finish(mut self) -> Hash {
        let bits = self.length as u64 * 8;
        let mut end = [0; BLOCK + 8];
        end[0] = 0x80;
        let zeroes = (2 * BLOCK - 9 - self.length % BLOCK) % BLOCK;
        end[1 + zeroes..][..8].copy_from_slice(&bits.to_be_bytes());
        self.add(&end[..zeroes + 9]);
        let mut hash = [0; 32];
        for (bytes, word) in hash.chunks_mut(4).zip(self.state) {
            bytes.copy_from_slice(&word.to_be_bytes());
        }
        hash
    }

    fn compress(&mut self) {
        let mut w = [0u32; 64];
        for (word, bytes) in w.iter_mut().zip(self.block.as_chunks::<4>().0) {
            *word = u32::from_be_bytes(*bytes);
        }
        for i in 16..64 {
            let (a, b) = (w[i - 15], w[i - 2]);
            let a = a.rotate_right(7) ^ a.rotate_right(18) ^ a >> 3;
            let b = b.rotate_right(17) ^ b.rotate_right(19) ^ b >> 10;
            w[i] = (w[i - 16].wrapping_add(a))
                .wrapping_add(w[i - 7])
                .wrapping_add(b);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = self.state;
        for (k, w) in K.iter().zip(w) {
            let sum = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let choice = e & f ^ !e & g;
            let first = (h.wrapping_add(sum))
                .wrapping_add(choice)
                .wrapping_add(*k)
                .wrapping_add(w);
            let sum = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let majority = a & b ^ a & c ^ b & c;
            let second = sum.wrapping_add(majority);
            (h, g, f, e) = (g, f, e, d.wrapping_add(first));
            (d, c, b, a) = (c, b, a, first.wrapping_add(second));
        }
        for (state, word) in self.state.iter_mut().zip([a, b, c, d, e, f, g, h]) {
            *state = state.wrapping_add(word);
        }
    }
}

#[cfg(test)]
mod tests;
