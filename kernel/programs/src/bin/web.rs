//! A web server for the files in its directory, `/data/web`: `run --port 80 web`. Each connection is for
//! one request, so that a browser that says nothing more keeps no place. One thread serves all of them, a
//! part of an answer at a time, and waits only when there is nothing to do for any.

#![no_std]
#![no_main]

use core::fmt::{self, Write};

use abi::files::{Error as FileError, LONGEST_NAME, READ_ONLY};
use abi::{TIME_HZ, network::MOST};
use program::files::{self, Directory, Reader};
use program::network::{Connection, Port, Problem};
use program::started::{FILES, PORT, TIMER_NOTIFICATION, end};
use program::{Lines, Server, delete, inspect, set_timer, time, wait};

const VISITORS: usize = 4;
/// Of a request, but for what a browser sends with it for others. Its answer is put together there too.
const LONGEST: usize = 2048;
/// For a whole request, and for a visitor to take some more of the answer.
const TO_ASK: usize = 10 * TIME_HZ;
const TO_TAKE: usize = 30 * TIME_HZ;
/// How many messages one visitor gets before it is the next one's turn.
const AT_ONCE: usize = 64;

/// Slots: the directory to read only, and from here on the visitors, and their files.
const DIRECTORY: usize = 16;
const CONNECTIONS: usize = 20;
const OPEN_FILES: usize = 24;

const TYPES: [(&[u8], &str); 9] = [
    (b".html", "text/html; charset=utf-8"),
    (b".css", "text/css; charset=utf-8"),
    (b".js", "text/javascript; charset=utf-8"),
    (b".txt", "text/plain; charset=utf-8"),
    (b".png", "image/png"),
    (b".jpg", "image/jpeg"),
    (b".jpeg", "image/jpeg"),
    (b".svg", "image/svg+xml"),
    (b"", "application/octet-stream"),
];

program::version!("0.1.0");

struct Visitor {
    connection: Connection,
    address: [u8; 4],
    /// The request, and then the start of the answer.
    text: [u8; LONGEST],
    length: usize,
    /// None as long as it asks.
    answer: Option<Answer>,
    /// It is cut off then.
    until: usize,
}

/// The text, and then maybe a file.
struct Answer {
    /// How much of both has been sent.
    sent: usize,
    size: usize,
    file: Option<Reader>,
    /// What was read of the file, and how much of that is still to be sent.
    part: [u8; MOST],
    left: core::ops::Range<usize>,
}

enum Step {
    /// There may be more to do at once.
    GoesOn,
    Waits,
    /// It has all that it is to get, or has gone.
    Close,
    Abort,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Status {
    Good = 200,
    BadRequest = 400,
    NotFound = 404,
    WrongMethod = 405,
    TooLong = 431,
    Unavailable = 503,
}

impl Status {
    fn text(self) -> &'static str {
        match self {
            Self::Good => "200 OK",
            Self::BadRequest => "400 Bad Request",
            Self::NotFound => "404 Not Found",
            Self::WrongMethod => "405 Method Not Allowed",
            Self::TooLong => "431 Request Header Fields Too Large",
            Self::Unavailable => "503 Service Unavailable",
        }
    }
}

impl From<files::Problem> for Status {
    fn from(problem: files::Problem) -> Self {
        match problem {
            // A directory without a slash at the end is one of these.
            files::Problem::Refused(FileError::NotFound | FileError::WrongKind) => Self::NotFound,
            files::Problem::Refused(FileError::BadName) => Self::BadRequest,
            _ => Self::Unavailable,
        }
    }
}

struct Path {
    bytes: [u8; LONGEST_NAME],
    length: usize,
}

impl Path {
    fn bytes(&self) -> &[u8] {
        &self.bytes[..self.length]
    }

    fn add(&mut self, bytes: &[u8]) -> Result<(), Status> {
        let to = self.bytes.get_mut(self.length..self.length + bytes.len());
        // Nothing on the card has a name that long.
        to.ok_or(Status::NotFound)?.copy_from_slice(bytes);
        self.length += bytes.len();
        Ok(())
    }
}

struct Text<'a> {
    bytes: &'a mut [u8],
    length: usize,
}

impl Write for Text<'_> {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        let to = self.bytes[self.length..].get_mut(..text.len());
        to.ok_or(fmt::Error)?.copy_from_slice(text.as_bytes());
        self.length += text.len();
        Ok(())
    }
}

#[unsafe(no_mangle)]
extern "C" fn _start(_: usize) -> ! {
    let (directory, port) = match prepare() {
        Ok(both) => both,
        Err(problem) => {
            let _ = writeln!(Server, "{problem}");
            end(1)
        }
    };
    let _ = writeln!(Server, "the web server is ready");
    let problem = serve(directory, port);
    let _ = writeln!(Server, "{problem}");
    end(1)
}

fn prepare() -> Result<(Directory, Port), &'static str> {
    if inspect(PORT).is_err() {
        return Err("it has no network; start it with run --port 80 web");
    }
    if inspect(FILES).is_err() {
        return Err("there is no storage, so there is nothing to show");
    }
    let directory = Directory(FILES).open_directory(&[], READ_ONLY, DIRECTORY);
    let directory = directory.map_err(|_| "its directory cannot be opened")?;
    // From here on no mistake can change a file. This closes nothing, or the other one would be too.
    let _ = delete(FILES);
    let port = Port::new(PORT, TIMER_NOTIFICATION).map_err(|_| "it cannot use its port")?;
    Ok((directory, port))
}

/// Until there is no network any more.
fn serve(directory: Directory, port: Port) -> Problem {
    let mut visitors = [const { None }; VISITORS];
    loop {
        let mut goes_on = false;
        for (at, place) in visitors.iter_mut().enumerate() {
            if place.is_none() {
                let connection = match port.accept_now(CONNECTIONS + at) {
                    Ok(Some(connection)) => connection,
                    Ok(None) => continue,
                    Err(problem) => return problem,
                };
                *place = Some(Visitor::new(connection));
            }
            let visitor = place.as_mut().unwrap();
            let step = match visitor.step(directory, OPEN_FILES + at) {
                Step::Waits if time() >= visitor.until => match visitor.answer {
                    // It has asked for nothing, so it misses nothing.
                    None => Step::Close,
                    Some(_) => Step::Abort,
                },
                step => step,
            };
            match step {
                Step::Waits => continue,
                Step::GoesOn => {}
                Step::Close | Step::Abort => {
                    if let Some(file) = visitor.answer.as_ref().and_then(|answer| answer.file) {
                        file.close();
                    }
                    match step {
                        Step::Abort => visitor.connection.abort(),
                        _ => visitor.connection.close(),
                    }
                    *place = None;
                }
            }
            // Also for a place that is free now.
            goes_on = true;
        }
        if !goes_on {
            let until = visitors.iter().flatten().map(|visitor| visitor.until).min();
            let _ = set_timer(TIMER_NOTIFICATION, until.unwrap_or(usize::MAX));
            if let Err(error) = wait(TIMER_NOTIFICATION) {
                return Problem::Kernel(error);
            }
        }
    }
}

impl Visitor {
    fn new(connection: Connection) -> Self {
        Self {
            connection,
            address: connection.visitor().map_or([0; 4], |(address, _)| address),
            text: [0; LONGEST],
            length: 0,
            answer: None,
            until: time() + TO_ASK,
        }
    }

    fn step(&mut self, directory: Directory, slot: usize) -> Step {
        for _ in 0..AT_ONCE {
            let step = match self.answer {
                None => self.read(directory, slot),
                Some(_) => self.write(),
            };
            match step {
                Ok(Step::GoesOn) => {}
                Ok(step) => return step,
                // It has gone.
                Err(_) => return Step::Close,
            }
        }
        Step::GoesOn
    }

    fn read(&mut self, directory: Directory, slot: usize) -> Result<Step, Problem> {
        let mut bytes = [0; MOST];
        let count = match self.connection.read_now(&mut bytes)? {
            None => return Ok(Step::Waits),
            Some(0) => return Ok(Step::Close),
            Some(count) => count,
        };
        let new = &bytes[..count];
        let Some(to) = self.text.get_mut(self.length..self.length + count) else {
            self.say(Err(Status::TooLong), b"-", true, slot);
            return Ok(Step::GoesOn);
        };
        to.copy_from_slice(new);
        // The empty line may have begun with what came before.
        let from = self.length.saturating_sub(3);
        self.length += count;
        if self.text[from..self.length]
            .windows(4)
            .any(|end| end == b"\r\n\r\n")
        {
            self.find(directory, slot);
        }
        Ok(Step::GoesOn)
    }

    /// The request is there. What is behind its first line does not matter to this.
    fn find(&mut self, directory: Directory, slot: usize) {
        let mut path = Path {
            bytes: [0; LONGEST_NAME],
            length: 0,
        };
        let found = parse(&self.text[..self.length], &mut path).and_then(|()| {
            let (_, size) = directory.open(&[path.bytes()], slot)?;
            Ok(size)
        });
        let is_head = self.text.starts_with(b"HEAD ");
        self.say(found, path.bytes(), !is_head, slot);
    }

    /// Begins with the answer. If all went well, that has the file in this slot, which has this size.
    fn say(&mut self, found: Result<usize, Status>, path: &[u8], has_body: bool, slot: usize) {
        let (status, kind, size) = match found {
            Ok(size) => {
                let kind = TYPES.iter().find(|(end, _)| path.ends_with(end));
                (Status::Good, kind.map_or("", |(_, kind)| kind), size)
            }
            Err(status) => (status, "text/plain; charset=utf-8", status.text().len() + 1),
        };
        let mut text = Text {
            bytes: &mut self.text,
            length: 0,
        };
        // It all fits.
        let _ = write!(
            text,
            "HTTP/1.1 {}\r\nContent-Type: {kind}\r\nContent-Length: {size}\r\n\
             Connection: close\r\n",
            status.text()
        );
        if status == Status::WrongMethod {
            let _ = text.write_str("Allow: GET, HEAD\r\n");
        }
        let _ = text.write_str("\r\n");
        if found.is_err() && has_body {
            let _ = writeln!(text, "{}", status.text());
        }
        self.length = text.length;
        let mut file = found.is_ok().then_some(Reader(slot));
        if !has_body {
            file.take().inspect(|file| file.close());
        }
        self.answer = Some(Answer {
            sent: 0,
            size: self.length + if file.is_some() { size } else { 0 },
            file,
            part: [0; MOST],
            left: 0..0,
        });
        self.until = time() + TO_TAKE;

        let mut line = Lines::default();
        let [a, b, c, d] = self.address;
        let _ = writeln!(
            line,
            "{a}.{b}.{c}.{d} /{} {} {size}",
            path[..path.len().min(64)].escape_ascii(),
            status as usize
        );
    }

    fn write(&mut self) -> Result<Step, Problem> {
        let Some(answer) = &mut self.answer else {
            return Ok(Step::Waits);
        };
        if answer.sent == answer.size {
            return Ok(Step::Close);
        }
        let bytes = if answer.sent < self.length {
            let rest = &self.text[answer.sent..self.length];
            &rest[..rest.len().min(MOST)]
        } else {
            if answer.left.is_empty()
                && let Some(file) = answer.file
            {
                match file.read(answer.sent - self.length, &mut answer.part) {
                    Ok(count @ 1..) => answer.left = 0..count,
                    // The card may be gone.
                    _ => return Ok(Step::Abort),
                }
            }
            &answer.part[answer.left.clone()]
        };
        let more = answer.sent + bytes.len() < answer.size;
        let Some(count) = self.connection.write_now(bytes, more)? else {
            return Ok(Step::Waits);
        };
        if answer.sent >= self.length {
            answer.left.start += count;
        }
        answer.sent += count;
        self.until = time() + TO_TAKE;
        Ok(Step::GoesOn)
    }
}

/// Puts the path of the file into `path`, which is in the directory, so it begins without a slash.
fn parse(request: &[u8], path: &mut Path) -> Result<(), Status> {
    let line = request.split(|&byte| byte == b'\r').next();
    let mut words = line.unwrap_or_default().split(|&byte| byte == b' ');
    let mut word = || words.next().ok_or(Status::BadRequest);
    let (method, target, version) = (word()?, word()?, word()?);
    if !version.starts_with(b"HTTP/1.") || words.next().is_some() {
        return Err(Status::BadRequest);
    }
    let end = target.iter().position(|&byte| byte == b'?');
    let target = &target[..end.unwrap_or(target.len())];
    let mut rest = target.strip_prefix(b"/").ok_or(Status::BadRequest)?;
    while let [first, others @ ..] = rest {
        rest = others;
        let mut byte = *first;
        if byte == b'%' {
            let digits = rest.split_at_checked(2).ok_or(Status::BadRequest)?;
            let digit = |digit: u8| char::from(digit).to_digit(16).ok_or(Status::BadRequest);
            byte = (digit(digits.0[0])? << 4 | digit(digits.0[1])?) as u8;
            rest = digits.1;
        }
        path.add(&[byte])?;
    }
    if path.length == 0 || path.bytes().ends_with(b"/") {
        path.add(b"index.html")?;
    }
    match method {
        b"GET" | b"HEAD" => Ok(()),
        _ => Err(Status::WrongMethod),
    }
}
