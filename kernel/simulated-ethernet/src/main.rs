//! Simulates an Ethernet controller and the network behind it, for where there is none, such as the
//! simulator. It takes the place of the driver in `ethernet/`, with the same requests, shared memory
//! and signals, so the network server is the same with either.

#![no_std]
#![no_main]

use core::fmt::Write;

use abi::{DEVICES, TIME_HZ, TIMER, ethernet, network, right, slot};
use frames::{Consumer, Producer, Shared};
use ip::{Buffer, FRAME};
use program::{
    Message, Received, Server, bind_thread, exit, map, receive, reply, set_timer, signal, time,
};
use simulated_network::{Network, visitors::Visitors};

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

impl Counters {
    /// As a controller without a buffer, this loses what there is no room for.
    fn count(&mut self, was_received: bool) {
        match was_received {
            true => self.received += 1,
            false => self.lost += 1,
        }
    }
}

/// When visitors come, or knock again.
fn tick_later() {
    let _ = set_timer(slot::ETHERNET_NOTIFICATION, time() + TIME_HZ / 50);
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
    if cfg!(feature = "visitors") {
        network.visitors = Some(Visitors::new());
        tick_later();
    }
    loop {
        while is_on && let Some(length) = to_send.receive(&mut frame.0) {
            counters.sent += 1;
            network.take(&frame.0[..length], &mut |answer| {
                counters.count(received.send(answer));
            });
        }
        if let Some(visitors) = &mut network.visitors
            && let Some((request, what)) = visitors.wrong.take()
        {
            let _ = writeln!(Server, "a visitor got {what}, for request {request}");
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
            Ok(Received::Signals(signals)) => {
                if signals & TIMER != 0 {
                    network.tick(&mut |frame| counters.count(received.send(frame)));
                    tick_later();
                }
            }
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
