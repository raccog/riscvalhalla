//! What the shell reads and writes by: a server that takes the requests of `abi::console`.

use abi::{console, slot};
use program::{call, print, read};

/// Of a line, in bytes. The rest is dropped.
pub const LONGEST: usize = 256;

pub struct Terminal {
    /// What has come and is not used yet.
    bytes: [u8; console::MOST],
    next: usize,
    count: usize,
    /// Whether the other end leaves it to this one to show what is typed.
    shows: bool,
    /// A line feed after this belongs to it.
    after_return: bool,
    /// The visitor has shown elsewhere who it is.
    pub logged_in: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Typing {
    Shown,
    Hidden,
}

/// The connection has ended.
pub struct Ended;

pub struct Line {
    pub length: usize,
    /// There was more than there is room for.
    pub cut: bool,
}

impl Terminal {
    /// Waits until somebody is there. None if nobody can come: the server has gone, or has no
    /// connections.
    pub fn accept() -> Option<Self> {
        let answer = call(slot::ENDPOINT, [console::ACCEPT, 0, 0, 0, 0]);
        let (shows, logged_in) = match answer {
            Ok([console::SHOWS_NOTHING, ..]) => (true, false),
            Ok([console::SHOWS_ITSELF, ..]) => (false, false),
            // Whoever has the server's end of this could type anything anyway, so it can be trusted.
            Ok([console::LOGGED_IN, ..]) => (true, true),
            _ => return None,
        };
        Some(Self {
            bytes: [0; console::MOST],
            next: 0,
            count: 0,
            shows,
            after_return: false,
            logged_in,
        })
    }

    pub fn close(self) {
        let _ = call(slot::ENDPOINT, [console::CLOSE, 0, 0, 0, 0]);
    }

    fn byte(&mut self) -> Result<u8, Ended> {
        if self.next == self.count {
            (self.bytes, self.count) = read().map_err(|_| Ended)?;
            self.next = 0;
            if self.count == 0 {
                return Err(Ended);
            }
        }
        self.next += 1;
        Ok(self.bytes[self.next - 1])
    }

    /// Without its end, which is a carriage return, a line feed or both.
    pub fn line(&mut self, line: &mut [u8; LONGEST], typing: Typing) -> Result<Line, Ended> {
        let show = |bytes: &[u8]| {
            // Whether that has ended, the next read says.
            let _ = print(bytes);
        };
        let shown = self.shows && typing == Typing::Shown;
        let (mut length, mut cut) = (0, false);
        loop {
            let byte = self.byte()?;
            let after_return = core::mem::replace(&mut self.after_return, byte == b'\r');
            match byte {
                b'\n' if after_return => {}
                b'\r' | b'\n' => {
                    if self.shows {
                        show(b"\r\n");
                    }
                    return Ok(Line { length, cut });
                }
                // What terminals send for backspace.
                0x7f | 0x08 => {
                    // All bytes of a character, of which only the first is not 10xxxxxx.
                    while length > 0 {
                        length -= 1;
                        if line[length] & 0xc0 != 0x80 {
                            if shown {
                                show(b"\x08 \x08");
                            }
                            break;
                        }
                    }
                }
                0..0x20 => {}
                _ if length == LONGEST => cut = true,
                _ => {
                    line[length] = byte;
                    length += 1;
                    if shown {
                        show(&[byte]);
                    }
                }
            }
        }
    }
}
