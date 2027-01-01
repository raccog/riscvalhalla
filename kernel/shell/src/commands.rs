//! What can be typed at the prompt.

use core::fmt::{self, Write, from_fn};

use abi::files::{MOST, READ_ONLY};
use abi::{Error, TIME_HZ, kind, network, right, slot};
use program::files::{self, Problem};
use program::{Lines, Server, call, inspect, print, time};

use crate::run;
use crate::sent::{self, ROOT, Sent};
use crate::terminal::{Ended, Terminal};

pub enum Next {
    /// What came of the command: 0 if it did what it should, what a program ended with, or else 1.
    Prompt(usize),
    Exit,
}

/// Of all that is built with this shell, a line for each. build.rs makes it.
const VERSIONS: &str = include_str!(concat!(env!("OUT_DIR"), "/versions.txt"));

const HELP: &str = "\
help    this
echo    prints the rest of the line
run     starts a program, such as run primes 100; Ctrl-C stops it.
        With run --port 80 NAME it can answer visitors on that TCP port;
        with run --net NAME it can make outbound TCP, UDP, and DNS requests
put     takes a program over SSH: ssh ADDRESS put NAME < FILE; or with a
        path from /, any file for the SD card
drop    removes a program that was sent
ls      what is in a directory on the card, such as ls /programs
cat     prints a file
rm      removes a file, or a directory with nothing in it
mkdir   makes a directory
mv      gives a file or directory another name: mv OLD NEW
uptime  how long the board has been running
version what the kernel and its own programs have for versions
caps    what this shell has capabilities for
net     the IP address, the open ports, and how many frames have come and gone
hw      what the kernel and drivers know of the hardware
exit    ends the session
";

pub fn run(terminal: &mut Terminal, sent: &mut Sent, line: &[u8]) -> Result<Next, Ended> {
    let line = line.trim_ascii();
    let end = line.iter().position(|&byte| byte == b' ');
    let (command, rest) = line.split_at(end.unwrap_or(line.len()));
    let rest = rest.trim_ascii();
    // If nobody is there any more, the next line says so.
    let printed = match command {
        b"" => Ok(()),
        b"help" => Server.write_str(HELP),
        b"echo" => echo(rest),
        b"uptime" => uptime(),
        b"version" => Server.write_str(VERSIONS),
        b"caps" => caps(),
        b"net" => net(),
        b"hw" => crate::hardware::show(),
        b"run" => {
            return Ok(Next::Prompt(run::run(terminal, sent, rest)?));
        }
        b"put" => {
            let is_there = sent.put(terminal, rest)?;
            return Ok(Next::Prompt(usize::from(!is_there)));
        }
        b"drop" => match sent.drop(rest) {
            Ok(true) => Ok(()),
            Ok(false) => {
                let _ = writeln!(Server, "nothing with that name was sent");
                return Ok(Next::Prompt(1));
            }
            Err(problem) => return Ok(refused(problem)),
        },
        b"ls" | b"cat" | b"rm" | b"mkdir" | b"mv" => {
            let done = match command {
                b"ls" => list(terminal, in_root(rest))?,
                b"cat" => cat(terminal, sent, in_root(rest))?,
                b"rm" => ROOT.remove(&[in_root(rest)]),
                b"mkdir" => ROOT.make_directory(&[in_root(rest)]),
                _ => {
                    let space = rest.iter().position(|&byte| byte == b' ');
                    let (from, to) = rest.split_at(space.unwrap_or(rest.len()));
                    ROOT.rename(in_root(from), in_root(to.trim_ascii()))
                }
            };
            return Ok(done.map_or_else(refused, |()| Next::Prompt(0)));
        }
        b"exit" => return Ok(Next::Exit),
        _ => {
            let _ = writeln!(Server, "there is no such command; try help");
            return Ok(Next::Prompt(1));
        }
    };
    Ok(Next::Prompt(usize::from(printed.is_err())))
}

fn refused(problem: Problem) -> Next {
    let _ = writeln!(Server, "{problem}");
    Next::Prompt(1)
}

/// All paths are from the root, so a slash at the start says nothing more.
fn in_root(path: &[u8]) -> &[u8] {
    let path = path.strip_prefix(b"/").unwrap_or(path);
    path.strip_suffix(b"/").unwrap_or(path)
}

/// In the order in which the filesystem has them.
fn list(terminal: &mut Terminal, path: &[u8]) -> Result<files::Result<()>, Ended> {
    const DIRECTORY: usize = 59;
    let directory = match ROOT.open_directory(&[path], READ_ONLY, DIRECTORY) {
        Ok(directory) => directory,
        Err(problem) => return Ok(Err(problem)),
    };
    let mut lines = Lines::default();
    let mut number = 0;
    let result = loop {
        let entry = match directory.next(number) {
            Ok(Some(entry)) => entry,
            Ok(None) => break Ok(Ok(())),
            Err(problem) => break Ok(Err(problem)),
        };
        number = entry.number;
        // A name can have anything in it, also what a terminal takes for commands.
        let name = core::str::from_utf8(entry.name()).unwrap_or("?");
        let name = from_fn(|to| {
            name.chars()
                .try_for_each(|letter| match letter.is_control() {
                    true => write!(to, "{}", letter.escape_default()),
                    false => to.write_char(letter),
                })
        });
        let _ = match entry.is_directory {
            true => writeln!(lines, "           {name}/"),
            false => writeln!(lines, "{:9}  {name}", entry.size),
        };
        match terminal.is_stopped() {
            Ok(false) => {}
            Ok(true) => break Ok(Ok(())),
            Err(ended) => break Err(ended),
        }
    };
    files::close(DIRECTORY);
    result
}

/// As it is to who came with only this command, and may keep it in a file. A terminal needs a
/// carriage return at the end of each line.
fn cat(terminal: &mut Terminal, sent: &mut Sent, path: &[u8]) -> Result<files::Result<()>, Ended> {
    let file = match ROOT.open(&[path], sent::FILE) {
        Ok((file, _)) => file,
        Err(problem) => return Ok(Err(problem)),
    };
    let bulk = sent.ensure_file_buffer() && file.attach_buffer(sent::FILE_BUFFER).is_ok();
    let mut at = 0;
    let result = loop {
        let mut small = [0; MOST];
        let bytes = if bulk {
            match file.read_buffer(at, abi::files::BUFFER_SIZE) {
                Ok(0) => break Ok(Ok(())),
                Ok(count) => {
                    // SAFETY: `FILE_BUF_VA` is mapped READ|WRITE and `files` finished writing.
                    unsafe { core::slice::from_raw_parts(sent::FILE_BUF_VA as *const u8, count) }
                }
                Err(problem) => break Ok(Err(problem)),
            }
        } else {
            match file.read(at, &mut small) {
                Ok(0) => break Ok(Ok(())),
                Ok(count) => &small[..count],
                Err(problem) => break Ok(Err(problem)),
            }
        };
        let printed = match terminal.is_commanded {
            true if terminal.has_buffer() => terminal.print_buffer(bytes).is_ok(),
            true => bytes.chunks(abi::console::MOST).all(print_all),
            false => bytes.split_inclusive(|&byte| byte == b'\n').all(|line| {
                match line.strip_suffix(b"\n") {
                    Some(line) => print_chunks(line) && print_all(b"\r\n"),
                    None => print_chunks(line),
                }
            }),
        };
        if !printed {
            break Err(Ended);
        }
        at += bytes.len();
        if !terminal.is_commanded && at.is_multiple_of(1024) {
            match terminal.is_stopped() {
                Ok(false) => {}
                Ok(true) => {
                    let _ = writeln!(Server, "^C");
                    break Ok(Ok(()));
                }
                Err(ended) => break Err(ended),
            }
        }
    };
    file.close();
    result
}

fn print_chunks(bytes: &[u8]) -> bool {
    bytes.chunks(abi::console::MOST).all(print_all)
}

fn print_all(bytes: &[u8]) -> bool {
    bytes.is_empty() || print(bytes) == Ok(bytes.len())
}

/// These may not be text.
fn echo(bytes: &[u8]) -> fmt::Result {
    for part in bytes.chunks(abi::console::MOST) {
        print(part).map_err(|_| fmt::Error)?;
    }
    writeln!(Server)
}

fn uptime() -> fmt::Result {
    let seconds = time() / TIME_HZ;
    let (minutes, hours) = (seconds / 60, seconds / 3600);
    writeln!(
        Server,
        "{hours}:{:02}:{:02}, in hours, minutes and seconds",
        minutes % 60,
        seconds % 60
    )
}

fn caps() -> fmt::Result {
    let mut lines = Lines::default();
    for slot in 1.. {
        let (kind, rights) = match inspect(slot) {
            Ok(found) => (found & 0xff, (found >> 8) as u8),
            // It is empty, or behind the end of the table.
            Err(_) if slot < 64 => continue,
            Err(_) => break,
        };
        // The two lowest rights, which are all that there are.
        let (name, names) = match kind {
            kind::CAP_TABLE => ("table", ["read", "write"]),
            kind::THREAD => ("thread", ["control", ""]),
            kind::ADDRESS_SPACE => ("address space", ["map", ""]),
            kind::FRAME => ("frame", ["read", "write"]),
            kind::ENDPOINT => ("endpoint", ["send", "receive"]),
            kind::NOTIFICATION => ("notification", ["signal", "wait"]),
            kind::IRQ => ("interrupt", ["control", ""]),
            kind::REPLY => ("answer", ["send", ""]),
            kind::UNTYPED => ("memory", ["retype", ""]),
            _ => ("something new", ["", ""]),
        };
        write!(lines, "{slot:2}  {name:13}")?;
        for (bit, name) in [right::READ, right::WRITE].into_iter().zip(names) {
            if rights & bit != 0 {
                write!(lines, " {name}")?;
            }
        }
        writeln!(lines)?;
    }
    Ok(())
}

fn net() -> fmt::Result {
    let ask = |request| call(slot::NETWORK, [request, 0, 0, 0, 0]);
    let answers = ask(network::ADDRESS).and_then(|address| Ok((address, ask(network::COUNTERS)?)));
    let (address, [received, sent, damaged, overruns, _]) = match answers {
        Ok(answers) => answers,
        Err(Error::Gone) => return writeln!(Server, "there is no network"),
        Err(error) => return writeln!(Server, "the network server cannot be asked: {error:?}"),
    };
    match address[0] as u32 {
        0 => writeln!(Server, "no address yet")?,
        address => {
            let [a, b, c, d] = address.to_be_bytes();
            writeln!(Server, "address {a}.{b}.{c}.{d}")?;
        }
    }
    if let Ok((ports, count)) = program::network::ports(slot::NETWORK)
        && count > 0
    {
        let mut line = Lines::default();
        line.write_str("open ports")?;
        for port in &ports[..count] {
            write!(line, " {port}")?;
        }
        writeln!(line)?;
    }
    writeln!(
        Server,
        "{received} frames received, {sent} sent, {damaged} damaged, and some lost {overruns} times"
    )
}
