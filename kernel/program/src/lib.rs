//! What programs have in common. Slots are those of `abi::slot`, or the program's own.

#![no_std]

use core::arch::asm;
use core::fmt::{self, Write};
use core::panic::PanicInfo;

use abi::{Error, console, operation, slot};

/// a1 to a6, and a1 to a5 of a message.
type Registers = [usize; 6];
pub type Message = [usize; 5];

/// Uses the capability in this slot. Returns a1 to a6.
pub fn system_call(operation: usize, slot: usize, x: Registers) -> Result<Registers, Error> {
    let [mut a1, mut a2, mut a3, mut a4, mut a5, mut a6] = x;
    let status: usize;
    // SAFETY: the kernel changes no memory of ours, and no registers but these.
    unsafe {
        asm!("ecall", in("a7") operation, inlateout("a0") slot => status,
            inlateout("a1") a1, inlateout("a2") a2, inlateout("a3") a3,
            inlateout("a4") a4, inlateout("a5") a5, inlateout("a6") a6);
    }
    match status {
        0 => Ok([a1, a2, a3, a4, a5, a6]),
        _ => Err(Error::ALL[status - 1]),
    }
}

/// One of the operations on a table, by the capability in the slot `of`. Returns a1.
pub fn table(operation: usize, of: usize, x: [usize; 4]) -> Result<usize, Error> {
    let [a1, a2, a3, a4] = x;
    system_call(operation, of, [a1, a2, a3, a4, 0, 0]).map(|x| x[0])
}

/// Within the program's own table.
pub fn copy(to: usize, from: usize, rights: u8) -> Result<usize, Error> {
    copy_into(slot::CAP_TABLE, to, from, rights)
}

pub fn copy_into(table: usize, to: usize, from: usize, rights: u8) -> Result<usize, Error> {
    self::table(
        operation::CAP_TABLE_COPY,
        table,
        [to, from, rights.into(), 0],
    )
}

pub fn label(to: usize, from: usize, rights: u8, label: usize) -> Result<usize, Error> {
    let arguments = [to, from, rights.into(), label];
    table(operation::CAP_TABLE_LABEL, slot::CAP_TABLE, arguments)
}

pub fn move_slot(to: usize, from: usize) -> Result<usize, Error> {
    table(operation::CAP_TABLE_MOVE, slot::CAP_TABLE, [to, from, 0, 0])
}

pub fn delete(slot: usize) -> Result<usize, Error> {
    table(
        operation::CAP_TABLE_DELETE,
        slot::CAP_TABLE,
        [slot, 0, 0, 0],
    )
}

pub fn revoke(slot: usize) -> Result<usize, Error> {
    table(
        operation::CAP_TABLE_REVOKE,
        slot::CAP_TABLE,
        [slot, 0, 0, 0],
    )
}

pub fn inspect(slot: usize) -> Result<usize, Error> {
    table(
        operation::CAP_TABLE_INSPECT,
        slot::CAP_TABLE,
        [slot, 0, 0, 0],
    )
}

pub fn start(thread: usize) -> Result<Registers, Error> {
    system_call(operation::THREAD_START, thread, [0; 6])
}

pub fn yield_turn() {
    // Nothing is lost if it cannot.
    let _ = system_call(operation::THREAD_YIELD, slot::THREAD, [0; 6]);
}

pub fn exit(code: usize) -> ! {
    let _ = system_call(operation::THREAD_EXIT, slot::THREAD, [code, 0, 0, 0, 0, 0]);
    unreachable!()
}

pub fn call(endpoint: usize, message: Message) -> Result<Message, Error> {
    let [a1, a2, a3, a4, a5] = message;
    let answer = system_call(operation::ENDPOINT_CALL, endpoint, [a1, a2, a3, a4, a5, 0])?;
    Ok(split(answer).0)
}

/// Returns the message and its label. The capability to answer comes into the slot `reply`.
pub fn receive(endpoint: usize, reply: usize) -> Result<(Message, usize), Error> {
    system_call(
        operation::ENDPOINT_RECEIVE,
        endpoint,
        [reply, 0, 0, 0, 0, 0],
    )
    .map(split)
}

pub fn reply(slot: usize, message: Message) -> Result<(), Error> {
    let [a1, a2, a3, a4, a5] = message;
    system_call(operation::REPLY_SEND, slot, [a1, a2, a3, a4, a5, 0]).map(|_| ())
}

pub fn reply_and_receive(
    slot: usize,
    message: Message,
    endpoint: usize,
) -> Result<(Message, usize), Error> {
    let [a1, a2, a3, a4, a5] = message;
    let registers = [a1, a2, a3, a4, a5, endpoint];
    system_call(operation::REPLY_SEND_AND_RECEIVE, slot, registers).map(split)
}

fn split([a1, a2, a3, a4, a5, a6]: Registers) -> (Message, usize) {
    ([a1, a2, a3, a4, a5], a6)
}

/// By the kernel, at most 16 bytes, all at once or not at all.
pub fn try_write(slot: usize, bytes: &[u8]) -> Result<usize, Error> {
    let [low, high] = words(bytes);
    let registers = [bytes.len(), low, high, 0, 0, 0];
    system_call(operation::CONSOLE_WRITE, slot, registers).map(|x| x[0])
}

/// By the kernel, at most 16 bytes, once the serial line has sent what came before.
pub fn write(slot: usize, bytes: &[u8]) -> Result<usize, Error> {
    loop {
        match try_write(slot, bytes) {
            Err(Error::WouldBlock) => yield_turn(),
            result => return result,
        }
    }
}

/// The first byte is in the lowest bits.
fn words<const N: usize>(bytes: &[u8]) -> [usize; N] {
    let mut words = [0; N];
    for (word, bytes) in words.iter_mut().zip(bytes.chunks(8)) {
        let mut all = [0; 8];
        all[..bytes.len()].copy_from_slice(bytes);
        *word = usize::from_le_bytes(all);
    }
    words
}

/// Gives `send` at most `most` bytes at a time, with ends of lines as a terminal wants them,
/// which goes down a line at \n, but not back to its start.
fn in_parts(text: &str, most: usize, send: impl Fn(&[u8]) -> Result<usize, Error>) -> fmt::Result {
    for line in text.split_inclusive('\n') {
        let (line, end) = match line.strip_suffix('\n') {
            Some(line) => (line, "\r\n"),
            None => (line, ""),
        };
        for part in (line.as_bytes().chunks(most)).chain(end.as_bytes().chunks(most)) {
            match send(part) {
                Ok(sent) if sent == part.len() => {}
                _ => return Err(fmt::Error),
            }
        }
    }
    Ok(())
}

/// Prints by the kernel.
pub struct Console;

impl Write for Console {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        in_parts(text, 16, |part| write(slot::CONSOLE, part))
    }
}

/// Prints by the console server.
pub struct Server;

impl Write for Server {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        in_parts(text, console::MOST, |part| {
            let [a2, a3, a4, a5] = words(part);
            let request = console::PRINT + 256 * part.len();
            call(slot::ENDPOINT, [request, a2, a3, a4, a5]).map(|answer| answer[0])
        })
    }
}

/// The other way round.
pub fn bytes(words: [usize; 4]) -> [u8; console::MOST] {
    let mut bytes = [0; console::MOST];
    for (bytes, word) in bytes.chunks_mut(8).zip(words) {
        bytes.copy_from_slice(&word.to_le_bytes());
    }
    bytes
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    if writeln!(Console, "{info}").is_err() {
        let _ = writeln!(Server, "{info}");
    }
    exit(101)
}
