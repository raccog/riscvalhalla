//! Starts a program, and serves it until it is over. It has a small part of what the shell has: it
//! prints and reads by the shell, has a timer, and some memory that it can make objects of.

use core::fmt::{Display, Write, from_fn};

use abi::files::{Error as FileError, LIMITED};
use abi::{
    DEVICES, Error, PROGRAMS, STACK, TAGGED, console, kind, operation, pages_for_tags, right, slot,
};
use loader::{Access, PAGE, Program, Refused};
use program::started::{self, CALLED_BY_WATCHER, PAGES_FOR_TABLES, TIMER_NOTIFICATION};
use program::{
    Message, Server, call, copy, copy_into, delete, files, inspect, map, map_into, move_slot,
    name_space, network, reply, retype, retype_thread, revoke, start_at, table, words,
};

use crate::inbox::{Event, REPLY, give_to_program, start_watcher};
use crate::sent::{self, Sent};
use crate::terminal::{Ended, LONGEST, Terminal};

/// Their names and files. build.rs makes it.
static PROGRAMS_HERE: &[(&str, &[u8])] = include!(concat!(env!("OUT_DIR"), "/programs.rs"));

/// Slots of the shell. All but the first two are made of `MEMORY`, for one program at a time. It is
/// apart from what the shell itself needs, as nothing may be left of it when it is used again.
const MEMORY: usize = 9;
/// Where the capability to answer a read is, until something is typed.
const READING: usize = 18;
const TABLE: usize = 20;
const SPACE: usize = 21;
const THREAD: usize = 22;
const TIMER: usize = 23;
const LIFE: usize = 24;
const WATCHER_TABLE: usize = 25;
const WATCHER: usize = 26;
const WINDOW: usize = 27;
const PAGES: core::ops::Range<usize> = 32..56;
/// The program's own directory, its TCP port (`--port`), and its client-network capability (`--net`).
const FILES: usize = 57;
const PORT: usize = 62;
const CLIENT: usize = 63;
/// The memory for the program's own objects, until it has that.
const GIVEN: usize = 61;

/// Of `slot::MEMORY`, which has 4096. The rest is for the shell's own objects.
const MEMORY_PAGES: usize = 4096 - 16 - sent::PAGES;
/// In each slot of `PAGES`. The kernel can do nothing else while it maps them.
const PAGES_AT_ONCE: usize = 64;

/// Before the first program.
pub fn prepare() -> Result<(), Error> {
    retype(slot::MEMORY, kind::UNTYPED, MEMORY, MEMORY_PAGES)
}

/// How a program ended.
enum End {
    /// It has said so itself, with this.
    Result(usize),
    Crashed,
    /// By Ctrl-C.
    Stopped,
}

enum Problem {
    Refused(Refused),
    TooLarge,
    Kernel(Error),
}

impl From<Error> for Problem {
    fn from(error: Error) -> Self {
        match error {
            Error::NoMemory => Self::TooLarge,
            error => Self::Kernel(error),
        }
    }
}

/// The file of a program that the kernel came with.
pub fn in_image(name: &[u8]) -> Option<&'static [u8]> {
    let found = PROGRAMS_HERE.iter().find(|(of, _)| of.as_bytes() == name);
    found.map(|&(_, file)| file)
}

/// A page below the stack stays free, so that one that is full is noticed.
pub fn check(file: &[u8]) -> Result<Program<'_>, Refused> {
    Program::check(file, PROGRAMS.start..STACK.start - PAGE)
}

/// Shows the version of a program behind a space, or nothing if it has none.
fn version(file: &[u8]) -> impl Display {
    let version = check(file).ok().and_then(|program| program.version());
    from_fn(move |to| version.map_or(Ok(()), |version| write!(to, " {version}")))
}

/// The program that is named first in the line, with the rest of it, and before that maybe `--port N`
/// and/or `--net`. Without a name it says which there are. Returns what came of it, as `Next::Prompt`
/// has it.
pub fn run(terminal: &mut Terminal, sent: &mut Sent, mut line: &[u8]) -> Result<usize, Ended> {
    let mut port = None;
    let mut wants_net = false;
    loop {
        let (word, rest) = split_word(line);
        match word {
            b"--port" if port.is_none() => {
                let (p, rest) = split_word(rest);
                port = Some(p);
                line = rest;
            }
            b"--net" if !wants_net => {
                wants_net = true;
                line = rest;
            }
            _ => break,
        }
    }
    let (name, rest) = split_word(line);
    let file = in_image(name).or_else(|| sent.find(name));
    let Some(file) = file else {
        if !name.is_empty() {
            let _ = writeln!(Server, "there is no such program");
        }
        let _ = Server.write_str("the programs are:");
        for (i, &(name, file)) in PROGRAMS_HERE.iter().enumerate() {
            let comma = if i > 0 { "," } else { "" };
            let _ = write!(Server, "{comma} {name}{}", version(file));
        }
        for (name, file) in sent.list() {
            let size = file.len();
            let _ = write!(Server, ", {name}{} ({size} bytes, sent)", version(file));
        }
        sent::list_saved();
        let _ = writeln!(Server);
        return Ok(usize::from(!name.is_empty()));
    };
    let has_port = port.is_some();
    // What is no number is no port either.
    let port = port.and_then(|port| core::str::from_utf8(port).ok());
    let port = port.and_then(|port| port.parse().ok()).unwrap_or(0);
    if has_port
        && let Err(problem) = network::listen(slot::NETWORK, port, PORT)
    {
        let _ = writeln!(Server, "{problem}");
        return Ok(1);
    }
    if wants_net
        && let Err(problem) = network::open_client(slot::NETWORK, CLIENT)
    {
        if has_port {
            network::close(PORT);
        }
        let _ = writeln!(Server, "{problem}");
        return Ok(1);
    }
    // It can do without, so it is started all the same.
    match make_directory(name) {
        Ok(()) | Err(files::Problem::NoStorage) => {}
        Err(problem) => {
            let _ = writeln!(Server, "it gets no directory: {problem}");
        }
    }
    let ended = match load(file, name, rest, port) {
        Ok(()) => serve(terminal).map(Ok),
        Err(problem) => Ok(Err(problem)),
    };
    // This stops it if it still runs, wherever it is, and with it the watcher.
    let stopped = revoke(MEMORY);
    if inspect(FILES).is_ok() {
        // With all that the program has left open.
        files::close(FILES);
    }
    if wants_net {
        // Closes all outbound TCP connections, UDP sockets, and DNS queries.
        network::close(CLIENT);
    }
    if has_port {
        // And with all visitors.
        network::close(PORT);
    }
    let ended = ended?;
    let status = match ended {
        Ok(End::Result(result)) if stopped.is_ok() => result,
        _ => 1,
    };
    let _ = match ended {
        _ if stopped.is_err() => writeln!(Server, "its memory cannot be had back: {stopped:?}"),
        Ok(End::Result(0)) => Ok(()),
        Ok(End::Result(result)) => writeln!(Server, "it ended with {result}"),
        Ok(End::Crashed) => writeln!(Server, "it crashed"),
        Ok(End::Stopped) => writeln!(Server, "^C"),
        Err(Problem::TooLarge) => writeln!(Server, "it is too large"),
        Err(Problem::Refused(why)) => writeln!(Server, "it cannot be started: {why:?}"),
        Err(Problem::Kernel(why)) => writeln!(Server, "the kernel does not start it: {why:?}"),
    };
    Ok(status)
}

/// The first word, and what is behind it.
fn split_word(line: &[u8]) -> (&[u8], &[u8]) {
    let end = line.iter().position(|&byte| byte == b' ');
    let (word, rest) = line.split_at(end.unwrap_or(line.len()));
    (word, rest.trim_ascii())
}

/// Opens the directory that is only for this program, into the slot `FILES`.
fn make_directory(name: &[u8]) -> files::Result<()> {
    let root = files::Directory(slot::FILES);
    let open = || root.open_directory(&[b"data/", name], LIMITED, FILES);
    match open() {
        Err(files::Problem::Refused(FileError::NotFound)) => {
            sent::make_directory(b"data")?;
            root.make_directory(&[b"data/", name])?;
            open().map(|_| ())
        }
        opened => opened.map(|_| ()),
    }
}

/// Makes the program, and starts it.
fn load(file: &[u8], name: &[u8], line: &[u8], port: usize) -> Result<(), Problem> {
    let program = check(file).map_err(Problem::Refused)?;
    const TABLE_REACH: usize = 512 * PAGE;
    let tables: usize = (program.parts())
        .map(|part| (part.end() - 1) / TABLE_REACH - part.address / TABLE_REACH + 1)
        .sum();
    retype(MEMORY, kind::CAP_TABLE, TABLE, 1)?;
    let tags: usize = (program.parts())
        .filter(|part| part.access == Access::Tagged)
        .map(|part| pages_for_tags(part.address, part.end()))
        .sum();
    // Two for itself, one for the tables' table, and one for the stack's.
    let pages = tables + tags + 4 + PAGES_FOR_TABLES;
    retype(MEMORY, kind::ADDRESS_SPACE, SPACE, pages)?;
    name_space(SPACE, name)?;
    retype_thread(MEMORY, THREAD, TABLE, SPACE)?;
    retype(MEMORY, kind::NOTIFICATION, TIMER, 1)?;
    retype(MEMORY, kind::ENDPOINT, LIFE, 1)?;

    let mut slots = PAGES;
    for part in program.parts() {
        let rights = match part.access {
            Access::Code => right::READ | right::EXECUTE,
            Access::Constants => right::READ,
            Access::Data => right::READ | right::WRITE,
            Access::Tagged => right::READ | right::WRITE | TAGGED,
        };
        for first in (0..part.pages).step_by(PAGES_AT_ONCE) {
            let slot = slots.next().ok_or(Problem::TooLarge)?;
            let pages = PAGES_AT_ONCE.min(part.pages - first);
            let from = part.data.len().min(first * PAGE);
            let to = part.data.len().min((first + pages) * PAGE);
            let address = part.address + first * PAGE;
            load_pages(slot, address, pages, rights, |there| {
                there[..to - from].copy_from_slice(&part.data[from..to]);
            })?;
        }
    }

    // The line is at the top of the stack, behind its length, then the name, behind its own, and the
    // number of its port.
    let line = &line[..line.len().min(LONGEST)];
    let name_length = u8::try_from(name.len()).map_err(|_| Problem::TooLarge)?;
    let room = (size_of::<usize>() + line.len() + 1 + name.len() + 2).next_multiple_of(16);
    let argument = STACK.end - room;
    let slot = slots.next().ok_or(Problem::TooLarge)?;
    let pages = (STACK.end - STACK.start) / PAGE;
    let rights = right::READ | right::WRITE;
    load_pages(slot, STACK.start, pages, rights, |there| {
        let (length, bytes) = there[argument - STACK.start..].split_at_mut(size_of::<usize>());
        length.copy_from_slice(&line.len().to_le_bytes());
        let (there, bytes) = bytes.split_at_mut(line.len());
        there.copy_from_slice(line);
        bytes[0] = name_length;
        let (there, bytes) = bytes[1..].split_at_mut(name.len());
        there.copy_from_slice(name);
        bytes[..2].copy_from_slice(&(port as u16).to_le_bytes());
    })?;

    for (to, from, rights) in [
        (slot::CAP_TABLE, TABLE, right::READ | right::WRITE),
        (slot::ADDRESS_SPACE, SPACE, right::MAP),
        (slot::THREAD, THREAD, right::CONTROL),
        (TIMER_NOTIFICATION, TIMER, right::SIGNAL | right::WAIT),
        (CALLED_BY_WATCHER, LIFE, right::RECEIVE),
    ] {
        copy_into(TABLE, to, from, rights)?;
    }
    // Memory cannot be copied, as only one can have it.
    retype(MEMORY, kind::UNTYPED, GIVEN, started::MEMORY_PAGES)?;
    table(
        operation::CAP_TABLE_MOVE,
        TABLE,
        [started::MEMORY, GIVEN, 0, 0],
    )?;
    copy_into(TABLE, started::RANDOM, slot::RANDOM, right::SEND)?;
    give_to_program(TABLE, slot::ENDPOINT)?;
    if inspect(FILES).is_ok() {
        copy_into(TABLE, started::FILES, FILES, right::SEND)?;
    }
    if inspect(PORT).is_ok() {
        copy_into(TABLE, started::PORT, PORT, right::SEND)?;
    }
    if inspect(CLIENT).is_ok() {
        copy_into(TABLE, started::CLIENT, CLIENT, right::SEND)?;
    }

    retype(MEMORY, kind::CAP_TABLE, WATCHER_TABLE, 1)?;
    retype_thread(MEMORY, WATCHER, WATCHER_TABLE, slot::ADDRESS_SPACE)?;
    start_watcher(WATCHER_TABLE, WATCHER, LIFE)?;
    // Now only the program can receive there, so the watcher's call ends when it does.
    delete(LIFE)?;
    start_at(THREAD, program.entry, argument, argument)?;
    Ok(())
}

/// Pages for the program, which `write` can write to first.
fn load_pages(
    slot: usize,
    address: usize,
    pages: usize,
    rights: u8,
    write: impl FnOnce(&mut [u8]),
) -> Result<(), Problem> {
    const HERE: usize = DEVICES.start;
    const READ_WRITE: u8 = right::READ | right::WRITE;
    retype(MEMORY, kind::FRAME, slot, pages)?;
    copy(WINDOW, slot, READ_WRITE)?;
    map(WINDOW, HERE, READ_WRITE)?;
    // SAFETY: they are mapped there, and nothing else has them.
    write(unsafe { core::slice::from_raw_parts_mut(HERE as *mut u8, pages * PAGE) });
    // With that they are not mapped here any more.
    delete(WINDOW)?;
    map_into(SPACE, slot, address, rights)?;
    Ok(())
}

fn serve(terminal: &mut Terminal) -> Result<End, Ended> {
    let number = |answer| -> Message { [answer, 0, 0, 0, 0] };
    let mut is_reading = false;
    loop {
        if terminal.typed.has_interrupt() {
            return Ok(End::Stopped);
        }
        if is_reading {
            let mut bytes = [0; console::MOST];
            let count = terminal.typed.take(&mut bytes);
            if count > 0 || terminal.input_over {
                is_reading = false;
                // The Enter key sends a carriage return, and programs look for the end of a line. The
                // input of a command can be a file, which stays as it is.
                if !terminal.is_commanded {
                    for byte in bytes.iter_mut().filter(|byte| **byte == b'\r') {
                        *byte = b'\n';
                    }
                }
                let [a, b, c, d] = words(&bytes);
                let _ = reply(READING, [count, a, b, c, d]);
            }
        }
        // Also while nobody reads, as Ctrl-C may come.
        terminal.inbox.read_on();
        let message = match terminal.inbox.next() {
            Event::Typed(_, 0) => return Err(Ended),
            Event::Typed(bytes, count) => {
                terminal.typed.add(&bytes[..count]);
                continue;
            }
            // The program goes on, and its reads get 0 bytes.
            Event::InputOver => {
                terminal.input_over = true;
                continue;
            }
            Event::Ended => return Ok(End::Crashed),
            Event::Asked(message) => message,
        };
        let answer = match (message[0] % 256, message[0] / 256) {
            (console::PRINT, 1..=console::MOST) => {
                call(slot::ENDPOINT, message).unwrap_or(number(0))
            }
            (console::READ, 0) if !is_reading && move_slot(READING, REPLY).is_ok() => {
                is_reading = true;
                continue;
            }
            (console::ACCEPT, 0) => number(match terminal.shows {
                true => console::SHOWS_NOTHING,
                false => console::SHOWS_ITSELF,
            }),
            // The session is the shell's.
            (console::CLOSE, 0) => number(1),
            (console::END, 0) => return Ok(End::Result(message[1])),
            _ => number(0),
        };
        let _ = reply(REPLY, answer);
    }
}
