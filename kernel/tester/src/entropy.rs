//! Asks the entropy server whenever a key is typed. What the ring oscillators do is up to
//! tests/soc/entropy_test.py.

use core::fmt::Write;

use abi::{Error, TIME_HZ, entropy, slot};
use program::{Server, bytes, call, read, start_entropy_server, time};

pub fn first() -> ! {
    const NOTHING: usize = 20;
    let ask = |slot| call(slot, [entropy::RANDOM, 0, 0, 0, 0]);
    assert_eq!(
        start_entropy_server(slot::THIRD_CAP_TABLE, slot::THIRD_THREAD),
        Ok(())
    );
    assert_eq!(ask(NOTHING), Err(Error::BadSlot));
    let started = milliseconds();
    // This waits until the server is ready.
    let other = call(slot::ENTROPY_ENDPOINT, [entropy::RANDOM + 1, 1, 2, 3, 4]);
    assert_eq!(other, Ok([0; 5]));
    let ready = milliseconds();
    let _ = writeln!(Server, "started after {started} ms, ready after {ready}");
    let _ = writeln!(Server, "ask me");
    loop {
        let (_, count) = read().unwrap();
        for _ in 0..count {
            let [length, words @ ..] = ask(slot::ENTROPY_ENDPOINT).unwrap();
            let _ = write!(Server, "{length} bytes: ");
            for byte in bytes(words) {
                let _ = write!(Server, "{byte:02x}");
            }
            let _ = writeln!(Server);
        }
    }
}

/// Since the reset.
fn milliseconds() -> usize {
    time() / (TIME_HZ / 1000)
}
