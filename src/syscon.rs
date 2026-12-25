use std::any::Any;

use crate::bus::{BusError, Device};

/// SiFive Test / Finisher magic values (matching QEMU virt `sifive_test`).
pub const FINISHER_FAIL: u32 = 0x3333;
pub const FINISHER_PASS: u32 = 0x5555;
pub const FINISHER_RESET: u32 = 0x7777;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SysconAction {
    Poweroff(u16),
    Reboot,
}

/// SiFive Test / Syscon power-control device (`sifive,test1`).
///
/// OpenSBI's `fdt_reset_sifive_test` driver binds to this MMIO block to
/// implement the SBI System Reset (`SRST`) extension for Linux poweroff and
/// reboot.
#[derive(Debug, Clone, Default)]
pub struct Syscon {
    action: Option<SysconAction>,
}

impl Syscon {
    pub fn new() -> Self {
        Self { action: None }
    }

    pub fn action(&self) -> Option<SysconAction> {
        self.action
    }

    pub fn take_action(&mut self) -> Option<SysconAction> {
        self.action.take()
    }
}

impl Device for Syscon {
    fn read(&mut self, offset: u64, len: u64) -> Result<u64, BusError> {
        if len == 0 || len > 8 || offset.checked_add(len).is_none() {
            return Err(BusError);
        }
        Ok(0)
    }

    fn write(&mut self, offset: u64, len: u64, value: u64) -> Result<(), BusError> {
        if len == 0 || len > 8 || offset.checked_add(len).is_none() {
            return Err(BusError);
        }
        if offset == 0 && (len == 2 || len == 4) {
            let word = value as u32;
            match word & 0xffff {
                FINISHER_PASS => self.action = Some(SysconAction::Poweroff(0)),
                FINISHER_FAIL => {
                    let code = (word >> 16) as u16;
                    self.action = Some(SysconAction::Poweroff(if code == 0 { 1 } else { code }));
                }
                FINISHER_RESET => self.action = Some(SysconAction::Reboot),
                _ => {}
            }
        }
        Ok(())
    }

    fn reset(&mut self) {
        self.action = None;
    }

    fn copy(&self) -> Option<Box<dyn Device>> {
        Some(Box::new(self.clone()))
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

#[cfg(test)]
mod tests {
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
}
