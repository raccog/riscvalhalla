//! What can be typed at the prompt.

use core::fmt::{self, Write};

use abi::{Error, TIME_HZ, kind, network, right, slot};
use program::{Lines, Server, call, inspect, print, time};

use crate::run;
use crate::sent::Sent;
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
run     starts a program, such as run primes 100; Ctrl-C stops it
put     takes a program over SSH: ssh ADDRESS put NAME < FILE
drop    removes one of those
uptime  how long the board has been running
version what the kernel and its own programs have for versions
caps    what this shell has capabilities for
net     the IP address, and how many frames have come and gone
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
        b"run" => {
            return Ok(Next::Prompt(run::run(terminal, sent, rest)?));
        }
        b"put" => {
            let is_there = sent.put(terminal, rest)?;
            return Ok(Next::Prompt(usize::from(!is_there)));
        }
        b"drop" if sent.drop(rest) => Ok(()),
        b"drop" => {
            let _ = writeln!(Server, "nothing with that name was sent");
            return Ok(Next::Prompt(1));
        }
        b"exit" => return Ok(Next::Exit),
        _ => {
            let _ = writeln!(Server, "there is no such command; try help");
            return Ok(Next::Prompt(1));
        }
    };
    Ok(Next::Prompt(usize::from(printed.is_err())))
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
    let ask = |request| call(slot::STATUS, [request, 0, 0, 0, 0]);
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
    writeln!(
        Server,
        "{received} frames received, {sent} sent, {damaged} damaged, and some lost {overruns} times"
    )
}
