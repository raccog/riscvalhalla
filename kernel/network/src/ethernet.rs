//! The registers of `rtl/soc/ethernet.sv`. Frames are in its own packet memory, from which they are
//! copied: it cannot reach any other.

use core::ptr::{read_volatile, write_volatile};

use crate::stand_in::Link;

/// What is on.
const MODER: usize = 0x00;
/// Both directions, full duplex, and it adds the CRC and zeroes to short frames.
const MODER_ON: u32 = 0xa403;
/// What has happened. Writing a 1 clears a bit.
const INT_SOURCE: usize = 0x04;
const INT_MASK: usize = 0x08;
/// Sent, received, received with an error, and there was no buffer to receive into.
const SENT: u32 = 1 << 0;
const RECEIVED: u32 = 1 << 2;
const RECEIVE_ERROR: u32 = 1 << 3;
const NO_BUFFER: u32 = 1 << 4;
/// How many of the descriptors are for sending. They are the first.
const TX_BD_NUM: usize = 0x20;
const MAC_LOW: usize = 0x40;
const MAC_HIGH: usize = 0x44;
/// A word for the status and one for the buffer's address in packet memory, for each.
const DESCRIPTORS: usize = 0x400;
const PACKETS: usize = 0x8000;

/// Of a descriptor's status, which has the length above these. READY is the controller's turn: to
/// send what is there, or to receive into it.
const READY: u32 = 1 << 15;
const INTERRUPT: u32 = 1 << 14;
const WRAP: u32 = 1 << 13;
const ERRORS: u32 = 0xff;

/// 21 fit in packet memory. Those to receive into hold 2 ms of frames at full speed, which is how
/// long this may have to wait for the core.
const BUFFER: usize = 1536;
const SENDERS: usize = 4;
const RECEIVERS: usize = 17;
const CRC: usize = 4;

/// The longest frame, without its CRC.
pub const FRAME: usize = 1514;

/// Aligned, as that is faster to copy.
#[repr(align(8))]
pub struct Buffer(pub [u8; FRAME]);

/// The one that the boot ROM and Linux use, so that the board stays the same to others.
pub const MAC: [u8; 6] = [0x02, 0x72, 0x76, 0x68, 0x61, 0x37];

/// How many frames there were.
#[derive(Default, Clone, Copy)]
pub struct Counters {
    pub received: usize,
    pub sent: usize,
    pub damaged: usize,
    /// How often some were lost for want of a buffer. The controller does not say how many.
    pub overruns: usize,
}

pub struct Ethernet {
    base: usize,
    next_to_send: usize,
    next_to_receive: usize,
    pub counters: Counters,
}

impl Ethernet {
    /// Sets it up, whatever it did before, but does not turn it on.
    ///
    /// # Safety
    ///
    /// All of its 64 KiB have to be mapped at this address, for this only.
    pub unsafe fn new(base: usize) -> Self {
        let ethernet = Self {
            base,
            next_to_send: 0,
            next_to_receive: 0,
            counters: Counters::default(),
        };
        ethernet.turn_off();
        ethernet.write(TX_BD_NUM, SENDERS as u32);
        for i in 0..SENDERS + RECEIVERS {
            let status = match i < SENDERS {
                true => 0,
                false => READY | INTERRUPT | wrap(i),
            };
            ethernet.write(descriptor(i), status);
            ethernet.write(descriptor(i) + 4, (PACKETS + i * BUFFER) as u32);
        }
        let [a, b, c, d, e, f] = MAC;
        ethernet.write(MAC_HIGH, u32::from_be_bytes([0, 0, a, b]));
        ethernet.write(MAC_LOW, u32::from_be_bytes([c, d, e, f]));
        ethernet.write(INT_SOURCE, 0x7f);
        ethernet.write(INT_MASK, SENT | RECEIVED | RECEIVE_ERROR | NO_BUFFER);
        ethernet
    }

    pub fn turn_on(&self) {
        self.write(MODER, MODER_ON);
    }

    pub fn turn_off(&self) {
        self.write(MODER, 0);
    }

    pub fn read(&self, register: usize) -> u32 {
        // SAFETY: `new` says so.
        unsafe { read_volatile((self.base + register) as *const u32) }
    }

    pub fn write(&self, register: usize, value: u32) {
        // SAFETY: as above.
        unsafe { write_volatile((self.base + register) as *mut u32, value) }
    }

    /// To be called before looking for frames, so that one that comes later interrupts again.
    pub fn clear_interrupts(&mut self) {
        let source = self.read(INT_SOURCE);
        self.write(INT_SOURCE, source);
        self.counters.overruns += usize::from(source & NO_BUFFER != 0);
    }

    /// The words of a buffer. That is the fastest way, and a buffer has room for whole ones.
    fn packet(&self, buffer: usize) -> *mut u64 {
        (self.base + PACKETS + buffer * BUFFER) as *mut u64
    }
}

fn descriptor(i: usize) -> usize {
    DESCRIPTORS + 8 * i
}

/// The last of each kind says that the first comes after it. For sending that is not the
/// controller's own count of them.
fn wrap(i: usize) -> u32 {
    match i == SENDERS - 1 || i == SENDERS + RECEIVERS - 1 {
        true => WRAP,
        false => 0,
    }
}

impl Link for Ethernet {
    fn receive(&mut self, frame: &mut [u8; FRAME]) -> Option<usize> {
        loop {
            let i = SENDERS + self.next_to_receive;
            let status = self.read(descriptor(i));
            if status & READY != 0 {
                return None;
            }
            let length = ((status >> 16) as usize).saturating_sub(CRC);
            // It takes some that are longer than they may be.
            let good = status & ERRORS == 0 && length <= FRAME;
            if good {
                copy_from(self.packet(i), &mut frame[..length]);
                self.counters.received += 1;
            } else {
                self.counters.damaged += 1;
            }
            self.write(descriptor(i), READY | INTERRUPT | wrap(i));
            self.next_to_receive = (self.next_to_receive + 1) % RECEIVERS;
            if good {
                return Some(length);
            }
        }
    }

    fn send(&mut self, frame: &[u8]) -> bool {
        let i = self.next_to_send;
        if frame.len() > FRAME || self.read(descriptor(i)) & READY != 0 {
            return false;
        }
        copy_to(self.packet(i), frame);
        let length = (frame.len() as u32) << 16;
        self.write(descriptor(i), length | READY | INTERRUPT | wrap(i));
        self.next_to_send = (i + 1) % SENDERS;
        self.counters.sent += 1;
        true
    }
}

/// Without a byte at a time if the frame is aligned.
fn copy_from(mut packet: *const u64, frame: &mut [u8]) {
    let mut next = || {
        // SAFETY: a buffer is longer than a frame.
        let word = unsafe { read_volatile(packet) };
        packet = packet.wrapping_add(1);
        word
    };
    // SAFETY: any bytes are a u64.
    let (before, words, after) = unsafe { frame.align_to_mut::<u64>() };
    if before.is_empty() {
        words.iter_mut().for_each(|word| *word = next());
        after.copy_from_slice(&next().to_le_bytes()[..after.len()]);
    } else {
        for bytes in frame.chunks_mut(8) {
            bytes.copy_from_slice(&next().to_le_bytes()[..bytes.len()]);
        }
    }
}

fn copy_to(mut packet: *mut u64, frame: &[u8]) {
    let mut put = |word| {
        // SAFETY: as above.
        unsafe { write_volatile(packet, word) };
        packet = packet.wrapping_add(1);
    };
    let word = |bytes: &[u8]| {
        let mut all = [0; 8];
        all[..bytes.len()].copy_from_slice(bytes);
        u64::from_le_bytes(all)
    };
    // SAFETY: as above.
    let (before, words, after) = unsafe { frame.align_to::<u64>() };
    if before.is_empty() {
        words.iter().for_each(|&word| put(word));
        put(word(after));
    } else {
        frame.chunks(8).for_each(|bytes| put(word(bytes)));
    }
}
