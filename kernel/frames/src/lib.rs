//! How Ethernet frames get from one program to another: by memory that both have, as a message has
//! room for only 40 bytes. There is a queue for each direction. One program puts frames into it, and
//! the other takes them out, so neither needs a lock.
//!
//! Neither trusts the other. Whatever that one writes here, no index leaves the queue and no length
//! the frame, so it can only spoil the frames, which the network could do as well. All that both
//! have is atomic, so that Rust allows them to change it at the same time.
//!
//! Who has put something in tells the other, by a signal. Who takes something out does so only if
//! the queue was full and the other waits for room. `take_news` says when that is due.

#![cfg_attr(not(test), no_std)]

use core::sync::atomic::{
    AtomicU64, AtomicUsize,
    Ordering::{Acquire, Relaxed, Release, SeqCst},
};

/// The longest frame, without its CRC.
pub const FRAME: usize = 1514;
const WORDS: usize = FRAME.div_ceil(8);

/// A frame, its first byte in the lowest bits.
pub type Words = [AtomicU64; WORDS];

struct Slot {
    length: AtomicUsize,
    words: Words,
}

/// On lines of its own for each program, as each writes only its part.
#[repr(align(64))]
struct Line<T>(T);

#[repr(C)]
pub struct Queue<const SLOTS: usize> {
    /// How many frames were ever put in.
    put: Line<AtomicUsize>,
    /// How many were ever taken out, and not 0 if the other waits for that.
    taken: Line<(AtomicUsize, AtomicUsize)>,
    slots: [Slot; SLOTS],
}

/// What is in the memory, which begins as zeroes.
#[repr(C)]
pub struct Shared {
    /// To the network server. It may have to wait for the core, so this is the longer one.
    pub received: Queue<32>,
    /// To the driver.
    pub to_send: Queue<10>,
}

/// What `slot::FRAMES` has.
pub const SIZE: usize = 64 << 10;
const _: () = assert!(size_of::<Shared>() <= SIZE);

impl Shared {
    /// # Safety
    ///
    /// `SIZE` bytes have to be mapped there for good, which were zero at first, and which all
    /// programs use only by this.
    pub unsafe fn at(address: usize) -> &'static Self {
        // SAFETY: the caller says so, and any bytes are integers.
        unsafe { &*core::ptr::with_exposed_provenance(address) }
    }
}

impl<const SLOTS: usize> Queue<SLOTS> {
    #[cfg(test)]
    fn new() -> Self {
        Self {
            put: Line(AtomicUsize::new(0)),
            taken: Line((AtomicUsize::new(0), AtomicUsize::new(0))),
            slots: core::array::from_fn(|_| Slot {
                length: AtomicUsize::new(0),
                words: [const { AtomicU64::new(0) }; WORDS],
            }),
        }
    }
}

/// The end at which frames are put in. There is to be only one.
pub struct Producer<'a, const SLOTS: usize> {
    queue: &'a Queue<SLOTS>,
    /// Its own count, as the other program could change the one in the queue.
    put: usize,
    news: bool,
}

impl<'a, const SLOTS: usize> Producer<'a, SLOTS> {
    pub fn new(queue: &'a Queue<SLOTS>) -> Self {
        Self {
            queue,
            put: 0,
            news: false,
        }
    }

    /// Where the next frame goes, or none if the queue is full. Then the other end tells once it is
    /// not.
    pub fn room(&self) -> Option<&'a Words> {
        let Line((taken, waits)) = &self.queue.taken;
        let is_full = || self.put.wrapping_sub(taken.load(SeqCst)) >= SLOTS;
        if is_full() {
            waits.store(1, SeqCst);
            // One may have been taken before the other end could see that.
            if is_full() {
                return None;
            }
        }
        Some(&self.queue.slots[self.put % SLOTS].words)
    }

    /// The frame is where `room` has said.
    pub fn put(&mut self, length: usize) {
        let slot = &self.queue.slots[self.put % SLOTS];
        slot.length.store(length, Relaxed);
        self.put = self.put.wrapping_add(1);
        self.queue.put.0.store(self.put, Release);
        self.news = true;
    }

    /// Returns false if there is no room now, or if it is too long.
    pub fn send(&mut self, frame: &[u8]) -> bool {
        if frame.len() > FRAME {
            return false;
        }
        let Some(words) = self.room() else {
            return false;
        };
        store(words, frame);
        self.put(frame.len());
        true
    }

    /// Whether the other end is to be told, once.
    pub fn take_news(&mut self) -> bool {
        core::mem::take(&mut self.news)
    }
}

/// The end at which frames are taken out. There is to be only one.
pub struct Consumer<'a, const SLOTS: usize> {
    queue: &'a Queue<SLOTS>,
    taken: usize,
    news: bool,
}

impl<'a, const SLOTS: usize> Consumer<'a, SLOTS> {
    pub fn new(queue: &'a Queue<SLOTS>) -> Self {
        Self {
            queue,
            taken: 0,
            news: false,
        }
    }

    /// The oldest frame and its length. It stays until `done`.
    pub fn next(&self) -> Option<(&'a Words, usize)> {
        if self.queue.put.0.load(Acquire) == self.taken {
            return None;
        }
        let slot = &self.queue.slots[self.taken % SLOTS];
        Some((&slot.words, slot.length.load(Relaxed).min(FRAME)))
    }

    pub fn done(&mut self) {
        let Line((taken, waits)) = &self.queue.taken;
        self.taken = self.taken.wrapping_add(1);
        taken.store(self.taken, SeqCst);
        self.news |= waits.swap(0, SeqCst) != 0;
    }

    /// Copies out the oldest frame. Returns its length.
    pub fn receive(&mut self, frame: &mut [u8; FRAME]) -> Option<usize> {
        let (words, length) = self.next()?;
        load(words, &mut frame[..length]);
        self.done();
        Some(length)
    }

    /// As that of `Producer`.
    pub fn take_news(&mut self) -> bool {
        core::mem::take(&mut self.news)
    }
}

/// Without a byte at a time if the frame is aligned.
fn load(from: &Words, frame: &mut [u8]) {
    let mut from = from.iter().map(|word| word.load(Relaxed));
    // SAFETY: any bytes are a u64.
    let (before, words, after) = unsafe { frame.align_to_mut::<u64>() };
    if before.is_empty() {
        words
            .iter_mut()
            .zip(&mut from)
            .for_each(|(to, word)| *to = word);
        put_bytes(&mut from, after);
    } else {
        put_bytes(&mut from, frame);
    }
}

fn put_bytes(from: &mut impl Iterator<Item = u64>, to: &mut [u8]) {
    for (bytes, word) in to.chunks_mut(8).zip(from) {
        bytes.copy_from_slice(&word.to_le_bytes()[..bytes.len()]);
    }
}

fn store(to: &Words, frame: &[u8]) {
    let word = |bytes: &[u8]| {
        let mut all = [0; 8];
        all[..bytes.len()].copy_from_slice(bytes);
        u64::from_le_bytes(all)
    };
    // SAFETY: as above.
    let (before, words, after) = unsafe { frame.align_to::<u64>() };
    if before.is_empty() {
        let last = (!after.is_empty()).then(|| word(after));
        let all = words.iter().copied().chain(last);
        to.iter()
            .zip(all)
            .for_each(|(to, word)| to.store(word, Relaxed));
    } else {
        let all = frame.chunks(8).map(word);
        to.iter()
            .zip(all)
            .for_each(|(to, word)| to.store(word, Relaxed));
    }
}

#[cfg(test)]
mod tests;
