//! The first program that the kernel runs, in user mode. It says hello, and checks that all of
//! it was loaded, and that its capabilities allow what they should and nothing else. Then it
//! starts the console server, and prints by that.

#![no_std]
#![no_main]

use core::fmt::Write;
use core::sync::atomic::{AtomicUsize, Ordering::Relaxed};

use abi::{Error, console, kind, operation, right, slot};
use program::{
    Console, Server, call, copy, copy_into, delete, exit, inspect, label, move_slot, revoke, start,
    table, write,
};

/// In .data and .bss, the latter longer than a page.
static GIVEN: AtomicUsize = AtomicUsize::new(0x0123_4567_89ab_cdef);
static ZEROED: [AtomicUsize; 1000] = [const { AtomicUsize::new(0) }; 1000];

/// The kernel has set sp.
#[unsafe(no_mangle)]
extern "C" fn _start() -> ! {
    let _ = writeln!(Console, "hello from user mode");
    // Swapped, so that the compiler cannot know what is there, and to see that it is writable.
    assert_eq!(GIVEN.swap(1, Relaxed), 0x0123_4567_89ab_cdef);
    assert!(ZEROED.iter().all(|word| word.swap(1, Relaxed) == 0));
    check_capabilities();
    start_console_server();
    check_labels();
    exit(0)
}

fn check_capabilities() {
    const READ_WRITE: u8 = right::READ | right::WRITE;
    let has = |kind, rights: u8| Ok(usize::from(rights) << 8 | kind);
    for slot in 0..70 {
        let expected = match slot {
            slot::CAP_TABLE => has(kind::CAP_TABLE, READ_WRITE),
            slot::ADDRESS_SPACE => has(kind::ADDRESS_SPACE, right::MAP),
            slot::THREAD => has(kind::THREAD, right::CONTROL),
            slot::CONSOLE => has(kind::CONSOLE, READ_WRITE),
            slot::ENDPOINT | slot::ENDPOINT_2 => has(kind::ENDPOINT, right::SEND | right::RECEIVE),
            slot::SECOND_CAP_TABLE => has(kind::CAP_TABLE, READ_WRITE),
            slot::SECOND_ADDRESS_SPACE => has(kind::ADDRESS_SPACE, right::MAP),
            slot::SECOND_THREAD => has(kind::THREAD, right::CONTROL),
            _ => Err(Error::BadSlot),
        };
        assert_eq!(inspect(slot), expected, "slot {slot}");
    }

    for slot in [0, 20, 1_000_000] {
        assert_eq!(write(slot, b"no"), Err(Error::BadSlot));
    }
    assert_eq!(write(slot::CAP_TABLE, b"no"), Err(Error::WrongKind));

    // A copy has no right that its source has not.
    assert_eq!(copy(16, slot::CONSOLE, right::READ), Ok(0));
    assert_eq!(write(16, b"no"), Err(Error::NoRight));
    assert_eq!(copy(17, 16, READ_WRITE), Ok(0));
    assert_eq!(write(17, b"no"), Err(Error::NoRight));
    assert_eq!(inspect(17), has(kind::CONSOLE, right::READ));
    assert_eq!(copy(slot::CONSOLE, 16, right::READ), Err(Error::SlotInUse));

    // Nor can what has only the right to read the table change it.
    assert_eq!(copy(18, slot::CAP_TABLE, right::READ), Ok(0));
    let deleted = table(operation::CAP_TABLE_DELETE, 18, [17, 0, 0, 0]);
    assert_eq!(deleted, Err(Error::NoRight));

    // One that was moved is still revoked with the rest.
    assert_eq!(move_slot(63, 17), Ok(0));
    assert_eq!(write(17, b"no"), Err(Error::BadSlot));
    assert_eq!(write(63, b"no"), Err(Error::NoRight));
    // So is one whose source was deleted.
    assert_eq!(delete(16), Ok(0));
    assert_eq!(copy(16, slot::CONSOLE, READ_WRITE), Ok(0));
    assert_eq!(write(16, b"a copy "), Ok(7));
    assert_eq!(revoke(slot::CONSOLE), Ok(0));
    for slot in [16, 63] {
        assert_eq!(write(slot, b"no"), Err(Error::BadSlot));
    }
    assert_eq!(write(slot::CONSOLE, b"was revoked\r\n"), Ok(13));
    // That was not a copy of the console.
    assert_eq!(inspect(18), has(kind::CAP_TABLE, right::READ));
}

/// Gives the second program what it needs to be one, and starts it. Then this one lets go of the
/// console, so that it can print only by the server.
fn start_console_server() {
    let give = |slot, rights| copy_into(slot::SECOND_CAP_TABLE, slot, slot, rights);
    assert_eq!(give(slot::CONSOLE, right::READ | right::WRITE), Ok(0));
    assert_eq!(give(slot::ENDPOINT, right::RECEIVE), Ok(0));
    assert!(start(slot::SECOND_THREAD).is_ok());
    assert_eq!(start(slot::SECOND_THREAD), Err(Error::BadArgument));

    assert_eq!(delete(slot::CONSOLE), Ok(0));
    assert_eq!(write(slot::CONSOLE, b"no"), Err(Error::BadSlot));
    let printed = writeln!(
        Server,
        "the console server prints this, and more than 32 bytes"
    );
    assert!(printed.is_ok());
}

/// The server sees by which capability it is called.
fn check_labels() {
    let ask = |slot| call(slot, [console::LABEL, 0, 0, 0, 0]).map(|answer| answer[0]);
    for (slot, number) in [(21, 21), (22, 22)] {
        assert_eq!(label(slot, slot::ENDPOINT, right::SEND, number), Ok(0));
    }
    assert_eq!(copy(23, 22, right::SEND), Ok(0));
    assert_eq!(
        [21, 22, 23, slot::ENDPOINT].map(ask),
        [Ok(21), Ok(22), Ok(22), Ok(0)]
    );
    // A label stays as it is.
    assert_eq!(label(24, 21, right::SEND, 9), Err(Error::BadArgument));
    // Not a request.
    assert_eq!(call(slot::ENDPOINT, [0; 5]), Ok([0; 5]));
}
