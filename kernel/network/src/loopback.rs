//! Checks the driver with the PHY's loopback, which sends back what it gets, and needs no cable.
//! The frames are of all kinds of lengths, as in `tests/soc/ethernet.c`.

use abi::{TIME_HZ, TIMER, slot};
use program::{Received, acknowledge, receive, set_timer, time};

use crate::ethernet::{Buffer, Ethernet, FRAME, MAC};
use crate::stand_in::Link;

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
fn fill(Buffer(frame): &mut Buffer, number: usize) -> usize {
    let mut seed = number as u64;
    // SAFETY: any bytes are a u64.
    let (_, words, end) = unsafe { frame.align_to_mut::<u64>() };
    for word in words {
        seed = seed
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        *word = seed ^ seed >> 32;
    }
    end.copy_from_slice(&[number as u8, !number as u8]);
    frame[..6].copy_from_slice(&MAC);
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

/// By words, as a byte at a time takes longer than all the rest.
fn is_same(Buffer(a): &Buffer, Buffer(b): &Buffer, length: usize) -> bool {
    // SAFETY: as above.
    let [(_, a, a_end), (_, b, b_end)] =
        [a, b].map(|bytes| unsafe { bytes[..length].align_to::<u64>() });
    a.iter().eq(b) && a_end == b_end
}

fn exchange(link: &mut Ethernet) -> usize {
    let (mut out, mut back) = (Buffer([0; FRAME]), Buffer([0; FRAME]));
    let (mut sent, mut received) = (0, 0);
    loop {
        while let Some(length) = link.receive(&mut back.0) {
            if length != fill(&mut out, received) || !is_same(&back, &out, length) {
                return received;
            }
            received += 1;
        }
        if received == FRAMES {
            return received;
        }
        while sent < FRAMES && sent - received < MOST {
            let length = fill(&mut out, sent);
            if !link.send(&out.0[..length]) {
                break;
            }
            sent += 1;
        }
        let _ = set_timer(slot::NETWORK_NOTIFICATION, time() + TIME_HZ / 20);
        match receive(slot::NETWORK_ENDPOINT, crate::REPLY) {
            Ok(Received::Signals(signals)) if signals & TIMER == 0 => {
                link.clear_interrupts();
                let _ = acknowledge(slot::ETHERNET_IRQ);
            }
            _ => return received,
        }
    }
}
