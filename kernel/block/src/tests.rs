use super::*;

fn exercise(disk: &mut impl BlockDevice) {
    assert_eq!(disk.capacity(), 3);
    let mut data = [0xff; SECTOR_SIZE];
    for i in 0..3 {
        disk.read(i, &mut data).unwrap();
        assert_eq!(data, [0; SECTOR_SIZE]);
        disk.write(i, &[i as u8 + 1; SECTOR_SIZE]).unwrap();
    }
    disk.flush().unwrap();
    for i in [3, u64::MAX] {
        assert_eq!(disk.read(i, &mut data), Err(Error::OutOfBounds));
        assert_eq!(disk.write(i, &data), Err(Error::OutOfBounds));
    }
    for i in 0..3 {
        disk.read(i, &mut data).unwrap();
        assert_eq!(data, [i as u8 + 1; SECTOR_SIZE]);
    }
}

#[test]
fn partition_is_bounded() {
    let mut bytes = [0; 5 * SECTOR_SIZE];
    assert_eq!(MemoryDisk::new(&mut []).err(), Some(Error::InvalidSize));
    assert!(MemoryDisk::new(&mut bytes[1..]).is_err());
    for (start, len) in [(1, 0), (3, 3), (1, u64::MAX), (u64::MAX, 1)] {
        assert!(Partition::new(MemoryDisk::new(&mut bytes).unwrap(), start, len).is_err());
    }
    let mut volume = Partition::new(MemoryDisk::new(&mut bytes).unwrap(), 1, 3).unwrap();
    exercise(&mut volume);
    let mut two = [[0; SECTOR_SIZE]; 2];
    volume.read_all(1, &mut two).unwrap();
    assert_eq!(two, [[2; SECTOR_SIZE], [3; SECTOR_SIZE]]);
    volume.write_all(0, &two).unwrap();
    for at in [2, 3, u64::MAX] {
        assert_eq!(volume.read_all(at, &mut two), Err(Error::OutOfBounds));
        assert_eq!(volume.write_all(at, &two), Err(Error::OutOfBounds));
    }
    let mut data = [0; SECTOR_SIZE];
    volume.read(1, &mut data).unwrap();
    assert_eq!(data, [3; SECTOR_SIZE]);
    assert_eq!(&bytes[..SECTOR_SIZE], &[0; SECTOR_SIZE]);
    assert_eq!(&bytes[4 * SECTOR_SIZE..], &[0; SECTOR_SIZE]);
}

#[cfg(feature = "host")]
#[test]
fn file_survives_reopening() {
    let path = std::env::temp_dir().join(std::format!("rvh-block-{}", std::process::id()));
    assert!(FileDisk::create(&path, u64::MAX).is_err());
    let mut disk = FileDisk::create(&path, 3).unwrap();
    assert!(FileDisk::open(&path).is_err());
    exercise(&mut disk);
    drop(disk);
    assert!(FileDisk::create(&path, 1).is_err());
    let mut disk = FileDisk::open(&path).unwrap();
    let mut data = [0; SECTOR_SIZE];
    disk.read(2, &mut data).unwrap();
    assert_eq!(data, [3; SECTOR_SIZE]);
    drop(disk);
    std::fs::write(&path, [0; SECTOR_SIZE - 1]).unwrap();
    assert!(FileDisk::open(&path).is_err());
    std::fs::remove_file(path).unwrap();
}
