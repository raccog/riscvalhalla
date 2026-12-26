//! Does what its argument says, for the tests of `run`.

#![no_std]
#![no_main]

use core::fmt::Write;
use core::hint::spin_loop;

use abi::{Error, TIME_HZ, TIMER, console, kind, right, slot};
use program::started::{CALLED_BY_WATCHER, TIMER_NOTIFICATION, end, line};
use program::{Server, bind_thread, call, copy, exit, inspect, print, read, set_timer, time, wait};

/// In .data and .bss, the latter longer than a page.
static mut GIVEN: usize = 0x0123_4567_89ab_cdef;
static mut ZEROED: [usize; 1000] = [0; 1000];

program::version!("0.1.0");

#[unsafe(no_mangle)]
extern "C" fn _start(argument: usize) -> ! {
    // SAFETY: that is what the shell has put there.
    let line = unsafe { line(argument) };
    let (what, rest) = line.split_at(line.iter().position(|&b| b == b' ').unwrap_or(line.len()));
    match what {
        b"check" => check(),
        b"end" => end(rest.len()),
        // SAFETY: nothing is there, so it traps.
        b"crash" => unsafe { core::ptr::read_volatile(8 as *const u8) as usize }.min(1),
        b"exit" => exit(3),
        b"panic" => panic!("as it was told"),
        b"compute" => loop {
            spin_loop();
        },
        b"print" => loop {
            let _ = print(b"on and on\r\n");
        },
        // Until a q.
        b"read" => loop {
            let Ok((bytes, count)) = read() else { exit(4) };
            let _ = writeln!(Server, "got {}", bytes[..count].escape_ascii());
            if bytes[..count].contains(&b'q') {
                break 0;
            }
        },
        // SAFETY: only this thread has that.
        b"deep" => unsafe { deeper(1_000_000) },
        _ => exit(5),
    };
    end(0)
}

/// Until the stack is full.
#[inline(never)]
unsafe fn deeper(more: usize) -> usize {
    let mut here = [more; 64];
    core::hint::black_box(&mut here);
    if more == 0 {
        return 0;
    }
    // SAFETY: as before.
    unsafe { deeper(more - 1) + here[more % 64] }
}

/// That it was loaded as it should be, and can do nothing that it should not.
fn check() -> ! {
    // SAFETY: there is one thread.
    unsafe {
        assert_eq!((&raw const GIVEN).read_volatile(), 0x0123_4567_89ab_cdef);
        (&raw mut GIVEN).write_volatile(1);
        let zeroed = &raw mut ZEROED;
        assert!(zeroed.read_volatile().iter().all(|&word| word == 0));
        zeroed.write_volatile([1; 1000]);
    }
    let has = |kind, rights: u8| Ok(usize::from(rights) << 8 | kind);
    for slot in 0..70 {
        let expected = match slot {
            slot::CAP_TABLE => has(kind::CAP_TABLE, right::READ | right::WRITE),
            slot::THREAD => has(kind::THREAD, right::CONTROL),
            TIMER_NOTIFICATION => has(kind::NOTIFICATION, right::SIGNAL | right::WAIT),
            slot::ENDPOINT => has(kind::ENDPOINT, right::SEND),
            CALLED_BY_WATCHER => has(kind::ENDPOINT, right::RECEIVE),
            _ => Err(Error::BadSlot),
        };
        assert_eq!(inspect(slot), expected, "slot {slot}");
    }
    let ask = |request| call(slot::ENDPOINT, [request, 0, 0, 0, 0]).map(|answer| answer[0]);
    assert_eq!(ask(console::CLOSE), Ok(1));
    // The first is for TCP port 23.
    let shows = ask(console::ACCEPT);
    assert!(matches!(
        shows,
        Ok(console::SHOWS_ITSELF | console::SHOWS_NOTHING)
    ));
    for request in [
        0,
        console::LABEL,
        console::PRINT,
        console::ACCEPT_NOW,
        77,
        !0,
    ] {
        assert_eq!(ask(request), Ok(0), "{request}");
    }
    // It cannot get more out of the shell's inbox than to ask.
    assert_eq!(copy(20, slot::ENDPOINT, !0), Ok(0));
    assert_eq!(inspect(20), has(kind::ENDPOINT, right::SEND));

    assert_eq!(bind_thread(TIMER_NOTIFICATION), Ok(()));
    let later = time() + TIME_HZ / 1000;
    assert_eq!(set_timer(TIMER_NOTIFICATION, later), Ok(()));
    assert_eq!(wait(TIMER_NOTIFICATION), Ok(TIMER));
    assert!(time() >= later);
    let _ = writeln!(Server, "all is as it should be");
    end(0)
}
