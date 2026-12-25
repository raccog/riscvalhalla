//! The IP stack. So far it has only its edges: `Link` below, and the functions of `Stack` for the
//! network server above. None of them may wait, as the server waits for everything in one place.
//! Times are in microseconds.

#![cfg_attr(not(test), no_std)]

#[cfg(test)]
mod fake;
mod link;
#[cfg(test)]
mod tests;

pub use link::{Buffer, FRAME, Link};

/// Names an open connection.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Connection(pub usize);

pub struct Stack {
    frame: Buffer,
}

impl Stack {
    /// So far `random` is only the time since the start, so others may guess it.
    pub fn new(_mac: [u8; 6], _random: u64) -> Self {
        Self {
            frame: Buffer([0; FRAME]),
        }
    }

    /// Handles every frame that has come, and sends what is due. Returns the time at which it has
    /// to be called again even if nothing comes.
    pub fn poll(&mut self, link: &mut impl Link, _now: u64) -> Option<u64> {
        // All have to be taken, or the driver runs out of buffers.
        while let Some(_length) = link.receive(&mut self.frame.0) {}
        None
    }

    /// The board's IP address, once it has one.
    pub fn address(&self) -> Option<[u8; 4]> {
        None
    }

    /// Returns false if there is no room for another port.
    pub fn listen(&mut self, _port: u16) -> bool {
        false
    }

    /// An open connection to this port that was not returned before.
    pub fn accept(&mut self, _port: u16) -> Option<Connection> {
        None
    }

    /// None if nothing has come yet. Some(0) once the other end has closed or is lost.
    pub fn read(&mut self, _from: Connection, _bytes: &mut [u8]) -> Option<usize> {
        Some(0)
    }

    /// Returns how many bytes it had room for.
    pub fn write(&mut self, _to: Connection, _bytes: &[u8]) -> usize {
        0
    }

    /// Sends what was written before, and then closes.
    pub fn close(&mut self, _connection: Connection) {}
}
