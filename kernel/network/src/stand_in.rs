//! What is in the place of the IP stack until there is one, behind the same functions. It sends
//! back the frames of an experiment.

use crate::ethernet::{Buffer, FRAME};

/// What the driver gives the stack. Frames come and go without their CRC.
pub trait Link {
    /// Copies out the oldest frame that has come. Returns its length.
    fn receive(&mut self, frame: &mut [u8; FRAME]) -> Option<usize>;
    /// Returns false if there is no room now.
    fn send(&mut self, frame: &[u8]) -> bool;
}

/// Reserved for experiments.
const ETHER_TYPE: [u8; 2] = [0x88, 0xb5];

pub struct Stack {
    mac: [u8; 6],
    frame: Buffer,
    /// How much of `frame` is still to be sent.
    to_send: usize,
}

impl Stack {
    /// The IP stack is to have a random number too.
    pub fn new(mac: [u8; 6], _random: u64) -> Self {
        Self {
            mac,
            frame: Buffer([0; FRAME]),
            to_send: 0,
        }
    }

    /// The board's IP address, once it has one.
    pub fn address(&self) -> Option<[u8; 4]> {
        None
    }

    /// Handles every frame that has come, and sends what is due. Returns the time in microseconds
    /// at which it has to be called again even if nothing comes.
    pub fn poll(&mut self, link: &mut impl Link, _now: u64) -> Option<u64> {
        loop {
            // The next has to wait until this is gone, so that none is lost here.
            if self.to_send > 0 && !link.send(&self.frame.0[..self.to_send]) {
                return None;
            }
            self.to_send = 0;
            let length = link.receive(&mut self.frame.0)?;
            let frame = &mut self.frame.0[..length];
            if frame.get(12..14) == Some(&ETHER_TYPE) {
                frame.copy_within(6..12, 0);
                frame[6..12].copy_from_slice(&self.mac);
                self.to_send = length;
            }
        }
    }
}
