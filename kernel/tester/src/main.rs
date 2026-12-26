//! Checks what the first program and the console server do not try themselves. It is the first
//! program and the third, and the console server is the second. For some the third is the network
//! server or the entropy server instead. What it checks is chosen by
//! `SCENARIO` when it is built.

#![no_std]
#![no_main]

mod build;
mod entropy;
mod hand;
mod heap;
mod messages;
mod network;
mod reading;
mod signals;
mod tags;

use abi::{TIME_HZ, right, slot};
use program::{copy_into, inspect, start_console_server, time, yield_turn};

#[unsafe(no_mangle)]
extern "C" fn _start() -> ! {
    // Only the first program has the others' threads.
    let is_first = inspect(slot::THIRD_THREAD).is_ok();
    let with_server = matches!(env!("SCENARIO"), "network" | "loopback" | "entropy");
    if is_first && !with_server {
        let print = right::SEND;
        let given = copy_into(slot::THIRD_CAP_TABLE, slot::ENDPOINT, slot::ENDPOINT, print);
        assert_eq!(given, Ok(0));
    }
    match (env!("SCENARIO"), is_first) {
        ("signals", true) => signals::first(),
        ("signals", false) => signals::other(),
        (scenario, true) => {
            assert_eq!(start_console_server(), Ok(()));
            match scenario {
                "read" => reading::first(),
                "tags" => tags::first(),
                "network" | "loopback" => network::first(),
                "heap" => heap::first(),
                "hand" => hand::first(),
                "build" => build::first(),
                "entropy" => entropy::first(),
                _ => messages::first(),
            }
        }
        ("read", false) => reading::other(),
        ("tags", false) => tags::other(),
        ("heap", false) => heap::other(),
        ("hand", false) => hand::other(),
        _ => messages::other(),
    }
}

/// Lets the console server send all that it has, so that what the kernel says next does not get
/// into the middle of that.
fn settle() {
    let start = time();
    while time() - start < TIME_HZ / 200 {
        yield_turn();
    }
}
