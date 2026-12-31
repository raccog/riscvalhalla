//! A filesystem for one server on a sector device. Mount keeps names and block
//! numbers in memory, never file contents. Paths are absolute UTF-8. Mutations
//! are durable on success, assuming ordered flushes. Power loss may damage the sector
//! that is being written, but no other.
//!
//! What is in use for longer is held by its number: files that are read, directories
//! that names are looked up from, and drafts. Until it is closed it cannot be removed,
//! so that its number and its blocks never become those of something else.

#![no_std]

extern crate alloc;

mod disk;

use alloc::boxed::Box;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use block::BlockDevice;
use disk::{DIRECT, Disk, PER_SECTOR, RECORD};

pub const BLOCK_SIZE: usize = 4096;
pub const MAX_FILE_SIZE: usize = (DIRECT + BLOCK_SIZE / 4) * BLOCK_SIZE;
pub const MAX_NAME: usize = disk::NAME;
pub const MAX_BLOCKS: u32 = 1 << 18;
pub const ROOT: u32 = 0;
/// How far a directory can be below the root. The files in it are one further. Each check of a place
/// goes up to the root, so this keeps `mount` fast, whatever has been made.
pub const MAX_DEPTH: usize = 32;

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
    /// Of directories, beyond `MAX_DEPTH`.
    TooDeep,
    /// Something holds it.
    Busy,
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

/// The next contents of a file, which nobody sees before `finish`. Until then its blocks
/// are only taken in memory, so a restart forgets it. `finish` or `forget` has to end it.
pub struct Draft {
    /// Without what is only made at the end: the last block and the indirect one.
    node: Inode,
    tail: Vec<u8>,
    /// The file that it extends, whose first blocks are also its own, and how many.
    base: Option<(u32, usize)>,
    /// After an error something is missing in it.
    failed: Option<Error>,
}

pub struct FileSystem<D> {
    disk: Disk<D>,
    nodes: BTreeMap<u32, Inode>,
    used: Vec<bool>,
    /// How often each is held.
    held: BTreeMap<u32, usize>,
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
        Self {
            disk,
            nodes,
            used,
            held: BTreeMap::new(),
        }
    }

    /// Replays a committed change, then checks all names and block ownership before
    /// allowing allocations. A badly damaged image is never implicitly formatted.
    pub fn mount(device: D) -> Result<Self> {
        let mut disk = Disk::new(device)?;
        disk.recover()?;
        let mut fs = Self::empty(disk);
        let mut id = ROOT;
        for block in 1..fs.disk.first_data {
            let mut bytes = [0; BLOCK_SIZE];
            fs.disk.read(block, &mut bytes)?;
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
        for node in fs.nodes.values().skip(1) {
            let has_place = match node.kind {
                Kind::File => fs.distance(node.parent, ROOT).is_some(),
                Kind::Directory => fs.check_depth(node.parent, 1).is_ok(),
            };
            if !names.insert((node.parent, &node.name)) || !has_place {
                return Err(Error::Corrupt);
            }
        }
        Ok(fs)
    }

    pub fn into_device(self) -> D {
        self.disk.device
    }

    pub fn total_blocks(&self) -> usize {
        self.disk.blocks as usize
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

    /// The first entry with a number above this one, which begins at 0.
    pub fn next_entry(&self, directory: u32, after: u32) -> Result<Option<(u32, Entry<'_>)>> {
        self.check_pending()?;
        let mut later = self.nodes.range(after.saturating_add(1)..);
        Ok(later
            .find(|(_, node)| node.parent == directory)
            .map(|(&id, node)| (id, node.entry())))
    }

    /// Holds a file or directory, until `close` has been called as often as this.
    pub fn open(&mut self, path: &str, kind: Kind) -> Result<u32> {
        let id = match kind {
            Kind::File => self.file(path)?,
            Kind::Directory => self.directory(path)?,
        };
        self.hold(id);
        Ok(id)
    }

    pub fn close(&mut self, id: u32) {
        match self.held.get_mut(&id) {
            Some(count) if *count > 1 => *count -= 1,
            _ => {
                self.held.remove(&id);
            }
        }
    }

    fn hold(&mut self, id: u32) {
        *self.held.entry(id).or_default() += 1;
    }

    fn check_free(&self, id: u32) -> Result<()> {
        if self.held.contains_key(&id) {
            return Err(Error::Busy);
        }
        Ok(())
    }

    /// Of something that is held. It can have been renamed since.
    pub fn path(&self, mut id: u32) -> String {
        let mut names = Vec::new();
        while id != ROOT {
            let node = &self.nodes[&id];
            names.push(node.name.as_str());
            id = node.parent;
        }
        names.reverse();
        String::from("/") + &names.join("/")
    }

    /// Of a file that is held.
    pub fn size(&self, id: u32) -> usize {
        self.nodes[&id].size
    }

    /// One block of a file that is held. Returns how much of it belongs to the file.
    pub fn read_block(
        &mut self,
        id: u32,
        index: usize,
        data: &mut [u8; BLOCK_SIZE],
    ) -> Result<usize> {
        self.check_pending()?;
        let node = &self.nodes[&id];
        let Some(&block) = node.blocks.get(index) else {
            return Ok(0);
        };
        let size = node.size - index * BLOCK_SIZE;
        self.disk.read(block, data)?;
        Ok(size.min(BLOCK_SIZE))
    }

    fn child(&self, parent: u32, name: &str) -> Option<u32> {
        self.nodes
            .range(1..)
            .find(|(_, node)| node.parent == parent && node.name == name)
            .map(|(&id, _)| id)
    }

    fn check_pending(&self) -> Result<()> {
        if self.disk.pending {
            return Err(Error::NeedsRemount);
        }
        Ok(())
    }

    fn lookup(&self, path: &str) -> Result<u32> {
        self.check_pending()?;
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

    /// The directory where that is to be, and its name there.
    fn place<'a>(&self, path: &'a str) -> Result<(u32, &'a str)> {
        let (parent, name) = path.rsplit_once('/').ok_or(Error::InvalidPath)?;
        if !path.starts_with('/') || !valid_name(name) || parent.ends_with('/') {
            return Err(Error::InvalidPath);
        }
        let parent = self.directory(if parent.is_empty() { "/" } else { parent })?;
        Ok((parent, name))
    }

    /// The same, but nothing can be there yet.
    fn destination<'a>(&self, path: &'a str) -> Result<(u32, &'a str)> {
        let (parent, name) = self.place(path)?;
        if self.child(parent, name).is_some() {
            return Err(Error::AlreadyExists);
        }
        Ok((parent, name))
    }

    /// How many steps up it is from one directory to another. None if it is not in that, or too far.
    fn distance(&self, mut from: u32, to: u32) -> Option<usize> {
        for steps in 0..=MAX_DEPTH {
            if from == to {
                return Some(steps);
            }
            let node = self.nodes.get(&from)?;
            if from == ROOT || node.kind != Kind::Directory {
                return None;
            }
            from = node.parent;
        }
        None
    }

    /// Whether directories can be there that are as many levels as this together.
    fn check_depth(&self, parent: u32, levels: usize) -> Result<()> {
        match self.distance(parent, ROOT) {
            Some(depth) if depth + levels <= MAX_DEPTH => Ok(()),
            _ => Err(Error::TooDeep),
        }
    }

    fn vacant(&self) -> Result<u32> {
        let count = self.disk.table().count() as u32 * PER_SECTOR;
        (1..=count)
            .find(|id| !self.nodes.contains_key(id))
            .ok_or(Error::NoSpace)
    }

    fn publish(&mut self, id: u32, node: Option<Inode>) -> Result<()> {
        self.disk.commit(&[(id, node.as_ref())])?;
        self.accept(id, node);
        Ok(())
    }

    /// What is on the disk by now.
    fn accept(&mut self, id: u32, node: Option<Inode>) {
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
    }

    pub fn mkdir(&mut self, path: &str) -> Result<()> {
        let (parent, name) = self.destination(path)?;
        self.check_depth(parent, 1)?;
        self.publish(
            self.vacant()?,
            Some(Inode::new(parent, name, Kind::Directory)),
        )
    }

    /// Move a file or a whole subtree. A file replaces another one at once, unless that is held. Else
    /// the destination must be absent.
    pub fn rename(&mut self, from: &str, to: &str) -> Result<()> {
        let id = self.lookup(from)?;
        if id == ROOT {
            return Err(Error::InvalidPath);
        }
        let (parent, name) = self.place(to)?;
        if self.distance(parent, id).is_some() {
            return Err(Error::InvalidPath);
        }
        let old = self.child(parent, name);
        if old == Some(id) {
            return Ok(());
        }
        if let Some(old) = old {
            match (self.nodes[&id].kind, self.nodes[&old].kind) {
                (Kind::File, Kind::File) => self.check_free(old)?,
                (Kind::File, Kind::Directory) => return Err(Error::IsDirectory),
                (Kind::Directory, Kind::File) => return Err(Error::NotDirectory),
                (Kind::Directory, Kind::Directory) => return Err(Error::AlreadyExists),
            }
        }
        let mut node = self.nodes[&id].clone();
        if node.kind == Kind::Directory {
            // Of those in it, and of itself, which is 0.
            let below = self.nodes.keys().filter_map(|&at| self.distance(at, id));
            self.check_depth(parent, 1 + below.max().unwrap_or(0))?;
        }
        node.parent = parent;
        node.name = name.into();
        // Who has the moved one open still has it, as its number stays.
        let mut changes = vec![(id, Some(&node))];
        changes.extend(old.map(|old| (old, None)));
        self.disk.commit(&changes)?;
        if let Some(old) = old {
            self.accept(old, None);
        }
        self.accept(id, Some(node));
        Ok(())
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
        self.check_free(id)?;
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

    /// A new, empty file, that replaces one of that name in the end.
    pub fn create(&mut self, path: &str) -> Result<Draft> {
        let (parent, name) = match self.file(path) {
            Ok(id) => (self.nodes[&id].parent, self.nodes[&id].name.clone()),
            Err(Error::NotFound) => {
                let (parent, name) = self.destination(path)?;
                (parent, name.into())
            }
            Err(error) => return Err(error),
        };
        self.hold(parent);
        Ok(Draft {
            node: Inode::new(parent, &name, Kind::File),
            tail: Vec::new(),
            base: None,
            failed: None,
        })
    }

    /// The same, but it begins as the file that is there. That one is held, as they share blocks.
    pub fn extend(&mut self, path: &str) -> Result<Draft> {
        let id = self.file(path)?;
        let mut node = self.nodes[&id].clone();
        let whole = node.size / BLOCK_SIZE;
        let mut tail = Vec::new();
        if let Some(&last) = node.blocks.get(whole) {
            let mut data = [0; BLOCK_SIZE];
            self.disk.read(last, &mut data)?;
            tail.extend_from_slice(&data[..node.size % BLOCK_SIZE]);
        }
        node.blocks.truncate(whole);
        node.indirect = None;
        self.hold(node.parent);
        self.hold(id);
        Ok(Draft {
            node,
            tail,
            base: Some((id, whole)),
            failed: None,
        })
    }

    fn take_block(&mut self, data: &[u8]) -> Result<u32> {
        let free = self.used.iter().position(|used| !used);
        let block = free.ok_or(Error::NoSpace)?;
        let mut whole = [0; BLOCK_SIZE];
        whole[..data.len()].copy_from_slice(data);
        self.disk.write(block as u32, &whole)?;
        self.used[block] = true;
        Ok(block as u32)
    }

    /// After an error the draft can only be forgotten.
    pub fn append(&mut self, draft: &mut Draft, mut bytes: &[u8]) -> Result<()> {
        self.check_pending()?;
        if let Some(error) = draft.failed {
            return Err(error);
        }
        if bytes.len() > MAX_FILE_SIZE - draft.node.size {
            draft.failed = Some(Error::FileTooLarge);
            return Err(Error::FileTooLarge);
        }
        while !bytes.is_empty() {
            if draft.tail.len() == BLOCK_SIZE {
                let block = self.take_block(&draft.tail);
                draft.failed = block.err();
                draft.node.blocks.push(block?);
                draft.tail.clear();
            }
            let (now, later) = bytes.split_at(bytes.len().min(BLOCK_SIZE - draft.tail.len()));
            draft.tail.extend_from_slice(now);
            draft.node.size += now.len();
            bytes = later;
        }
        Ok(())
    }

    pub fn forget(&mut self, draft: Draft) {
        let shared = draft.base.map_or(0, |(_, blocks)| blocks);
        for &block in &draft.node.blocks[shared..] {
            self.used[block as usize] = false;
        }
        self.let_go(&draft);
    }

    fn let_go(&mut self, draft: &Draft) {
        self.close(draft.node.parent);
        if let Some((base, _)) = draft.base {
            self.close(base);
        }
    }

    /// Makes it the file of its name, at once. If that fails, the draft is as before, and can be
    /// finished later, such as when nobody holds the old file any more.
    pub fn finish(&mut self, draft: Draft) -> core::result::Result<(), (Error, Box<Draft>)> {
        let mut own = Vec::new();
        match self.try_finish(&draft, &mut own) {
            Ok(()) => {
                self.let_go(&draft);
                Ok(())
            }
            Err(error) => {
                // If the change can have reached the disk, these can be in use there, and nothing is
                // written any more.
                if !self.disk.pending {
                    for block in own {
                        self.used[block as usize] = false;
                    }
                }
                Err((error, Box::new(draft)))
            }
        }
    }

    fn try_finish(&mut self, draft: &Draft, own: &mut Vec<u32>) -> Result<()> {
        self.check_pending()?;
        if let Some(error) = draft.failed {
            return Err(error);
        }
        let mut node = draft.node.clone();
        // Not the one from the beginning: since then it can have been removed, or another one made.
        let id = match self.child(node.parent, &node.name) {
            Some(id) if self.nodes[&id].kind == Kind::Directory => return Err(Error::IsDirectory),
            Some(id) => {
                let by_itself = draft.base.is_some_and(|(base, _)| base == id);
                if self
                    .held
                    .get(&id)
                    .is_some_and(|&count| count > usize::from(by_itself))
                {
                    return Err(Error::Busy);
                }
                id
            }
            None => self.vacant()?,
        };
        if draft.base.is_some_and(|(base, _)| base != id) {
            // It was renamed, and still has the blocks that both would then have.
            return Err(Error::Busy);
        }
        if !draft.tail.is_empty() {
            let block = self.take_block(&draft.tail)?;
            own.push(block);
            node.blocks.push(block);
        }
        if node.blocks.len() > DIRECT {
            let block = self.take_block(&node.indirect_bytes())?;
            own.push(block);
            node.indirect = Some(block);
        }
        self.publish(id, Some(node))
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
        self.check_free(id)?;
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
