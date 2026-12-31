//! What the shell reads and writes by: a server that takes the requests of `abi::console`.

use abi::{DEVICES, console, right, slot};
use program::{bytes, call, map, print};

use crate::inbox::{Event, Inbox};

/// Where the 4 KiB page shared with the SSH server is mapped, when this shell has one.
const TERMINAL_BUF_VA: usize = DEVICES.start + (1 << 20);

/// Of a line, in bytes. The rest is dropped.
pub const LONGEST: usize = 256;
const _: () = assert!(LONGEST == console::LONGEST_COMMAND);

/// Ctrl-C.
const INTERRUPT: u8 = 3;

pub struct Terminal {
    pub inbox: Inbox,
    pub typed: Typed,
    /// Whether the other end leaves it to this one to show what is typed.
    pub shows: bool,
    /// A line feed after this belongs to it.
    after_return: bool,
    /// The visitor has shown elsewhere who it is.
    pub logged_in: bool,
    /// It came with one command, and gets no prompt.
    pub is_commanded: bool,
    /// Nothing more will be typed in this session, beside what is in `typed`.
    pub input_over: bool,
    /// Whether `slot::TERMINAL_BUFFER` is mapped at `TERMINAL_BUF_VA`.
    has_buffer: bool,
}

/// What has come and is not used yet.
pub struct Typed {
    bytes: [u8; LONGEST],
    count: usize,
}

impl Typed {
    const fn new() -> Self {
        Self {
            bytes: [0; LONGEST],
            count: 0,
        }
    }

    /// What there is no room for is lost, but never the last Ctrl-C, nor what comes after it.
    pub fn add(&mut self, new: &[u8]) {
        if new.contains(&INTERRUPT) {
            self.count = 0;
        }
        let new = &new[..new.len().min(LONGEST - self.count)];
        self.bytes[self.count..][..new.len()].copy_from_slice(new);
        self.count += new.len();
    }

    /// Returns how many there were.
    pub fn take(&mut self, to: &mut [u8]) -> usize {
        let count = self.count.min(to.len());
        to[..count].copy_from_slice(&self.bytes[..count]);
        self.bytes.copy_within(count..self.count, 0);
        self.count -= count;
        count
    }

    /// Whether there is a Ctrl-C. It is taken, with all before it.
    pub fn has_interrupt(&mut self) -> bool {
        let bytes = &self.bytes[..self.count];
        let Some(at) = bytes.iter().rposition(|&byte| byte == INTERRUPT) else {
            return false;
        };
        self.bytes.copy_within(at + 1..self.count, 0);
        self.count -= at + 1;
        true
    }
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
    pub fn new(inbox: Inbox) -> Self {
        let has_buffer =
            map(slot::TERMINAL_BUFFER, TERMINAL_BUF_VA, right::READ | right::WRITE).is_ok();
        Self {
            inbox,
            typed: Typed::new(),
            shows: false,
            after_return: false,
            logged_in: false,
            is_commanded: false,
            input_over: false,
            has_buffer,
        }
    }

    pub fn has_buffer(&self) -> bool {
        self.has_buffer
    }

    /// Reads up to `max` bytes into the shared terminal buffer. Returns `Ok(None)` on EOF.
    /// Caller must ensure `self.has_buffer()` and `self.inbox.is_idle()`.
    pub fn read_buffer(&mut self, max: usize) -> Result<Option<&[u8]>, Ended> {
        let max = max.min(console::BUFFER);
        match call(slot::ENDPOINT, [console::READ_BUFFER, max, 0, 0, 0]) {
            Ok([console::INPUT_OVER_BUFFER, ..]) => {
                self.input_over = true;
                Ok(None)
            }
            Ok([count @ 1..=console::BUFFER, ..]) if count <= max => {
                // SAFETY: mapped READ|WRITE in `new()`, and the server has finished writing.
                Ok(Some(unsafe {
                    core::slice::from_raw_parts(TERMINAL_BUF_VA as *const u8, count)
                }))
            }
            _ => Err(Ended),
        }
    }

    /// Prints all of `bytes` through the shared terminal buffer.
    /// Caller must ensure `self.has_buffer()`.
    pub fn print_buffer(&self, mut bytes: &[u8]) -> Result<(), Ended> {
        while !bytes.is_empty() {
            let chunk = &bytes[..bytes.len().min(console::BUFFER)];
            // SAFETY: mapped READ|WRITE in `new()`, and the server reads it only during `call`.
            unsafe {
                core::slice::from_raw_parts_mut(TERMINAL_BUF_VA as *mut u8, chunk.len())
                    .copy_from_slice(chunk);
            }
            match call(slot::ENDPOINT, [console::PRINT_BUFFER, chunk.len(), 0, 0, 0]) {
                Ok([count, ..]) if (1..=chunk.len()).contains(&count) => {
                    bytes = &bytes[count..];
                }
                _ => return Err(Ended),
            }
        }
        Ok(())
    }

    /// Waits until somebody is there. None if nobody can come: the server has gone, or has no
    /// connections. Else the line has the command, if it came with one, and this returns its length.
    pub fn accept(&mut self, line: &mut [u8; LONGEST]) -> Option<usize> {
        let answer = call(slot::ENDPOINT, [console::ACCEPT, 0, 0, 0, 0]);
        let (shows, logged_in) = match answer {
            Ok([console::SHOWS_NOTHING, ..]) => (true, false),
            Ok([console::SHOWS_ITSELF, ..]) => (false, false),
            // Whoever has the server's end of this could type anything anyway, so it can be trusted.
            Ok([console::LOGGED_IN | console::COMMANDED, ..]) => (true, true),
            _ => return None,
        };
        (self.shows, self.logged_in) = (shows, logged_in);
        self.input_over = false;
        self.is_commanded = matches!(answer, Ok([console::COMMANDED, ..]));
        if !self.is_commanded {
            return Some(0);
        }
        let mut length = 0;
        for (part, to) in line.chunks_mut(console::MOST).enumerate() {
            let request = console::COMMAND + 256 * part;
            let Ok([count, words @ ..]) = call(slot::ENDPOINT, [request, 0, 0, 0, 0]) else {
                return None;
            };
            let count = count.min(to.len());
            to[..count].copy_from_slice(&bytes(words)[..count]);
            length += count;
            if count < console::MOST {
                break;
            }
        }
        Some(length)
    }

    /// Nothing of this session is left for the next. The status is 0 if all went well.
    pub fn close(&mut self, status: usize) {
        let _ = call(slot::ENDPOINT, [console::CLOSE, status, 0, 0, 0]);
        self.inbox.close();
        self.typed = Typed::new();
        self.after_return = false;
    }

    fn byte(&mut self) -> Result<u8, Ended> {
        let mut byte = [0];
        while self.typed.take(&mut byte) == 0 {
            if self.input_over {
                return Err(Ended);
            }
            self.inbox.read_on();
            match self.inbox.next() {
                Event::Typed(_, 0) => return Err(Ended),
                Event::Typed(bytes, count) => self.typed.add(&bytes[..count]),
                Event::InputOver => self.input_over = true,
                // There is no program.
                _ => {}
            }
        }
        Ok(byte[0])
    }

    /// Whether Ctrl-C has come, or the visitor has gone, while something is printed for long.
    pub fn is_stopped(&mut self) -> Result<bool, Ended> {
        self.inbox.read_on();
        while let Some(event) = self.inbox.next_now() {
            match event {
                Event::Typed(_, 0) => return Err(Ended),
                Event::Typed(bytes, count) => self.typed.add(&bytes[..count]),
                Event::InputOver => self.input_over = true,
                // There is no program.
                _ => {}
            }
            self.inbox.read_on();
        }
        Ok(self.typed.has_interrupt())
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
                // It drops the line.
                INTERRUPT => {
                    length = 0;
                    cut = false;
                    if typing == Typing::Shown {
                        show(b"^C\r\n");
                        return Ok(Line { length, cut });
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
