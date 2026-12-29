//! What can take the place of the IP stack in `ip/`, behind the same functions, to test all that is
//! below it. It sends back the frames of an experiment.

use core::mem::MaybeUninit;

use ip::{Buffer, Connection, FRAME, Link};

/// Reserved for experiments.
const ETHER_TYPE: [u8; 2] = [0x88, 0xb5];

pub struct Stack {
    mac: [u8; 6],
    frame: Buffer,
    /// How much of `frame` is still to be sent.
    to_send: usize,
}

impl Stack {
    /// The IP stack has a random number too.
    pub fn new_in(place: &mut MaybeUninit<Self>, mac: [u8; 6], _random: [u8; 32]) -> &mut Self {
        place.write(Self {
            mac,
            frame: Buffer([0; FRAME]),
            to_send: 0,
        })
    }

    /// The board's IP address, once it has one.
    pub fn address(&self) -> Option<[u8; 4]> {
        None
    }

    pub fn listen(&mut self, _port: u16) -> bool {
        false
    }

    pub fn listen_for_program(&mut self, _port: u16) -> bool {
        false
    }

    pub fn is_listening(&self, _port: u16) -> bool {
        false
    }

    pub fn unlisten(&mut self, _port: u16) {}

    pub fn ports(&self) -> impl Iterator<Item = u16> {
        core::iter::empty()
    }

    pub fn accept(&mut self, _port: u16) -> Option<Connection> {
        None
    }

    pub fn is_waiting(&self, _port: u16) -> bool {
        false
    }

    pub fn can_read(&self, _from: Connection) -> bool {
        true
    }

    pub fn has_room(&self, _to: Connection) -> bool {
        false
    }

    pub fn read(&mut self, _from: Connection, _bytes: &mut [u8]) -> Option<usize> {
        Some(0)
    }

    pub fn can_write(&self, _to: Connection) -> bool {
        false
    }

    pub fn write(&mut self, _to: Connection, _bytes: &[u8]) -> usize {
        0
    }

    pub fn close(&mut self, _connection: Connection) {}

    pub fn abort(&mut self, _connection: Connection) {}

    pub fn peer(&self, _of: Connection) -> Option<([u8; 4], u16)> {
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
