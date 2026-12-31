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

#[test]
fn rejects_invalid_log_slots_with_valid_checksums() {
    let mut image = vec![0; 8 * BLOCK_SIZE];
    let mut fs = FileSystem::format(MemoryDisk::new(&mut image).unwrap()).unwrap();
    fs.put("/a", b"hello").unwrap();
    drop(fs);

    // Wrong tag in IDLE_LOG, odd seq in IDLE_LOG, even seq in INTENT_LOG, and sequence gap > 1.
    for mutate in [
        |img: &mut [u8]| {
            let s = &mut img[IDLE_LOG as usize * SECTOR_SIZE..][..SECTOR_SIZE];
            s[..8].copy_from_slice(INTENT);
            seal(s);
        },
        |img: &mut [u8]| {
            let s = &mut img[IDLE_LOG as usize * SECTOR_SIZE..][..SECTOR_SIZE];
            put64(s, 8, 3);
            seal(s);
        },
        |img: &mut [u8]| {
            let s = &mut img[INTENT_LOG as usize * SECTOR_SIZE..][..SECTOR_SIZE];
            put64(s, 8, 2);
            seal(s);
        },
        |img: &mut [u8]| {
            let s = &mut img[IDLE_LOG as usize * SECTOR_SIZE..][..SECTOR_SIZE];
            put64(s, 8, 6);
            seal(s);
        },
    ] {
        let mut broken = image.clone();
        mutate(&mut broken);
        let result = FileSystem::mount(MemoryDisk::new(&mut broken).unwrap());
        assert!(matches!(result, Err(Error::Corrupt)));
    }
}
