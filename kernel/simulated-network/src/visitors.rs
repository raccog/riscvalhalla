//! Visitors for a web server on the board, who come again and again, for the tests of `run --port 80 web`.
//! They look at what they get, and know what `web` should say. The files there have `byte` in them.
//!
//! They get the frames in order, but some may be lost where there is no room.

use ip::tcp::{FLAG_ACK, FLAG_FIN, FLAG_PSH, FLAG_RST, FLAG_SYN, MSS, Segment, write_segment};
use ip::{FRAME, ipv4};

use crate::{BOARD, GATEWAY, MAC};

const PORT: u16 = 80;
/// Each of them always has the same port, which is this plus which it is.
const FIRST_PORT: u16 = 50_000;
const VISITORS: usize = 3;

/// What is asked for, the status that is right for that, and whether a file follows.
const REQUESTS: [(&str, &str, bool); 10] = [
    ("GET / HTTP/1.1\r\nHost: board\r\n\r\n", "200", true),
    ("GET /a/large?x=1 HTTP/1.1\r\n\r\n", "200", true),
    ("GET /%69ndex.html HTTP/1.0\r\n\r\n", "200", true),
    ("HEAD /a/large HTTP/1.1\r\n\r\n", "200", false),
    ("GET /none HTTP/1.1\r\n\r\n", "404", false),
    ("GET /a HTTP/1.1\r\n\r\n", "404", false),
    ("GET /../../programs/web HTTP/1.1\r\n\r\n", "400", false),
    ("GET /..%2f..%2fprograms/web HTTP/1.1\r\n\r\n", "400", false),
    ("POST / HTTP/1.1\r\n\r\nabc", "405", false),
    ("what is this?\r\n\r\n", "400", false),
];

/// Of a file, at this place.
pub fn byte(at: usize) -> u8 {
    (at * 7 + (at >> 8)) as u8
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    /// It comes at the next tick.
    Away,
    /// It has knocked.
    Comes,
    /// It has asked, and gets the answer.
    Listens,
}

#[derive(Clone, Copy)]
struct Visitor {
    state: State,
    request: usize,
    /// The number of its next byte, and how much of what it has sent is not acknowledged.
    sequence: u32,
    /// What comes next.
    expects: u32,
    is_acknowledged: bool,
    /// The start of the answer, up to the empty line, and how much there is behind that.
    head: [u8; 256],
    head_length: usize,
    has_head: bool,
    body: usize,
}

pub struct Visitors {
    all: [Visitor; VISITORS],
    /// How many answers were complete, and right.
    pub right: usize,
    /// The number of a request, and what was wrong with the answer.
    pub wrong: Option<(usize, &'static str)>,
    next_request: usize,
}

impl Default for Visitors {
    fn default() -> Self {
        Self::new()
    }
}

impl Visitors {
    pub const fn new() -> Self {
        const AWAY: Visitor = Visitor {
            state: State::Away,
            request: 0,
            sequence: 1,
            expects: 0,
            is_acknowledged: false,
            head: [0; 256],
            head_length: 0,
            has_head: false,
            body: 0,
        };
        Self {
            all: [AWAY; VISITORS],
            right: 0,
            wrong: None,
            next_request: 0,
        }
    }

    /// Now and then. `to` is the board's MAC address.
    pub fn tick(&mut self, to: [u8; 6], frame: &mut [u8; FRAME], send: &mut impl FnMut(&[u8])) {
        for (at, visitor) in self.all.iter_mut().enumerate() {
            let port = FIRST_PORT + at as u16;
            match visitor.state {
                State::Away => {
                    *visitor = Visitor {
                        state: State::Comes,
                        request: self.next_request,
                        // Above all that the last visit had, so that the board takes it for a new one.
                        sequence: visitor.sequence.wrapping_add(10_000),
                        is_acknowledged: false,
                        head_length: 0,
                        has_head: false,
                        body: 0,
                        ..*visitor
                    };
                    self.next_request = (self.next_request + 1) % REQUESTS.len();
                    visitor.send(port, to, FLAG_SYN, &[], frame, send);
                }
                State::Comes => visitor.send(port, to, FLAG_SYN, &[], frame, send),
                State::Listens if !visitor.is_acknowledged => {
                    visitor.ask(port, to, frame, send);
                }
                State::Listens => {}
            }
        }
    }

    pub fn take(
        &mut self,
        from: [u8; 6],
        packet: &ipv4::Packet,
        frame: &mut [u8; FRAME],
        send: &mut impl FnMut(&[u8]),
    ) -> Option<()> {
        let segment = Segment::parse(packet.src, packet.dst, packet.payload)?;
        let at = segment.dst_port.checked_sub(FIRST_PORT)?;
        let visitor = self.all.get_mut(usize::from(at))?;
        let port = segment.dst_port;
        if segment.src_port != PORT {
            return None;
        }
        if segment.flags & FLAG_RST != 0 {
            // Nobody is there, or the server was stopped.
            visitor.state = State::Away;
            return None;
        }
        if visitor.state != State::Listens {
            let sequence = visitor.sequence.wrapping_add(1);
            let is_answer = segment.flags & FLAG_SYN != 0 && segment.ack == sequence;
            if visitor.state == State::Comes && is_answer {
                visitor.sequence = sequence;
                visitor.expects = segment.seq.wrapping_add(1);
                visitor.state = State::Listens;
                visitor.ask(port, from, frame, send);
            } else {
                // The board still has the last visit, as the end of that was lost. Without a reset, as from
                // any other client, it would go on with that for most of a minute.
                let old = Visitor {
                    sequence: segment.ack,
                    ..*visitor
                };
                old.send(port, from, FLAG_RST, &[], frame, send);
            }
            return Some(());
        }
        let asked = REQUESTS[visitor.request].0.len() as u32;
        visitor.is_acknowledged |= segment.ack == visitor.sequence.wrapping_add(asked);
        let mut flags = FLAG_ACK;
        if segment.seq == visitor.expects {
            let ends = segment.flags & FLAG_FIN != 0;
            let count = segment.payload.len() as u32 + u32::from(ends);
            visitor.expects = visitor.expects.wrapping_add(count);
            let mut result = visitor.look_at(segment.payload);
            if ends {
                flags |= FLAG_FIN;
                visitor.state = State::Away;
                result = result.and_then(|()| visitor.look_at_all());
                self.right += usize::from(result.is_ok());
            }
            if let Err(what) = result {
                self.wrong = Some((visitor.request, what));
            }
        }
        if segment.seg_len() > 0 {
            let sequence = visitor.sequence;
            visitor.sequence = sequence.wrapping_add(asked);
            visitor.send(port, from, flags, &[], frame, send);
            visitor.sequence = sequence;
        }
        Some(())
    }
}

impl Visitor {
    fn ask(&self, port: u16, to: [u8; 6], frame: &mut [u8; FRAME], send: &mut impl FnMut(&[u8])) {
        let request = REQUESTS[self.request].0.as_bytes();
        self.send(port, to, FLAG_ACK | FLAG_PSH, request, frame, send);
    }

    fn send(
        &self,
        port: u16,
        to: [u8; 6],
        flags: u8,
        data: &[u8],
        frame: &mut [u8; FRAME],
        send: &mut impl FnMut(&[u8]),
    ) {
        let (ack, mss) = match flags & FLAG_ACK {
            0 => (0, Some(MSS)),
            _ => (self.expects, None),
        };
        let length = write_segment(
            frame,
            to,
            MAC,
            GATEWAY,
            BOARD,
            0,
            port,
            PORT,
            self.sequence,
            ack,
            flags,
            16_384,
            mss,
            data,
        );
        if let Some(length) = length {
            send(&frame[..length]);
        }
    }

    fn look_at(&mut self, bytes: &[u8]) -> Result<(), &'static str> {
        let (_, _, has_file) = REQUESTS[self.request];
        for &new in bytes {
            if self.has_head {
                if has_file && new != byte(self.body) {
                    return Err("a wrong byte");
                }
                self.body += 1;
                continue;
            }
            let to = self.head.get_mut(self.head_length);
            *to.ok_or("the head is too long")? = new;
            self.head_length += 1;
            self.has_head = self.head[..self.head_length].ends_with(b"\r\n\r\n");
        }
        Ok(())
    }

    /// Once the server has closed.
    fn look_at_all(&self) -> Result<(), &'static str> {
        let (request, status, _) = REQUESTS[self.request];
        let head = core::str::from_utf8(&self.head[..self.head_length]);
        let mut lines = head.map_err(|_| "the head is no text")?.split("\r\n");
        let first = lines.next().and_then(|line| line.strip_prefix("HTTP/1.1 "));
        if !first.is_some_and(|line| line.starts_with(status)) {
            return Err("another status");
        }
        let size = lines.find_map(|line| line.strip_prefix("Content-Length: "));
        let size: usize = size.and_then(|size| size.parse().ok()).ok_or("no size")?;
        let expected = if request.starts_with("HEAD") { 0 } else { size };
        match self.body == expected && size > 0 {
            true => Ok(()),
            false => Err("another size"),
        }
    }
}
