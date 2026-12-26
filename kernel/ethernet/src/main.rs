//! The Ethernet driver: it moves frames between the controller and the memory that it shares with the
//! network server. It knows nothing of what is in them.
//!
//! Frames that the server has no room for stay in the controller's buffers, so there is one place
//! where they are lost, and one count of that.
//!
//! While frames can come, it must not print: it would then wait for the console server, which other
//! programs can keep from running for longer than the buffers last.

#![no_std]
#![no_main]

mod controller;
mod loopback;

use core::fmt::Write;

use abi::{DEVICES, ethernet, network, right, slot};
use controller::{Ethernet, MAC};
use frames::{Consumer, Producer, Shared};
use program::{
    Message, Received, Server, acknowledge, bind_irq, bind_thread, exit, map, receive, reply,
    signal,
};

/// Where the capability to answer comes.
const REPLY: usize = 16;
/// Behind the controller's 64 KiB.
const FRAMES: usize = DEVICES.start + (64 << 10);

program::version!();

#[unsafe(no_mangle)]
extern "C" fn _start() -> ! {
    let both = right::READ | right::WRITE;
    let ready = map(slot::ETHERNET, DEVICES.start, both)
        .and_then(|()| map(slot::FRAMES, FRAMES, both))
        .and_then(|()| bind_thread(slot::ETHERNET_NOTIFICATION));
    if ready.is_err() {
        exit(2)
    }
    // SAFETY: the controller is mapped there now, and only this uses it.
    let mut controller = unsafe { Ethernet::new(DEVICES.start) };
    let signal = ethernet::INTERRUPT.trailing_zeros() as usize;
    if bind_irq(slot::ETHERNET_IRQ, slot::ETHERNET_NOTIFICATION, signal).is_err() {
        exit(2)
    }
    if option_env!("SCENARIO") == Some("loopback") {
        let count = loopback::run(&mut controller);
        let _ = writeln!(Server, "{count} frames came back unchanged");
        exit(0)
    }
    // SAFETY: the kernel has made it for this, and it is mapped there now.
    serve(controller, unsafe { Shared::at(FRAMES) })
}

fn serve(mut controller: Ethernet, shared: &'static Shared) -> ! {
    let mut received = Producer::new(&shared.received);
    let mut to_send = Consumer::new(&shared.to_send);
    loop {
        // Before acknowledging the interrupt: a frame that arrives later sets INT_SOURCE again. If
        // there is no room, or the controller has none, a signal comes once there is.
        while let Some(frame) = received.room()
            && let Some(length) = controller.receive(frame)
        {
            received.put(length);
        }
        while let Some((frame, length)) = to_send.next()
            && controller.send(frame, length)
        {
            to_send.done();
        }
        // Both, as each forgets it then.
        if received.take_news() | to_send.take_news() {
            let _ = signal(slot::NETWORK_NOTIFICATION, network::NEWS);
        }
        let _ = acknowledge(slot::ETHERNET_IRQ);
        match receive(slot::ETHERNET_ENDPOINT, REPLY) {
            Ok(Received::Message([request, ..], _)) => {
                let _ = reply(REPLY, answer(&controller, request));
            }
            Ok(Received::Signals(signals)) => {
                if signals & ethernet::INTERRUPT != 0 {
                    controller.clear_interrupts();
                }
            }
            // What it needs was taken away.
            Err(_) => exit(1),
        }
    }
}

fn answer(controller: &Ethernet, request: usize) -> Message {
    let number = |number| [number, 0, 0, 0, 0];
    match request {
        ethernet::ADDRESS => {
            let [a, b, c, d, e, f] = MAC;
            number(u64::from_be_bytes([0, 0, a, b, c, d, e, f]) as usize)
        }
        ethernet::START => {
            controller.turn_on();
            number(1)
        }
        ethernet::COUNTERS => {
            let counters = controller.counters;
            [
                counters.received,
                counters.sent,
                counters.damaged,
                counters.overruns,
                0,
            ]
        }
        // Only in the kernels that test, as whoever can call could ask for it.
        ethernet::FAULT if option_env!("SCENARIO").is_some() => {
            // SAFETY: there is nothing, so this traps, which is what it is for.
            [unsafe { core::ptr::read_volatile(core::ptr::without_provenance(8)) }; 5]
        }
        _ => number(0),
    }
}
