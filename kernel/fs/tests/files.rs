use std::collections::BTreeSet;
use block::{BlockDevice, MemoryDisk, Partition, SECTOR_SIZE, Sector};
use fs::{BLOCK_SIZE, Draft, Error, FileSystem, Kind, MAX_DEPTH, MAX_FILE_SIZE, MAX_NAME, ROOT};

fn disk(bytes: &mut [u8]) -> MemoryDisk<'_> {
    MemoryDisk::new(bytes).unwrap()
}

fn contents<D: BlockDevice>(fs: &mut FileSystem<D>, path: &str) -> Vec<u8> {
    let mut data = vec![0xab; fs.metadata(path).unwrap().size];
    assert_eq!(fs.read(path, 0, &mut data).unwrap(), data.len());
    data
}

#[test]
fn partition_and_directory_tree_survive_a_restart() {
    let mut bytes = vec![0xaa; 32 * BLOCK_SIZE + 2 * SECTOR_SIZE];
    fn partition(d: MemoryDisk<'_>) -> Partition<MemoryDisk<'_>> {
        Partition::new(d, 1, 32 * 8).unwrap()
    }
    let mut fs = FileSystem::format(partition(disk(&mut bytes))).unwrap();
    fs.mkdir("/bin").unwrap();
    fs.mkdir("/bin/sub").unwrap();
    fs.mkdir("/etc").unwrap();
    fs.put("/bin/sub/λ", b"\0\xff").unwrap();
    assert_eq!(fs.rename("/bin", "/bin/sub/move"), Err(Error::InvalidPath));
    assert_eq!(fs.remove("/bin"), Err(Error::NotEmpty));
    fs.rename("/bin/sub", "/etc/tools").unwrap();
    fs.remove("/bin").unwrap();
    fs.mkdir("/bin").unwrap();
    drop(fs);

    let mut fs = FileSystem::mount(partition(disk(&mut bytes))).unwrap();
    let entries = fs.list("/").unwrap();
    assert_eq!(
        entries.iter().map(|e| e.name).collect::<Vec<_>>(),
        ["bin", "etc"]
    );
    assert!(entries.iter().all(|e| e.kind == Kind::Directory));
    assert_eq!(contents(&mut fs, "/etc/tools/λ"), b"\0\xff");
    assert!(fs.list("/bin").unwrap().is_empty());
    assert_eq!(fs.metadata("/bin/sub"), Err(Error::NotFound));
    assert_eq!(&bytes[..SECTOR_SIZE], &[0xaa; SECTOR_SIZE]);
    assert_eq!(&bytes[bytes.len() - SECTOR_SIZE..], &[0xaa; SECTOR_SIZE]);
}

#[test]
fn refuses_invalid_names_and_operations() {
    let mut bytes = vec![0; 16 * BLOCK_SIZE];
    let mut fs = FileSystem::format(disk(&mut bytes)).unwrap();
    for bad in ["", ".", "/.", "/..", "name", "//x", "/x/", "/a\0b"] {
        assert_eq!(fs.put(bad, b"x"), Err(Error::InvalidPath), "{bad}");
    }
    assert_eq!(
        fs.put(&format!("/{}", "a".repeat(MAX_NAME + 1)), b"x"),
        Err(Error::InvalidPath)
    );
    fs.put(&format!("/{}", "a".repeat(MAX_NAME)), &[]).unwrap();
    fs.put("/a", b"old").unwrap();
    fs.mkdir("/b").unwrap();
    assert_eq!(fs.remove("/"), Err(Error::InvalidPath));
    assert_eq!(fs.rename("/", "/x"), Err(Error::InvalidPath));
    assert_eq!(fs.mkdir("/b"), Err(Error::AlreadyExists));
    assert_eq!(fs.put("/b", b""), Err(Error::IsDirectory));
    assert_eq!(fs.put("/a/x", b""), Err(Error::NotDirectory));
    assert_eq!(fs.put("/c/x", b""), Err(Error::NotFound));
    assert_eq!(fs.rename("/a", "/b"), Err(Error::IsDirectory));
    assert_eq!(fs.rename("/b", "/a"), Err(Error::NotDirectory));
    fs.mkdir("/c").unwrap();
    assert_eq!(fs.rename("/b", "/c"), Err(Error::AlreadyExists));
    fs.remove("/c").unwrap();
    assert_eq!(fs.rename("/a", "/a"), Ok(()));
    assert_eq!(fs.list("/a"), Err(Error::NotDirectory));
    assert_eq!(fs.read("/a", usize::MAX, &mut [0; 1]), Ok(0));
    assert_eq!(fs.write("/a", usize::MAX, &[0]), Err(Error::FileTooLarge));
    assert_eq!(
        fs.truncate("/a", MAX_FILE_SIZE + 1),
        Err(Error::FileTooLarge)
    );
    assert_eq!(contents(&mut fs, "/a"), b"old");
}

#[test]
fn directories_are_only_so_deep() {
    let mut bytes = vec![0; 1024 * BLOCK_SIZE];
    let mut fs = FileSystem::format(disk(&mut bytes)).unwrap();
    let chain = |name: &str, levels| format!("/{name}").repeat(levels);
    for levels in 1..=MAX_DEPTH {
        fs.mkdir(&chain("a", levels)).unwrap();
    }
    let deepest = chain("a", MAX_DEPTH);
    let free = fs.free_blocks();
    assert_eq!(fs.mkdir(&(deepest.clone() + "/b")), Err(Error::TooDeep));
    // A file can be in the last one, also one from elsewhere.
    fs.put("/file", b"1").unwrap();
    fs.rename("/file", &(deepest.clone() + "/file")).unwrap();
    fs.put(&(deepest.clone() + "/other"), b"2").unwrap();

    // What is in a directory counts too when that is moved.
    for levels in 1..=3 {
        fs.mkdir(&chain("b", levels)).unwrap();
    }
    fs.put("/b/b/b/file", b"3").unwrap();
    for levels in 0..=MAX_DEPTH {
        let to = chain("a", levels) + "/c";
        if levels + 3 > MAX_DEPTH {
            assert_eq!(fs.rename("/b", &to), Err(Error::TooDeep), "{levels}");
            continue;
        }
        fs.rename("/b", &to).unwrap();
        assert_eq!(contents(&mut fs, &(to.clone() + "/b/b/file")), b"3");
        fs.rename(&to, "/b").unwrap();
    }
    fs.rename("/b", &(chain("a", MAX_DEPTH - 3) + "/c"))
        .unwrap();
    // It stays as deep as it is.
    fs.rename("/a", "/d").unwrap();
    assert_eq!(fs.rename("/d", "/d/a/a/d"), Err(Error::InvalidPath));
    assert_eq!(fs.free_blocks(), free - 3);
    drop(fs);

    let mut fs = FileSystem::mount(disk(&mut bytes)).unwrap();
    let deepest = "/d".to_string() + &chain("a", MAX_DEPTH - 1);
    assert_eq!(contents(&mut fs, &(deepest + "/file")), b"1");
}

#[test]
fn direct_and_indirect_blocks() {
    let mut bytes = vec![0; MAX_FILE_SIZE + 20 * BLOCK_SIZE];
    let mut fs = FileSystem::format(disk(&mut bytes)).unwrap();
    let free = fs.free_blocks();
    let mut data: Vec<_> = (0..MAX_FILE_SIZE).map(|i| (i ^ (i >> 12)) as u8).collect();
    fs.put("/large", &data).unwrap();
    assert_eq!(fs.free_blocks(), free - MAX_FILE_SIZE / BLOCK_SIZE - 1);
    let at = BLOCK_SIZE * 12 - 2;
    fs.write("/large", at, b"hello").unwrap();
    data[at..at + 5].copy_from_slice(b"hello");
    let mut fs = FileSystem::mount(fs.into_device()).unwrap();
    assert_eq!(contents(&mut fs, "/large"), data);
    fs.truncate("/large", at).unwrap();
    assert_eq!(fs.free_blocks(), free - 12);
    fs.write("/large", at + BLOCK_SIZE, b"!").unwrap();
    let mut part = vec![0xaa; BLOCK_SIZE + 2];
    assert_eq!(fs.read("/large", at, &mut part), Ok(BLOCK_SIZE + 1));
    assert_eq!(part[..BLOCK_SIZE], [0; BLOCK_SIZE]);
    assert_eq!(&part[BLOCK_SIZE..], b"!\xaa");
    fs.remove("/large").unwrap();
    assert_eq!(fs.free_blocks(), free);
    assert_eq!(
        FileSystem::mount(fs.into_device()).unwrap().free_blocks(),
        free
    );
}

#[test]
fn failed_allocations_leave_everything_in_place() {
    let mut bytes = vec![0; 5 * BLOCK_SIZE];
    let mut fs = FileSystem::format(disk(&mut bytes)).unwrap();
    fs.put("/first", b"yes").unwrap();
    assert_eq!(fs.put("/first", &[7; 3 * BLOCK_SIZE]), Err(Error::NoSpace));
    assert_eq!(fs.free_blocks(), 2);
    for i in 0..31 {
        fs.mkdir(&format!("/{i}")).unwrap();
    }
    assert_eq!(fs.put("/full", b""), Err(Error::NoSpace));
    fs.remove("/0").unwrap();
    fs.put("/full", &[1; 2 * BLOCK_SIZE]).unwrap();
    assert_eq!(fs.free_blocks(), 0);
    let mut fs = FileSystem::mount(fs.into_device()).unwrap();
    assert_eq!(contents(&mut fs, "/first"), b"yes");
    fs.remove("/full").unwrap();
    fs.truncate("/first", 0).unwrap();
    assert_eq!(fs.free_blocks(), 3);
}

#[test]
fn damaged_metadata_and_wrong_volume_sizes_are_rejected() {
    let mut bytes = vec![0; 64 * BLOCK_SIZE];
    assert!(matches!(
        FileSystem::mount(disk(&mut bytes)),
        Err(Error::BadFormat)
    ));
    assert!(matches!(
        FileSystem::format(disk(&mut bytes[..SECTOR_SIZE])),
        Err(Error::InvalidSize)
    ));
    let mut fs = FileSystem::format(disk(&mut bytes)).unwrap();
    fs.put("/test", &[1; 13 * BLOCK_SIZE]).unwrap();
    drop(fs);
    assert!(matches!(
        FileSystem::mount(disk(&mut bytes[..32 * BLOCK_SIZE])),
        Err(Error::InvalidSize)
    ));
    // Two metadata blocks, thirteen data blocks, then the indirect block.
    for offset in [8, BLOCK_SIZE + 10, 15 * BLOCK_SIZE] {
        bytes[offset] ^= 1;
        assert!(matches!(
            FileSystem::mount(disk(&mut bytes)),
            Err(Error::Corrupt)
        ));
        bytes[offset] ^= 1;
    }
    // Either log slot damaged alone is recovered from the other; both damaged is corrupt.
    bytes[SECTOR_SIZE] ^= 1;
    let mut fs = FileSystem::mount(disk(&mut bytes)).unwrap();
    assert_eq!(contents(&mut fs, "/test"), [1; 13 * BLOCK_SIZE]);
    drop(fs);
    bytes[2 * SECTOR_SIZE] ^= 1;
    let mut fs = FileSystem::mount(disk(&mut bytes)).unwrap();
    assert_eq!(contents(&mut fs, "/test"), [1; 13 * BLOCK_SIZE]);
    drop(fs);
    bytes[SECTOR_SIZE] ^= 1;
    bytes[2 * SECTOR_SIZE] ^= 1;
    assert!(matches!(
        FileSystem::mount(disk(&mut bytes)),
        Err(Error::Corrupt)
    ));
}

#[test]
fn edits_match_a_byte_vector_across_remounts() {
    let mut bytes = vec![0; 64 * BLOCK_SIZE];
    let mut fs = FileSystem::format(disk(&mut bytes)).unwrap();
    let mut model = Vec::new();
    fs.put("/x", &model).unwrap();
    let mut seed = 1234567_u64;
    let mut next = |limit| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed as usize % limit
    };
    for i in 0..500 {
        let offset = next(18 * BLOCK_SIZE);
        let data = vec![i as u8; next(BLOCK_SIZE * 2)];
        match next(5) {
            0 => {
                fs.truncate("/x", offset).unwrap();
                model.resize(offset, 0);
            }
            1 => {
                fs.put("/x", &data).unwrap();
                model = data;
            }
            _ => {
                fs.write("/x", offset, &data).unwrap();
                if !data.is_empty() {
                    model.resize(model.len().max(offset + data.len()), 0);
                    model[offset..offset + data.len()].copy_from_slice(&data);
                }
            }
        }
        if i % 7 == 0 {
            fs = FileSystem::mount(fs.into_device()).unwrap();
        }
        assert_eq!(contents(&mut fs, "/x"), model, "operation {i}");
    }
}

/// What the write that was cut off has done to its sector.
#[derive(Debug, Clone, Copy)]
enum Torn {
    Not,
    FirstHalf,
    SecondHalf,
    Destroyed,
    /// Leaves the sector unreadable (`block::Error::Media`) until overwritten, as an SD card
    /// ECC failure from power loss can.
    Unreadable,
}

const TORN: [Torn; 5] = [
    Torn::Not,
    Torn::FirstHalf,
    Torn::SecondHalf,
    Torn::Destroyed,
    Torn::Unreadable,
];

/// A disk whose marked sectors fail reads with `error` until overwritten.
struct FaultyDisk<'a> {
    disk: MemoryDisk<'a>,
    bad: BTreeSet<u64>,
    error: block::Error,
}

impl<'a> FaultyDisk<'a> {
    fn new(bytes: &'a mut [u8], bad: BTreeSet<u64>, error: block::Error) -> Self {
        Self {
            disk: disk(bytes),
            bad,
            error,
        }
    }
}

impl BlockDevice for FaultyDisk<'_> {
    fn capacity(&self) -> u64 {
        self.disk.capacity()
    }

    fn read(&mut self, sector: u64, data: &mut Sector) -> Result<(), block::Error> {
        if self.bad.contains(&sector) {
            return Err(self.error);
        }
        self.disk.read(sector, data)
    }

    fn write(&mut self, sector: u64, data: &Sector) -> Result<(), block::Error> {
        self.disk.write(sector, data)?;
        self.bad.remove(&sector);
        Ok(())
    }

    fn flush(&mut self) -> Result<(), block::Error> {
        self.disk.flush()
    }
}

/// Interrupt any sector write or flush, with all preceding writes preserved.
struct Cut<'a> {
    disk: MemoryDisk<'a>,
    remaining: usize,
    torn: Torn,
    unreadable: &'a mut BTreeSet<u64>,
}

impl Cut<'_> {
    fn step(&mut self) -> Result<(), block::Error> {
        self.remaining = self.remaining.checked_sub(1).ok_or(block::Error::Io)?;
        Ok(())
    }
}

impl BlockDevice for Cut<'_> {
    fn capacity(&self) -> u64 {
        self.disk.capacity()
    }

    fn read(&mut self, sector: u64, data: &mut Sector) -> Result<(), block::Error> {
        if self.unreadable.contains(&sector) {
            return Err(block::Error::Media);
        }
        self.disk.read(sector, data)
    }

    fn write(&mut self, sector: u64, data: &Sector) -> Result<(), block::Error> {
        if self.step().is_ok() {
            self.unreadable.remove(&sector);
            return self.disk.write(sector, data);
        }
        let mut old = [0; SECTOR_SIZE];
        self.disk.read(sector, &mut old)?;
        const HALF: usize = SECTOR_SIZE / 2;
        // Only once: after it there is no power.
        match std::mem::replace(&mut self.torn, Torn::Not) {
            Torn::Not => {}
            Torn::FirstHalf => old[..HALF].copy_from_slice(&data[..HALF]),
            Torn::SecondHalf => old[HALF..].copy_from_slice(&data[HALF..]),
            Torn::Destroyed => old.fill(0xff),
            Torn::Unreadable => {
                old.fill(0xff);
                self.unreadable.insert(sector);
            }
        }
        self.disk.write(sector, &old)?;
        Err(block::Error::Io)
    }

    fn flush(&mut self) -> Result<(), block::Error> {
        let result = self.step();
        if result.is_err() {
            self.torn = Torn::Not;
        }
        result
    }
}

/// Cuts the change off at each of its steps, and expects the old or the new file each time.
fn interrupt(new: &[u8], change: impl Fn(&mut FileSystem<Cut<'_>>) -> Result<(), Error>) {
    let mut image = vec![0; 32 * BLOCK_SIZE];
    let mut fs = FileSystem::format(disk(&mut image)).unwrap();
    fs.put("/other", b"untouched").unwrap();
    fs.put("/file", b"old").unwrap();
    drop(fs);
    for torn in TORN {
        let whole = (0..150).any(|remaining| {
            let mut bytes = image.clone();
            let mut unreadable = BTreeSet::new();
            let mut fs = FileSystem::mount(Cut {
                disk: disk(&mut bytes),
                remaining,
                torn,
                unreadable: &mut unreadable,
            })
            .unwrap();
            let result = change(&mut fs);
            if result.is_err() {
                assert_eq!(result, Err(Error::Device(block::Error::Io)));
            }
            drop(fs);
            let fs = FileSystem::mount(FaultyDisk::new(
                &mut bytes,
                unreadable,
                block::Error::Media,
            ));
            let mut fs = fs.unwrap_or_else(|error| panic!("{torn:?} at {remaining}: {error:?}"));
            assert_eq!(contents(&mut fs, "/other"), b"untouched");
            let data = contents(&mut fs, "/file");
            assert!(
                data == new || (result.is_err() && data == b"old"),
                "{torn:?} at {remaining}"
            );
            // Any unreadable log sector was healed during recovery, so remounting succeeds again.
            let remaining_bad = fs.into_device().bad;
            assert!(
                !remaining_bad.contains(&1) && !remaining_bad.contains(&2),
                "unhealed log sector: {remaining_bad:?}"
            );
            let mut fs = FileSystem::mount(FaultyDisk::new(
                &mut bytes,
                remaining_bad,
                block::Error::Media,
            ))
            .unwrap();
            assert_eq!(contents(&mut fs, "/file"), data);
            // It can still be changed, too.
            fs.remove("/file").unwrap();
            assert_eq!(fs.free_blocks(), 29);
            result.is_ok()
        });
        assert!(whole, "never finished a write");
    }
}

#[test]
fn interrupt_every_write_and_flush() {
    let new = vec![7; 12 * BLOCK_SIZE + 1];
    interrupt(&new, |fs| fs.put("/file", &new));
    interrupt(&new, |fs| {
        let mut draft = fs.create("/file")?;
        for part in new.chunks(1000) {
            fs.append(&mut draft, part)?;
        }
        fs.finish(draft).map_err(|(error, _)| error)
    });
    let new = [&b"old"[..], &[7; 2 * BLOCK_SIZE]].concat();
    interrupt(&new, |fs| {
        let mut draft = fs.extend("/file")?;
        fs.append(&mut draft, &new[3..])?;
        fs.finish(draft).map_err(|(error, _)| error)
    });
}

/// Whatever cuts it off, there is the old file with the new one beside it, or only the new one in its
/// place. That takes one sector of the table or two.
#[test]
fn interrupt_a_rename_that_replaces() {
    let new = vec![7; 13 * BLOCK_SIZE];
    for between in [0, 4] {
        let mut image = vec![0; 32 * BLOCK_SIZE];
        let mut fs = FileSystem::format(disk(&mut image)).unwrap();
        fs.put("/file", b"old").unwrap();
        for i in 0..between {
            fs.mkdir(&format!("/{i}")).unwrap();
        }
        fs.put("/new", &new).unwrap();
        drop(fs);
        for torn in TORN {
            let mut whole = None;
            let mut old_ones = 0;
            for remaining in 0..30 {
                let mut bytes = image.clone();
                let mut unreadable = BTreeSet::new();
                let mut fs = FileSystem::mount(Cut {
                    disk: disk(&mut bytes),
                    remaining,
                    torn,
                    unreadable: &mut unreadable,
                })
                .unwrap();
                let result = fs.rename("/new", "/file");
                drop(fs);
                let mut fs = FileSystem::mount(FaultyDisk::new(
                    &mut bytes,
                    unreadable,
                    block::Error::Media,
                ))
                .unwrap_or_else(|error| panic!("{torn:?} at {remaining}: {error:?}"));
                let count = fs.list("/").unwrap().len() - between;
                if contents(&mut fs, "/file") == new {
                    assert_eq!((count, fs.free_blocks()), (1, 30 - 14));
                } else {
                    assert_eq!(result, Err(Error::Device(block::Error::Io)));
                    assert_eq!((count, fs.free_blocks()), (2, 30 - 15));
                    assert_eq!(contents(&mut fs, "/file"), b"old");
                    assert_eq!(contents(&mut fs, "/new"), new);
                    old_ones += 1;
                }
                if result.is_ok() {
                    whole = Some(remaining);
                    break;
                }
            }
            // The copies, a flush, the log and a flush, then the table, a flush, the log and a flush.
            let sectors = if between == 0 { 1 } else { 2 };
            assert_eq!(whole, Some(2 * sectors + 6), "{torn:?}");
            assert!(old_ones > sectors);
        }
    }
}

#[test]
fn a_rename_replaces_only_what_nobody_holds() {
    let mut bytes = vec![0; 32 * BLOCK_SIZE];
    let mut fs = FileSystem::format(disk(&mut bytes)).unwrap();
    let free = fs.free_blocks();
    fs.put("/a", b"new").unwrap();
    fs.put("/b", b"old").unwrap();
    let held = fs.open("/b", Kind::File).unwrap();
    assert_eq!(fs.rename("/a", "/b"), Err(Error::Busy));
    fs.close(held);
    // Who reads the one that moves goes on with it.
    let held = fs.open("/a", Kind::File).unwrap();
    fs.rename("/a", "/b").unwrap();
    assert_eq!(fs.path(held), "/b");
    let mut data = [0; BLOCK_SIZE];
    assert_eq!(fs.read_block(held, 0, &mut data), Ok(3));
    assert_eq!(&data[..3], b"new");
    fs.close(held);
    assert_eq!(fs.free_blocks(), free - 1);
    // One that is still written takes the place of whatever is there in the end.
    let mut draft = fs.create("/b").unwrap();
    fs.append(&mut draft, b"newer").unwrap();
    fs.put("/c", b"other").unwrap();
    fs.rename("/c", "/b").unwrap();
    finish(&mut fs, draft);
    assert_eq!(contents(&mut fs, "/b"), b"newer");
    fs.remove("/b").unwrap();
    assert_eq!(fs.free_blocks(), free);
}

fn finish<D: BlockDevice>(fs: &mut FileSystem<D>, draft: Draft) {
    fs.finish(draft).map_err(|(error, _)| error).unwrap();
}

#[test]
fn drafts_are_only_seen_in_the_end() {
    let mut bytes = vec![0; 1200 * BLOCK_SIZE];
    let mut fs = FileSystem::format(disk(&mut bytes)).unwrap();
    let free = fs.free_blocks();
    fs.mkdir("/d").unwrap();
    fs.put("/d/x", b"old").unwrap();
    let mut data: Vec<_> = (0..MAX_FILE_SIZE).map(|i| (i ^ (i >> 12)) as u8).collect();
    let mut draft = fs.create("/d/x").unwrap();
    for part in data.chunks(1021) {
        fs.append(&mut draft, part).unwrap();
    }
    assert_eq!(contents(&mut fs, "/d/x"), b"old");
    // It is in the directory, not at a path.
    fs.rename("/d", "/e").unwrap();
    finish(&mut fs, draft);
    let mut fs = FileSystem::mount(fs.into_device()).unwrap();
    assert!(contents(&mut fs, "/e/x") == data);
    assert_eq!(fs.free_blocks(), free - MAX_FILE_SIZE / BLOCK_SIZE - 1);

    let mut draft = fs.extend("/e/x").unwrap();
    assert_eq!(fs.append(&mut draft, b"!"), Err(Error::FileTooLarge));
    assert_eq!(fs.append(&mut draft, b""), Err(Error::FileTooLarge));
    let (error, draft) = fs.finish(draft).err().unwrap();
    assert_eq!(error, Error::FileTooLarge);
    fs.forget(*draft);

    data.truncate(20 * BLOCK_SIZE + 5);
    fs.truncate("/e/x", data.len()).unwrap();
    let before = fs.free_blocks();
    for more in [0, BLOCK_SIZE - 5, 0, 1, 9000] {
        let old = fs.free_blocks();
        let mut draft = fs.extend("/e/x").unwrap();
        fs.append(&mut draft, &vec![3; more]).unwrap();
        fs.forget(draft);
        assert_eq!(fs.free_blocks(), old);
        let mut draft = fs.extend("/e/x").unwrap();
        fs.append(&mut draft, &vec![4; more]).unwrap();
        assert!(contents(&mut fs, "/e/x") == data);
        finish(&mut fs, draft);
        data.resize(data.len() + more, 4);
        fs = FileSystem::mount(fs.into_device()).unwrap();
        assert!(contents(&mut fs, "/e/x") == data);
    }
    assert_eq!(fs.free_blocks(), before - 3);
    fs.remove("/e/x").unwrap();
    fs.remove("/e").unwrap();
    assert_eq!(fs.free_blocks(), free);
}

#[test]
fn what_is_held_stays() {
    let mut bytes = vec![0; 32 * BLOCK_SIZE];
    let mut fs = FileSystem::format(disk(&mut bytes)).unwrap();
    let free = fs.free_blocks();
    fs.mkdir("/d").unwrap();
    let old: Vec<_> = (0..BLOCK_SIZE + 10).map(|i| i as u8).collect();
    fs.put("/d/x", &old).unwrap();
    assert_eq!(fs.open("/d/x", Kind::Directory), Err(Error::NotDirectory));
    assert_eq!(fs.open("/d", Kind::File), Err(Error::IsDirectory));
    let id = fs.open("/d/x", Kind::File).unwrap();
    assert_eq!(fs.open("/d/x", Kind::File), Ok(id));
    let new = fs.create("/d/x").unwrap();
    let mut new = Some(new);
    for _ in 0..2 {
        assert_eq!(fs.put("/d/x", b"new"), Err(Error::Busy));
        assert_eq!(fs.write("/d/x", 0, b"new"), Err(Error::Busy));
        assert_eq!(fs.truncate("/d/x", 1), Err(Error::Busy));
        assert_eq!(fs.remove("/d/x"), Err(Error::Busy));
        let (error, draft) = fs.finish(new.take().unwrap()).err().unwrap();
        assert_eq!(error, Error::Busy);
        new = Some(*draft);
        let mut data = [0xaa; BLOCK_SIZE];
        assert_eq!(fs.read_block(id, 0, &mut data), Ok(BLOCK_SIZE));
        assert_eq!(data, old[..BLOCK_SIZE]);
        assert_eq!(fs.read_block(id, 1, &mut data), Ok(10));
        assert_eq!(data[..10], old[BLOCK_SIZE..]);
        assert_eq!(fs.read_block(id, 2, &mut data), Ok(0));
        assert_eq!(fs.size(id), old.len());
        fs.close(id);
    }
    fs.rename("/d/x", "/d/y").unwrap();
    finish(&mut fs, new.unwrap());
    assert_eq!(contents(&mut fs, "/d/x"), b"");
    assert_eq!(contents(&mut fs, "/d/y"), old);

    // The blocks of a file belong to those who extend it, too.
    let mut first = fs.extend("/d/y").unwrap();
    let second = fs.extend("/d/y").unwrap();
    fs.append(&mut first, b"more").unwrap();
    let (error, first) = fs.finish(first).err().unwrap();
    assert_eq!(error, Error::Busy);
    fs.forget(second);
    fs.rename("/d/y", "/d/z").unwrap();
    let (error, first) = fs.finish(*first).err().unwrap();
    assert_eq!(error, Error::Busy);
    fs.rename("/d/z", "/d/y").unwrap();
    finish(&mut fs, *first);
    assert_eq!(contents(&mut fs, "/d/y"), [&old[..], b"more"].concat());

    // So that nobody else gets its number.
    let directory = fs.open("/d", Kind::Directory).unwrap();
    let mut names = Vec::new();
    let mut last = 0;
    while let Some((id, entry)) = fs.next_entry(directory, last).unwrap() {
        names.push(entry.name.to_string());
        last = id;
    }
    names.sort();
    assert_eq!(names, ["x", "y"]);
    assert_eq!(fs.path(directory), "/d");
    fs.rename("/d", "/e").unwrap();
    assert_eq!(fs.path(directory), "/e");
    assert_eq!(fs.path(ROOT), "/");
    fs.remove("/e/x").unwrap();
    fs.remove("/e/y").unwrap();
    assert_eq!(fs.remove("/e"), Err(Error::Busy));
    let draft = fs.create("/e/x").unwrap();
    fs.close(directory);
    assert_eq!(fs.remove("/e"), Err(Error::Busy));
    fs.forget(draft);
    fs.remove("/e").unwrap();
    assert_eq!(fs.free_blocks(), free);
}

#[test]
fn a_draft_on_a_full_disk() {
    let mut bytes = vec![0; 6 * BLOCK_SIZE];
    let mut fs = FileSystem::format(disk(&mut bytes)).unwrap();
    fs.put("/old", b"old").unwrap();
    let mut draft = fs.create("/old").unwrap();
    fs.append(&mut draft, &[1; 3 * BLOCK_SIZE + 1]).unwrap();
    assert_eq!(fs.free_blocks(), 0);
    // For the last byte there is no block. It can be finished once there is.
    let (error, draft) = fs.finish(draft).err().unwrap();
    assert_eq!(error, Error::NoSpace);
    fs.remove("/old").unwrap();
    finish(&mut fs, *draft);
    assert_eq!(contents(&mut fs, "/old"), [1; 3 * BLOCK_SIZE + 1]);
    fs.remove("/old").unwrap();
    fs.put("/old", b"old").unwrap();
    let mut draft = fs.create("/new").unwrap();
    assert_eq!(
        fs.append(&mut draft, &[1; 5 * BLOCK_SIZE]),
        Err(Error::NoSpace)
    );
    // It has a hole, so it never becomes a file.
    let (error, draft) = fs.finish(draft).err().unwrap();
    assert_eq!(error, Error::NoSpace);
    fs.forget(*draft);
    assert_eq!(fs.free_blocks(), 3);
    assert_eq!(fs.metadata("/new"), Err(Error::NotFound));
    assert_eq!(contents(&mut fs, "/old"), b"old");
}

#[test]
fn shrink_an_indirect_file_on_a_full_disk() {
    let mut bytes = vec![0; 17 * BLOCK_SIZE];
    let mut fs = FileSystem::format(disk(&mut bytes)).unwrap();
    fs.put("/big", &[5; 14 * BLOCK_SIZE]).unwrap();
    assert_eq!(fs.free_blocks(), 0);
    fs.truncate("/big", 13 * BLOCK_SIZE).unwrap();
    assert_eq!(fs.free_blocks(), 1);
    fs.write("/big", 1, b"!").unwrap();
    fs.put("/small", &[9; BLOCK_SIZE]).unwrap();
    let mut fs = FileSystem::mount(fs.into_device()).unwrap();
    let mut expected = vec![5; 13 * BLOCK_SIZE];
    expected[1] = b'!';
    assert_eq!(contents(&mut fs, "/big"), expected);
    assert_eq!(contents(&mut fs, "/small"), [9; BLOCK_SIZE]);
}

#[test]
fn log_read_errors_and_double_power_cuts() {
    let mut image = vec![0; 32 * BLOCK_SIZE];
    let mut fs = FileSystem::format(disk(&mut image)).unwrap();
    fs.put("/file", b"v1").unwrap();
    fs.put("/file", b"v2").unwrap();
    drop(fs);

    // Non-Media read errors (card pulled, bus I/O, timeout) on either log sector must fail mount
    // rather than silently discarding a log slot.
    for sector in [1, 2] {
        for error in [
            block::Error::Io,
            block::Error::Timeout,
            block::Error::NoDevice,
        ] {
            let mut bytes = image.clone();
            let result = FileSystem::mount(FaultyDisk::new(
                &mut bytes,
                BTreeSet::from([sector]),
                error,
            ));
            assert_eq!(
                result.err(),
                Some(Error::Device(error)),
                "sector {sector}, {error:?}"
            );
        }
    }

    // Both log sectors returning Media must also fail mount.
    {
        let mut bytes = image.clone();
        let result = FileSystem::mount(FaultyDisk::new(
            &mut bytes,
            BTreeSet::from([1, 2]),
            block::Error::Media,
        ));
        assert_eq!(result.err(), Some(Error::Device(block::Error::Media)));
    }

    // Either log sector alone returning Media recovers from the other and heals itself.
    for sector in [1, 2] {
        let mut bytes = image.clone();
        let mut fs = FileSystem::mount(FaultyDisk::new(
            &mut bytes,
            BTreeSet::from([sector]),
            block::Error::Media,
        ))
        .unwrap();
        assert_eq!(contents(&mut fs, "/file"), b"v2");
        assert!(
            fs.into_device().bad.is_empty(),
            "sector {sector} was not healed"
        );
    }

    // A second power cut during recovery itself still leaves the volume mountable and atomic.
    let new = vec![4; 4 * BLOCK_SIZE];
    for first_cut in 0..20 {
        for second_cut in 0..8 {
            let mut bytes = image.clone();
            let mut unreadable = BTreeSet::new();
            let mut fs = FileSystem::mount(Cut {
                disk: disk(&mut bytes),
                remaining: first_cut,
                torn: Torn::Unreadable,
                unreadable: &mut unreadable,
            })
            .unwrap();
            let _ = fs.put("/file", &new);
            drop(fs);
            // Cut power again during recovery.
            let _ = FileSystem::mount(Cut {
                disk: disk(&mut bytes),
                remaining: second_cut,
                torn: Torn::Unreadable,
                unreadable: &mut unreadable,
            });
            // Third mount must succeed cleanly and preserve either old or new file.
            let mut fs = FileSystem::mount(FaultyDisk::new(
                &mut bytes,
                unreadable,
                block::Error::Media,
            ))
            .unwrap_or_else(|error| panic!("cuts ({first_cut}, {second_cut}): {error:?}"));
            let data = contents(&mut fs, "/file");
            assert!(data == b"v2" || data == new, "cuts ({first_cut}, {second_cut})");
        }
    }
}
