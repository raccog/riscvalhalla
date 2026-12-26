//! The other side: the shell, for which this is a server like the console server. It has one thread
//! that only reads, and one for all else, so it asks for at most two things at a time.

use abi::{console, slot};
use program::{Message, Received, bytes, exit, move_slot, receive, reply, words};
use ssh::{Ended, Session};

/// Where the capability to answer comes, and where it is for as long as the shell has to wait: for a
/// read, and for all else.
const REPLY: usize = 16;
const WAITING: [usize; 2] = [17, 18];
const READ: usize = 0;
const OTHER: usize = 1;

struct Asked {
    message: Message,
    label: usize,
    /// Of what is to be printed.
    printed: usize,
}

pub struct Shell {
    /// A read, and anything else.
    asked: [Option<Asked>; 2],
    /// From the answer to `ACCEPT` until `CLOSE`.
    is_open: bool,
}

/// What came of the shell's request.
#[derive(PartialEq, Eq)]
pub enum Outcome {
    /// There is none, or it has to wait.
    Nothing,
    Something,
    /// The shell has ended the session.
    Closed,
}

impl Shell {
    pub const fn new() -> Self {
        Self {
            asked: [None, None],
            is_open: false,
        }
    }

    pub fn is_open(&self) -> bool {
        self.is_open
    }

    /// Until the shell asks for something, or there is a signal.
    pub fn wait(&mut self) {
        match receive(slot::SSH_ENDPOINT, REPLY) {
            Ok(Received::Message(message, label)) => {
                let of = if message[0] == console::READ {
                    READ
                } else {
                    OTHER
                };
                if self.asked[of].is_some() || move_slot(WAITING[of], REPLY).is_err() {
                    let _ = reply(REPLY, [0; 5]);
                    return;
                }
                self.asked[of] = Some(Asked {
                    message,
                    label,
                    printed: 0,
                });
            }
            Ok(Received::Signals(_)) => {}
            // What it needs was taken away.
            Err(_) => exit(1),
        }
    }

    /// Answers what is possible now. Without a visitor, all that it can do is to wait for one.
    pub fn answer(&mut self, mut session: Option<&mut Session>) -> Result<Outcome, Ended> {
        let other = self.answer_one(OTHER, session.as_deref_mut())?;
        // After `CLOSE` this ends a read, so that it does not get what the next visitor types.
        let read = self.answer_one(READ, session)?;
        Ok(match (other, read) {
            (Outcome::Closed, _) => Outcome::Closed,
            (Outcome::Nothing, Outcome::Nothing) => Outcome::Nothing,
            _ => Outcome::Something,
        })
    }

    fn answer_one(&mut self, of: usize, session: Option<&mut Session>) -> Result<Outcome, Ended> {
        let Some(asked) = &mut self.asked[of] else {
            return Ok(Outcome::Nothing);
        };
        let [request, rest @ ..] = asked.message;
        let session = session.filter(|session| session.has_shell());
        let mut outcome = Outcome::Something;
        let answer = match (request % 256, request / 256) {
            (console::LABEL, 0) => [asked.label, 0, 0, 0, 0],
            (console::ACCEPT, 0) if session.is_none() || self.is_open => {
                return Ok(Outcome::Nothing);
            }
            (console::ACCEPT, 0) => {
                self.is_open = true;
                [console::LOGGED_IN, 0, 0, 0, 0]
            }
            (console::CLOSE, 0) => {
                self.is_open = false;
                outcome = Outcome::Closed;
                [1, 0, 0, 0, 0]
            }
            (console::READ, 0) if self.is_open => {
                let mut data = [0; console::MOST];
                let count = match session {
                    None => 0,
                    Some(session) => match session.read(&mut data)? {
                        None => return Ok(Outcome::Nothing),
                        Some(count) => count,
                    },
                };
                let [a, b, c, d] = words(&data);
                [count, a, b, c, d]
            }
            (console::PRINT, count @ 1..=console::MOST) if self.is_open => match session {
                None => [0; 5],
                Some(session) => {
                    let printed = session.write(&bytes(rest)[asked.printed..count])?;
                    asked.printed += printed;
                    if asked.printed < count {
                        return Ok(match printed {
                            0 => Outcome::Nothing,
                            _ => Outcome::Something,
                        });
                    }
                    [count, 0, 0, 0, 0]
                }
            },
            _ => [0; 5],
        };
        self.asked[of] = None;
        let _ = reply(WAITING[of], answer);
        Ok(outcome)
    }
}
