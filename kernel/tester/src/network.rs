//! Does what it is told by keys, as a network has to be there from outside. tests/soc/kernel_net_test.py
//! is that. The driver tests itself in the scenario "loopback".

use core::fmt::Write;

use abi::{Error, TIME_HZ, ethernet, network, slot};
use program::{Server, call, exit, read, start_ethernet_driver, start_network_server, time};

pub fn first() -> ! {
    assert_eq!(start_ethernet_driver(), Ok(()));
    if env!("SCENARIO") == "loopback" {
        exit(0)
    }
    assert_eq!(start_network_server(), Ok(true));
    // It answers once it has started the driver, and frames get through.
    let answer = call(slot::NETWORK_ENDPOINT, [network::COUNTERS, 0, 0, 0, 0]);
    assert!(answer.is_ok());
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
                b'd' => {
                    let answer = call(slot::ETHERNET_ENDPOINT, [ethernet::FAULT, 0, 0, 0, 0]);
                    assert_eq!(answer, Err(Error::Gone));
                    // The server finds out when it needs it.
                    let answer = call(slot::NETWORK_ENDPOINT, [network::COUNTERS, 0, 0, 0, 0]);
                    assert_eq!(answer, Err(Error::Gone));
                    writeln!(Server, "the driver is gone, and this goes on")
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
