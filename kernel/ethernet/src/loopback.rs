//! Checks the driver with the PHY's loopback, which sends back what it gets, and needs no cable.
//! The frames are of all kinds of lengths, as in `tests/soc/ethernet.c`.

use core::sync::atomic::{AtomicU64, Ordering::Relaxed};

use abi::{TIME_HZ, TIMER, slot};
use frames::{FRAME, Words};
use program::{Received, acknowledge, receive, set_timer, time};

use crate::controller::{Ethernet, MAC};

const FRAMES: usize = 400;
/// No more are on their way than there are buffers for.
const MOST: usize = 17;

/// The registers by which the controller talks to the PHY.
const MII_MODE: usize = 0x28;
const MII_COMMAND: usize = 0x2c;
const MII_ADDRESS: usize = 0x30;
const MII_TO_SEND: usize = 0x34;
const MII_RECEIVED: usize = 0x38;
const MII_STATUS: usize = 0x3c;
const MII_BUSY: u32 = 2;
/// The PHY's first register: 100 Mbit/s and full duplex, with loopback, or as it finds out itself.
const LOOPBACK: u32 = 0x6100;
const NEGOTIATE: u32 = 0x3300;

fn phy(link: &Ethernet, command: u32, address: usize, register: usize) -> u32 {
    link.write(MII_ADDRESS, (register << 8 | address) as u32);
    link.write(MII_COMMAND, command);
    while link.read(MII_STATUS) & MII_BUSY != 0 {}
    link.write(MII_COMMAND, 0);
    link.read(MII_RECEIVED)
}

fn set_mode(link: &Ethernet, address: usize, mode: u32) {
    link.write(MII_TO_SEND, mode);
    phy(link, 4, address, 0);
}

/// Returns its length.
fn fill(frame: &Words, number: usize) -> usize {
    let mut seed = number as u64;
    for word in frame {
        seed = seed
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        word.store(seed ^ seed >> 32, Relaxed);
    }
    let [a, b, c, d, e, f] = MAC;
    let first = frame[0].load(Relaxed) & 0xffff << 48;
    frame[0].store(
        first | u64::from_le_bytes([a, b, c, d, e, f, 0, 0]),
        Relaxed,
    );
    match number {
        0..60 => 60 + number,
        _ if number.is_multiple_of(16) => FRAME,
        _ => 60 + number * 367 % 1455,
    }
}

/// Returns how many came back as they were, one after the other.
pub fn run(link: &mut Ethernet) -> usize {
    link.write(MII_MODE, 20); // 2.4 MHz
    let Some(address) = (0..32).find(|&address| phy(link, 2, address, 2) != 0xffff) else {
        return 0;
    };
    set_mode(link, address, LOOPBACK);
    let start = time();
    while time() - start < TIME_HZ / 200 {}
    link.turn_on();
    let came_back = exchange(link);
    link.turn_off();
    set_mode(link, address, NEGOTIATE);
    came_back
}

fn is_same(a: &Words, b: &Words, length: usize) -> bool {
    a.iter().zip(b).enumerate().all(|(at, (a, b))| {
        let differ = a.load(Relaxed) ^ b.load(Relaxed);
        // Behind the end is something else.
        match length.saturating_sub(8 * at) {
            0 => true,
            rest @ 1..8 => differ << (64 - 8 * rest) == 0,
            _ => differ == 0,
        }
    })
}

fn exchange(link: &mut Ethernet) -> usize {
    let [out, back]: [Words; 2] = [const { [const { AtomicU64::new(0) }; _] }; 2];
    let (mut sent, mut received) = (0, 0);
    loop {
        while let Some(length) = link.receive(&back) {
            if length != fill(&out, received) || !is_same(&back, &out, length) {
                return received;
            }
            received += 1;
        }
        if received == FRAMES {
            return received;
        }
        while sent < FRAMES && sent - received < MOST {
            let length = fill(&out, sent);
            if !link.send(&out, length) {
                break;
            }
            sent += 1;
        }
        let _ = set_timer(slot::ETHERNET_NOTIFICATION, time() + TIME_HZ / 20);
        match receive(slot::ETHERNET_ENDPOINT, crate::REPLY) {
            Ok(Received::Signals(signals)) if signals & TIMER == 0 => {
                link.clear_interrupts();
                let _ = acknowledge(slot::ETHERNET_IRQ);
            }
            _ => return received,
        }
    }
}
