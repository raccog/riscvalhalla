//! Where the shell waits for everything at once: what is typed, what the program that it runs asks
//! for, and that the program has ended. All come as messages to one endpoint, with labels that say
//! who sent them.
//!
//! What is typed is brought by the reader, and the end of a program by the watcher. These are threads
//! that call one endpoint, pass the answer on to the inbox, and begin again once that is answered.

use core::arch::naked_asm;

use abi::{Error, TIME_HZ, console, kind, operation, right, slot};
use program::{
    Message, Received, bytes, copy_into, delete, exit, label, move_slot, receive, reply, retype,
    retype_thread, set_timer, start_at, time,
};

/// Slots of the shell, beside those in `abi`.
const INBOX: usize = 8;
/// The capability to answer a program is here after `Event::Asked`.
pub const REPLY: usize = 16;
const READER: usize = 17;
const READER_TABLE: usize = 10;
const READER_THREAD: usize = 11;
const LABELLED: usize = 12;

/// Labels of the inbox.
const PROGRAM: usize = 1;
const TYPED: usize = 2;
const ENDED: usize = 3;

/// Slots of the reader and the watcher, beside that for the thread.
const SOURCE: usize = 1;
const SINK: usize = 2;

pub struct Inbox {
    reader: Reader,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Reader {
    /// It has never run.
    New,
    /// It asks for what is typed, and will bring that.
    Reads,
    /// It has brought something, and waits to be sent for more.
    Waits,
}

pub enum Event {
    /// These bytes, and how many. 0 is that nothing more will come in this session.
    Typed([u8; console::MOST], usize),
    /// Nothing more will be typed, but the visitor is there.
    InputOver,
    /// Of a program. It is to be answered by `REPLY`.
    Asked(Message),
    /// The program is there no more, and has not said why.
    Ended,
}

impl Inbox {
    /// Once, as the reader goes on from one session to the next.
    pub fn new() -> Result<Self, Error> {
        retype(slot::MEMORY, kind::ENDPOINT, INBOX, 1)?;
        retype(slot::MEMORY, kind::CAP_TABLE, READER_TABLE, 1)?;
        retype_thread(
            slot::MEMORY,
            READER_THREAD,
            READER_TABLE,
            slot::ADDRESS_SPACE,
        )?;
        Ok(Self {
            reader: Reader::New,
        })
    }

    /// True when the reader courier thread is not currently blocked on `slot::ENDPOINT`.
    pub fn is_idle(&self) -> bool {
        self.reader != Reader::Reads
    }

    /// Lets the reader bring what is typed next.
    pub fn read_on(&mut self) {
        let sent = match self.reader {
            Reader::New => start_courier(READER_TABLE, READER_THREAD, slot::ENDPOINT, TYPED),
            Reader::Reads => Ok(()),
            Reader::Waits => reply(READER, [0; 5]),
        };
        if sent.is_err() {
            exit(3)
        }
        self.reader = Reader::Reads;
    }

    pub fn next(&mut self) -> Event {
        loop {
            if let Some(event) = self.next_or_signal() {
                return event;
            }
        }
    }

    /// None if nothing has come yet.
    pub fn next_now(&mut self) -> Option<Event> {
        // The kernel has no receive that does not wait, so this waits for a moment.
        let _ = set_timer(slot::SHELL_NOTIFICATION, time() + TIME_HZ / 50_000);
        self.next_or_signal()
    }

    /// None if the timer ended it.
    fn next_or_signal(&mut self) -> Option<Event> {
        match receive(INBOX, REPLY) {
            Ok(Received::Message([count, words @ ..], TYPED)) => {
                if move_slot(READER, REPLY).is_err() {
                    exit(3)
                }
                self.reader = Reader::Waits;
                if count == console::INPUT_OVER {
                    return Some(Event::InputOver);
                }
                Some(Event::Typed(bytes(words), count.min(console::MOST)))
            }
            Ok(Received::Message(_, ENDED)) => Some(Event::Ended),
            Ok(Received::Message(message, _)) => Some(Event::Asked(message)),
            Ok(Received::Signals(_)) => None,
            // What it needs was taken away.
            Err(_) => exit(1),
        }
    }

    /// When the session is over. The server has answered the reader then, or soon will, and what that
    /// brings is not for the next session.
    pub fn close(&mut self) {
        while self.reader == Reader::Reads {
            let _ = self.next();
        }
    }
}

/// Gives a program the inbox, in this slot of its table.
pub fn give_to_program(table: usize, to: usize) -> Result<(), Error> {
    give(table, to, INBOX, PROGRAM)
}

/// Starts a thread that says when there is nobody to receive from the endpoint `of` any more.
pub fn start_watcher(table: usize, thread: usize, of: usize) -> Result<(), Error> {
    start_courier(table, thread, of, ENDED)
}

fn give(table: usize, to: usize, endpoint: usize, number: usize) -> Result<(), Error> {
    label(LABELLED, endpoint, right::SEND, number)?;
    let copied = copy_into(table, to, LABELLED, right::SEND);
    delete(LABELLED)?;
    copied.map(|_| ())
}

/// With a table of its own. When a thread ends, so do all rights to receive that are in its table,
/// and in the shell's that would be the inbox.
fn start_courier(table: usize, thread: usize, source: usize, number: usize) -> Result<(), Error> {
    copy_into(table, SOURCE, source, right::SEND)?;
    copy_into(table, slot::THREAD, thread, right::CONTROL)?;
    give(table, SINK, INBOX, number)?;
    start_at(thread, courier as *const () as usize, 0, 0)
}

/// It uses nothing but registers, so it needs no stack, and shares nothing with the shell.
#[unsafe(naked)]
extern "C" fn courier() -> ! {
    naked_asm!(
        "0:",
        "li a7, {call}",
        "li a0, {source}",
        "li a1, {read}",
        "li a6, 0",
        "ecall",
        // Without an answer it brings 0 bytes.
        "beqz a0, 1f",
        "li a1, 0",
        "1:",
        "li a7, {call}",
        "li a0, {sink}",
        "li a6, 0",
        "ecall",
        "beqz a0, 0b",
        // The shell has ended.
        "li a7, {exit}",
        "li a0, {thread}",
        "li a1, 0",
        "ecall",
        "unimp",
        call = const operation::ENDPOINT_CALL,
        read = const console::READ,
        exit = const operation::THREAD_EXIT,
        source = const SOURCE,
        sink = const SINK,
        thread = const slot::THREAD,
    )
}
