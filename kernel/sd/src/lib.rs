//! An SD card behind the board's SPI controller (rtl/soc/spi.sv). Only cards of 4 GB and more, SDHC
//! and SDXC, whose sectors are addressed by number.
//!
//! The controller moves a byte at a time, and somebody has to fetch each. So this polls while a sector
//! is on its way, which takes 0.4 ms, and sleeps only while the card is busy with a write.
//!
//! Every wait for the card has an end. Those for the controller have none, as it needs no card for a
//! byte to go out and one to come in.

#![no_std]

use block::{BlockDevice, Error, SECTOR_SIZE, Sector};

/// The controller's registers.
pub mod register {
    pub const SCKDIV: usize = 0x00;
    pub const CSMODE: usize = 0x18;
    pub const FMT: usize = 0x40;
    pub const TXDATA: usize = 0x48;
    pub const RXDATA: usize = 0x4c;
    pub const TXMARK: usize = 0x50;
    pub const IP: usize = 0x74;
}
use register::*;

/// 400 kHz, and 24 MHz, of the board's 48.
const SLOW: u32 = 59;
const FAST: u32 = 0;
const CS_HOLD: u32 = 2;
const CS_OFF: u32 = 3;
/// Eight bits for each frame, and whether what comes in is kept.
const BOTH_WAYS: u32 = 8 << 16;
const ONLY_OUT: u32 = BOTH_WAYS | 1 << 3;
/// In `IP`: there are fewer frames to send than `TXMARK`.
const TX_LOW: u32 = 1 << 0;
/// What the FIFOs hold.
const IN_FLIGHT: usize = 8;

const START_OF_DATA: u8 = 0xfe;
const START_OF_ONE_OF_SEVERAL: u8 = 0xfc;
const NO_MORE_DATA: u8 = 0xfd;
const ACCEPTED: u8 = 5;

const ATTEMPTS: usize = 3;
/// The specification has 100 ms for a read, and 250 for a write or 500 with the largest cards.
const LONGEST_READ_MS: usize = 200;
const LONGEST_BUSY_MS: usize = 600;
const LONGEST_START_MS: usize = 1000;
/// So long this only polls a busy card, as most writes take less than a sleep does.
const POLLED_US: usize = 200;

pub trait Host {
    fn read(&mut self, register: usize) -> u32;
    fn write(&mut self, register: usize, value: u32);
    /// In microseconds, from any beginning.
    fn time(&mut self) -> usize;
    /// For about a millisecond.
    fn sleep(&mut self);
}

pub struct Card<H> {
    host: H,
    sectors: u64,
    /// From the last error until `start`. There may be another card in the slot by now.
    is_lost: bool,
}

/// Of what a block's CRC becomes with the next byte.
static CRC: [u16; 256] = {
    let mut table = [0; 256];
    let mut i = 0;
    while i < table.len() {
        let mut crc = (i as u16) << 8;
        let mut bit = 0;
        while bit < 8 {
            crc = (crc << 1) ^ if crc >> 15 == 1 { 0x1021 } else { 0 };
            bit += 1;
        }
        table[i] = crc;
        i += 1;
    }
    table
};

#[inline(always)]
fn add_to_crc(crc: u16, byte: u8) -> u16 {
    (crc << 8) ^ CRC[usize::from((crc >> 8) as u8 ^ byte)]
}

fn crc7(bytes: &[u8]) -> u8 {
    let mut crc = 0;
    for byte in bytes {
        for bit in (0..8).rev() {
            let feedback = (byte >> bit ^ crc >> 6) & 1;
            crc = ((crc << 1) & 0x7f) ^ (feedback * 9);
        }
    }
    crc
}

impl<H: Host> Card<H> {
    pub fn new(host: H) -> Self {
        Self {
            host,
            sectors: 0,
            is_lost: true,
        }
    }

    pub fn host(&mut self) -> &mut H {
        &mut self.host
    }

    /// Whether there was an error that three attempts did not get past.
    pub fn is_lost(&self) -> bool {
        self.is_lost
    }

    /// Sets up the card that is in the slot, from whatever state it is in.
    pub fn start(&mut self) -> Result<(), Error> {
        self.is_lost = true;
        self.sectors = 0;
        self.host.write(FMT, BOTH_WAYS);
        self.host.write(SCKDIV, SLOW);
        let started = self.set_up();
        self.host.write(SCKDIV, FAST);
        started?;
        let mut csd = [0; 16];
        self.repeat(|card| card.read_csd(&mut csd))?;
        // The others have less than 4 GB.
        if csd[0] >> 6 != 1 {
            return Err(Error::NoDevice);
        }
        let units = u32::from_be_bytes([0, csd[7] & 0x3f, csd[8], csd[9]]);
        self.sectors = (u64::from(units) + 1) * 1024;
        self.is_lost = false;
        Ok(())
    }

    fn set_up(&mut self) -> Result<(), Error> {
        // At least 74 clocks for a card that has only now got its power, while it is not selected.
        self.host.write(CSMODE, CS_OFF);
        for _ in 0..10 {
            self.exchange(0xff);
        }
        self.host.write(CSMODE, CS_HOLD);
        if !(0..10).any(|_| self.command(0, 0) == 1) {
            return Err(Error::NoDevice);
        }
        // That this knows version 2 of the specification, and the voltage. Another answer is from a card
        // that is too old.
        if self.command(8, 0x1aa) != 1 || self.answer() & 0xfff != 0x1aa {
            return Err(Error::NoDevice);
        }
        // From here on it checks what comes.
        if self.command(59, 1) != 1 {
            return Err(Error::Io);
        }
        let end = self.end(LONGEST_START_MS);
        loop {
            // Which it can also be.
            if self.command(55, 0) <= 1 && self.command(41, 1 << 30) == 0 {
                break;
            }
            if self.host.time() > end {
                return Err(Error::Timeout);
            }
            self.host.sleep();
        }
        if self.command(58, 0) != 0 {
            return Err(Error::Io);
        }
        const ADDRESSED_BY_SECTOR: u32 = 1 << 30;
        if self.answer() & ADDRESSED_BY_SECTOR == 0 {
            return Err(Error::NoDevice);
        }
        Ok(())
    }

    fn read_csd(&mut self, csd: &mut [u8; 16]) -> Result<(), Error> {
        // What may be left of an answer that this did not understand.
        for _ in 0..80 {
            self.exchange(0xff);
        }
        if self.command(9, 0) != 0 {
            return Err(Error::Io);
        }
        self.expect_data(|card| card.exchange(0xff))
            .map_err(|error| match error {
                Error::Media => Error::Io,
                other => other,
            })?;
        let mut crc = 0;
        for byte in csd {
            *byte = self.exchange(0xff);
            crc = add_to_crc(crc, *byte);
        }
        let sent = [self.exchange(0xff), self.exchange(0xff)];
        if sent == crc.to_be_bytes() {
            Ok(())
        } else {
            Err(Error::Io)
        }
    }

    fn end(&mut self, ms: usize) -> usize {
        self.host.time() + ms * 1000
    }

    #[inline(always)]
    fn receive(&mut self) -> u8 {
        loop {
            let data = self.host.read(RXDATA) as i32;
            if data >= 0 {
                return data as u8;
            }
        }
    }

    fn exchange(&mut self, byte: u8) -> u8 {
        self.host.write(TXDATA, byte.into());
        self.receive()
    }

    /// While `IN_FLIGHT` frames are on their way, so that there is always one to go out.
    #[inline(always)]
    fn next(&mut self) -> u8 {
        let byte = self.receive();
        self.host.write(TXDATA, 0xff);
        byte
    }

    /// The first byte of the answer, whose top bit is clear, or 0xff if none came.
    fn command(&mut self, index: u8, argument: u32) -> u8 {
        let [a, b, c, d] = argument.to_be_bytes();
        let frame = [0x40 | index, a, b, c, d];
        self.exchange(0xff);
        for byte in frame {
            self.exchange(byte);
        }
        self.exchange(crc7(&frame) << 1 | 1);
        if index == 12 {
            // This is still of the data that it ends.
            self.exchange(0xff);
        }
        let mut answers = (0..10).map(|_| self.exchange(0xff));
        answers.find(|byte| byte & 0x80 == 0).unwrap_or(0xff)
    }

    /// What follows it, for some commands.
    fn answer(&mut self) -> u32 {
        u32::from_be_bytes([0xff; 4].map(|byte| self.exchange(byte)))
    }

    #[inline(always)]
    fn expect_data(&mut self, mut next: impl FnMut(&mut Self) -> u8) -> Result<(), Error> {
        let end = self.end(LONGEST_READ_MS);
        loop {
            match next(self) {
                START_OF_DATA => return Ok(()),
                0xff if self.host.time() < end => {}
                0xff => return Err(Error::Timeout),
                // Data error token (0x01..=0x0f): card ECC failed, CC error, etc.
                1..=0x0f => return Err(Error::Media),
                _ => return Err(Error::Io),
            }
        }
    }

    fn wait_until_ready(&mut self) -> Result<(), Error> {
        let start = self.host.time();
        while self.exchange(0xff) != 0xff {
            let waited = self.host.time() - start;
            if waited > LONGEST_BUSY_MS * 1000 {
                return Err(Error::Timeout);
            }
            if waited > POLLED_US {
                self.host.sleep();
            }
        }
        Ok(())
    }

    /// Up to three times, but only once if the card does not get ready, as that has taken long enough.
    /// After that nothing works until `start`, unless the card itself answered with a sector error.
    fn repeat(
        &mut self,
        mut what: impl FnMut(&mut Self) -> Result<(), Error>,
    ) -> Result<(), Error> {
        let mut result = Ok(());
        for _ in 0..ATTEMPTS {
            result = what(self);
            match result {
                Ok(()) => return result,
                Err(Error::Timeout) => break,
                Err(_) => {}
            }
        }
        if result != Err(Error::Media) {
            self.is_lost = true;
        }
        result
    }

    fn check(&self, sector: u64, count: usize) -> Result<u32, Error> {
        if self.is_lost {
            return Err(Error::NoDevice);
        }
        let end = sector.checked_add(count as u64);
        if end.is_none_or(|end| end > self.sectors) {
            return Err(Error::OutOfBounds);
        }
        Ok(sector as u32)
    }

    fn read_once(&mut self, sector: u32, data: &mut [Sector]) -> Result<(), Error> {
        self.wait_until_ready()?;
        let mut result = Err(Error::Io);
        if self.command(18, sector) == 0 {
            for _ in 0..IN_FLIGHT {
                self.host.write(TXDATA, 0xff);
            }
            result = data.iter_mut().try_for_each(|data| self.read_sector(data));
            for _ in 0..IN_FLIGHT {
                self.receive();
            }
        }
        // After an error too, as it may go on sending, even if its answer to the command was not good.
        let stopped = self.command(12, 0);
        self.wait_until_ready()?;
        if result == Err(Error::Timeout) {
            return result;
        }
        // The sector behind the last one may be one too many, which it says here.
        if stopped & 0x80 != 0 {
            return Err(Error::Io);
        }
        if result == Err(Error::Media) {
            // Confirm the card still answers and clear any latched R2 error status so a later
            // `flush` (CMD13) does not trip over this read failure.
            let status = [self.command(13, 0), self.exchange(0xff)];
            if status[0] & 0x80 != 0 {
                return Err(Error::Io);
            }
        }
        result
    }

    fn read_sector(&mut self, data: &mut Sector) -> Result<(), Error> {
        self.expect_data(Self::next)?;
        let mut crc = 0;
        for byte in data {
            *byte = self.next();
            crc = add_to_crc(crc, *byte);
        }
        let sent = [self.next(), self.next()];
        if sent == crc.to_be_bytes() {
            Ok(())
        } else {
            Err(Error::Io)
        }
    }

    fn write_once(&mut self, sector: u32, data: &[Sector]) -> Result<(), Error> {
        self.wait_until_ready()?;
        let mut result = Err(Error::Io);
        if self.command(25, sector) == 0 {
            self.exchange(0xff);
            result = data.iter().try_for_each(|data| self.write_sector(data));
        }
        // After an error too, as it may wait for more. To a card that does not, this is nothing.
        self.exchange(NO_MORE_DATA);
        self.exchange(0xff);
        self.wait_until_ready()?;
        result
    }

    fn write_sector(&mut self, data: &Sector) -> Result<(), Error> {
        self.exchange(START_OF_ONE_OF_SEVERAL);
        self.host.write(TXMARK, 1);
        self.host.write(FMT, ONLY_OUT);
        let mut crc = 0;
        for part in data.as_chunks::<IN_FLIGHT>().0 {
            for &byte in part {
                self.host.write(TXDATA, byte.into());
                crc = add_to_crc(crc, byte);
            }
            self.wait_until_sent();
        }
        for byte in crc.to_be_bytes() {
            self.host.write(TXDATA, byte.into());
        }
        self.wait_until_sent();
        self.host.write(FMT, BOTH_WAYS);
        let answer = self.exchange(0xff);
        self.wait_until_ready()?;
        if answer & 0x1f == ACCEPTED {
            Ok(())
        } else {
            Err(Error::Io)
        }
    }

    #[inline(always)]
    fn wait_until_sent(&mut self) {
        while self.host.read(IP) & TX_LOW == 0 {}
    }

    fn flush_once(&mut self) -> Result<(), Error> {
        self.wait_until_ready()?;
        // Two bytes, with whatever went wrong since it was asked last.
        let status = [self.command(13, 0), self.exchange(0xff)];
        if status == [0, 0] {
            Ok(())
        } else {
            Err(Error::Io)
        }
    }
}

const _: () = assert!(SECTOR_SIZE.is_multiple_of(IN_FLIGHT));

impl<H: Host> BlockDevice for Card<H> {
    fn capacity(&self) -> u64 {
        self.sectors
    }

    fn read(&mut self, sector: u64, data: &mut Sector) -> Result<(), Error> {
        self.read_all(sector, core::slice::from_mut(data))
    }

    fn write(&mut self, sector: u64, data: &Sector) -> Result<(), Error> {
        self.write_all(sector, core::slice::from_ref(data))
    }

    fn read_all(&mut self, sector: u64, data: &mut [Sector]) -> Result<(), Error> {
        let sector = self.check(sector, data.len())?;
        self.repeat(|card| card.read_once(sector, data))
    }

    fn write_all(&mut self, sector: u64, data: &[Sector]) -> Result<(), Error> {
        let sector = self.check(sector, data.len())?;
        self.repeat(|card| card.write_once(sector, data))
    }

    /// Whatever was written since the last one may be damaged if this fails, so there is no second
    /// attempt.
    fn flush(&mut self) -> Result<(), Error> {
        self.check(0, 0)?;
        let result = self.flush_once();
        self.is_lost = result.is_err();
        result
    }
}
