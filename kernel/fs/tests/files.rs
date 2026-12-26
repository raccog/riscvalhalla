use block::{BlockDevice, MemoryDisk, Partition, SECTOR_SIZE, Sector};
use fs::{BLOCK_SIZE, Error, FileSystem, Kind, MAX_FILE_SIZE, MAX_NAME};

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
    assert_eq!(fs.rename("/a", "/b"), Err(Error::AlreadyExists));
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
    for offset in [8, SECTOR_SIZE, BLOCK_SIZE + 10, 15 * BLOCK_SIZE] {
        bytes[offset] ^= 1;
        assert!(matches!(
            FileSystem::mount(disk(&mut bytes)),
            Err(Error::Corrupt)
        ));
        bytes[offset] ^= 1;
    }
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

/// Interrupt any sector write or flush, with all preceding writes preserved.
struct Cut<'a> {
    disk: MemoryDisk<'a>,
    remaining: usize,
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
        self.disk.read(sector, data)
    }

    fn write(&mut self, sector: u64, data: &Sector) -> Result<(), block::Error> {
        self.step()?;
        self.disk.write(sector, data)
    }

    fn flush(&mut self) -> Result<(), block::Error> {
        self.step()
    }
}

#[test]
fn interrupt_every_write_and_flush() {
    let mut image = vec![0; 32 * BLOCK_SIZE];
    let mut fs = FileSystem::format(disk(&mut image)).unwrap();
    fs.put("/other", b"untouched").unwrap();
    fs.put("/file", b"old").unwrap();
    drop(fs);
    let new = vec![7; 12 * BLOCK_SIZE + 1];
    for remaining in 0..150 {
        let mut bytes = image.clone();
        let mut fs = FileSystem::mount(Cut {
            disk: disk(&mut bytes),
            remaining,
        })
        .unwrap();
        let result = fs.put("/file", &new);
        if result.is_err() {
            assert_eq!(result, Err(Error::Device(block::Error::Io)));
        }
        drop(fs);
        let mut fs = FileSystem::mount(disk(&mut bytes)).unwrap();
        assert_eq!(contents(&mut fs, "/other"), b"untouched");
        let data = contents(&mut fs, "/file");
        assert!(
            data == new || (result.is_err() && data == b"old"),
            "cut at {remaining}"
        );
        fs.remove("/file").unwrap();
        assert_eq!(fs.free_blocks(), 29);
        if result.is_ok() {
            return;
        }
    }
    panic!("never finished a write");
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
