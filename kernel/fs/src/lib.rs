//! A filesystem for one server on a sector device. Mount keeps names and block
//! numbers in memory, never file contents. Paths are absolute UTF-8. Mutations
//! are durable on success, assuming ordered flushes and atomic sector writes.

#![no_std]

extern crate alloc;

mod disk;

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use block::{BlockDevice, SECTOR_SIZE};
use disk::{DIRECT, Disk, PER_SECTOR, RECORD};

pub const BLOCK_SIZE: usize = 4096;
pub const MAX_FILE_SIZE: usize = (DIRECT + BLOCK_SIZE / 4) * BLOCK_SIZE;
pub const MAX_NAME: usize = disk::NAME;
pub const MAX_BLOCKS: u32 = 1 << 18;
const ROOT: u32 = 0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Device(block::Error),
    InvalidSize,
    BadFormat,
    Corrupt,
    NeedsRemount,
    InvalidPath,
    NotFound,
    AlreadyExists,
    NotDirectory,
    IsDirectory,
    NotEmpty,
    NoSpace,
    FileTooLarge,
}

impl From<block::Error> for Error {
    fn from(error: block::Error) -> Self {
        Self::Device(error)
    }
}

pub type Result<T> = core::result::Result<T, Error>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    File,
    Directory,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Entry<'a> {
    pub name: &'a str,
    pub kind: Kind,
    pub size: usize,
}

#[derive(Clone)]
struct Inode {
    parent: u32,
    name: String,
    kind: Kind,
    size: usize,
    blocks: Vec<u32>,
    indirect: Option<u32>,
}

impl Inode {
    fn new(parent: u32, name: &str, kind: Kind) -> Self {
        Self {
            parent,
            name: name.into(),
            kind,
            size: 0,
            blocks: Vec::new(),
            indirect: None,
        }
    }

    fn entry(&self) -> Entry<'_> {
        Entry {
            name: &self.name,
            kind: self.kind,
            size: self.size,
        }
    }

    fn allocated(&self) -> impl Iterator<Item = u32> + '_ {
        self.blocks.iter().copied().chain(self.indirect)
    }
}

fn valid_name(name: &str) -> bool {
    !matches!(name, "" | "." | "..")
        && name.len() <= MAX_NAME
        && !name.contains('/')
        && !name.contains('\0')
}

pub struct FileSystem<D> {
    disk: Disk<D>,
    nodes: BTreeMap<u32, Inode>,
    used: Vec<bool>,
}

impl<D: BlockDevice> FileSystem<D> {
    /// Erases the directory and all file mappings on the supplied volume.
    pub fn format(device: D) -> Result<Self> {
        let mut disk = Disk::new(device)?;
        disk.format()?;
        Ok(Self::empty(disk))
    }

    fn empty(disk: Disk<D>) -> Self {
        let mut used = vec![false; disk.blocks as usize];
        used[..disk.first_data as usize].fill(true);
        let nodes = BTreeMap::from([(ROOT, Inode::new(ROOT, "/", Kind::Directory))]);
        Self { disk, nodes, used }
    }

    /// Replays a committed change, then checks all names and block ownership before
    /// allowing allocations. A badly damaged image is never implicitly formatted.
    pub fn mount(device: D) -> Result<Self> {
        let mut disk = Disk::new(device)?;
        disk.recover()?;
        let mut fs = Self::empty(disk);
        let mut id = ROOT;
        for sector in fs.disk.table() {
            let mut bytes = [0; SECTOR_SIZE];
            fs.disk.device.read(sector, &mut bytes)?;
            for record in bytes.as_chunks::<RECORD>().0 {
                id += 1;
                if *record == [0; RECORD] {
                    continue;
                }
                let node = Inode::decode(&mut fs.disk, record)?;
                for block in node.allocated() {
                    let used = fs.used.get_mut(block as usize).ok_or(Error::Corrupt)?;
                    if *used {
                        return Err(Error::Corrupt);
                    }
                    *used = true;
                }
                fs.nodes.insert(id, node);
            }
        }
        let mut names = BTreeSet::new();
        for (&id, node) in fs.nodes.range(1..) {
            if !names.insert((node.parent, &node.name)) || fs.check_parent(id, node.parent).is_err()
            {
                return Err(Error::Corrupt);
            }
        }
        Ok(fs)
    }

    pub fn into_device(self) -> D {
        self.disk.device
    }

    pub fn free_blocks(&self) -> usize {
        self.used.iter().filter(|&&used| !used).count()
    }

    pub fn metadata(&self, path: &str) -> Result<Entry<'_>> {
        Ok(self.nodes[&self.lookup(path)?].entry())
    }

    pub fn list(&self, path: &str) -> Result<Vec<Entry<'_>>> {
        let id = self.directory(path)?;
        let mut entries: Vec<_> = self
            .nodes
            .range(1..)
            .filter(|(_, node)| node.parent == id)
            .map(|(_, node)| node.entry())
            .collect();
        entries.sort_unstable_by_key(|entry| entry.name);
        Ok(entries)
    }

    fn child(&self, parent: u32, name: &str) -> Option<u32> {
        self.nodes
            .range(1..)
            .find(|(_, node)| node.parent == parent && node.name == name)
            .map(|(&id, _)| id)
    }

    fn lookup(&self, path: &str) -> Result<u32> {
        if self.disk.pending {
            return Err(Error::NeedsRemount);
        }
        if path == "/" {
            return Ok(ROOT);
        }
        let mut id = ROOT;
        for name in path.strip_prefix('/').ok_or(Error::InvalidPath)?.split('/') {
            if !valid_name(name) {
                return Err(Error::InvalidPath);
            }
            if self.nodes[&id].kind != Kind::Directory {
                return Err(Error::NotDirectory);
            }
            id = self.child(id, name).ok_or(Error::NotFound)?;
        }
        Ok(id)
    }

    fn directory(&self, path: &str) -> Result<u32> {
        let id = self.lookup(path)?;
        if self.nodes[&id].kind != Kind::Directory {
            return Err(Error::NotDirectory);
        }
        Ok(id)
    }

    fn file(&self, path: &str) -> Result<u32> {
        let id = self.lookup(path)?;
        if self.nodes[&id].kind != Kind::File {
            return Err(Error::IsDirectory);
        }
        Ok(id)
    }

    fn destination<'a>(&self, path: &'a str) -> Result<(u32, &'a str)> {
        let (parent, name) = path.rsplit_once('/').ok_or(Error::InvalidPath)?;
        if !path.starts_with('/') || !valid_name(name) || parent.ends_with('/') {
            return Err(Error::InvalidPath);
        }
        let parent = self.directory(if parent.is_empty() { "/" } else { parent })?;
        if self.child(parent, name).is_some() {
            return Err(Error::AlreadyExists);
        }
        Ok((parent, name))
    }

    fn check_parent(&self, id: u32, mut parent: u32) -> Result<()> {
        for _ in 0..self.nodes.len() {
            if parent == ROOT {
                return Ok(());
            }
            let node = self.nodes.get(&parent).ok_or(Error::Corrupt)?;
            if parent == id || node.kind != Kind::Directory {
                return Err(Error::InvalidPath);
            }
            parent = node.parent;
        }
        Err(Error::Corrupt)
    }

    fn vacant(&self) -> Result<u32> {
        let count = self.disk.table().count() as u32 * PER_SECTOR;
        (1..=count)
            .find(|id| !self.nodes.contains_key(id))
            .ok_or(Error::NoSpace)
    }

    fn publish(&mut self, id: u32, node: Option<Inode>) -> Result<()> {
        self.disk.commit(id, node.as_ref())?;
        if let Some(old) = self.nodes.remove(&id) {
            for block in old.allocated() {
                self.used[block as usize] = false;
            }
        }
        if let Some(node) = node {
            for block in node.allocated() {
                self.used[block as usize] = true;
            }
            self.nodes.insert(id, node);
        }
        Ok(())
    }

    pub fn mkdir(&mut self, path: &str) -> Result<()> {
        let (parent, name) = self.destination(path)?;
        self.publish(
            self.vacant()?,
            Some(Inode::new(parent, name, Kind::Directory)),
        )
    }

    /// Move a file or a whole subtree. The destination must be absent.
    pub fn rename(&mut self, from: &str, to: &str) -> Result<()> {
        let id = self.lookup(from)?;
        if id == ROOT {
            return Err(Error::InvalidPath);
        }
        let (parent, name) = self.destination(to)?;
        self.check_parent(id, parent)?;
        let mut node = self.nodes[&id].clone();
        node.parent = parent;
        node.name = name.into();
        self.publish(id, Some(node))
    }

    /// Removes a file or an empty directory.
    pub fn remove(&mut self, path: &str) -> Result<()> {
        let id = self.lookup(path)?;
        if id == ROOT {
            return Err(Error::InvalidPath);
        }
        if self.nodes.values().any(|node| node.parent == id) {
            return Err(Error::NotEmpty);
        }
        self.publish(id, None)
    }

    /// Returns the number of bytes read, zero at or beyond the end of the file.
    pub fn read(&mut self, path: &str, offset: usize, out: &mut [u8]) -> Result<usize> {
        let id = self.file(path)?;
        let node = &self.nodes[&id];
        let count = out.len().min(node.size.saturating_sub(offset));
        let mut done = 0;
        let mut data = [0; BLOCK_SIZE];
        while done < count {
            let at = offset + done;
            self.disk.read(node.blocks[at / BLOCK_SIZE], &mut data)?;
            let start = at % BLOCK_SIZE;
            let n = (count - done).min(BLOCK_SIZE - start);
            out[done..done + n].copy_from_slice(&data[start..start + n]);
            done += n;
        }
        Ok(count)
    }

    /// Creates or replaces a whole file in one transaction.
    pub fn put(&mut self, path: &str, bytes: &[u8]) -> Result<()> {
        let (id, node) = match self.file(path) {
            Ok(id) => (id, self.nodes[&id].clone()),
            Err(Error::NotFound) => {
                let (parent, name) = self.destination(path)?;
                (self.vacant()?, Inode::new(parent, name, Kind::File))
            }
            Err(error) => return Err(error),
        };
        self.change(id, node, bytes.len(), 0, bytes)
    }

    /// Overwrite part of an existing file. A gap before the write reads as zeroes.
    pub fn write(&mut self, path: &str, offset: usize, bytes: &[u8]) -> Result<()> {
        let id = self.file(path)?;
        if bytes.is_empty() {
            return Ok(());
        }
        let end = offset.checked_add(bytes.len()).ok_or(Error::FileTooLarge)?;
        let node = &self.nodes[&id];
        self.change(id, node.clone(), end.max(node.size), offset, bytes)
    }

    pub fn truncate(&mut self, path: &str, size: usize) -> Result<()> {
        let id = self.file(path)?;
        if self.nodes[&id].size == size {
            return Ok(());
        }
        self.change(id, self.nodes[&id].clone(), size, 0, &[])
    }

    // Until publish succeeds only previously free blocks may be written. A single
    // increasing iterator reserves each at most once, with nothing to undo on error.
    fn change(
        &mut self,
        id: u32,
        mut node: Inode,
        size: usize,
        offset: usize,
        bytes: &[u8],
    ) -> Result<()> {
        if size > MAX_FILE_SIZE {
            return Err(Error::FileTooLarge);
        }
        let mut available = self
            .used
            .iter()
            .enumerate()
            .filter(|(_, used)| !**used)
            .map(|(i, _)| i as u32);
        let mut allocate = || available.next().ok_or(Error::NoSpace);
        let count = size.div_ceil(BLOCK_SIZE);
        node.blocks.resize(count, 0);
        let mut indirect_changed = false;
        let mut data = [0; BLOCK_SIZE];
        for (i, block) in node.blocks.iter_mut().enumerate() {
            let base = i * BLOCK_SIZE;
            let start = offset.max(base);
            let end = (offset + bytes.len()).min(base + BLOCK_SIZE);
            let old_len = node.size.saturating_sub(base).min(BLOCK_SIZE);
            let new_len = (size - base).min(BLOCK_SIZE);
            if start >= end && new_len <= old_len {
                continue;
            }
            // Shrinking can leave an old tail on disk. Never expose it on regrowth.
            let keep = old_len.min(new_len);
            if keep > 0 && !(start == base && end >= base + keep) {
                self.disk.read(*block, &mut data)?;
            }
            data[keep..].fill(0);
            if start < end {
                data[start - base..end - base]
                    .copy_from_slice(&bytes[start - offset..end - offset]);
            }
            *block = allocate()?;
            self.disk.write(*block, &data)?;
            indirect_changed |= i >= DIRECT;
        }
        node.size = size;
        if count <= DIRECT {
            node.indirect = None;
        } else if indirect_changed {
            let block = allocate()?;
            self.disk.write(block, &node.indirect_bytes())?;
            node.indirect = Some(block);
        }
        self.publish(id, Some(node))
    }
}
