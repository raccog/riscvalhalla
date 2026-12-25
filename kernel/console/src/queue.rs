//! Bytes, first in, first out.

pub struct Queue<const N: usize> {
    bytes: [u8; N],
    first: usize,
    count: usize,
}

impl<const N: usize> Queue<N> {
    pub fn new() -> Self {
        Self {
            bytes: [0; N],
            first: 0,
            count: 0,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    pub fn room(&self) -> usize {
        N - self.count
    }

    /// There has to be room.
    pub fn push(&mut self, byte: u8) {
        assert!(self.room() > 0);
        self.bytes[(self.first + self.count) % N] = byte;
        self.count += 1;
    }

    pub fn pop(&mut self) -> Option<u8> {
        if self.is_empty() {
            return None;
        }
        let byte = self.bytes[self.first];
        self.first = (self.first + 1) % N;
        self.count -= 1;
        Some(byte)
    }
}
