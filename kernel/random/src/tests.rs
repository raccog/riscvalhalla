use std::vec::Vec;

use super::*;

/// splitmix64
struct Noise(u64);

impl Noise {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ z >> 30).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ z >> 27).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ z >> 31
    }

    /// With this probability, in 1024ths.
    fn one_in(&mut self, of_1024: u64) -> bool {
        self.next() % 1024 < of_1024
    }
}

/// `sample(n, ring)` for the samples from `from` on.
fn block(from: usize, mut sample: impl FnMut(usize, usize) -> bool) -> Block {
    let mut block = [0; 8];
    for n in 0..TOGETHER {
        for ring in 0..RINGS {
            block[n / 8] |= u64::from(sample(from + n, ring)) << (n % 8 * 8 + ring);
        }
    }
    block
}

/// The tests as the standard has them, a sample at a time, and the third in the same way. Returns
/// after how many samples the first fails.
fn fails_after(samples: &[bool]) -> Option<usize> {
    let (mut run, mut same, mut ones) = (0, false, 0);
    let mut equal = [0; FARTHEST];
    let mut different = [0; FARTHEST];
    for (n, &sample) in samples.iter().enumerate() {
        if n % WINDOW == 0 {
            (ones, equal, different) = (0, [0; FARTHEST], [0; FARTHEST]);
        }
        run = if n > 0 && sample == same { run + 1 } else { 1 };
        same = sample;
        ones += u32::from(sample);
        for i in 0..FARTHEST.min(n) {
            match samples[n - i - 1] == sample {
                true => equal[i] += 1,
                false => different[i] += 1,
            }
        }
        let zeroes = (n % WINDOW + 1) as u32 - ones;
        let most = equal.iter().chain(&different).max().unwrap();
        if run >= REPEATED || ones.max(zeroes).max(*most) >= MOST {
            return Some(n + 1);
        }
    }
    None
}

#[test]
fn picks_a_ring() {
    let mut noise = Noise(1);
    let samples: Vec<u8> = (0..TOGETHER).map(|_| noise.next() as u8).collect();
    let block = block(0, |n, ring| samples[n] >> ring & 1 != 0);
    for ring in 0..RINGS {
        for (n, sample) in samples.iter().enumerate() {
            assert_eq!(
                of_ring(&block, ring) >> n & 1,
                u64::from(sample >> ring & 1)
            );
        }
    }
}

/// Rings of every kind, against the tests a sample at a time.
#[test]
fn tests_as_the_standard_does() {
    const LENGTH: usize = 6 * WINDOW;
    let mut noise = Noise(2);
    let [mut failed, mut passed] = [0; 2];
    for round in 0..200 {
        // Of each ring: how often a sample is 1, and how often it is the one some before instead.
        let kinds: [_; RINGS] = core::array::from_fn(|_| {
            let r = noise.next();
            let ones = [512, 700, 790, 830, 1010][(r % 5) as usize];
            let copied = [0, 0, 500, 700, 1000][(r >> 8) as usize % 5];
            let before = 1 + (r >> 16) as usize % 9;
            (ones, copied, before, r >> 24 & 1 != 0)
        });
        let mut rings: [Vec<bool>; RINGS] = Default::default();
        for n in 0..LENGTH {
            for (ring, &(ones, copied, before, inverted)) in rings.iter_mut().zip(&kinds) {
                let sample = match n.checked_sub(before) {
                    Some(at) if noise.one_in(copied) => ring[at] != inverted,
                    _ => noise.one_in(ones),
                };
                ring.push(sample);
            }
        }
        let expected = rings.each_ref().map(|ring| fails_after(ring));
        let mut source = Source::new();
        for from in (0..LENGTH).step_by(TOGETHER) {
            source.add(&block(from, |n, ring| rings[ring][n]));
            for (i, ring) in source.rings.iter().enumerate() {
                let good = expected[i].is_none_or(|after| after > from + TOGETHER);
                assert_eq!(ring.good, good, "round {round}, {:?}, at {from}", kinds[i]);
            }
        }
        failed += expected.iter().flatten().count();
        passed += expected.iter().filter(|after| after.is_none()).count();
    }
    assert!(
        failed > 300 && passed > 300,
        "{failed} failed, {passed} passed"
    );
}

/// The limits exactly.
#[test]
fn fails_at_the_limits() {
    // A run of this length at each place in a block, with noise around it.
    for start in 100..100 + TOGETHER {
        for (length, good) in [(80, true), (81, false), (82, false)] {
            let mut noise = Noise(3);
            let mut samples: Vec<bool> = (0..512).map(|_| noise.next() & 1 != 0).collect();
            samples[start..start + length].fill(true);
            samples[start - 1] = false;
            samples[start + length] = false;
            let mut source = Source::new();
            for from in (0..512).step_by(TOGETHER) {
                source.add(&block(from, |n, _| samples[n]));
            }
            assert_eq!(source.good_rings() == RINGS, good, "{length} from {start}");
        }
    }
    // So many of a value in a window, spread out.
    for value in [false, true] {
        for (count, good) in [(823, true), (824, false)] {
            let mut noise = Noise(4);
            let mut samples = std::vec![!value; WINDOW];
            let mut left = count;
            while left > 0 {
                let at = noise.next() as usize % WINDOW;
                left -= usize::from(samples[at] != value);
                samples[at] = value;
            }
            let mut source = Source::new();
            for from in (0..WINDOW).step_by(TOGETHER) {
                source.add(&block(from, |n, _| samples[n]));
            }
            assert_eq!(source.good_rings() == RINGS, good, "{count} of {value}");
        }
    }
}

fn add_windows(
    source: &mut Source,
    count: usize,
    noise: &mut Noise,
    stuck: usize,
    pattern: &[bool],
) {
    for _ in 0..count {
        for from in (0..WINDOW).step_by(TOGETHER) {
            let block = block(from, |n, ring| match ring < stuck {
                true => pattern[n % pattern.len()],
                false => noise.next() & 1 != 0,
            });
            source.add(&block);
        }
    }
}

/// All patterns that repeat after up to 8 samples.
#[test]
fn counts_no_ring_with_a_pattern() {
    for length in 1..=FARTHEST {
        for bits in 0..1 << length {
            let pattern: Vec<bool> = (0..length).map(|i| bits >> i & 1 != 0).collect();
            for stuck in [1, 4, 5] {
                let mut source = Source::new();
                add_windows(&mut source, 1, &mut Noise(5), stuck, &pattern);
                assert_eq!(source.good_rings(), RINGS - stuck, "{pattern:?}");
                assert_eq!(source.random().is_some(), stuck <= 4);
            }
        }
    }
}

/// Also one that was good before, and for good.
#[test]
fn stops_when_rings_fail_later() {
    let mut noise = Noise(6);
    let mut source = Source::new();
    add_windows(&mut source, 3, &mut noise, 0, &[]);
    assert!(source.random().is_some());
    add_windows(&mut source, 1, &mut noise, 5, &[true]);
    assert_eq!((source.good_rings(), source.random()), (3, None));
    add_windows(&mut source, 5, &mut noise, 0, &[]);
    assert_eq!((source.good_rings(), source.random()), (3, None));
}

#[test]
fn has_no_false_alarm() {
    let mut source = Source::new();
    add_windows(&mut source, 500, &mut Noise(7), 0, &[]);
    assert_eq!(source.good_rings(), RINGS);
}

#[test]
fn answers_what_it_should() {
    let hash = |parts: &[&[u8]]| {
        let mut hash = Sha256::new();
        parts.iter().for_each(|part| hash.add(part));
        hash.finish()
    };
    let mut noise = Noise(8);
    let mut source = Source::new();
    let mut key = [0; 32];
    let mut answers = Vec::new();
    for _ in 0..3 {
        let mut samples = Vec::new();
        for from in (0..WINDOW).step_by(TOGETHER) {
            assert_eq!(source.is_ready(), !answers.is_empty());
            let block = block(from, |_, _| noise.next() & 1 != 0);
            source.add(&block);
            samples.extend(block.iter().flat_map(|word| word.to_le_bytes()));
        }
        key = hash(&[&key, &[2], &hash(&[&samples])]);
        for _ in 0..3 {
            assert_eq!(source.random(), Some(hash(&[&key, &[1]])));
            answers.push(hash(&[&key, &[1]]));
            key = hash(&[&key, &[0]]);
        }
    }
    answers.sort();
    answers.dedup();
    assert_eq!(answers.len(), 9);
}
