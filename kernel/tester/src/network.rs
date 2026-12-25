//! Does what it is told by keys, as a network has to be there from outside. tests/soc/kernel_net_test.py
//! is that.

use core::fmt::Write;

use abi::{Error, TIME_HZ, network, slot};
use program::{Server, call, read, start_network_server, time, yield_turn};

pub fn first() -> ! {
    assert_eq!(start_network_server(), Ok(()));
    yield_turn();
    let _ = writeln!(Server, "tell me what to do");
    loop {
        let (bytes, count) = read().unwrap();
        for key in &bytes[..count] {
            let _ = match key {
                b'b' => be_busy(),
                b'f' => {
                    let answer = call(slot::NETWORK_ENDPOINT, [network::FAULT, 0, 0, 0, 0]);
                    assert_eq!(answer, Err(Error::Gone));
                    // Nor does one wait that comes later.
                    let answer = call(slot::NETWORK_ENDPOINT, [network::COUNTERS, 0, 0, 0, 0]);
                    assert_eq!(answer, Err(Error::Gone));
                    writeln!(Server, "the network server is gone, and this goes on")
                }
                _ => writeln!(Server, "no such key"),
            };
        }
    }
}

/// Does not let go of the core by itself for 50 ms.
fn be_busy() -> core::fmt::Result {
    writeln!(Server, "busy")?;
    let start = time();
    while time() - start < TIME_HZ / 20 {}
    let counters = call(slot::NETWORK_ENDPOINT, [network::COUNTERS, 0, 0, 0, 0]);
    let [received, sent, damaged, overruns, _] = counters.unwrap();
    writeln!(
        Server,
        "received {received}, sent {sent}, damaged {damaged}, overruns {overruns}"
    )
}
