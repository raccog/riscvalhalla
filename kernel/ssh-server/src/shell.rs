//! The other side: the shell, for which this is a server like the console server. It has one thread
//! that only reads, and one for all else, so it asks for at most two things at a time.

use crate::SHELL_BUF_VA;
use abi::{TIME_HZ, console, slot};
use program::{Message, Received, bytes, exit, move_slot, receive, reply, time, words};
use ssh::{Ended, Session};

/// Where the capability to answer comes, and where it is for as long as the shell has to wait: for a
/// read, and for all else.
const REPLY: usize = 16;
const WAITING: [usize; 2] = [17, 18];
const READ: usize = 0;
const OTHER: usize = 1;

/// A packet takes some milliseconds to encrypt and send, however little is in it. So what comes this
/// soon after one waits for the next. What is typed comes slower, so it is shown at once.
const BETWEEN_PACKETS: usize = TIME_HZ / 100;
/// And no longer than until there is as much as this.
const MOST_IN_PACKET: usize = 1000;

struct Asked {
    message: Message,
    label: usize,
}

/// What the shell has printed, and is not in a packet yet.
struct Printed {
    bytes: [u8; console::BUFFER],
    count: usize,
    last_packet: usize,
}

impl Printed {
    /// Returns false if there is not enough room.
    fn add(&mut self, new: &[u8]) -> bool {
        let Some(to) = self.bytes.get_mut(self.count..self.count + new.len()) else {
            return false;
        };
        to.copy_from_slice(new);
        self.count += new.len();
        true
    }

    /// Returns whether there was room for anything in the session.
    fn write(&mut self, session: &mut Session) -> Result<bool, Ended> {
        let mut wrote_any = false;
        while self.count > 0 {
            let written = session.write(&self.bytes[..self.count])?;
            if written == 0 {
                break;
            }
            self.bytes.copy_within(written..self.count, 0);
            self.count -= written;
            wrote_any = true;
        }
        if wrote_any {
            self.last_packet = time();
        }
        Ok(wrote_any)
    }
}

pub struct Shell {
    /// A read, and anything else.
    asked: [Option<Asked>; 2],
    /// From the answer to `ACCEPT` until `CLOSE`.
    is_open: bool,
    /// It has been told that nothing more will be typed.
    knows_input_over: bool,
    printed: Printed,
}

/// What came of the shell's request.
#[derive(PartialEq, Eq)]
pub enum Outcome {
    /// There is none, or it has to wait, or only its text was taken.
    Nothing,
    Something,
    /// The shell has ended the session, with this for its status.
    Closed(u32),
}

impl Shell {
    pub const fn new() -> Self {
        Self {
            asked: [None, None],
            is_open: false,
            knows_input_over: false,
            printed: Printed {
                bytes: [0; console::BUFFER],
                count: 0,
                last_packet: 0,
            },
        }
    }

    pub fn is_open(&self) -> bool {
        self.is_open
    }

    /// Until the shell asks for something, or there is a signal. When a request can be answered
    /// right away it replies directly from `REPLY`, avoiding a `move_slot` syscall.
    pub fn wait(&mut self, session: Option<&mut Session>) -> Result<(bool, Outcome), Ended> {
        match receive(slot::SSH_ENDPOINT, REPLY) {
            Ok(Received::Message(message, label)) => {
                let of = if matches!(message[0], console::READ | console::READ_BUFFER) {
                    READ
                } else {
                    OTHER
                };
                if self.asked[of].is_some() {
                    let _ = reply(REPLY, [0; 5]);
                    return Ok((false, Outcome::Nothing));
                }
                let asked = Asked { message, label };
                if message[0] != console::CLOSE {
                    let (reply_msg, outcome) = self.try_answer(&asked, session)?;
                    if let Some(answer) = reply_msg {
                        let _ = reply(REPLY, answer);
                        return Ok((false, outcome));
                    }
                }
                if move_slot(WAITING[of], REPLY).is_err() {
                    let _ = reply(REPLY, [0; 5]);
                    return Ok((false, Outcome::Nothing));
                }
                self.asked[of] = Some(asked);
                Ok((false, Outcome::Nothing))
            }
            Ok(Received::Signals(_)) => Ok((true, Outcome::Nothing)),
            // What it needs was taken away.
            Err(_) => exit(1),
        }
    }

    /// Puts what the shell has printed into a packet, unless there was one only just now. Returns
    /// whether it did, and when to try again if only the time is missing.
    pub fn send(&mut self, session: &mut Session) -> Result<(bool, Option<usize>), Ended> {
        let printed = &mut self.printed;
        if printed.count == 0 {
            return Ok((false, None));
        }
        let at = printed.last_packet.saturating_add(BETWEEN_PACKETS);
        // A request that did not fit in may be as long as this.
        let is_full = printed.count > MOST_IN_PACKET - console::MOST;
        if time() < at && !is_full {
            return Ok((false, Some(at)));
        }
        Ok((printed.write(session)?, None))
    }

    /// Answers what is possible now. Without a visitor, all that it can do is to wait for one.
    pub fn answer(&mut self, mut session: Option<&mut Session>) -> Result<Outcome, Ended> {
        let other = self.answer_one(OTHER, session.as_deref_mut())?;
        // After `CLOSE` this ends a read, so that it does not get what the next visitor types.
        let read = self.answer_one(READ, session)?;
        Ok(match (other, read) {
            (Outcome::Closed(status), _) => Outcome::Closed(status),
            (Outcome::Nothing, Outcome::Nothing) => Outcome::Nothing,
            _ => Outcome::Something,
        })
    }

    fn answer_one(&mut self, of: usize, session: Option<&mut Session>) -> Result<Outcome, Ended> {
        let Some(asked) = self.asked[of].as_ref() else {
            return Ok(Outcome::Nothing);
        };
        let asked = Asked {
            message: asked.message,
            label: asked.label,
        };
        let (reply_msg, outcome) = self.try_answer(&asked, session)?;
        if let Some(answer) = reply_msg {
            self.asked[of] = None;
            let _ = reply(WAITING[of], answer);
        }
        Ok(outcome)
    }

    fn try_answer(
        &mut self,
        asked: &Asked,
        session: Option<&mut Session>,
    ) -> Result<(Option<Message>, Outcome), Ended> {
        let [request, rest @ ..] = asked.message;
        let session = session.filter(|session| session.has_shell());
        let mut outcome = Outcome::Something;
        let answer = match (request % 256, request / 256) {
            (console::LABEL, 0) => [asked.label, 0, 0, 0, 0],
            (console::ACCEPT, 0) if session.is_none() || self.is_open => {
                return Ok((None, Outcome::Nothing));
            }
            (console::ACCEPT, 0) => {
                self.is_open = true;
                self.knows_input_over = false;
                self.printed.count = 0;
                match session.and_then(|session| session.command()) {
                    Some(command) => [console::COMMANDED, command.len(), 0, 0, 0],
                    None => [console::LOGGED_IN, 0, 0, 0, 0],
                }
            }
            (console::COMMAND, part) if self.is_open => {
                let command = session.and_then(|session| session.command());
                let part = command.and_then(|command| command.chunks(console::MOST).nth(part));
                let part = part.unwrap_or(&[]);
                let [a, b, c, d] = words(part);
                [part.len(), a, b, c, d]
            }
            (console::CLOSE, 0) => {
                // The visitor is to see all of it, if there still is one.
                if let Some(session) = session
                    && self.printed.count > 0
                {
                    let outcome = match self.printed.write(session)? {
                        true => Outcome::Something,
                        false => Outcome::Nothing,
                    };
                    return Ok((None, outcome));
                }
                self.is_open = false;
                // `ssh` ends with the lowest byte of this, and with 255 for what goes wrong by itself.
                outcome = Outcome::Closed(rest[0].min(254) as u32);
                [1, 0, 0, 0, 0]
            }
            (console::READ, 0) if self.is_open => {
                let mut data = [0; console::MOST];
                let count = match session {
                    None => 0,
                    Some(session) => match session.read(&mut data)? {
                        None => return Ok((None, Outcome::Nothing)),
                        Some(0) if session.has_left() => 0,
                        Some(0) if self.knows_input_over => return Ok((None, Outcome::Nothing)),
                        Some(0) => {
                            self.knows_input_over = true;
                            console::INPUT_OVER
                        }
                        Some(count) => count,
                    },
                };
                let [a, b, c, d] = words(&data);
                [count, a, b, c, d]
            }
            (console::PRINT, count @ 1..=console::MOST) if self.is_open => match session {
                None => [0; 5],
                Some(_) if !self.printed.add(&bytes(rest)[..count]) => {
                    return Ok((None, Outcome::Nothing));
                }
                Some(_) => {
                    // `send` comes next, and then there is nothing to do before the shell goes on.
                    outcome = Outcome::Nothing;
                    [count, 0, 0, 0, 0]
                }
            },
            (console::READ_BUFFER, 0) if self.is_open => {
                let max = rest[0].min(console::BUFFER);
                if max == 0 {
                    return Ok((Some([0; 5]), Outcome::Nothing));
                }
                let count = match session {
                    None => 0,
                    Some(session) => {
                        // SAFETY: `SHELL_BUF_VA` is mapped READ|WRITE and the shell waits for our reply.
                        let buf = unsafe {
                            core::slice::from_raw_parts_mut(SHELL_BUF_VA as *mut u8, max)
                        };
                        match session.read(buf)? {
                            None => return Ok((None, Outcome::Nothing)),
                            Some(0) if session.has_left() => 0,
                            Some(0) if self.knows_input_over => {
                                return Ok((None, Outcome::Nothing));
                            }
                            Some(0) => {
                                self.knows_input_over = true;
                                console::INPUT_OVER_BUFFER
                            }
                            Some(count) => count,
                        }
                    }
                };
                [count, 0, 0, 0, 0]
            }
            (console::PRINT_BUFFER, 0) if self.is_open => {
                let count = rest[0].min(console::BUFFER);
                if count == 0 {
                    return Ok((Some([0; 5]), Outcome::Nothing));
                }
                match session {
                    None => [0; 5],
                    Some(session) => {
                        if self.printed.count + count > self.printed.bytes.len()
                            && self.printed.count > 0
                        {
                            let _ = self.printed.write(session)?;
                        }
                        let room = self.printed.bytes.len() - self.printed.count;
                        if room == 0 {
                            return Ok((None, Outcome::Nothing));
                        }
                        let take = count.min(room);
                        // SAFETY: `SHELL_BUF_VA` is mapped READ|WRITE and the shell waits for our reply.
                        let buf = unsafe {
                            core::slice::from_raw_parts(SHELL_BUF_VA as *const u8, take)
                        };
                        let _ = self.printed.add(buf);
                        outcome = Outcome::Nothing;
                        [take, 0, 0, 0, 0]
                    }
                }
            }
            _ => [0; 5],
        };
        Ok((Some(answer), outcome))
    }
}
