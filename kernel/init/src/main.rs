//! The first program that the kernel runs, in user mode. It says hello, and checks that all of
//! it was loaded, and that its capabilities allow what they should and nothing else.

#![no_std]
#![no_main]

use core::arch::asm;
use core::fmt::{self, Write};
use core::panic::PanicInfo;
use core::sync::atomic::{AtomicUsize, Ordering::Relaxed};

use abi::{Error, kind, operation, right, slot};

/// Uses the capability in this slot.
fn system_call(operation: usize, slot: usize, arguments: [usize; 3]) -> Result<usize, Error> {
    let [a1, a2, a3] = arguments;
    let status: usize;
    let result;
    // SAFETY: the kernel changes no memory of ours, and no registers but these two.
    unsafe {
        asm!("ecall", in("a7") operation, inlateout("a0") slot => status,
            inlateout("a1") a1 => result, in("a2") a2, in("a3") a3);
    }
    match status {
        0 => Ok(result),
        _ => Err(Error::ALL[status - 1]),
    }
}

/// Writes at most 16 bytes, all at once or not at all.
fn try_write(slot: usize, bytes: &[u8]) -> Result<usize, Error> {
    let mut words = [0; 16];
    words[..bytes.len()].copy_from_slice(bytes);
    let words = u128::from_le_bytes(words);
    let arguments = [bytes.len(), words as usize, (words >> 64) as usize];
    system_call(operation::CONSOLE_WRITE, slot, arguments)
}

fn write(slot: usize, bytes: &[u8]) -> Result<usize, Error> {
    loop {
        // The serial line is slow.
        match try_write(slot, bytes) {
            Err(Error::WouldBlock) => {}
            result => return result,
        }
    }
}

fn copy(to: usize, from: usize, rights: u8) -> Result<usize, Error> {
    let arguments = [to, from, rights.into()];
    system_call(operation::CAP_TABLE_COPY, slot::CAP_TABLE, arguments)
}

/// One of the operations on the program's own table that take a slot and maybe another.
fn table(operation: usize, slot: usize, source: usize) -> Result<usize, Error> {
    system_call(operation, slot::CAP_TABLE, [slot, source, 0])
}

fn exit(code: usize) -> ! {
    let _ = system_call(operation::THREAD_EXIT, slot::THREAD, [code, 0, 0]);
    unreachable!()
}

struct Console;

impl Write for Console {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        // A terminal goes down a line at \n, but not back to its start.
        for line in text.split_inclusive('\n') {
            let (line, end) = match line.strip_suffix('\n') {
                Some(line) => (line, "\r\n"),
                None => (line, ""),
            };
            for part in line.as_bytes().chunks(16).chain(end.as_bytes().chunks(16)) {
                write(slot::CONSOLE, part).map_err(|_| fmt::Error)?;
            }
        }
        Ok(())
    }
}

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
    exit(0)
}

/// Ends without the console, so that nothing can be printed.
fn check_capabilities() {
    const READ_WRITE: u8 = right::READ | right::WRITE;
    let inspect = |slot| table(operation::CAP_TABLE_INSPECT, slot, 0);
    let has = |kind, rights: u8| Ok(usize::from(rights) << 8 | kind);
    for slot in 0..70 {
        let expected = match slot {
            slot::CAP_TABLE => has(kind::CAP_TABLE, READ_WRITE),
            slot::ADDRESS_SPACE => has(kind::ADDRESS_SPACE, right::MAP),
            slot::THREAD => has(kind::THREAD, right::CONTROL),
            slot::CONSOLE => has(kind::CONSOLE, READ_WRITE),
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
    let delete = system_call(operation::CAP_TABLE_DELETE, 18, [17, 0, 0]);
    assert_eq!(delete, Err(Error::NoRight));

    // One that was moved is still revoked with the rest.
    assert_eq!(table(operation::CAP_TABLE_MOVE, 63, 17), Ok(0));
    assert_eq!(write(17, b"no"), Err(Error::BadSlot));
    assert_eq!(write(63, b"no"), Err(Error::NoRight));
    // So is one whose source was deleted.
    assert_eq!(table(operation::CAP_TABLE_DELETE, 16, 0), Ok(0));
    assert_eq!(copy(16, slot::CONSOLE, READ_WRITE), Ok(0));
    assert_eq!(write(16, b"a copy "), Ok(7));
    assert_eq!(table(operation::CAP_TABLE_REVOKE, slot::CONSOLE, 0), Ok(0));
    for slot in [16, 63] {
        assert_eq!(write(slot, b"no"), Err(Error::BadSlot));
    }
    assert_eq!(write(slot::CONSOLE, b"was revoked\r\n"), Ok(13));
    // That was not a copy of the console.
    assert_eq!(inspect(18), has(kind::CAP_TABLE, right::READ));

    let _ = writeln!(Console, "without the console, nothing can print");
    assert_eq!(table(operation::CAP_TABLE_DELETE, slot::CONSOLE, 0), Ok(0));
    assert_eq!(write(slot::CONSOLE, b"no"), Err(Error::BadSlot));
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    let _ = writeln!(Console, "{info}");
    exit(101)
}
