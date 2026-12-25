//! The virtio disk from a guest's side: the driver in `support/disk.S` goes through its
//! registers, queue, DMA and interrupts, and needs nothing built first.

use std::fs;
use std::process::Command;

use riscvalhalla::platform::{LINUX_DEFAULT_CMDLINE, LinuxLoadConfig, SYSCON_BASE, load_linux};
use riscvalhalla::{Syscon, SysconAction};

const DRIVER: &[u8] = include_bytes!("support/disk.bin");
const SECTORS: usize = 64;
const MAX_STEPS: u64 = 200_000;

/// A disk where no two sectors are the same.
fn disk() -> Vec<u8> {
    let mut x = 1u64;
    let words = (0..SECTORS * 512 / 8).flat_map(|_| {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x.to_le_bytes()
    });
    words.collect()
}

/// What the driver makes of it: the second half is the first, inverted.
fn copied(disk: &[u8]) -> Vec<u8> {
    let first = &disk[..disk.len() / 2];
    first
        .iter()
        .copied()
        .chain(first.iter().map(|byte| !byte))
        .collect()
}

#[test]
fn guest_reads_and_writes_every_sector() {
    let before = disk();
    let (mut hart, _) = load_linux(LinuxLoadConfig {
        opensbi: DRIVER,
        kernel: &[],
        initrd: None,
        dtb: None,
        disk: Some(before.clone()),
        cmdline: LINUX_DEFAULT_CMDLINE,
        dram_size: 4 << 20,
        isa: None,
        harts: 1,
    })
    .unwrap();

    let action = (0..MAX_STEPS).find_map(|_| {
        hart.step();
        hart.bus
            .device::<Syscon>(SYSCON_BASE)
            .and_then(Syscon::action)
    });
    assert_eq!(
        action,
        Some(SysconAction::Poweroff(0)),
        "a code is the check that failed in disk.S; None is a hang, at pc {:#x}",
        hart.pc
    );
    // Not assert_eq, which would print both disks.
    assert!(hart.bus.virtio().unwrap().disk() == copied(&before));
}

#[test]
fn linux_binary_writes_the_image_back_only_with_persist() {
    let dir = std::env::temp_dir().join(format!("riscvalhalla-disk-test-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let [driver, kernel, image] = ["driver.bin", "Image", "disk.img"].map(|name| dir.join(name));
    let before = disk();
    fs::write(&driver, DRIVER).unwrap();
    fs::write(&kernel, []).unwrap();
    fs::write(&image, &before).unwrap();

    let run = |options: &[&str]| {
        let output = Command::new(env!("CARGO_BIN_EXE_linux"))
            .args([&driver, &kernel])
            .arg("--disk")
            .arg(&image)
            .args(["--dram-mb", "4", "--max-steps", &MAX_STEPS.to_string()])
            .args(options)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        fs::read(&image).unwrap()
    };
    assert!(run(&[]) == before);
    assert!(run(&["--persist"]) == copied(&before));

    fs::remove_dir_all(&dir).unwrap();
}
