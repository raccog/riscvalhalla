//! The board's controller for its microSD card, as rtl/soc/spi.sv has it, and a card behind it like
//! that of rtl/tb/sd_card.h. The registers are SiFive's.
//!
//! A frame takes no time here: it is exchanged as soon as there is room for what comes. So the transmit
//! FIFO only fills when nobody reads the other one.

use std::any::Any;
use std::collections::{BTreeSet, VecDeque};
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::Path;

use crate::bus::{BusError, Device};

const SCKDIV: u64 = 0x00;
const CSDEF: u64 = 0x14;
const CSMODE: u64 = 0x18;
const FMT: u64 = 0x40;
const TXDATA: u64 = 0x48;
const RXDATA: u64 = 0x4c;
const TXMARK: u64 = 0x50;
const RXMARK: u64 = 0x54;
const IE: u64 = 0x70;
const IP: u64 = 0x74;

/// Of txdata when it is full, and of rxdata when it is empty.
const NOT_READY: u32 = 1 << 31;
const DEPTH: usize = 8;
const CS_HOLD: u32 = 2;
const CS_AUTO: u32 = 0;

/// The board's clock, by which `sckdiv` is judged.
const CLOCK: u32 = 48_000_000;

#[derive(Clone, Debug)]
pub struct Spi {
    div: u32,
    inactive_level: bool,
    mode: u32,
    tx_only: bool,
    tx_mark: u32,
    rx_mark: u32,
    enabled: u32,
    tx: VecDeque<u8>,
    rx: VecDeque<u8>,
    card: Option<SdCard>,
}

impl Spi {
    /// Without a card in the slot all that comes is ones.
    pub fn new(card: Option<SdCard>) -> Self {
        Self {
            div: 3,
            inactive_level: true,
            mode: CS_AUTO,
            tx_only: false,
            tx_mark: 0,
            rx_mark: 0,
            enabled: 0,
            tx: VecDeque::new(),
            rx: VecDeque::new(),
            card,
        }
    }

    pub fn card(&self) -> Option<&SdCard> {
        self.card.as_ref()
    }

    pub fn card_mut(&mut self) -> Option<&mut SdCard> {
        self.card.as_mut()
    }

    /// Pulls it out of the slot.
    pub fn take_card(&mut self) -> Option<SdCard> {
        self.card.take()
    }

    /// Puts a card into the slot, as after it has just been inserted and powered on.
    pub fn insert_card(&mut self, mut card: SdCard) {
        card.power_on();
        self.card = Some(card);
    }

    fn pending(&self) -> u32 {
        u32::from(self.tx.len() < self.tx_mark as usize)
            | u32::from(self.rx.len() > self.rx_mark as usize) << 1
    }

    /// The pin is low while the card is to listen.
    fn is_selected(&self, in_a_frame: bool) -> bool {
        let active = self.mode == CS_HOLD || (self.mode == CS_AUTO && in_a_frame);
        self.inactive_level == active
    }

    fn select(&mut self, in_a_frame: bool) {
        let selected = self.is_selected(in_a_frame);
        if let Some(card) = &mut self.card {
            card.select(selected);
        }
    }

    fn exchange(&mut self) {
        while (self.tx_only || self.rx.len() < DEPTH)
            && let Some(byte) = self.tx.pop_front()
        {
            self.select(true);
            let period = 2 * (self.div + 1);
            let answer = self.card.as_mut().map(|card| card.exchange(byte, period));
            self.select(false);
            if !self.tx_only {
                self.rx.push_back(answer.unwrap_or(0xff));
            }
        }
    }
}

impl Device for Spi {
    fn read(&mut self, offset: u64, len: u64) -> Result<u64, BusError> {
        // A narrower read of rxdata would lose a frame.
        if len != 4 || !offset.is_multiple_of(4) {
            return Err(BusError);
        }
        let value = match offset {
            SCKDIV => self.div,
            CSDEF => self.inactive_level.into(),
            CSMODE => self.mode,
            FMT => 8 << 16 | u32::from(self.tx_only) << 3,
            TXDATA if self.tx.len() == DEPTH => NOT_READY,
            RXDATA => {
                let byte = self.rx.pop_front();
                self.exchange();
                byte.map_or(NOT_READY, u32::from)
            }
            TXMARK => self.tx_mark,
            RXMARK => self.rx_mark,
            IE => self.enabled,
            IP => self.pending(),
            _ => 0,
        };
        Ok(value.into())
    }

    fn write(&mut self, offset: u64, len: u64, value: u64) -> Result<(), BusError> {
        if len != 4 || !offset.is_multiple_of(4) {
            return Err(BusError);
        }
        let value = value as u32;
        match offset {
            SCKDIV => self.div = value & 0xfff,
            CSDEF => self.inactive_level = value & 1 != 0,
            CSMODE => self.mode = value & 3,
            FMT => self.tx_only = value >> 3 & 1 != 0,
            TXDATA if self.tx.len() < DEPTH => self.tx.push_back(value as u8),
            TXMARK => self.tx_mark = value & 7,
            RXMARK => self.rx_mark = value & 7,
            IE => self.enabled = value & 3,
            _ => {}
        }
        self.select(false);
        self.exchange();
        Ok(())
    }

    fn reset(&mut self) {
        let mut card = self.card.take();
        if let Some(card) = &mut card {
            card.power_on();
        }
        *self = Self::new(card);
    }

    fn irq_pending(&self) -> bool {
        self.enabled & self.pending() != 0
    }

    fn irq_changes_by_access_only(&self) -> bool {
        true
    }

    fn copy(&self) -> Option<Box<dyn Device>> {
        let in_a_file = |card: &SdCard| matches!(card.contents, Contents::File(_));
        if self.card.as_ref().is_some_and(in_a_file) {
            return None;
        }
        Some(Box::new(self.clone()))
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

#[derive(Debug)]
enum Contents {
    File(File),
    Memory(Vec<u8>),
}

impl Contents {
    /// What is behind the end reads zero.
    fn read(&mut self, at: u64, sector: &mut [u8; SECTOR]) -> io::Result<()> {
        match self {
            Self::File(file) => {
                file.seek(SeekFrom::Start(at))?;
                let mut data = Vec::new();
                file.take(SECTOR as u64).read_to_end(&mut data)?;
                sector[..data.len()].copy_from_slice(&data);
            }
            Self::Memory(all) => {
                let from = all.get(at as usize..).unwrap_or_default();
                let count = from.len().min(SECTOR);
                sector[..count].copy_from_slice(&from[..count]);
            }
        }
        Ok(())
    }

    fn write(&mut self, at: u64, sector: &[u8]) -> io::Result<()> {
        match self {
            Self::File(file) => {
                file.seek(SeekFrom::Start(at))?;
                file.write_all(sector)?;
            }
            Self::Memory(all) => {
                let at = at as usize;
                all.resize(all.len().max(at + SECTOR), 0);
                all[at..at + SECTOR].copy_from_slice(sector);
            }
        }
        Ok(())
    }
}

impl Clone for Contents {
    fn clone(&self) -> Self {
        match self {
            // `Spi::copy` does not get here.
            Self::File(_) => panic!("a card in a file cannot be copied"),
            Self::Memory(all) => Self::Memory(all.clone()),
        }
    }
}

const SECTOR: usize = 512;
/// A card's size is in units of 1,024 sectors.
const UNIT: u64 = 1024 * SECTOR as u64;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Mode {
    Command,
    Token,
    Data,
}

/// An SDHC card that speaks SPI. It is stricter than cards are: whatever the specification forbids ends
/// the simulation, so that a driver that works here has a chance on a real one. It checks the CRCs of
/// commands before it is told to as well.
#[derive(Clone, Debug)]
pub struct SdCard {
    contents: Contents,
    units: u64,
    random: u64,
    pub sectors_read: u64,
    pub sectors_written: u64,
    /// Sectors whose reads fail with a Card ECC Failed data error token until overwritten.
    unreadable: BTreeSet<u64>,
    ecc_error: bool,

    selected: bool,
    clocks: u32,
    spi: bool,
    ready: bool,
    checks_crc: bool,
    /// After CMD55, the next command is of the other set.
    app: bool,
    polls: u32,
    mode: Mode,
    last_command: Option<u8>,
    reading: bool,
    multiple: bool,
    sector: u64,
    /// For how many more bytes it is busy.
    busy: u32,
    input: Vec<u8>,
    output: VecDeque<u8>,
    next: u8,
}

fn crc7(data: &[u8]) -> u8 {
    let mut crc = 0;
    for byte in data {
        for bit in (0..8).rev() {
            let feedback = byte >> bit & 1 ^ crc >> 6 & 1;
            crc = ((crc << 1) & 0x7f) ^ (feedback * 9);
        }
    }
    crc
}

fn crc16(data: &[u8]) -> u16 {
    let mut crc = 0_u16;
    for &byte in data {
        crc ^= u16::from(byte) << 8;
        for _ in 0..8 {
            let feedback = crc >> 15;
            crc = (crc << 1) ^ (feedback * 0x1021);
        }
    }
    crc
}

impl SdCard {
    /// Each sector that is written goes into the file at once.
    pub fn open(path: impl AsRef<Path>) -> io::Result<Self> {
        let file = File::options().read(true).write(true).open(path)?;
        let size = file.metadata()?.len();
        Ok(Self::with_contents(Contents::File(file), size))
    }

    pub fn in_memory(bytes: Vec<u8>) -> Self {
        let size = bytes.len() as u64;
        Self::with_contents(Contents::Memory(bytes), size)
    }

    /// What is on one that is `in_memory`.
    pub fn into_bytes(self) -> Option<Vec<u8>> {
        match self.contents {
            Contents::File(_) => None,
            Contents::Memory(all) => Some(all),
        }
    }

    /// Marks a sector unreadable (Card ECC Failed) until it is overwritten.
    pub fn mark_unreadable(&mut self, sector: u64) {
        self.unreadable.insert(sector);
    }

    pub fn is_unreadable(&self, sector: u64) -> bool {
        self.unreadable.contains(&sector)
    }

    fn with_contents(contents: Contents, size: u64) -> Self {
        Self {
            contents,
            units: size.div_ceil(UNIT).max(1),
            random: 0x9e37_79b9_7f4a_7c15,
            sectors_read: 0,
            sectors_written: 0,
            unreadable: BTreeSet::new(),
            ecc_error: false,
            selected: false,
            clocks: 0,
            spi: false,
            ready: false,
            checks_crc: false,
            app: false,
            polls: 0,
            mode: Mode::Command,
            last_command: None,
            reading: false,
            multiple: false,
            sector: 0,
            busy: 0,
            input: Vec::new(),
            output: VecDeque::new(),
            next: 0xff,
        }
    }

    fn power_on(&mut self) {
        let contents = std::mem::replace(&mut self.contents, Contents::Memory(Vec::new()));
        let unreadable = std::mem::take(&mut self.unreadable);
        *self = Self {
            units: self.units,
            random: self.random,
            sectors_read: self.sectors_read,
            sectors_written: self.sectors_written,
            unreadable,
            ..Self::with_contents(contents, 0)
        };
    }

    fn fail(&self, what: &str) -> ! {
        let after = self.last_command;
        panic!("SD card: {what}, after command {after:?}")
    }

    fn chance(&mut self, low: u32, high: u32) -> u32 {
        self.random ^= self.random << 13;
        self.random ^= self.random >> 7;
        self.random ^= self.random << 17;
        low + (self.random >> 32) as u32 % (high - low + 1)
    }

    fn select(&mut self, selected: bool) {
        if selected == self.selected {
            return;
        }
        self.selected = selected;
        if selected {
            self.next = self.next_byte();
        } else if !self.reading {
            self.output.clear();
        }
    }

    /// The answer to a byte can only begin with the next one. The period is in clocks of the board.
    fn exchange(&mut self, byte: u8, period: u32) -> u8 {
        let fastest = if self.ready { 25_000_000 } else { 400_000 };
        if CLOCK > period * fastest {
            self.fail("SCK is too fast");
        }
        self.clocks = self.clocks.saturating_add(8);
        if !self.selected {
            return 0xff;
        }
        let answer = self.next;
        self.take(byte);
        self.next = self.next_byte();
        answer
    }

    fn wait(&mut self, low: u32, high: u32) {
        let count = self.chance(low, high) as usize;
        self.output.extend([0xff].repeat(count));
    }

    fn send_block(&mut self, data: &[u8]) {
        self.wait(1, 40);
        self.output.push_back(0xfe);
        self.output.extend(data);
        self.output.extend(crc16(data).to_be_bytes());
    }

    fn sectors(&self) -> u64 {
        self.units * UNIT / SECTOR as u64
    }

    fn send_sector(&mut self) {
        if self.sector >= self.sectors() {
            self.wait(3, 3);
            // Out of range.
            self.output.push_back(0x08);
            self.reading = false;
            return;
        }
        if self.unreadable.contains(&self.sector) {
            self.wait(1, 8);
            // Data error token: Card ECC failed (bit 2).
            self.output.push_back(0x04);
            self.ecc_error = true;
            self.reading = false;
            return;
        }
        let mut data = [0; SECTOR];
        let at = self.sector * SECTOR as u64;
        if let Err(error) = self.contents.read(at, &mut data) {
            self.fail(&format!("its file cannot be read: {error}"));
        }
        self.sector += 1;
        self.sectors_read += 1;
        self.send_block(&data);
    }

    fn next_byte(&mut self) -> u8 {
        if self.output.is_empty() && self.reading {
            self.send_sector();
        }
        if let Some(byte) = self.output.pop_front() {
            return byte;
        }
        if self.busy > 0 {
            self.busy -= 1;
            return 0;
        }
        0xff
    }

    fn take(&mut self, byte: u8) {
        match self.mode {
            Mode::Command => self.take_command(byte),
            Mode::Token => {
                if byte == 0xff {
                    return;
                }
                if self.busy > 0 || !self.output.is_empty() {
                    self.fail("data while it is busy");
                }
                if self.multiple && byte == 0xfd {
                    self.mode = Mode::Command;
                    self.output.push_back(0xff);
                    self.busy = self.chance(1, 60);
                    return;
                }
                if byte != if self.multiple { 0xfc } else { 0xfe } {
                    self.fail("a wrong token before data");
                }
                self.mode = Mode::Data;
            }
            Mode::Data => {
                self.input.push(byte);
                if self.input.len() == SECTOR + 2 {
                    self.take_sector();
                }
            }
        }
    }

    fn take_sector(&mut self) {
        let input = std::mem::take(&mut self.input);
        let (data, crc) = input.split_at(SECTOR);
        let answer = if self.checks_crc && crc != crc16(data).to_be_bytes() {
            0xeb
        } else if self.sector >= self.sectors() {
            0xed
        } else {
            if let Err(error) = self.contents.write(self.sector * SECTOR as u64, data) {
                self.fail(&format!("its file cannot be written: {error}"));
            }
            self.unreadable.remove(&self.sector);
            self.sector += 1;
            self.sectors_written += 1;
            0xe5
        };
        self.output.push_back(answer);
        self.busy = self.chance(1, 60);
        self.mode = if self.multiple {
            Mode::Token
        } else {
            Mode::Command
        };
    }

    fn take_command(&mut self, byte: u8) {
        if self.input.is_empty() {
            // The end of data that it refused to take is nothing to it.
            if byte == 0xff || byte == 0xfd {
                return;
            }
            if byte & 0xc0 != 0x40 {
                self.fail("not a command");
            }
            if self.busy > 0 {
                self.fail("a command while it is busy");
            }
            if !self.output.is_empty() && !self.reading {
                self.fail("a command before the answer's end");
            }
        }
        self.input.push(byte);
        if self.input.len() < 6 {
            return;
        }
        let input = std::mem::take(&mut self.input);
        if byte != crc7(&input[..5]) << 1 | 1 {
            self.fail("a command's CRC is wrong");
        }
        let argument = u32::from_be_bytes(input[1..5].try_into().unwrap());
        self.command(input[0] & 0x3f, argument);
    }

    fn command(&mut self, index: u8, argument: u32) {
        let app = std::mem::take(&mut self.app);
        self.last_command = Some(index);
        if !self.spi {
            if index != 0 {
                self.fail("a command before CMD0");
            }
            if self.clocks < 74 + 48 {
                self.fail("fewer than 74 clocks before CMD0");
            }
        }
        if self.reading && index != 12 {
            self.fail("a command during a read of several blocks");
        }
        self.output.clear();
        if index == 12 {
            // What was on its way.
            let rest = self.chance(0, 255) as u8;
            self.output.push_back(rest);
        }
        self.wait(1, 8);
        let idle = u8::from(!self.ready);
        if app && self.app_command(index, argument, idle) {
            return;
        }
        match index {
            0 => {
                self.spi = true;
                self.ready = false;
                self.polls = 0;
                self.checks_crc = false;
                self.output.push_back(1);
            }
            8 => {
                let [_, _, volts, pattern] = argument.to_be_bytes();
                self.output.extend([idle, 0, 0, volts & 0xf, pattern]);
            }
            55 => {
                self.app = true;
                self.output.push_back(idle);
            }
            58 => {
                let ready = if self.ready { 0xc0 } else { 0 };
                self.output.extend([idle, ready, 0xff, 0x80, 0]);
            }
            59 => {
                self.checks_crc = argument & 1 != 0;
                self.output.push_back(idle);
            }
            // Illegal before it is ready.
            _ if !self.ready => self.output.push_back(5),
            6 => {
                self.output.push_back(0);
                self.send_block(&[0; 64]);
            }
            9 => {
                let mut csd = [
                    0x40, 0x0e, 0, 0x32, 0x5b, 0x59, 0, 0, 0, 0, 0x7f, 0x80, 0x0a, 0x40, 0, 0,
                ];
                csd[7..10].copy_from_slice(&(self.units as u32 - 1).to_be_bytes()[1..]);
                csd[15] = crc7(&csd[..15]) << 1 | 1;
                self.output.push_back(0);
                self.send_block(&csd);
            }
            10 => {
                let mut cid = *b"\x7fRVMODEL\x10\x01\x02\x03\x04\x01\x9c\x00";
                cid[15] = crc7(&cid[..15]) << 1 | 1;
                self.output.push_back(0);
                self.send_block(&cid);
            }
            12 => {
                self.reading = false;
                self.busy = self.chance(0, 6);
                self.output.push_back(0);
            }
            13 => {
                // R2 byte 2 bit 5: CARD_ECC_FAILED (clear on read).
                let status2 = if std::mem::take(&mut self.ecc_error) {
                    0x20
                } else {
                    0
                };
                self.output.extend([0, status2]);
            }
            16 => self
                .output
                .push_back(if argument == 512 { 0 } else { 0x40 }),
            17 | 18 | 24 | 25 => {
                self.sector = argument.into();
                if self.sector >= self.sectors() {
                    self.output.push_back(0x40);
                    return;
                }
                self.output.push_back(0);
                self.multiple = matches!(index, 18 | 25);
                match index {
                    17 => self.send_sector(),
                    18 => self.reading = true,
                    _ => self.mode = Mode::Token,
                }
            }
            _ => self.output.push_back(4),
        }
    }

    /// Returns false if it is not in that set.
    fn app_command(&mut self, index: u8, argument: u32, idle: u8) -> bool {
        match index {
            13 => {
                self.output.extend([idle, 0]);
                self.send_block(&[0; 64]);
            }
            23 | 42 => self.output.push_back(idle),
            41 => {
                // To a host that does not say that it knows SDHC, it is never ready.
                if !self.ready && argument >> 30 & 1 != 0 {
                    self.polls += 1;
                    self.ready = self.polls > 5;
                }
                self.output.push_back(u8::from(!self.ready));
            }
            51 => {
                // SD 3.0, with 1 and 4 data lines.
                self.output.push_back(idle);
                self.send_block(&[2, 0x35, 0x80, 0, 0, 0, 0, 0]);
            }
            _ => return false,
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    impl Spi {
        fn send(&mut self, byte: u8) -> u8 {
            self.write(TXDATA, 4, byte.into()).unwrap();
            self.read(RXDATA, 4).unwrap().try_into().unwrap()
        }

        fn ask(&mut self, index: u8, argument: u32) -> u8 {
            let mut frame = vec![0x40 | index];
            frame.extend(argument.to_be_bytes());
            frame.push(crc7(&frame) << 1 | 1);
            self.send(0xff);
            for byte in frame {
                self.send(byte);
            }
            if index == 12 {
                self.send(0xff);
            }
            let mut answers = (0..10).map(|_| self.send(0xff));
            answers.find(|answer| answer & 0x80 == 0).unwrap_or(0xff)
        }

        fn start(&mut self) {
            self.write(SCKDIV, 4, 59).unwrap();
            self.write(CSMODE, 4, 3).unwrap();
            for _ in 0..10 {
                self.send(0xff);
            }
            self.write(CSMODE, 4, CS_HOLD.into()).unwrap();
            assert_eq!(self.ask(0, 0), 1);
            assert_eq!(self.ask(59, 1), 1);
            while self.ask(55, 0) > 1 || self.ask(41, 1 << 30) != 0 {}
            self.write(SCKDIV, 4, 0).unwrap();
        }

        fn wait_while(&mut self, byte: u8) -> u8 {
            loop {
                let answer = self.send(0xff);
                if answer != byte {
                    return answer;
                }
            }
        }

        fn receive(&mut self) -> Vec<u8> {
            assert_eq!(self.wait_while(0xff), 0xfe);
            let data: Vec<_> = (0..SECTOR).map(|_| self.send(0xff)).collect();
            let crc = [self.send(0xff), self.send(0xff)];
            assert_eq!(crc, crc16(&data).to_be_bytes());
            data
        }

        fn send_data(&mut self, token: u8, data: &[u8], crc: u16) -> u8 {
            self.send(token);
            for &byte in data.iter().chain(&crc.to_be_bytes()) {
                self.send(byte);
            }
            let answer = self.send(0xff) & 0x1f;
            self.wait_while(0);
            answer
        }
    }

    #[test]
    fn a_card_in_a_file_keeps_what_is_written() {
        let path = std::env::temp_dir().join(format!("rvh-card-{}", std::process::id()));
        std::fs::write(&path, vec![7; 3 * SECTOR + 1]).unwrap();
        let mut spi = Spi::new(Some(SdCard::open(&path).unwrap()));
        spi.start();
        assert_eq!(spi.ask(17, 1), 0);
        assert_eq!(spi.receive(), [7; SECTOR]);
        // Sixteen sectors have not been written yet, and are there.
        assert_eq!(spi.ask(18, 3), 0);
        assert_eq!(spi.receive()[..2], [7, 0]);
        assert_eq!(spi.receive(), [0; SECTOR]);
        assert_eq!(spi.ask(12, 0), 0);
        spi.wait_while(0);

        let data: Vec<_> = (0..SECTOR).map(|i| i as u8).collect();
        assert_eq!(spi.ask(24, 9), 0);
        assert_eq!(spi.send_data(0xfe, &data, 1), 0xb);
        assert_eq!(spi.ask(25, 9), 0);
        for _ in 0..2 {
            assert_eq!(spi.send_data(0xfc, &data, crc16(&data)), 5);
        }
        spi.send(0xfd);
        spi.send(0xff);
        spi.wait_while(0);
        let file = std::fs::read(&path).unwrap();
        assert_eq!(file.len(), 11 * SECTOR);
        assert_eq!(file[9 * SECTOR..], [&data[..], &data[..]].concat());
        assert_eq!(spi.card().unwrap().sectors_written, 2);

        // The first sector behind its end.
        assert_eq!(spi.ask(17, 1024), 0x40);
        assert!(spi.copy().is_none());
        spi.reset();
        spi.start();
        assert_eq!(spi.ask(17, 9), 0);
        assert_eq!(spi.receive(), data);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn an_empty_slot_reads_ones() {
        let mut spi = Spi::new(None);
        spi.write(CSMODE, 4, CS_HOLD.into()).unwrap();
        assert_eq!(spi.ask(0, 0), 0xff);
        assert!(spi.copy().is_some());
    }

    #[test]
    fn the_fifos_lose_nothing() {
        let mut spi = Spi::new(None);
        assert_eq!(spi.read(RXDATA, 4), Ok(NOT_READY.into()));
        assert!(spi.read(RXDATA, 1).is_err());
        spi.write(RXMARK, 4, 7).unwrap();
        spi.write(IE, 4, 2).unwrap();
        for _ in 0..2 * DEPTH {
            assert_eq!(spi.read(TXDATA, 4), Ok(0));
            spi.write(TXDATA, 4, 0).unwrap();
        }
        assert_eq!(spi.read(TXDATA, 4), Ok(NOT_READY.into()));
        spi.write(TXDATA, 4, 0).unwrap();
        assert!(spi.irq_pending());
        for _ in 0..2 * DEPTH {
            assert_eq!(spi.read(RXDATA, 4), Ok(0xff));
        }
        assert_eq!(spi.read(RXDATA, 4), Ok(NOT_READY.into()));
        assert!(!spi.irq_pending());
        // Those that go out only leave nothing.
        spi.write(FMT, 4, 8).unwrap();
        spi.write(TXDATA, 4, 0).unwrap();
        assert_eq!(spi.read(RXDATA, 4), Ok(NOT_READY.into()));
    }

    #[test]
    #[should_panic = "SCK is too fast"]
    fn a_new_card_is_slow() {
        Spi::new(Some(SdCard::in_memory(Vec::new()))).send(0xff);
    }

    #[test]
    #[should_panic = "fewer than 74 clocks"]
    fn it_needs_clocks_first() {
        let mut spi = Spi::new(Some(SdCard::in_memory(Vec::new())));
        spi.write(SCKDIV, 4, 59).unwrap();
        spi.write(CSMODE, 4, CS_HOLD.into()).unwrap();
        spi.ask(0, 0);
    }

    #[test]
    #[should_panic = "a command while it is busy"]
    fn it_is_busy_after_a_write() {
        let mut spi = Spi::new(Some(SdCard::in_memory(Vec::new())));
        spi.start();
        spi.card.as_mut().unwrap().busy = 100;
        spi.ask(13, 0);
    }
}
