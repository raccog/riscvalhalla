use super::*;

#[test]
fn poweroff_fail_and_reboot_commands() {
    let mut syscon = Syscon::new();
    assert_eq!(syscon.action(), None);
    assert_eq!(syscon.read(0, 4).unwrap(), 0);

    syscon.write(0, 4, FINISHER_PASS as u64).unwrap();
    assert_eq!(syscon.take_action(), Some(SysconAction::Poweroff(0)));
    assert_eq!(syscon.action(), None);

    syscon
        .write(0, 4, ((42u32 << 16) | FINISHER_FAIL) as u64)
        .unwrap();
    assert_eq!(syscon.take_action(), Some(SysconAction::Poweroff(42)));

    // FAIL with exit code 0 defaults to 1 so callers see a failure status.
    syscon.write(0, 4, FINISHER_FAIL as u64).unwrap();
    assert_eq!(syscon.take_action(), Some(SysconAction::Poweroff(1)));

    syscon.write(0, 4, FINISHER_RESET as u64).unwrap();
    assert_eq!(syscon.action(), Some(SysconAction::Reboot));

    syscon.reset();
    assert_eq!(syscon.action(), None);

    // Unknown values and non-zero offsets are ignored; invalid lengths error.
    syscon.write(0, 4, 0x1234).unwrap();
    syscon.write(4, 4, FINISHER_PASS as u64).unwrap();
    assert_eq!(syscon.action(), None);
    assert_eq!(syscon.read(0, 0), Err(BusError));
    assert_eq!(syscon.write(0, 9, 0), Err(BusError));
}
