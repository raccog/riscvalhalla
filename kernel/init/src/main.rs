//! The first program that the kernel runs, in user mode. It says hello, and checks that all of
//! it was loaded, and that its capabilities allow what they should and nothing else. Then it
//! starts the others: the console server, by which it prints, the entropy server, the Ethernet driver,
//! the network server, the driver of the SD card, the file server, the shells and the SSH server.

#![no_std]
#![no_main]

use core::fmt::Write;
use core::sync::atomic::{AtomicUsize, Ordering::Relaxed};

use abi::{Error, console, kind, network, operation, right, slot};
use program::{
    Server, call, copy, delete, inspect, label, move_slot, receive, revoke, set_timer, start,
    start_console_server, start_entropy_server, start_ethernet_driver, start_file_server,
    start_network_server, start_network_shell, start_shell, start_ssh_server, start_ssh_shell,
    table,
};

/// Whether the kernel has the SSH server, with keys of those who may log in.
const HAS_SSH: bool = is_set(option_env!("SSH_KEYS"));
const HAS_PASSWORD: bool = is_set(option_env!("PASSWORD_FILE"));

const fn is_set(variable: Option<&str>) -> bool {
    matches!(variable, Some(value) if !value.is_empty())
}

const SPARE: usize = 16;

/// In .data and .bss, the latter longer than a page.
static GIVEN: AtomicUsize = AtomicUsize::new(0x0123_4567_89ab_cdef);
static ZEROED: [AtomicUsize; 1000] = [const { AtomicUsize::new(0) }; 1000];

program::version!();

/// The kernel has set sp.
#[unsafe(no_mangle)]
extern "C" fn _start() -> ! {
    // Swapped, so that the compiler cannot know what is there, and to see that it is writable.
    assert_eq!(GIVEN.swap(1, Relaxed), 0x0123_4567_89ab_cdef);
    assert!(ZEROED.iter().all(|word| word.swap(1, Relaxed) == 0));
    check_capabilities();
    assert_eq!(start_console_server(), Ok(()));
    assert_eq!(start(slot::SECOND_THREAD), Err(Error::BadArgument));
    // It ends at once where there are no ring oscillators, and else takes 175 ms to be ready. Only the
    // network server waits for that.
    let given = start_entropy_server(slot::SEVENTH_CAP_TABLE, slot::SEVENTH_THREAD);
    assert_eq!(given, Ok(()));
    // It ends at once where there is no Ethernet, and the kernel says so before anything else is said.
    assert_eq!(start_ethernet_driver(), Ok(()));
    let has_network = start_network_server().unwrap();
    // Either the server is ready once it has answered, or it is gone.
    let counters = call(slot::NETWORK_ENDPOINT, [network::COUNTERS, 0, 0, 0, 0]);
    assert_eq!(counters.is_ok(), has_network);
    if !has_network {
        let _ = writeln!(Server, "there is no network");
    }
    let printed = writeln!(Server, "hello from user mode, by way of the console server");
    assert!(printed.is_ok());
    check_labels();
    // The checks have left something in some of the slots, all copies of what is still there.
    for slot in [17, 18, 20, 21, 22, 23] {
        let _ = delete(slot);
    }
    if !start_file_server().unwrap() {
        let _ = writeln!(Server, "there is no SD card");
    } else {
        // Wait until the file server has probed the card (or exited without a volume) so any exit
        // message never interleaves with the SSH server printing its host key.
        let _ = call(slot::FILES_ENDPOINT, [0; 5]);
    }
    if has_network && HAS_SSH {
        assert_eq!(start_ssh_server(), Ok(()));
        // Wait until the SSH server has printed its host key (or exited without random numbers)
        // before starting the serial shell so its banner never interleaves with the prompt.
        if call(slot::SSH_ENDPOINT, [console::LABEL, 0, 0, 0, 0]).is_ok() {
            assert_eq!(start_ssh_shell(), Ok(()));
        }
    } else if has_network && HAS_PASSWORD {
        // Which has the password come over the network as it is, so not where there is a better way.
        assert_eq!(start_network_shell(), Ok(()));
    }
    assert_eq!(start_shell(), Ok(()));
    // Only the SSH server is to have the secret, and else nobody.
    let _ = delete(slot::SECRET);
    assert_eq!(inspect(slot::SECRET), Err(Error::BadSlot));
    // It has nothing more to do. Nobody calls by this endpoint, so that is for good.
    let _ = receive(slot::ENDPOINT_2, SPARE);
    unreachable!()
}

fn check_capabilities() {
    const READ_WRITE: u8 = right::READ | right::WRITE;
    const SIGNAL_WAIT: u8 = right::SIGNAL | right::WAIT;
    // Something that takes one of these rights.
    let use_it = |slot| set_timer(slot, usize::MAX);
    let has = |kind, rights: u8| Ok(usize::from(rights) << 8 | kind);
    for slot in 0..70 {
        let expected = match slot {
            slot::CAP_TABLE => has(kind::CAP_TABLE, READ_WRITE),
            slot::ADDRESS_SPACE => has(kind::ADDRESS_SPACE, right::MAP),
            slot::THREAD => has(kind::THREAD, right::CONTROL),
            slot::UNTYPED => has(kind::UNTYPED, right::RETYPE),
            slot::ENDPOINT
            | slot::ENDPOINT_2
            | slot::ENDPOINT_3
            | slot::ETHERNET_ENDPOINT
            | slot::NETWORK_ENDPOINT
            | slot::SSH_ENDPOINT
            | slot::ENTROPY_ENDPOINT => has(kind::ENDPOINT, right::SEND | right::RECEIVE),
            slot::UART | slot::ETHERNET | slot::ENTROPY | slot::CARD | slot::FRAMES => {
                has(kind::FRAME, READ_WRITE)
            }
            slot::UART_IRQ | slot::ETHERNET_IRQ => has(kind::IRQ, right::CONTROL),
            slot::NOTIFICATION
            | slot::ETHERNET_NOTIFICATION
            | slot::NETWORK_NOTIFICATION
            | slot::SSH_NOTIFICATION
            | slot::FIFTH_NOTIFICATION
            | slot::SIXTH_NOTIFICATION
            | slot::ENTROPY_NOTIFICATION => has(kind::NOTIFICATION, SIGNAL_WAIT),
            slot::SECOND_CAP_TABLE
            | slot::THIRD_CAP_TABLE
            | slot::FOURTH_CAP_TABLE
            | slot::FIFTH_CAP_TABLE
            | slot::SIXTH_CAP_TABLE
            | slot::SEVENTH_CAP_TABLE
            | slot::NINTH_CAP_TABLE
            | slot::TENTH_CAP_TABLE => has(kind::CAP_TABLE, READ_WRITE),
            slot::SECOND_ADDRESS_SPACE
            | slot::THIRD_ADDRESS_SPACE
            | slot::FOURTH_ADDRESS_SPACE
            | slot::FIFTH_ADDRESS_SPACE
            | slot::SIXTH_ADDRESS_SPACE
            | slot::SEVENTH_ADDRESS_SPACE
            | slot::NINTH_ADDRESS_SPACE
            | slot::TENTH_ADDRESS_SPACE => has(kind::ADDRESS_SPACE, right::MAP),
            slot::SECOND_THREAD
            | slot::THIRD_THREAD
            | slot::FOURTH_THREAD
            | slot::FIFTH_THREAD
            | slot::SIXTH_THREAD
            | slot::SEVENTH_THREAD
            | slot::NINTH_THREAD
            | slot::TENTH_THREAD => has(kind::THREAD, right::CONTROL),
            // Not every board has that page.
            slot::SECRET if inspect(slot).is_ok() => has(kind::FRAME, right::READ),
            slot::HARDWARE => has(kind::FRAME, right::READ),
            slot::EIGHTH_CAP_TABLE if HAS_SSH => has(kind::CAP_TABLE, READ_WRITE),
            slot::EIGHTH_ADDRESS_SPACE if HAS_SSH => has(kind::ADDRESS_SPACE, right::MAP),
            slot::EIGHTH_THREAD if HAS_SSH => has(kind::THREAD, right::CONTROL),
            _ => Err(Error::BadSlot),
        };
        assert_eq!(inspect(slot), expected, "slot {slot}");
    }

    for slot in [0, 20, 1_000_000] {
        assert_eq!(use_it(slot), Err(Error::BadSlot));
    }
    assert_eq!(use_it(slot::CAP_TABLE), Err(Error::WrongKind));

    // A copy has no right that its source has not.
    assert_eq!(copy(16, slot::NOTIFICATION, right::SIGNAL), Ok(0));
    assert_eq!(use_it(16), Err(Error::NoRight));
    assert_eq!(copy(17, 16, SIGNAL_WAIT), Ok(0));
    assert_eq!(use_it(17), Err(Error::NoRight));
    assert_eq!(inspect(17), has(kind::NOTIFICATION, right::SIGNAL));
    assert_eq!(
        copy(slot::NOTIFICATION, 16, right::SIGNAL),
        Err(Error::SlotInUse)
    );

    // Nor can what has only the right to read the table change it.
    assert_eq!(copy(18, slot::CAP_TABLE, right::READ), Ok(0));
    let deleted = table(operation::CAP_TABLE_DELETE, 18, [17, 0, 0, 0]);
    assert_eq!(deleted, Err(Error::NoRight));

    // One that was moved is still revoked with the rest.
    assert_eq!(move_slot(24, 17), Ok(0));
    assert_eq!(use_it(17), Err(Error::BadSlot));
    assert_eq!(use_it(24), Err(Error::NoRight));
    // So is one whose source was deleted.
    assert_eq!(delete(16), Ok(0));
    assert_eq!(copy(16, slot::NOTIFICATION, SIGNAL_WAIT), Ok(0));
    assert_eq!(use_it(16), Ok(()));
    assert_eq!(revoke(slot::NOTIFICATION), Ok(0));
    for slot in [16, 24] {
        assert_eq!(use_it(slot), Err(Error::BadSlot));
    }
    assert_eq!(use_it(slot::NOTIFICATION), Ok(()));
    // That was not a copy of it.
    assert_eq!(inspect(18), has(kind::CAP_TABLE, right::READ));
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
