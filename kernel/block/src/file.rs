use super::{BlockDevice, Error, SECTOR_SIZE, Sector};
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::Path;

/// A raw, fixed-size image. Two writers with different ideas of free space would
/// corrupt the volume, so keep the file locked for the lifetime of the disk.
pub struct FileDisk {
    file: File,
    sectors: u64,
}

impl FileDisk {
    /// Creates a new, zero-filled image. Never truncates an existing file.
    pub fn create(path: impl AsRef<Path>, sectors: u64) -> io::Result<Self> {
        let len = sectors
            .checked_mul(SECTOR_SIZE as u64)
            .filter(|&n| n != 0 && n <= i64::MAX as u64)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "invalid disk size"))?;
        let file = File::options()
            .read(true)
            .write(true)
            .create_new(true)
            .open(path)?;
        file.try_lock()?;
        file.set_len(len)?;
        Ok(Self { file, sectors })
    }

    pub fn open(path: impl AsRef<Path>) -> io::Result<Self> {
        let file = File::options().read(true).write(true).open(path)?;
        file.try_lock()?;
        let meta = file.metadata()?;
        if !meta.is_file() || meta.len() == 0 || !meta.len().is_multiple_of(SECTOR_SIZE as u64) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "expected a whole number of sectors in a regular file",
            ));
        }
        Ok(Self {
            file,
            sectors: meta.len() / SECTOR_SIZE as u64,
        })
    }

    fn seek(&mut self, sector: u64) -> Result<(), Error> {
        if sector >= self.sectors {
            return Err(Error::OutOfBounds);
        }
        self.file
            .seek(SeekFrom::Start(sector * SECTOR_SIZE as u64))
            .map_err(|_| Error::Io)?;
        Ok(())
    }
}

impl BlockDevice for FileDisk {
    fn capacity(&self) -> u64 {
        self.sectors
    }

    fn read(&mut self, sector: u64, data: &mut Sector) -> Result<(), Error> {
        self.seek(sector)?;
        self.file.read_exact(data).map_err(|_| Error::Io)
    }

    fn write(&mut self, sector: u64, data: &Sector) -> Result<(), Error> {
        self.seek(sector)?;
        self.file.write_all(data).map_err(|_| Error::Io)
    }

    fn flush(&mut self) -> Result<(), Error> {
        self.file.sync_all().map_err(|_| Error::Io)
    }
}
