//! A network for the tests: they put frames in, and look at what the stack sent.

use std::collections::VecDeque;

use crate::{FRAME, Link};

pub struct FakeLink {
    /// Those that the stack has not received yet, the oldest first.
    pub incoming: VecDeque<Vec<u8>>,
    /// What the stack has sent, the oldest first.
    pub sent: Vec<Vec<u8>>,
    /// How many more it can send before there is no room.
    pub room: usize,
}

impl FakeLink {
    pub fn new() -> Self {
        Self {
            incoming: VecDeque::new(),
            sent: Vec::new(),
            room: usize::MAX,
        }
    }

    pub fn put(&mut self, frame: &[u8]) {
        assert!(frame.len() <= FRAME, "the driver drops longer ones");
        self.incoming.push_back(frame.to_vec());
    }
}

impl Link for FakeLink {
    fn receive(&mut self, frame: &mut [u8; FRAME]) -> Option<usize> {
        let next = self.incoming.pop_front()?;
        frame[..next.len()].copy_from_slice(&next);
        Some(next.len())
    }

    fn send(&mut self, frame: &[u8]) -> bool {
        if frame.len() > FRAME || self.room == 0 {
            return false;
        }
        self.room -= 1;
        self.sent.push(frame.to_vec());
        true
    }
}
