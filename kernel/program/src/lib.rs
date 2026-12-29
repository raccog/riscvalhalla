//! What programs have in common. Slots are those of `abi::slot`, or the program's own.

#![no_std]

pub mod files;
pub mod memory;
pub mod network;
pub mod started;
pub mod tags;
pub mod version;

use core::arch::asm;
use core::fmt::{self, Write};

use abi::{Error, console, ethernet, operation, right, slot};

/// a1 to a6, and a1 to a5 of a message.
type Registers = [usize; 6];
pub type Message = [usize; 5];

/// Uses the capability in this slot. Returns a1 to a6.
pub fn system_call(operation: usize, slot: usize, x: Registers) -> Result<Registers, Error> {
    match ecall(operation, slot, x) {
        (0, x) => Ok(x),
        (status, _) => Err(Error::ALL[status - 1]),
    }
}

fn ecall(operation: usize, slot: usize, x: Registers) -> (usize, Registers) {
    let [mut a1, mut a2, mut a3, mut a4, mut a5, mut a6] = x;
    let status: usize;
    // SAFETY: the kernel changes no memory of ours, and no registers but these.
    unsafe {
        asm!("ecall", in("a7") operation, inlateout("a0") slot => status,
            inlateout("a1") a1, inlateout("a2") a2, inlateout("a3") a3,
            inlateout("a4") a4, inlateout("a5") a5, inlateout("a6") a6);
    }
    (status, [a1, a2, a3, a4, a5, a6])
}

/// As `abi::TIME_HZ` counts it.
pub fn time() -> usize {
    let time;
    // SAFETY: it only reads.
    unsafe { asm!("rdtime {}", out(reg) time) };
    time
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

/// Of one that was made by `retype_thread`: at this address, with this stack pointer, and this in a0.
pub fn start_at(thread: usize, pc: usize, sp: usize, value: usize) -> Result<(), Error> {
    system_call(operation::THREAD_START, thread, [pc, sp, value, 0, 0, 0]).map(|_| ())
}

/// Makes an object of this `abi::kind` from memory, and puts the capability into the slot `to`.
pub fn retype(memory: usize, kind: usize, to: usize, pages: usize) -> Result<(), Error> {
    let registers = [kind, to, pages, 0, 0, 0];
    system_call(operation::UNTYPED_RETYPE, memory, registers).map(|_| ())
}

/// The same for a thread, with the slots of its table and its address space.
pub fn retype_thread(memory: usize, to: usize, table: usize, space: usize) -> Result<(), Error> {
    let registers = [abi::kind::THREAD, to, 1, table, space, 0];
    system_call(operation::UNTYPED_RETYPE, memory, registers).map(|_| ())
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
    call_with(endpoint, message, 0)
}

/// Gives a capability, accepts one with the answer, or both. The last argument is `abi::slots`.
pub fn call_with(endpoint: usize, message: Message, slots: usize) -> Result<Message, Error> {
    let [a1, a2, a3, a4, a5] = message;
    let registers = [a1, a2, a3, a4, a5, slots];
    let answer = system_call(operation::ENDPOINT_CALL, endpoint, registers)?;
    Ok(split(answer).0)
}

/// What a receive ends with.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum Received {
    /// With its label.
    Message(Message, usize),
    /// Of the notification that is bound to this thread.
    Signals(usize),
}

/// The capability to answer a message comes into the slot `reply`.
pub fn receive(endpoint: usize, reply: usize) -> Result<Received, Error> {
    receive_with(endpoint, reply, 0)
}

/// A capability that comes with the message goes into the slot `accept`. It has to be empty, so a
/// server has to delete what it does not want before it receives again. The sender chose what it
/// is, so look at it with `inspect`.
pub fn receive_with(endpoint: usize, reply: usize, accept: usize) -> Result<Received, Error> {
    let registers = [reply, accept, 0, 0, 0, 0];
    received(ecall(operation::ENDPOINT_RECEIVE, endpoint, registers))
}

fn received((status, x): (usize, Registers)) -> Result<Received, Error> {
    const SIGNALLED: usize = Error::Signalled as usize;
    match status {
        0 => {
            let (message, label) = split(x);
            Ok(Received::Message(message, label))
        }
        SIGNALLED => Ok(Received::Signals(x[0])),
        _ => Err(Error::ALL[status - 1]),
    }
}

pub fn reply(slot: usize, message: Message) -> Result<(), Error> {
    reply_with(slot, message, 0)
}

/// Gives the capability in the slot `give`.
pub fn reply_with(slot: usize, message: Message, give: usize) -> Result<(), Error> {
    let [a1, a2, a3, a4, a5] = message;
    system_call(operation::REPLY_SEND, slot, [a1, a2, a3, a4, a5, give]).map(|_| ())
}

pub fn reply_and_receive(
    slot: usize,
    message: Message,
    endpoint: usize,
) -> Result<Received, Error> {
    reply_and_receive_with(slot, message, endpoint, 0)
}

/// Gives a capability with the answer, accepts one with the next message, or both. The last
/// argument is `abi::slots`.
pub fn reply_and_receive_with(
    slot: usize,
    message: Message,
    endpoint: usize,
    slots: usize,
) -> Result<Received, Error> {
    let [a1, a2, a3, a4, a5] = message;
    let registers = [a1, a2, a3, a4, a5, endpoint | slots << 8];
    received(ecall(operation::REPLY_SEND_AND_RECEIVE, slot, registers))
}

fn split([a1, a2, a3, a4, a5, a6]: Registers) -> (Message, usize) {
    ([a1, a2, a3, a4, a5], a6)
}

/// The notification in this slot, or none if it is 0.
pub fn bind_thread(notification: usize) -> Result<(), Error> {
    let registers = [notification, 0, 0, 0, 0, 0];
    system_call(operation::THREAD_BIND, slot::THREAD, registers).map(|_| ())
}

pub fn wait(notification: usize) -> Result<usize, Error> {
    system_call(operation::NOTIFICATION_WAIT, notification, [0; 6]).map(|x| x[0])
}

/// Gives signals to the thread that the notification is bound to, without waiting for it.
pub fn signal(notification: usize, signals: usize) -> Result<(), Error> {
    let registers = [signals, 0, 0, 0, 0, 0];
    system_call(operation::NOTIFICATION_SIGNAL, notification, registers).map(|_| ())
}

pub fn set_timer(notification: usize, time: usize) -> Result<(), Error> {
    let registers = [time, 0, 0, 0, 0, 0];
    system_call(operation::NOTIFICATION_SET_TIMER, notification, registers).map(|_| ())
}

pub fn bind_irq(irq: usize, notification: usize, signal: usize) -> Result<(), Error> {
    let registers = [notification, signal, 0, 0, 0, 0];
    system_call(operation::IRQ_BIND, irq, registers).map(|_| ())
}

pub fn acknowledge(irq: usize) -> Result<(), Error> {
    system_call(operation::IRQ_ACKNOWLEDGE, irq, [0; 6]).map(|_| ())
}

/// In the program's own address space.
pub fn map(frame: usize, address: usize, rights: u8) -> Result<(), Error> {
    map_into(slot::ADDRESS_SPACE, frame, address, rights)
}

/// In the address space in this slot.
pub fn map_into(space: usize, frame: usize, address: usize, rights: u8) -> Result<(), Error> {
    let registers = [space, address, rights.into(), 0, 0, 0];
    system_call(operation::FRAME_MAP, frame, registers).map(|_| ())
}

pub fn unmap(frame: usize) -> Result<(), Error> {
    system_call(operation::FRAME_UNMAP, frame, [0; 6]).map(|_| ())
}

/// Leaves this program only the right to call by the endpoint in this slot, once a server can receive
/// from it. A call then ends if the server does, and does not wait for this program.
fn only_call(endpoint: usize) -> Result<(), Error> {
    const SPARE: usize = 16;
    copy(SPARE, endpoint, right::SEND)?;
    delete(endpoint)?;
    move_slot(endpoint, SPARE).map(|_| ())
}

/// Gives the second program what the console server needs, and starts it.
pub fn start_console_server() -> Result<(), Error> {
    for (slot, rights) in [
        (slot::ENDPOINT, right::RECEIVE),
        (slot::UART, right::READ | right::WRITE),
        (slot::UART_IRQ, right::CONTROL),
        (slot::NOTIFICATION, right::SIGNAL | right::WAIT),
    ] {
        copy_into(slot::SECOND_CAP_TABLE, slot, slot, rights)?;
    }
    only_call(slot::ENDPOINT)?;
    start(slot::SECOND_THREAD).map(|_| ())
}

/// The same for the third program and the Ethernet driver, or what simulates one. It can print too.
/// That one has no use for the controller, but nothing here knows which of them it is.
pub fn start_ethernet_driver() -> Result<(), Error> {
    give_console(slot::THIRD_CAP_TABLE, slot::THIRD_THREAD)?;
    for (slot, rights) in [
        (slot::ETHERNET_ENDPOINT, right::RECEIVE),
        (slot::ETHERNET, right::READ | right::WRITE),
        (slot::ETHERNET_IRQ, right::CONTROL),
        (slot::ETHERNET_NOTIFICATION, right::SIGNAL | right::WAIT),
        (slot::FRAMES, right::READ | right::WRITE),
        (slot::NETWORK_NOTIFICATION, right::SIGNAL),
    ] {
        copy_into(slot::THIRD_CAP_TABLE, slot, slot, rights)?;
    }
    only_call(slot::ETHERNET_ENDPOINT)?;
    start(slot::THIRD_THREAD).map(|_| ())
}

/// Gives the program with this table and thread what the entropy server needs, and starts it.
pub fn start_entropy_server(table: usize, thread: usize) -> Result<(), Error> {
    for (slot, rights) in [
        (slot::ENTROPY_ENDPOINT, right::RECEIVE),
        (slot::ENTROPY, right::READ | right::WRITE),
        (slot::ENTROPY_NOTIFICATION, right::SIGNAL | right::WAIT),
    ] {
        copy_into(table, slot, slot, rights)?;
    }
    only_call(slot::ENTROPY_ENDPOINT)?;
    start(thread).map(|_| ())
}

/// The same for the fourth program and the network server, if the driver is still there. Returns
/// whether it is. Without it, all calls to the network server end with `Gone`. With the IP stack it
/// asks the entropy server, which has to be started before.
pub fn start_network_server() -> Result<bool, Error> {
    match call(slot::ETHERNET_ENDPOINT, [ethernet::ADDRESS, 0, 0, 0, 0]) {
        Ok(_) => {}
        Err(Error::Gone) => {
            only_call(slot::NETWORK_ENDPOINT)?;
            return Ok(false);
        }
        Err(error) => return Err(error),
    }
    give_console(slot::FOURTH_CAP_TABLE, slot::FOURTH_THREAD)?;
    for (slot, rights) in [
        // It makes the capabilities to ports and connections of this.
        (slot::NETWORK_ENDPOINT, right::SEND | right::RECEIVE),
        (slot::NETWORK_NOTIFICATION, right::SIGNAL | right::WAIT),
        (slot::FRAMES, right::READ | right::WRITE),
        (slot::ETHERNET_ENDPOINT, right::SEND),
        (slot::ETHERNET_NOTIFICATION, right::SIGNAL),
        (slot::ENTROPY_ENDPOINT, right::SEND),
    ] {
        copy_into(slot::FOURTH_CAP_TABLE, slot, slot, rights)?;
    }
    only_call(slot::NETWORK_ENDPOINT)?;
    start(slot::FOURTH_THREAD).map(|_| true)
}

/// Makes what the driver of the SD card and the file server need beside what the kernel has made, gives
/// it to the ninth program and the tenth, and starts them. The driver ends if there is no card. Then
/// the file server is not started, and all calls to it end with `Gone`. Returns whether it is there.
pub fn start_file_server() -> Result<bool, Error> {
    // What the file server knows of the volume, and some for the kernel's tables.
    const MEMORY_PAGES: usize = (2 << 20) >> 12;
    const MEMORY: usize = 16;
    use abi::kind;
    for (slot, kind) in [
        (slot::CARD_ENDPOINT, kind::ENDPOINT),
        (slot::CARD_NOTIFICATION, kind::NOTIFICATION),
        (slot::SECTORS, kind::FRAME),
        (slot::FILES_ENDPOINT, kind::ENDPOINT),
    ] {
        retype(slot::UNTYPED, kind, slot, 1)?;
    }
    give_console(slot::NINTH_CAP_TABLE, 9)?;
    for (slot, rights) in [
        (slot::CARD_ENDPOINT, right::RECEIVE),
        (slot::CARD, right::READ | right::WRITE),
        (slot::CARD_NOTIFICATION, right::WAIT),
        (slot::SECTORS, right::READ | right::WRITE),
    ] {
        copy_into(slot::NINTH_CAP_TABLE, slot, slot, rights)?;
    }
    only_call(slot::CARD_ENDPOINT)?;
    start(slot::NINTH_THREAD)?;
    match call(slot::CARD_ENDPOINT, [abi::card::START, 0, 0, 0, 0]) {
        Ok(_) => {}
        Err(Error::Gone) => {
            only_call(slot::FILES_ENDPOINT)?;
            return Ok(false);
        }
        Err(error) => return Err(error),
    }

    give_console(slot::TENTH_CAP_TABLE, 10)?;
    for (slot, rights) in [
        (slot::CARD_ENDPOINT, right::SEND),
        (slot::SECTORS, right::READ | right::WRITE),
        // It makes the capabilities to files of this.
        (slot::FILES_ENDPOINT, right::SEND | right::RECEIVE),
    ] {
        copy_into(slot::TENTH_CAP_TABLE, slot, slot, rights)?;
    }
    retype(slot::UNTYPED, kind::UNTYPED, MEMORY, MEMORY_PAGES)?;
    let memory = [slot::FILES_MEMORY, MEMORY, 0, 0];
    table(operation::CAP_TABLE_MOVE, slot::TENTH_CAP_TABLE, memory)?;
    only_call(slot::FILES_ENDPOINT)?;
    start(slot::TENTH_THREAD).map(|_| true)
}

/// Gives the eighth program what the SSH server needs, among it the page with the board's secret, which
/// this program does not have any more then, and starts it. The entropy server and the network server
/// have to be started before.
pub fn start_ssh_server() -> Result<(), Error> {
    const LABELLED: usize = 16;
    const TABLE: usize = slot::EIGHTH_CAP_TABLE;
    give_console(TABLE, slot::EIGHTH_THREAD)?;
    label(
        LABELLED,
        slot::NETWORK_ENDPOINT,
        right::SEND,
        abi::network::SSH_PORT,
    )?;
    copy_into(TABLE, slot::SSH_PORT, LABELLED, right::SEND)?;
    delete(LABELLED)?;
    for (slot, rights) in [
        (slot::SSH_ENDPOINT, right::RECEIVE),
        (slot::SSH_NOTIFICATION, right::SIGNAL | right::WAIT),
        (slot::ENTROPY_ENDPOINT, right::SEND),
    ] {
        copy_into(TABLE, slot, slot, rights)?;
    }
    copy_into(
        slot::FOURTH_CAP_TABLE,
        slot::SSH_NOTIFICATION,
        slot::SSH_NOTIFICATION,
        right::SIGNAL,
    )?;
    let secret = [slot::SECRET, slot::SECRET, 0, 0];
    match table(operation::CAP_TABLE_MOVE, TABLE, secret) {
        // Not every board has that page.
        Ok(_) | Err(Error::BadSlot) => {}
        Err(error) => return Err(error),
    }
    only_call(slot::SSH_ENDPOINT)?;
    start(slot::EIGHTH_THREAD).map(|_| ())
}

/// Lets a program print, with this label.
fn give_console(table: usize, number: usize) -> Result<(), Error> {
    const LABELLED: usize = 17;
    label(LABELLED, slot::ENDPOINT, right::SEND, number)?;
    copy_into(table, slot::ENDPOINT, LABELLED, right::SEND)?;
    delete(LABELLED).map(|_| ())
}

/// The same for the fifth program and the shell, on the serial line.
pub fn start_shell() -> Result<(), Error> {
    start_shell_instance(
        slot::FIFTH_CAP_TABLE,
        slot::FIFTH_THREAD,
        slot::FIFTH_NOTIFICATION,
        slot::ENDPOINT,
        4,
        1,
    )
}

/// The same for the sixth program and the shell, by way of the SSH server.
pub fn start_ssh_shell() -> Result<(), Error> {
    start_shell_instance(
        slot::SIXTH_CAP_TABLE,
        slot::SIXTH_THREAD,
        slot::SIXTH_NOTIFICATION,
        slot::SSH_ENDPOINT,
        5,
        2,
    )
}

/// The same for the sixth program and the shell, over the network on TCP port 23.
pub fn start_network_shell() -> Result<(), Error> {
    start_shell_instance(
        slot::SIXTH_CAP_TABLE,
        slot::SIXTH_THREAD,
        slot::SIXTH_NOTIFICATION,
        slot::NETWORK_ENDPOINT,
        abi::network::SHELL_PORT,
        2,
    )
}

fn start_shell_instance(
    table: usize,
    thread: usize,
    notification: usize,
    terminal_endpoint: usize,
    terminal_label: usize,
    files_label: usize,
) -> Result<(), Error> {
    const LABELLED: usize = 16;
    // Enough for a program of some megabytes, and one shell cannot take it from the other.
    const PAGES: usize = (16 << 20) >> 12;
    retype(slot::UNTYPED, abi::kind::UNTYPED, LABELLED, PAGES)?;
    let memory = [slot::MEMORY, LABELLED, 0, 0];
    self::table(operation::CAP_TABLE_MOVE, table, memory)?;
    copy_into(table, slot::RANDOM, slot::ENTROPY_ENDPOINT, right::SEND)?;
    for (to, from, number) in [
        (slot::ENDPOINT, terminal_endpoint, terminal_label),
        (slot::NETWORK, slot::NETWORK_ENDPOINT, abi::network::OPENER),
        (slot::FILES, slot::FILES_ENDPOINT, files_label),
    ] {
        label(LABELLED, from, right::SEND, number)?;
        copy_into(table, to, LABELLED, right::SEND)?;
        delete(LABELLED)?;
    }
    copy_into(table, slot::SHELL_NOTIFICATION, notification, right::WAIT)?;
    start(thread).map(|_| ())
}

/// What has been typed, by the console server. Waits until there is something.
pub fn read() -> Result<([u8; console::MOST], usize), Error> {
    let [count, words @ ..] = call(slot::ENDPOINT, [console::READ, 0, 0, 0, 0])?;
    Ok((bytes(words), count))
}

/// The first byte is in the lowest bits.
pub fn words(bytes: &[u8]) -> [usize; 4] {
    let mut words = [0; 4];
    for (word, bytes) in words.iter_mut().zip(bytes.chunks(8)) {
        let mut all = [0; 8];
        all[..bytes.len()].copy_from_slice(bytes);
        *word = usize::from_le_bytes(all);
    }
    words
}

/// Has the console server print these bytes as they are, 1 to 32. Returns how many it took.
pub fn print(bytes: &[u8]) -> Result<usize, Error> {
    let [a2, a3, a4, a5] = words(bytes);
    let request = console::PRINT + 256 * bytes.len();
    call(slot::ENDPOINT, [request, a2, a3, a4, a5]).map(|answer| answer[0])
}

/// Prints by the console server.
pub struct Server;

impl Write for Server {
    /// Ends lines as a terminal wants it, which goes down a line at \n, but not back to its start.
    fn write_str(&mut self, text: &str) -> fmt::Result {
        for line in text.split_inclusive('\n') {
            let (line, end) = match line.strip_suffix('\n') {
                Some(line) => (line, "\r\n"),
                None => (line, ""),
            };
            let parts = line.as_bytes().chunks(console::MOST);
            for part in parts.chain((!end.is_empty()).then_some(end.as_bytes())) {
                match print(part) {
                    Ok(sent) if sent == part.len() => {}
                    _ => return Err(fmt::Error),
                }
            }
        }
        Ok(())
    }
}

/// Prints as `Server` does, but a line at once, or as much of it as there is room for. `write!` comes
/// with many small pieces, and over SSH each request is a packet of its own.
/// What has no end of a line waits for one.
pub struct Lines {
    bytes: [u8; 128],
    count: usize,
}

impl Default for Lines {
    fn default() -> Self {
        Self {
            bytes: [0; 128],
            count: 0,
        }
    }
}

impl Lines {
    fn flush(&mut self) -> fmt::Result {
        let count = core::mem::take(&mut self.count);
        for part in self.bytes[..count].chunks(console::MOST) {
            if print(part) != Ok(part.len()) {
                return Err(fmt::Error);
            }
        }
        Ok(())
    }
}

impl Write for Lines {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        for &byte in text.as_bytes() {
            // As `Server` has it, for a terminal.
            let bytes: &[u8] = if byte == b'\n' { b"\r\n" } else { &[byte] };
            if self.count + bytes.len() > self.bytes.len() {
                self.flush()?;
            }
            self.bytes[self.count..][..bytes.len()].copy_from_slice(bytes);
            self.count += bytes.len();
            if byte == b'\n' {
                self.flush()?;
            }
        }
        Ok(())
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

#[cfg(feature = "panic-handler")]
#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    // The console server itself cannot, and only ends.
    let _ = writeln!(Server, "{info}");
    exit(101)
}
