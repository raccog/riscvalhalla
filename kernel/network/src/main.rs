//! The network server: it drives the Ethernet controller, with the IP stack in the same program. It
//! waits in one place, for requests, for frames, and for the time that the stack asks for.
//!
//! While frames can come, it must not print: it would then wait for the console server, which other
//! programs can keep from running for longer than the buffers last.

#![no_std]
#![no_main]

mod ethernet;
mod loopback;
#[cfg(not(feature = "ip-stack"))]
mod stand_in;

use core::fmt::Write;

use abi::{DEVICES, TIME_HZ, TIMER, network, right, slot};
use ethernet::{Ethernet, MAC};
#[cfg(feature = "ip-stack")]
use ip::Stack;
use program::{
    Message, Received, Server, acknowledge, bind_irq, bind_thread, exit, map, receive, reply, time,
};
#[cfg(not(feature = "ip-stack"))]
use stand_in::Stack;

/// Where the capability to answer comes.
const REPLY: usize = 16;

#[unsafe(no_mangle)]
extern "C" fn _start() -> ! {
    let ready = map(slot::ETHERNET, DEVICES.start, right::READ | right::WRITE)
        .and_then(|()| bind_thread(slot::NETWORK_NOTIFICATION));
    if ready.is_err() {
        exit(2)
    }
    // SAFETY: the controller is mapped there now, and only this uses it.
    let mut link = unsafe { Ethernet::new(DEVICES.start) };
    if bind_irq(slot::ETHERNET_IRQ, slot::NETWORK_NOTIFICATION, 0).is_err() {
        exit(2)
    }
    if option_env!("SCENARIO") == Some("loopback") {
        let count = loopback::run(&mut link);
        let _ = writeln!(Server, "{count} frames came back unchanged");
        exit(0)
    }
    let _ = writeln!(Server, "the network server is ready");
    link.turn_on();
    serve(link)
}

fn serve(mut link: Ethernet) -> ! {
    let mut stack = Stack::new(MAC, time() as u64);
    let mut timer = None;
    loop {
        // Before it acknowledges the interrupt. A frame that comes after the last look has set
        // INT_SOURCE again.
        let next = stack.poll(&mut link, microseconds());
        if next != timer {
            timer = next;
            let at = next.map_or(usize::MAX, |next| next as usize * TIME_HZ / 1_000_000);
            let _ = program::set_timer(slot::NETWORK_NOTIFICATION, at);
        }
        let _ = acknowledge(slot::ETHERNET_IRQ);
        match receive(slot::NETWORK_ENDPOINT, REPLY) {
            Ok(Received::Message(message, _)) => {
                let _ = reply(REPLY, answer(&link, &stack, message));
            }
            Ok(Received::Signals(signals)) => {
                if signals & TIMER != 0 {
                    timer = None;
                }
                link.clear_interrupts();
            }
            // What it needs was taken away.
            Err(_) => exit(1),
        }
    }
}

fn microseconds() -> u64 {
    (time() * 1_000_000 / TIME_HZ) as u64
}

fn answer(link: &Ethernet, stack: &Stack, [request, ..]: Message) -> Message {
    let counters = link.counters;
    match request {
        network::ADDRESS => {
            let address = stack.address().map_or(0, u32::from_be_bytes);
            [address as usize, 0, 0, 0, 0]
        }
        network::COUNTERS => [
            counters.received,
            counters.sent,
            counters.damaged,
            counters.overruns,
            0,
        ],
        // Only in the kernels that test, as anybody can ask for it.
        network::FAULT if option_env!("SCENARIO").is_some() => {
            // SAFETY: there is nothing, so this traps, which is what it is for.
            [unsafe { core::ptr::read_volatile(core::ptr::without_provenance(8)) }; 5]
        }
        _ => [0; 5],
    }
}
