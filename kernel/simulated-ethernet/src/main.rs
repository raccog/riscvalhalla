//! Simulates an Ethernet controller and the network behind it, for where there is none, such as the
//! simulator. It takes the place of the driver in `ethernet/`, with the same requests, shared memory
//! and signals, so the network server is the same with either.

#![no_std]
#![no_main]

use abi::{DEVICES, ethernet, network, right, slot};
use frames::{Consumer, Producer, Shared};
use ip::{Buffer, FRAME};
use program::{Message, Received, bind_thread, exit, map, receive, reply, signal};
use simulated_network::Network;

/// Where the capability to answer comes.
const REPLY: usize = 16;

/// That of the board.
const MAC: [u8; 6] = [0x02, 0x72, 0x76, 0x68, 0x61, 0x37];

#[derive(Default)]
struct Counters {
    received: usize,
    sent: usize,
    lost: usize,
}

program::version!();

#[unsafe(no_mangle)]
extern "C" fn _start() -> ! {
    let ready = map(slot::FRAMES, DEVICES.start, right::READ | right::WRITE)
        .and_then(|()| bind_thread(slot::ETHERNET_NOTIFICATION));
    if ready.is_err() {
        exit(2)
    }
    // SAFETY: the kernel has made it for this, and it is mapped there now.
    serve(unsafe { Shared::at(DEVICES.start) })
}

fn serve(shared: &'static Shared) -> ! {
    let mut received = Producer::new(&shared.received);
    let mut to_send = Consumer::new(&shared.to_send);
    let mut network = Network::new();
    let mut frame = Buffer([0; FRAME]);
    let mut counters = Counters::default();
    let mut is_on = false;
    loop {
        while is_on && let Some(length) = to_send.receive(&mut frame.0) {
            counters.sent += 1;
            network.take(&frame.0[..length], &mut |answer| {
                // As a controller without a buffer, it loses what there is no room for.
                match received.send(answer) {
                    true => counters.received += 1,
                    false => counters.lost += 1,
                }
            });
        }
        // Both, as each forgets it then.
        if received.take_news() | to_send.take_news() {
            let _ = signal(slot::NETWORK_NOTIFICATION, network::NEWS);
        }
        match receive(slot::ETHERNET_ENDPOINT, REPLY) {
            Ok(Received::Message([request, ..], _)) => {
                is_on |= request == ethernet::START;
                let _ = reply(REPLY, answer(&counters, request));
            }
            Ok(Received::Signals(_)) => {}
            // What it needs was taken away.
            Err(_) => exit(1),
        }
    }
}

fn answer(counters: &Counters, request: usize) -> Message {
    let number = |number| [number, 0, 0, 0, 0];
    match request {
        ethernet::ADDRESS => {
            let [a, b, c, d, e, f] = MAC;
            number(u64::from_be_bytes([0, 0, a, b, c, d, e, f]) as usize)
        }
        ethernet::START => number(1),
        ethernet::COUNTERS => [counters.received, counters.sent, 0, counters.lost, 0],
        _ => number(0),
    }
}
