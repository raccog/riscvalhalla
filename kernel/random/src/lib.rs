//! Random numbers from the samples of eight ring oscillators. Each ring is tested all the time, and
//! one that fails is not counted any more. The samples are hashed into a key, and the answers are
//! made of that.

#![no_std]

#[cfg(test)]
extern crate std;

use password::{Hash, Sha256};

pub const RINGS: usize = 8;
/// With fewer good rings than this there are no random numbers.
pub const FEWEST: usize = 4;
/// Samples of each ring that are looked at together. In a `Block` each byte has one of each ring,
/// ring 0's in its bit 0, and the first byte of the first word is the oldest.
pub const TOGETHER: usize = 64;
pub type Block = [u64; TOGETHER / 8];

/// The tests of NIST SP 800-90B, 4.4, for rings that have half a bit of entropy in each sample, and
/// a false alarm once in 2^40. A ring fails with `REPEATED` equal samples in a row (1 + 40 / 0.5),
/// or with `MOST` samples of one value in `WINDOW`, which is the size that the standard has for
/// samples of one bit (1 + CRITBINOM(1024, 2^-0.5, 1 - 2^-40)).
const REPEATED: u32 = 81;
const MOST: u32 = 824;
pub const WINDOW: usize = 1024;
/// The standard's tests do not notice a ring that has locked to the clock and repeats 0, 1, 0, 1. So
/// each sample is also compared with the ones up to this many before, and `MOST` in a window may not
/// be equal, or different.
const FARTHEST: usize = 8;

#[derive(Clone, Copy)]
struct Ring {
    good: bool,
    /// The last samples, the newest in the highest bit.
    last: u64,
    /// How many there are of the newest value in a row.
    run: u32,
    /// In the window so far: ones, and samples equal to and different from the one 1 to 8 before.
    ones: u32,
    equal: [u32; FARTHEST],
    different: [u32; FARTHEST],
}

impl Ring {
    const NEW: Self = Self {
        good: true,
        last: 0,
        run: 0,
        ones: 0,
        equal: [0; FARTHEST],
        different: [0; FARTHEST],
    };

    /// Takes the next samples, the oldest in the lowest bit. `seen` is how many there have been in
    /// this window, and `is_first` whether there were none before that.
    fn test(&mut self, samples: u64, seen: usize, is_first: bool) {
        if seen == 0 {
            self.ones = 0;
            self.equal = [0; FARTHEST];
            self.different = [0; FARTHEST];
        }
        let mut most = 0;
        for i in 0..FARTHEST {
            let distance = i + 1;
            let before = samples << distance | self.last >> (64 - distance);
            // At the very start there are no samples before.
            let compared = if is_first { !0 << distance } else { !0 };
            let different = samples ^ before;
            if distance == 1 {
                self.count_repeated(!different & compared);
            }
            self.equal[i] += (!different & compared).count_ones();
            self.different[i] += (different & compared).count_ones();
            most = most.max(self.equal[i]).max(self.different[i]);
        }
        self.ones += samples.count_ones();
        let zeroes = (seen + TOGETHER) as u32 - self.ones;
        if most.max(self.ones).max(zeroes) >= MOST {
            self.good = false;
        }
        self.last = samples;
    }

    /// Takes which samples are equal to the one before.
    fn count_repeated(&mut self, equal: u64) {
        // A run that begins and ends in these is too short to matter.
        const { assert!(REPEATED as usize > TOGETHER) };
        self.run += equal.trailing_ones();
        if self.run >= REPEATED {
            self.good = false;
        }
        if equal != !0 {
            self.run = 1 + equal.leading_ones();
        }
    }
}

pub struct Source {
    rings: [Ring; RINGS],
    /// Samples of each ring in this window.
    seen: usize,
    /// Of the samples in this window.
    samples: Sha256,
    key: Hash,
    is_first: bool,
    is_ready: bool,
}

impl Default for Source {
    fn default() -> Self {
        Self::new()
    }
}

impl Source {
    pub fn new() -> Self {
        Self {
            rings: [Ring::NEW; RINGS],
            seen: 0,
            samples: Sha256::new(),
            key: [0; 32],
            is_first: true,
            is_ready: false,
        }
    }

    /// Takes the next samples. They get into the key a window at a time, with at least twice as many
    /// bits of entropy as the key has if the good rings are as good as the tests expect. If less came
    /// at a time, someone who had known the key once could go on guessing what came to it.
    pub fn add(&mut self, block: &Block) {
        for (i, ring) in self.rings.iter_mut().enumerate() {
            ring.test(of_ring(block, i), self.seen, self.is_first);
        }
        self.is_first = false;
        block
            .iter()
            .for_each(|word| self.samples.add(&word.to_le_bytes()));
        self.seen += TOGETHER;
        if self.seen == WINDOW {
            let samples = core::mem::replace(&mut self.samples, Sha256::new());
            self.key = self.hash(NEW_SAMPLES, &samples.finish());
            self.seen = 0;
            self.is_ready = true;
        }
    }

    /// Whether the samples of a whole window have been tested. Until then there are no numbers.
    pub fn is_ready(&self) -> bool {
        self.is_ready
    }

    pub fn good_rings(&self) -> usize {
        self.rings.iter().filter(|ring| ring.good).count()
    }

    /// None if too few rings are good. The key is another one afterwards, from which nobody can tell
    /// what this was.
    pub fn random(&mut self) -> Option<Hash> {
        if !self.is_ready || self.good_rings() < FEWEST {
            return None;
        }
        let answer = self.hash(ANSWER, &[]);
        self.key = self.hash(NEXT_KEY, &[]);
        Some(answer)
    }

    fn hash(&self, purpose: u8, more: &[u8]) -> Hash {
        let mut hash = Sha256::new();
        hash.add(&self.key);
        hash.add(&[purpose]);
        hash.add(more);
        hash.finish()
    }
}

/// What the key is hashed for, so that no hash is used for two things.
const NEXT_KEY: u8 = 0;
const ANSWER: u8 = 1;
const NEW_SAMPLES: u8 = 2;

/// The samples of one ring, the oldest in the lowest bit.
fn of_ring(block: &Block, ring: usize) -> u64 {
    // Multiplied by this, bit 0 of byte n gets to bit 56 + n, and no two bits meet.
    const GATHER: u64 = 0x0102_0408_1020_4080;
    let bytes =
        block.map(|word| ((word >> ring & 0x0101_0101_0101_0101).wrapping_mul(GATHER) >> 56) as u8);
    u64::from_le_bytes(bytes)
}

#[cfg(test)]
mod tests;
