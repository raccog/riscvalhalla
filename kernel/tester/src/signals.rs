//! Signals, timers, interrupts and device pages. The first program drives the UART itself before
//! it gives it to the console server, and once it has taken it back.

use core::fmt::Write;
use core::ptr::{read_volatile, write_volatile};

use abi::{DEVICES, Error, PROGRAMS, TIME_HZ, TIMER, right, slot};
use program::{
    Received, Server, acknowledge, bind_irq, bind_thread, call, copy, copy_into, delete, exit, map,
    move_slot, print, receive, reply, reply_and_receive, revoke, set_timer, start,
    start_console_server, time, unmap, wait, yield_turn,
};

use crate::{await_end_of_other, settle, wait_for_first};

const PAGE: usize = 4096;
const READ_WRITE: u8 = right::READ | right::WRITE;
const HERE: usize = DEVICES.start;

const COPY: usize = 20;
const COPY_2: usize = 21;
const REPLY: usize = 22;

/// The UART's line status.
fn status(page: usize) -> u8 {
    // SAFETY: at worst this program ends.
    unsafe { read_volatile((page + 5) as *const u8) }
}

/// The UART asks for an interrupt until this is off, as it has nothing to send.
fn interrupt(on: bool) {
    // SAFETY: as above.
    unsafe { write_volatile((HERE + 1) as *mut u8, u8::from(on) << 1) };
}

fn send(text: &str) {
    for byte in text.bytes() {
        while status(HERE) & 1 << 5 == 0 {}
        // SAFETY: as above.
        unsafe { write_volatile(HERE as *mut u8, byte) };
    }
}

pub fn first() -> ! {
    check_pages();
    check_binding();
    check_timer();
    check_interrupt();
    check_messages();

    // It gets the notification only once this one has let go of it.
    assert_eq!(bind_thread(0), Ok(()));
    assert_eq!(start_console_server(), Ok(()));
    let _ = writeln!(Server, "the signals are right");
    settle();
    // The other program goes on, and is stopped.
    assert_eq!(reply(REPLY, [2, 0, 0, 0, 0]), Ok(()));
    await_end_of_other();

    take_the_uart_back();
    exit(0)
}

fn check_pages() {
    let uart = slot::UART;
    for address in [
        PROGRAMS.start - PAGE,
        PROGRAMS.end,
        HERE + 8,
        0,
        usize::MAX - PAGE + 1,
    ] {
        let mapped = map(uart, address, READ_WRITE);
        assert_eq!(mapped, Err(Error::BadArgument), "{address:#x}");
    }
    assert_eq!(map(uart, HERE, right::WRITE), Err(Error::BadArgument));
    assert_eq!(map(uart, HERE, 1 << 2), Err(Error::NoRight));
    assert_eq!(copy(COPY, uart, right::READ), Ok(0));
    assert_eq!(map(COPY, HERE, READ_WRITE), Err(Error::NoRight));

    assert_eq!(map(COPY, HERE, right::READ), Ok(()));
    let empty = status(HERE);
    assert_eq!(map(COPY, HERE + PAGE, right::READ), Err(Error::SlotInUse));
    assert_eq!(map(uart, HERE, READ_WRITE), Err(Error::SlotInUse));
    assert_eq!(map(uart, DEVICES.end - PAGE, READ_WRITE), Ok(()));
    assert_eq!(status(DEVICES.end - PAGE), empty);
    // It moves with its page.
    assert_eq!(move_slot(COPY_2, COPY), Ok(0));
    assert_eq!(status(HERE), empty);
    // A copy has none, and takes none with it.
    assert_eq!(copy(COPY, COPY_2, right::READ), Ok(0));
    assert_eq!(delete(COPY), Ok(0));
    assert_eq!(status(HERE), empty);
    assert_eq!(delete(COPY_2), Ok(0));

    assert_eq!(unmap(uart), Ok(()));
    assert_eq!(unmap(uart), Ok(()));
    assert_eq!(map(uart, HERE, READ_WRITE), Ok(()));
    assert_eq!(status(HERE), empty);
}

fn check_binding() {
    let mine = slot::NOTIFICATION;
    assert_eq!(wait(mine), Err(Error::BadArgument));
    assert_eq!(copy(COPY, mine, right::SIGNAL), Ok(0));
    assert_eq!(bind_thread(COPY), Err(Error::NoRight));
    assert_eq!(delete(COPY), Ok(0));

    // Without the slot that it was bound by, it is not.
    assert_eq!(copy(COPY, mine, right::WAIT), Ok(0));
    assert_eq!(bind_thread(COPY), Ok(()));
    assert_eq!(bind_thread(mine), Err(Error::SlotInUse));
    assert_eq!(delete(COPY), Ok(0));
    assert_eq!(wait(mine), Err(Error::BadArgument));

    assert_eq!(bind_thread(mine), Ok(()));
}

/// Nothing else runs, so the core sleeps.
fn check_timer() {
    let mine = slot::NOTIFICATION;
    let set = || {
        let end = time() + TIME_HZ / 50;
        assert_eq!(set_timer(mine, end), Ok(()));
        end
    };
    let end = set();
    assert_eq!(wait(mine), Ok(TIMER));
    assert!(time() >= end);
    let end = set();
    let received = receive(slot::ENDPOINT_3, REPLY);
    assert_eq!(received, Ok(Received::Signals(TIMER)));
    assert!(time() >= end);
}

fn check_interrupt() {
    let (irq, mine) = (slot::UART_IRQ, slot::NOTIFICATION);
    let soon = || set_timer(mine, time() + TIME_HZ / 1000);
    assert_eq!(acknowledge(irq), Err(Error::BadArgument));
    assert_eq!(bind_irq(irq, mine, 63), Err(Error::BadArgument));
    assert_eq!(copy(COPY, irq, right::CONTROL), Ok(0));
    assert_eq!(bind_irq(COPY, mine, 5), Ok(()));
    assert_eq!(bind_irq(irq, mine, 6), Err(Error::SlotInUse));

    interrupt(true);
    assert_eq!(wait(mine), Ok(1 << 5));
    // It does not come again until it may.
    assert_eq!(soon(), Ok(()));
    assert_eq!(wait(mine), Ok(TIMER));
    assert_eq!(acknowledge(irq), Ok(()));
    assert_eq!(wait(mine), Ok(1 << 5));
    // Whoever has it next gets it, though this has not been acknowledged.
    assert_eq!(revoke(irq), Ok(0));
    assert_eq!(copy(COPY, irq, right::CONTROL), Ok(0));
    assert_eq!(bind_irq(COPY, mine, 6), Ok(()));
    assert_eq!(wait(mine), Ok(1 << 6));
    interrupt(false);
    assert_eq!(delete(COPY), Ok(0));
}

/// A signal comes before a message that is there too.
fn check_messages() {
    let table = slot::THIRD_CAP_TABLE;
    let endpoint = copy_into(table, slot::ENDPOINT_2, slot::ENDPOINT_2, right::SEND);
    assert_eq!(endpoint, Ok(0));
    assert_eq!(copy_into(table, slot::UART, slot::UART, READ_WRITE), Ok(0));
    assert!(start(slot::THIRD_THREAD).is_ok());

    let from = slot::ENDPOINT_2;
    let signal = || {
        assert_eq!(set_timer(slot::NOTIFICATION, time()), Ok(()));
        // The other program calls, and the kernel looks at its timers.
        settle();
    };
    signal();
    let timer = Ok(Received::Signals(TIMER));
    assert_eq!(receive(from, REPLY), timer);
    let message = |number| Ok(Received::Message([number, 0, 0, 0, 0], 0));
    assert_eq!(receive(from, REPLY), message(1));
    signal();
    assert_eq!(reply_and_receive(REPLY, [1, 0, 0, 0, 0], from), timer);
    // It has answered nevertheless.
    assert_eq!(receive(from, REPLY), message(2));
}

pub fn other() -> ! {
    for number in 1..=2 {
        let answer = call(slot::ENDPOINT_2, [number, 0, 0, 0, 0]);
        assert_eq!(answer, Ok([number, 0, 0, 0, 0]));
    }
    wait_for_first();
    assert_eq!(map(slot::UART, HERE, right::READ), Ok(()));
    status(HERE);
    assert_eq!(unmap(slot::UART), Ok(()));
    status(HERE);
    unreachable!()
}

fn take_the_uart_back() {
    let (irq, mine) = (slot::UART_IRQ, slot::NOTIFICATION);
    assert_eq!(revoke(slot::UART), Ok(0));
    assert_eq!(print(b"nobody"), Err(Error::Gone));
    // Which it had bound, and still has.
    assert_eq!(bind_irq(irq, mine, 1), Err(Error::SlotInUse));
    assert_eq!(revoke(irq), Ok(0));
    assert_eq!(bind_thread(mine), Ok(()));
    // Of the server's time.
    assert_eq!(set_timer(mine, time()), Ok(()));
    assert!(wait(mine).is_ok());

    assert_eq!(bind_irq(irq, mine, 1), Ok(()));
    interrupt(true);
    assert_eq!(wait(mine), Ok(1 << 1));
    interrupt(false);
    send("the first program has the UART back\r\n");
    yield_turn();
    // So that nothing can wake anybody.
    assert_eq!(delete(irq), Ok(0));
}
