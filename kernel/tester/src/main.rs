//! Checks what the first program and the console server do not try themselves. It is the first
//! program and the third, and the console server is the second. For some the third is the network
//! server or the entropy server instead. What it checks is chosen by
//! `SCENARIO` when it is built.

#![no_std]
#![no_main]

mod build;
mod cores;
mod entropy;
mod hand;
mod heap;
mod high;
mod mapping;
mod messages;
mod network;
mod reading;
mod signals;
mod tags;

use abi::{Error, TIME_HZ, right, slot};
use program::{
    Received, call, copy_into, inspect, receive, start_console_server, time, yield_turn,
};

program::version!();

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
    if is_first && matches!(env!("SCENARIO"), "signals" | "tags" | "heap") {
        let (table, from) = (slot::THIRD_CAP_TABLE, slot::ENDPOINT_3);
        assert_eq!(copy_into(table, from, from, right::RECEIVE), Ok(0));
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
                "mapping" => mapping::first(),
                "high" => high::first(),
                "hand" => hand::first(),
                "build" => build::first(),
                "cores" => cores::first(),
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
/// into the middle of that. And others get to where they wait, which nothing tells.
fn settle() {
    for _ in 0..10 {
        yield_turn();
        // Without a system call, as others may want the kernel, and run on another core.
        let start = time();
        while time() - start < TIME_HZ / 2000 {}
    }
}

/// Has the other program go on from `wait_for_first`, and waits until it has ended. It ends without an
/// answer, however that may be.
fn await_end_of_other() {
    settle();
    assert_eq!(call(slot::ENDPOINT_3, [0; 5]), Err(Error::Gone));
}

/// In the other program, before it does what ends it.
fn wait_for_first() {
    const REPLY: usize = 30;
    let received = receive(slot::ENDPOINT_3, REPLY);
    assert_eq!(received, Ok(Received::Message([0; 5], 0)));
}
