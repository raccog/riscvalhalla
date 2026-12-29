//! The on-disk format. Block zero holds the volume header and a redo log for up to two sectors.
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
const MAGIC: &[u8; 8] = b"RVHFS001";
const INTENT: &[u8; 8] = b"RVHREDO1";
const LOG: u64 = 1;
/// One for each sector that a change can have.
const COPIES: core::ops::Range<u64> = 2..4;

pub(super) type Block = [u8; BLOCK_SIZE];

fn get(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap())
}

fn put(bytes: &mut [u8], at: usize, number: u32) {
    bytes[at..at + 4].copy_from_slice(&number.to_le_bytes());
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

pub(super) struct Disk<D> {
    pub device: D,
    pub blocks: u32,
    pub first_data: u32,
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
        self.device.write(LOG, &empty)?;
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
        Ok(())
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
        self.device.read(LOG, &mut header)?;
        if header == [0; SECTOR_SIZE] {
            return Ok(());
        }
        // SD cards do not promise that a sector is written wholly or not at all. A log that power loss
        // cut in half is from before the change began, or from after it was made: in between, nothing
        // is written to it. So the volume is good without it.
        if verify(&header).is_err() {
            return Ok(());
        }
        if &header[..8] != INTENT {
            return Err(Error::Corrupt);
        }
        let mut sectors = Vec::new();
        for (at, copy) in (8..).step_by(8).zip(COPIES) {
            let home = u64::from(get(&header, at));
            // Older logs have only one, with zeroes behind it.
            if home == 0 && !sectors.is_empty() {
                break;
            }
            let mut data = [0; SECTOR_SIZE];
            self.device.read(copy, &mut data)?;
            if !self.table().contains(&home) || checksum(&data) != get(&header, at + 4) {
                return Err(Error::Corrupt);
            }
            sectors.push((home, data));
        }
        self.apply(&sectors)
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
        let mut intent = [0; SECTOR_SIZE];
        intent[..8].copy_from_slice(INTENT);
        for (i, (home, data)) in sectors.iter().enumerate() {
            self.device.write(COPIES.start + i as u64, data)?;
            put(&mut intent, 8 + 8 * i, *home as u32);
            put(&mut intent, 12 + 8 * i, checksum(data));
        }
        self.device.flush()?;
        seal(&mut intent);
        self.pending = true;
        self.device.write(LOG, &intent)?;
        self.device.flush()?;
        self.apply(&sectors)?;
        self.pending = false;
        Ok(())
    }

    fn apply(&mut self, sectors: &[(u64, Sector)]) -> Result<()> {
        for (home, data) in sectors {
            self.device.write(*home, data)?;
        }
        self.device.flush()?;
        self.device.write(LOG, &[0; SECTOR_SIZE])?;
        self.device.flush()?;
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
mod tests {
    use super::*;
    use crate::FileSystem;
    use alloc::vec;
    use block::MemoryDisk;

    #[test]
    fn rejects_structurally_invalid_records_with_valid_checksums() {
        let mut image = vec![0; 8 * BLOCK_SIZE];
        let mut fs = FileSystem::format(MemoryDisk::new(&mut image).unwrap()).unwrap();
        fs.mkdir("/a").unwrap();
        fs.mkdir("/a/b").unwrap();
        fs.put("/one", b"x").unwrap();
        fs.put("/two", b"y").unwrap();
        drop(fs);

        // A cycle, a missing parent, a file as a parent, aliased data, and pointers
        // into the inode table or off the volume.
        for (id, offset, value) in [
            (1, 0, 2),
            (1, 0, 5),
            (1, 0, 3),
            (4, 8, 2),
            (3, 8, 1),
            (3, 8, 8),
        ] {
            let mut broken = image.clone();
            let at = BLOCK_SIZE + (id - 1) * RECORD;
            let inode = &mut broken[at..at + RECORD];
            put(inode, offset, value);
            seal(inode);
            let result = FileSystem::mount(MemoryDisk::new(&mut broken).unwrap());
            assert!(
                matches!(result, Err(Error::Corrupt)),
                "inode {id}, field {offset} = {value}"
            );
        }
    }

    /// The filesystem does not make such a volume, so this puts one directory into another behind its
    /// back.
    #[test]
    fn mounts_only_what_is_not_too_deep() {
        const LEVELS: usize = crate::MAX_DEPTH;
        let mut image = vec![0; 1024 * BLOCK_SIZE];
        let mut fs = FileSystem::format(MemoryDisk::new(&mut image).unwrap()).unwrap();
        // Inodes 1 to `LEVELS` are in each other, and the next, with a file in it, is beside them.
        for levels in 1..=LEVELS {
            fs.mkdir(&"/a".repeat(levels)).unwrap();
        }
        fs.mkdir("/b").unwrap();
        fs.put("/b/file", b"x").unwrap();
        drop(fs);
        for (parent, is_good) in [(LEVELS - 1, true), (LEVELS, false)] {
            let mut changed = image.clone();
            let inode = &mut changed[BLOCK_SIZE + LEVELS * RECORD..][..RECORD];
            put(inode, 0, parent as u32);
            seal(inode);
            let result = FileSystem::mount(MemoryDisk::new(&mut changed).unwrap());
            assert_eq!(result.is_ok(), is_good, "in inode {parent}");
        }
    }
}
