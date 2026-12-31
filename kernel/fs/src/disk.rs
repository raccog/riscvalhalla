//! The on-disk format. Block zero holds the volume header and a two-slot redo log for up to two sectors.
//! Each group of 512 blocks buys one block of 32 inodes, up to 16,384 on a GiB.
//! The root is implicit. Each other name belongs to exactly one inode, so even a move
//! across directories changes just one sector, or two if it replaces a file. Free space is reconstructed on mount.

use alloc::{string::String, vec::Vec};
use block::{BlockDevice, SECTOR_SIZE, Sector};

use super::{BLOCK_SIZE, Error, Inode, Kind, Result};

pub(super) const DIRECT: usize = 12;
pub(super) const SECTORS: u64 = (BLOCK_SIZE / SECTOR_SIZE) as u64;
pub(super) const RECORD: usize = 128;
pub(super) const PER_SECTOR: u32 = (SECTOR_SIZE / RECORD) as u32;
pub(super) const NAME: usize = 56;
const MAGIC: &[u8; 8] = b"RVHFS002";
const IDLE: &[u8; 8] = b"RVHIDLE2";
const INTENT: &[u8; 8] = b"RVHREDO2";
/// Even sequence numbers record a completed commit (`IDLE_LOG`), odd ones an intent (`INTENT_LOG`).
/// Every transition writes only the older slot, so at least one slot stays cleanly flushed across
/// any single power cut.
const IDLE_LOG: u64 = 1;
const INTENT_LOG: u64 = 2;
/// One for each sector that a change can have.
const COPIES: core::ops::Range<u64> = 3..5;

pub(super) type Block = [u8; BLOCK_SIZE];

fn get(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap())
}

fn put(bytes: &mut [u8], at: usize, number: u32) {
    bytes[at..at + 4].copy_from_slice(&number.to_le_bytes());
}

fn get64(bytes: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap())
}

fn put64(bytes: &mut [u8], at: usize, number: u64) {
    bytes[at..at + 8].copy_from_slice(&number.to_le_bytes());
}

// CRC-32 of the metadata. Zero records are free inodes.
fn checksum(bytes: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &byte in bytes {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xedb88320 & 0u32.wrapping_sub(crc & 1));
        }
    }
    !crc
}

fn seal(bytes: &mut [u8]) {
    let at = bytes.len() - 4;
    put(bytes, at, checksum(&bytes[..at]));
}

fn verify(bytes: &[u8]) -> Result<()> {
    let at = bytes.len() - 4;
    if get(bytes, at) != checksum(&bytes[..at]) {
        return Err(Error::Corrupt);
    }
    Ok(())
}

fn idle_record(seq: u64) -> Sector {
    let mut sector = [0; SECTOR_SIZE];
    sector[..8].copy_from_slice(IDLE);
    put64(&mut sector, 8, seq);
    seal(&mut sector);
    sector
}

enum LogSlot {
    /// A valid record with the expected tag and sequence parity.
    Valid(u64, Sector),
    /// All zeroes (initial state of `INTENT_LOG`, or after healing it).
    Empty,
    /// Torn bytes (bad checksum) or an unreadable sector (`media = true`, from `block::Error::Media`).
    Damaged { media: bool },
    /// Valid checksum, but wrong tag or wrong sequence parity.
    Invalid,
}

pub(super) struct Disk<D> {
    pub device: D,
    pub blocks: u32,
    pub first_data: u32,
    /// The even sequence number of the last completed commit.
    seq: u64,
    // After a failed commit the on-disk state may already be newer than memory.
    pub pending: bool,
}

impl<D: BlockDevice> Disk<D> {
    pub fn new(device: D) -> Result<Self> {
        let sectors = device.capacity();
        let blocks = sectors / SECTORS;
        if !sectors.is_multiple_of(SECTORS) || !(3..=super::MAX_BLOCKS as u64).contains(&blocks) {
            return Err(Error::InvalidSize);
        }
        let blocks = blocks as u32;
        Ok(Self {
            device,
            blocks,
            first_data: 1 + blocks.div_ceil(512),
            seq: 0,
            pending: false,
        })
    }

    pub fn table(&self) -> core::ops::Range<u64> {
        SECTORS..u64::from(self.first_data) * SECTORS
    }

    pub fn format(&mut self) -> Result<()> {
        let empty = [0; SECTOR_SIZE];
        self.device.write(0, &empty)?;
        self.device.flush()?;
        self.device.write(IDLE_LOG, &idle_record(0))?;
        self.device.write(INTENT_LOG, &empty)?;
        for sector in self.table() {
            self.device.write(sector, &empty)?;
        }
        self.device.flush()?;
        let mut header = empty;
        header[..8].copy_from_slice(MAGIC);
        put(&mut header, 8, self.blocks);
        seal(&mut header);
        self.device.write(0, &header)?;
        self.device.flush()?;
        self.seq = 0;
        Ok(())
    }

    fn read_slot(&mut self, sector: u64, tag: &[u8; 8], odd: bool) -> Result<LogSlot> {
        let mut data = [0; SECTOR_SIZE];
        match self.device.read(sector, &mut data) {
            Ok(()) => {}
            Err(block::Error::Media) => return Ok(LogSlot::Damaged { media: true }),
            Err(error) => return Err(Error::Device(error)),
        }
        if data == [0; SECTOR_SIZE] {
            return Ok(LogSlot::Empty);
        }
        if verify(&data).is_err() {
            return Ok(LogSlot::Damaged { media: false });
        }
        let seq = get64(&data, 8);
        if &data[..8] != tag || (seq % 2 == 1) != odd {
            return Ok(LogSlot::Invalid);
        }
        Ok(LogSlot::Valid(seq, data))
    }

    pub fn recover(&mut self) -> Result<()> {
        let mut header = [0; SECTOR_SIZE];
        self.device.read(0, &mut header)?;
        if &header[..8] != MAGIC {
            return Err(Error::BadFormat);
        }
        verify(&header)?;
        if get(&header, 8) != self.blocks {
            return Err(Error::InvalidSize);
        }
        let idle = self.read_slot(IDLE_LOG, IDLE, false)?;
        let intent = self.read_slot(INTENT_LOG, INTENT, true)?;
        match (idle, intent) {
            (LogSlot::Valid(idle_seq, _), LogSlot::Valid(intent_seq, data)) => {
                if intent_seq == idle_seq.wrapping_add(1) && intent_seq > idle_seq {
                    self.replay(&data, intent_seq)
                } else if idle_seq == intent_seq.wrapping_add(1) && idle_seq > intent_seq {
                    self.seq = idle_seq;
                    Ok(())
                } else {
                    Err(Error::Corrupt)
                }
            }
            (LogSlot::Valid(idle_seq, _), LogSlot::Empty) => {
                self.seq = idle_seq;
                Ok(())
            }
            (LogSlot::Valid(idle_seq, _), LogSlot::Damaged { .. }) => {
                // Power cut while writing `INTENT_LOG`, before `apply` touched the inode table.
                // Overwrite `INTENT_LOG` so an ECC-unreadable sector is healed before future mounts.
                self.device.write(INTENT_LOG, &[0; SECTOR_SIZE])?;
                self.device.flush()?;
                self.seq = idle_seq;
                Ok(())
            }
            (LogSlot::Empty | LogSlot::Damaged { .. }, LogSlot::Valid(intent_seq, data)) => {
                // Power cut while writing `IDLE_LOG`, after `apply` wrote the inode table.
                // Replaying the intent is idempotent and overwrites `IDLE_LOG` to heal it.
                self.replay(&data, intent_seq)
            }
            (LogSlot::Invalid, _) | (_, LogSlot::Invalid) => Err(Error::Corrupt),
            (LogSlot::Damaged { media: true }, _) | (_, LogSlot::Damaged { media: true }) => {
                Err(Error::Device(block::Error::Media))
            }
            _ => Err(Error::Corrupt),
        }
    }

    fn replay(&mut self, intent: &Sector, intent_seq: u64) -> Result<()> {
        let next_idle = intent_seq.checked_add(1).ok_or(Error::Corrupt)?;
        let mut sectors = Vec::new();
        for (at, copy) in (16..).step_by(8).zip(COPIES) {
            let home = u64::from(get(intent, at));
            // Single-sector commits leave the second entry zeroed.
            if home == 0 && !sectors.is_empty() {
                break;
            }
            let mut data = [0; SECTOR_SIZE];
            self.device.read(copy, &mut data)?;
            if !self.table().contains(&home) || checksum(&data) != get(intent, at + 4) {
                return Err(Error::Corrupt);
            }
            sectors.push((home, data));
        }
        self.apply(&sectors, next_idle)
    }

    /// Publish a single change, of one inode or two. All new data and the complete replacement
    /// sectors must reach the disk before the intent. A reset after that may replay it any number
    /// of times.
    pub fn commit(&mut self, changes: &[(u32, Option<&Inode>)]) -> Result<()> {
        let mut sectors: Vec<(u64, Sector)> = Vec::new();
        for &(id, inode) in changes {
            let home = SECTORS + u64::from((id - 1) / PER_SECTOR);
            let offset = ((id - 1) % PER_SECTOR) as usize * RECORD;
            let at = match sectors.iter().position(|&(other, _)| other == home) {
                Some(at) => at,
                None => {
                    let mut data = [0; SECTOR_SIZE];
                    self.device.read(home, &mut data)?;
                    sectors.push((home, data));
                    sectors.len() - 1
                }
            };
            let record = &mut sectors[at].1[offset..offset + RECORD];
            record.fill(0);
            if let Some(node) = inode {
                node.encode(record);
            }
        }
        let intent_seq = self.seq.checked_add(1).ok_or(Error::Corrupt)?;
        let next_idle = intent_seq.checked_add(1).ok_or(Error::Corrupt)?;
        let mut intent = [0; SECTOR_SIZE];
        intent[..8].copy_from_slice(INTENT);
        put64(&mut intent, 8, intent_seq);
        for (i, (home, data)) in sectors.iter().enumerate() {
            self.device.write(COPIES.start + i as u64, data)?;
            put(&mut intent, 16 + 8 * i, *home as u32);
            put(&mut intent, 20 + 8 * i, checksum(data));
        }
        self.device.flush()?;
        seal(&mut intent);
        self.pending = true;
        self.device.write(INTENT_LOG, &intent)?;
        self.device.flush()?;
        self.apply(&sectors, next_idle)?;
        self.pending = false;
        Ok(())
    }

    fn apply(&mut self, sectors: &[(u64, Sector)], next_idle: u64) -> Result<()> {
        for (home, data) in sectors {
            self.device.write(*home, data)?;
        }
        self.device.flush()?;
        self.device.write(IDLE_LOG, &idle_record(next_idle))?;
        self.device.flush()?;
        self.seq = next_idle;
        Ok(())
    }

    pub fn read(&mut self, block: u32, bytes: &mut Block) -> Result<()> {
        let sectors = bytes.as_chunks_mut().0;
        Ok(self.device.read_all(u64::from(block) * SECTORS, sectors)?)
    }

    pub fn write(&mut self, block: u32, bytes: &Block) -> Result<()> {
        let sectors = bytes.as_chunks().0;
        Ok(self.device.write_all(u64::from(block) * SECTORS, sectors)?)
    }
}

impl Inode {
    pub(super) fn indirect_bytes(&self) -> Block {
        let mut bytes = [0; BLOCK_SIZE];
        for (i, &block) in self.blocks.iter().skip(DIRECT).enumerate() {
            put(&mut bytes, i * 4, block);
        }
        bytes
    }

    fn encode(&self, bytes: &mut [u8]) {
        put(bytes, 0, self.parent);
        put(bytes, 4, self.size as u32);
        for (i, &block) in self.blocks.iter().take(DIRECT).enumerate() {
            put(bytes, 8 + 4 * i, block);
        }
        if let Some(block) = self.indirect {
            put(bytes, 56, block);
            // A truncate can keep the pointer block, even on a full disk. Only the
            // prefix still in use belongs to the file.
            let len = (self.blocks.len() - DIRECT) * 4;
            put(bytes, 60, checksum(&self.indirect_bytes()[..len]));
        }
        bytes[64] = match self.kind {
            Kind::File => 1,
            Kind::Directory => 2,
        };
        bytes[65] = self.name.len() as u8;
        bytes[68..68 + self.name.len()].copy_from_slice(self.name.as_bytes());
        seal(bytes);
    }

    pub(super) fn decode<D: BlockDevice>(disk: &mut Disk<D>, bytes: &[u8]) -> Result<Self> {
        verify(bytes)?;
        let size = get(bytes, 4) as usize;
        let kind = match bytes[64] {
            1 if size <= super::MAX_FILE_SIZE => Kind::File,
            2 if size == 0 => Kind::Directory,
            _ => return Err(Error::Corrupt),
        };
        let len = bytes[65] as usize;
        if len > NAME {
            return Err(Error::Corrupt);
        }
        let name = core::str::from_utf8(&bytes[68..68 + len]).map_err(|_| Error::Corrupt)?;
        if !super::valid_name(name) {
            return Err(Error::Corrupt);
        }
        let count = size.div_ceil(BLOCK_SIZE);
        let mut blocks = Vec::with_capacity(count);
        for i in 0..count.min(DIRECT) {
            blocks.push(get(bytes, 8 + i * 4));
        }
        let indirect = if count > DIRECT {
            let block = get(bytes, 56);
            if !(disk.first_data..disk.blocks).contains(&block) {
                return Err(Error::Corrupt);
            }
            let mut pointers = [0; BLOCK_SIZE];
            disk.read(block, &mut pointers)?;
            if checksum(&pointers[..(count - DIRECT) * 4]) != get(bytes, 60) {
                return Err(Error::Corrupt);
            }
            for i in 0..count - DIRECT {
                blocks.push(get(&pointers, i * 4));
            }
            Some(block)
        } else {
            None
        };
        Ok(Self {
            parent: get(bytes, 0),
            name: String::from(name),
            kind,
            size,
            blocks,
            indirect,
        })
    }
}

#[cfg(test)]
mod tests;
