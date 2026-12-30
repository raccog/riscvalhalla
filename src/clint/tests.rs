use super::*;

#[test]
fn msip_masks_to_bit_zero_and_drives_signal() {
    let mut clint = Clint::new();
    assert!(!clint.msip(0));

    clint.write(CLINT_MSIP_OFFSET, 4, 0xffff_fffe).unwrap();
    assert!(!clint.msip(0));
    assert_eq!(clint.read(CLINT_MSIP_OFFSET, 4).unwrap(), 0);

    clint.write(CLINT_MSIP_OFFSET, 4, 0xffff_ffff).unwrap();
    assert!(clint.msip(0));
    assert_eq!(clint.read(CLINT_MSIP_OFFSET, 4).unwrap(), 1);

    clint.write(CLINT_MSIP_OFFSET, 4, 0).unwrap();
    assert!(!clint.msip(0));
}

#[test]
fn mtime_and_mtimecmp_raise_and_clear_mtip() {
    let mut clint = Clint::new();
    assert!(!clint.mtip(0));
    assert_eq!(clint.mtime(), 0);

    // Arm timer 3 ticks ahead using two 32-bit writes (standard RV32 sequence).
    clint.write(CLINT_MTIMECMP_OFFSET, 4, 0xffff_ffff).unwrap();
    clint.write(CLINT_MTIMECMP_OFFSET + 4, 4, 0).unwrap();
    clint.write(CLINT_MTIMECMP_OFFSET, 4, 3).unwrap();
    assert_eq!(clint.read(CLINT_MTIMECMP_OFFSET, 8).unwrap(), 3);
    assert!(!clint.mtip(0));

    clint.tick();
    clint.tick();
    assert!(!clint.mtip(0));
    clint.tick();
    assert_eq!(clint.read(CLINT_MTIME_OFFSET, 8).unwrap(), 3);
    assert!(clint.mtip(0));

    // Writing a larger mtimecmp clears MTIP immediately.
    clint.write(CLINT_MTIMECMP_OFFSET, 8, u64::MAX).unwrap();
    assert!(!clint.mtip(0));
}

#[test]
fn msip_64bit_subword_and_wraparound_edge_cases() {
    let mut clint = Clint::new();

    // 64-bit store/load at offset 0 accesses hart 0 msip in the low 32 bits.
    clint
        .write(CLINT_MSIP_OFFSET, 8, 0xffff_ffff_0000_0001)
        .unwrap();
    assert!(clint.msip(0));
    assert_eq!(clint.read(CLINT_MSIP_OFFSET, 8).unwrap(), 1);
    clint
        .write(CLINT_MSIP_OFFSET, 8, 0xffff_ffff_0000_0000)
        .unwrap();
    assert!(!clint.msip(0));
    assert_eq!(clint.read(CLINT_MSIP_OFFSET, 8).unwrap(), 0);

    // Byte-level writes to mtimecmp and mtime update only the targeted slice.
    clint
        .write(CLINT_MTIMECMP_OFFSET, 8, 0x0102_0304_0506_0708)
        .unwrap();
    clint.write(CLINT_MTIMECMP_OFFSET + 2, 2, 0xaabb).unwrap();
    assert_eq!(
        clint.read(CLINT_MTIMECMP_OFFSET, 8).unwrap(),
        0x0102_0304_aabb_0708
    );
    assert_eq!(clint.read(CLINT_MTIMECMP_OFFSET + 2, 2).unwrap(), 0xaabb);

    // mtime wraps cleanly from u64::MAX to 0; MTIP reflects unsigned >= comparison.
    clint.write(CLINT_MTIMECMP_OFFSET, 8, u64::MAX).unwrap();
    clint.write(CLINT_MTIME_OFFSET, 8, u64::MAX).unwrap();
    assert!(clint.mtip(0));
    clint.tick();
    assert_eq!(clint.mtime(), 0);
    assert!(!clint.mtip(0));

    // Unmapped offsets inside CLINT read 0 and ignore writes; invalid lengths error.
    assert_eq!(clint.read(0x1000, 4).unwrap(), 0);
    assert!(clint.write(0x1000, 4, 0xdead_beef).is_ok());
    assert_eq!(clint.read(CLINT_MSIP_OFFSET, 0), Err(BusError));
    assert_eq!(clint.read(CLINT_MSIP_OFFSET, 9), Err(BusError));
    assert_eq!(clint.write(CLINT_MSIP_OFFSET, 0, 1), Err(BusError));
    assert_eq!(clint.write(CLINT_MSIP_OFFSET, 9, 1), Err(BusError));
}

#[test]
fn each_hart_has_its_own_registers() {
    let mut clint = Clint::with_harts(2);
    clint.write(4, 4, 1).unwrap();
    assert_eq!((clint.msip(0), clint.msip(1)), (false, true));
    assert_eq!(clint.read(0, 8).unwrap(), 1 << 32);
    clint.write(0, 8, 1).unwrap();
    assert_eq!((clint.msip(0), clint.msip(1)), (true, false));
    clint.write(8, 4, 1).unwrap(); // there is no third
    assert_eq!(clint.read(8, 4).unwrap(), 0);

    clint.write(CLINT_MTIMECMP_OFFSET + 8, 8, 2).unwrap();
    clint.write(CLINT_MTIMECMP_OFFSET, 8, 3).unwrap();
    clint.write(CLINT_MTIMECMP_OFFSET + 16, 8, 0).unwrap();
    clint.tick();
    clint.tick();
    assert_eq!((clint.mtip(0), clint.mtip(1)), (false, true));
    clint.tick();
    assert_eq!((clint.mtip(0), clint.mtip(1)), (true, true));
    assert_eq!(clint.read(CLINT_MTIMECMP_OFFSET + 8, 8).unwrap(), 2);
    assert_eq!(clint.read(CLINT_MTIMECMP_OFFSET + 16, 8).unwrap(), 0);

    clint.reset();
    assert_eq!((clint.mtip(0), clint.mtip(1)), (false, false));
    clint.write(4, 4, 1).unwrap();
    assert!(clint.msip(1));
}

#[test]
fn mtime_divider_scales_ticks_and_survives_reset() {
    let mut clint = Clint::with_harts(2);
    clint.set_divider(4);
    for _ in 0..3 {
        clint.tick();
        assert_eq!(clint.mtime(), 0);
    }
    clint.tick();
    assert_eq!(clint.mtime(), 1);
    for _ in 0..4 {
        clint.tick();
    }
    assert_eq!(clint.mtime(), 2);

    clint.reset();
    assert_eq!(clint.mtime(), 0);
    for _ in 0..3 {
        clint.tick();
        assert_eq!(clint.mtime(), 0);
    }
    clint.tick();
    assert_eq!(clint.mtime(), 1);
}
