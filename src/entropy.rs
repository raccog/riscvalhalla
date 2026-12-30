//! Ring-oscillator entropy sampler (`rtl/soc/entropy.sv`) and read-only board secret
//! (`0x100b_0000` in `rtl/soc/peripherals.sv`) for the Rust simulator.

use std::any::Any;
use std::collections::VecDeque;

use crate::bus::{BusError, Device};

const SHORTEST_INTERVAL: u16 = 16;
const USUAL_INTERVAL: u16 = 8192;
const ALL_RINGS: u8 = 8;
const BUFFER_WORDS: usize = 32;
/// Core clock cycles per `mtime` tick on the board (48 MHz / 12 MHz).
const CLOCKS_PER_TICK: u64 = 4;

/// Ring oscillator model matching `rtl/tb/ring_model.h`.
#[derive(Debug, Clone)]
pub struct RingModel {
    rings: [Ring; 8],
    random: u64,
}

#[derive(Debug, Clone, Default)]
struct Ring {
    phase: i64,
    pattern: Vec<bool>,
    from_cycle: u64,
}

impl Default for RingModel {
    fn default() -> Self {
        Self::new(0)
    }
}

impl RingModel {
    const CLOCK_FS: i64 = 20_833_333;
    const JITTER_FS: i64 = 14_216;
    const PERIODS_FS: [i64; 8] = [
        2_513_117, 2_701_931, 2_622_079, 2_894_651, 2_467_813, 3_105_419, 2_790_643, 2_957_261,
    ];

    pub fn new(seed: u64) -> Self {
        let mut model = Self {
            rings: std::array::from_fn(|_| Ring::default()),
            random: 0,
        };
        model.seed(seed);
        model
    }

    pub fn seed(&mut self, seed: u64) {
        self.random = self
            .random
            .wrapping_add(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15));
    }

    /// Parses `RING=PATTERN` or `RING=PATTERN@MS` (ring 0..=7, binary digits, optional start ms).
    pub fn set_pattern(&mut self, spec: &str) -> Result<(), String> {
        let (pattern_part, from_cycle) = match spec.split_once('@') {
            Some((left, ms)) => {
                let ms: u64 = ms
                    .parse()
                    .map_err(|_| format!("invalid ring start time in {spec:?}"))?;
                (left, ms.saturating_mul(48_000))
            }
            None => (spec, 0),
        };
        let bytes = pattern_part.as_bytes();
        if bytes.len() < 3 || !(b'0'..=b'7').contains(&bytes[0]) || bytes[1] != b'=' {
            return Err(format!("invalid --ring specification: {spec:?}"));
        }
        let mut bits = Vec::with_capacity(bytes.len() - 2);
        for &b in &bytes[2..] {
            match b {
                b'0' => bits.push(false),
                b'1' => bits.push(true),
                _ => return Err(format!("invalid --ring pattern in {spec:?}")),
            }
        }
        let idx = (bytes[0] - b'0') as usize;
        self.rings[idx].pattern = bits;
        self.rings[idx].from_cycle = from_cycle;
        Ok(())
    }

    /// Advances the oscillator state by `cycles` core clocks and returns the 8-bit sample.
    fn sample_at(&mut self, cycle: u64, delta_cycles: u64) -> u8 {
        // splitmix64 — one draw per sample keeps simulation fast while preserving full entropy
        // when sampling at `interval >= 16` clocks.
        self.random = self.random.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut r = self.random;
        r = (r ^ (r >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        r = (r ^ (r >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        r ^= r >> 31;

        let mut out = 0u8;
        for (i, ring) in self.rings.iter_mut().enumerate() {
            let level = if !ring.pattern.is_empty() && cycle >= ring.from_cycle {
                let step = (cycle >> 13) as usize % ring.pattern.len();
                ring.pattern[step]
            } else {
                // Fold elapsed phase plus jitter derived from splitmix64 so every sample has fresh
                // independent bit entropy across all 8 rings.
                let period = Self::PERIODS_FS[i];
                let jitter = (((r >> (i * 8)) & 0xff) as i64 - 128) * Self::JITTER_FS;
                let step = ((delta_cycles as i128 * Self::CLOCK_FS as i128 + jitter as i128)
                    .rem_euclid(period as i128)) as i64;
                ring.phase = (ring.phase + step).rem_euclid(period);
                ring.phase < period / 2
            };
            if level {
                out |= 1 << i;
            }
        }
        out
    }
}

/// Memory-mapped ring oscillator sampler at `0x100a_0000` (4 KiB).
#[derive(Debug, Clone)]
pub struct Entropy {
    rings: RingModel,
    rings_on: bool,
    interval: u16,
    select: u8,
    lost: bool,
    cycle: u64,
    next_sample: u64,
    word: u64,
    count: u8,
    buffer: VecDeque<u64>,
}

impl Default for Entropy {
    fn default() -> Self {
        Self::new(RingModel::default())
    }
}

impl Entropy {
    pub fn new(rings: RingModel) -> Self {
        Self {
            rings,
            rings_on: false,
            interval: USUAL_INTERVAL,
            select: ALL_RINGS,
            lost: false,
            cycle: 0,
            next_sample: 0,
            word: 0,
            count: 0,
            buffer: VecDeque::with_capacity(BUFFER_WORDS),
        }
    }

    fn restart(&mut self) {
        self.buffer.clear();
        self.count = 0;
        self.word = 0;
        self.lost = false;
        self.next_sample = self.cycle.saturating_add(u64::from(self.interval));
    }

    fn take_sample(&mut self) {
        let interval = u64::from(self.interval);
        let sample = self.rings.sample_at(self.cycle, interval);
        self.next_sample = self.cycle.saturating_add(interval);
        if self.buffer.len() >= BUFFER_WORDS {
            self.lost = true;
            return;
        }
        if self.select == ALL_RINGS {
            self.word = (u64::from(sample) << 56) | (self.word >> 8);
            self.count += 1;
            if self.count == 8 {
                self.buffer.push_back(self.word);
                self.count = 0;
                self.word = 0;
            }
        } else {
            let bit = u64::from((sample >> self.select) & 1);
            self.word = (bit << 63) | (self.word >> 1);
            self.count += 1;
            if self.count == 64 {
                self.buffer.push_back(self.word);
                self.count = 0;
                self.word = 0;
            }
        }
    }
}

impl Device for Entropy {
    fn read(&mut self, offset: u64, len: u64) -> Result<u64, BusError> {
        if len != 8 || !offset.is_multiple_of(8) {
            return Err(BusError);
        }
        Ok(match offset {
            0x00 => u64::from(self.rings_on),
            0x08 => u64::from(self.interval),
            0x10 => u64::from(self.select),
            0x18 => (u64::from(self.lost) << 1) | u64::from(!self.buffer.is_empty()),
            0x20 => self.buffer.pop_front().unwrap_or(0),
            _ => 0,
        })
    }

    fn write(&mut self, offset: u64, len: u64, value: u64) -> Result<(), BusError> {
        if len != 8 || !offset.is_multiple_of(8) {
            return Err(BusError);
        }
        match offset {
            0x00 => {
                self.rings_on = (value & 1) != 0;
                self.restart();
            }
            0x08 => {
                self.interval = if value > u64::from(u16::MAX) {
                    u16::MAX
                } else {
                    (value as u16).max(SHORTEST_INTERVAL)
                };
                self.restart();
            }
            0x10 => {
                self.select = if value < u64::from(ALL_RINGS) {
                    value as u8
                } else {
                    ALL_RINGS
                };
                self.restart();
            }
            0x18 if (value & 2) != 0 => self.lost = false,
            _ => {}
        }
        Ok(())
    }

    #[inline]
    fn tick(&mut self) {
        self.cycle = self.cycle.wrapping_add(CLOCKS_PER_TICK);
        if self.rings_on && self.cycle >= self.next_sample {
            self.take_sample();
        }
    }

    fn needs_tick(&self) -> bool {
        true
    }

    fn reset(&mut self) {
        self.rings_on = false;
        self.interval = USUAL_INTERVAL;
        self.select = ALL_RINGS;
        self.cycle = 0;
        self.restart();
    }

    fn copy(&self) -> Option<Box<dyn Device>> {
        Some(Box::new(self.clone()))
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

/// Read-only 4 KiB page at `0x100b_0000` holding the 32-byte board secret (or zeroes).
#[derive(Debug, Clone)]
pub struct BoardSecret {
    bytes: [u8; 32],
}

impl BoardSecret {
    pub fn new(bytes: [u8; 32]) -> Self {
        Self { bytes }
    }
}

impl Device for BoardSecret {
    fn read(&mut self, offset: u64, len: u64) -> Result<u64, BusError> {
        if len == 0 || len > 8 || offset.checked_add(len).is_none_or(|e| e > 4096) {
            return Err(BusError);
        }
        let mut out = 0u64;
        for i in 0..len as usize {
            let idx = offset as usize + i;
            let byte = if idx < self.bytes.len() {
                self.bytes[idx]
            } else {
                0
            };
            out |= u64::from(byte) << (8 * i);
        }
        Ok(out)
    }

    fn write(&mut self, _offset: u64, _len: u64, _value: u64) -> Result<(), BusError> {
        Err(BusError)
    }

    fn copy(&self) -> Option<Box<dyn Device>> {
        Some(Box::new(self.clone()))
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn samples_words_and_honors_stuck_rings() {
        let mut model = RingModel::new(42);
        model.set_pattern("0=0").unwrap();
        model.set_pattern("1=1").unwrap();
        let mut dev = Entropy::new(model);

        // Must reject narrow accesses.
        assert!(dev.read(0x00, 4).is_err());
        assert!(dev.write(0x00, 4, 1).is_err());

        // Turn on sampling at the shortest interval (16 clocks = 4 ticks per sample).
        dev.write(0x08, 8, 16).unwrap();
        dev.write(0x10, 8, 8).unwrap();
        dev.write(0x00, 8, 1).unwrap();
        assert_eq!(dev.read(0x18, 8).unwrap() & 1, 0);

        for _ in 0..32 {
            dev.tick();
        }
        assert_eq!(dev.read(0x18, 8).unwrap() & 1, 1);
        let word = dev.read(0x20, 8).unwrap();
        for b in word.to_le_bytes() {
            assert_eq!(b & 1, 0, "ring 0 stuck at 0");
            assert_eq!((b >> 1) & 1, 1, "ring 1 stuck at 1");
        }
    }

    #[test]
    fn board_secret_is_read_only() {
        let mut raw = [0u8; 32];
        raw[0..8].copy_from_slice(&0x0123_4567_89ab_cdefu64.to_le_bytes());
        let mut dev = BoardSecret::new(raw);
        assert_eq!(dev.read(0, 8).unwrap(), 0x0123_4567_89ab_cdef);
        assert_eq!(dev.read(32, 8).unwrap(), 0);
        assert!(dev.write(0, 8, 0).is_err());
    }
}
