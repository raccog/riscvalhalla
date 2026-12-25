//! One program waits for keys, while the other prints more than the console server keeps, and then
//! never lets go of the core by itself.

use core::fmt::Write;

use abi::slot;
use program::{Server, print, read, start, yield_turn};

pub fn first() -> ! {
    assert!(start(slot::THIRD_THREAD).is_ok());
    yield_turn();
    for line in 0..10 {
        let printed = writeln!(
            Server,
            "line {line:2} of a text that is longer than all buffers"
        );
        assert!(printed.is_ok());
    }
    // More at a time than the UART takes, so the server has to go on without being asked.
    for _ in 0..40 {
        assert_eq!(print(&[b'.'; 32]), Ok(32));
    }
    assert!(writeln!(Server).is_ok());
    #[allow(clippy::empty_loop, reason = "it is not to do anything")]
    loop {}
}

pub fn other() -> ! {
    loop {
        let (bytes, count) = read().unwrap();
        assert_eq!(print(&bytes[..count]), Ok(count));
    }
}
