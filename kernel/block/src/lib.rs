//! A disk addressed in sectors, as an SDHC card is. Capacity is a count, so the last
//! valid address is one less. A successful flush makes all preceding writes durable.

#![no_std]

pub const SECTOR_SIZE: usize = 512;
pub type Sector = [u8; SECTOR_SIZE];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    OutOfBounds,
    InvalidSize,
    Timeout,
    NoDevice,
    Io,
}

pub trait BlockDevice {
    fn capacity(&self) -> u64;
    fn read(&mut self, sector: u64, data: &mut Sector) -> Result<(), Error>;
    fn write(&mut self, sector: u64, data: &Sector) -> Result<(), Error>;
    fn flush(&mut self) -> Result<(), Error>;
}

/// Borrows its storage so a test can reopen the same bytes after a simulated reset.
pub struct MemoryDisk<'a>(&'a mut [Sector]);

impl<'a> MemoryDisk<'a> {
    pub fn new(bytes: &'a mut [u8]) -> Result<Self, Error> {
        let (sectors, tail) = bytes.as_chunks_mut();
        if !tail.is_empty() || sectors.is_empty() {
            return Err(Error::InvalidSize);
        }
        Ok(Self(sectors))
    }

    fn sector(&mut self, sector: u64) -> Result<&mut Sector, Error> {
        let i = usize::try_from(sector).map_err(|_| Error::OutOfBounds)?;
        self.0.get_mut(i).ok_or(Error::OutOfBounds)
    }
}

impl BlockDevice for MemoryDisk<'_> {
    fn capacity(&self) -> u64 {
        self.0.len() as u64
    }

    fn read(&mut self, sector: u64, data: &mut Sector) -> Result<(), Error> {
        *data = *self.sector(sector)?;
        Ok(())
    }

    fn write(&mut self, sector: u64, data: &Sector) -> Result<(), Error> {
        *self.sector(sector)? = *data;
        Ok(())
    }

    fn flush(&mut self) -> Result<(), Error> {
        Ok(())
    }
}

/// A volume sees sector zero at its own start and cannot write outside its partition.
pub struct Partition<D> {
    disk: D,
    start: u64,
    count: u64,
}

impl<D: BlockDevice> Partition<D> {
    pub fn new(disk: D, start: u64, count: u64) -> Result<Self, Error> {
        if count == 0
            || start
                .checked_add(count)
                .is_none_or(|end| end > disk.capacity())
        {
            return Err(Error::OutOfBounds);
        }
        Ok(Self { disk, start, count })
    }

    fn address(&self, sector: u64) -> Result<u64, Error> {
        if sector >= self.count {
            return Err(Error::OutOfBounds);
        }
        Ok(self.start + sector)
    }
}

impl<D: BlockDevice> BlockDevice for Partition<D> {
    fn capacity(&self) -> u64 {
        self.count
    }

    fn read(&mut self, sector: u64, data: &mut Sector) -> Result<(), Error> {
        self.disk.read(self.address(sector)?, data)
    }

    fn write(&mut self, sector: u64, data: &Sector) -> Result<(), Error> {
        self.disk.write(self.address(sector)?, data)
    }

    fn flush(&mut self) -> Result<(), Error> {
        self.disk.flush()
    }
}

#[cfg(feature = "host")]
extern crate std;
#[cfg(feature = "host")]
mod file;
#[cfg(feature = "host")]
pub use file::FileDisk;

#[cfg(test)]
mod tests;
