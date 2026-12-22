use std::any::Any;

use crate::bus::{BusError, Device};

pub const CLINT_MSIP_OFFSET: u64 = 0x0000;
pub const CLINT_MTIMECMP_OFFSET: u64 = 0x4000;
pub const CLINT_MTIME_OFFSET: u64 = 0xBFF8;

fn read_u64_slice(val: u64, byte_off: u64, len: u64) -> u64 {
    let shift = byte_off * 8;
    let mask = if len >= 8 {
        u64::MAX
    } else {
        (1u64 << (len * 8)) - 1
    };
    (val >> shift) & mask
}

fn write_u64_slice(val: &mut u64, byte_off: u64, len: u64, written: u64) {
    let shift = byte_off * 8;
    let mask = if len >= 8 {
        u64::MAX
    } else {
        (1u64 << (len * 8)) - 1
    };
    *val = (*val & !(mask << shift)) | ((written & mask) << shift);
}

/// SiFive-compatible Core-Local Interruptor (CLINT) for hart 0.
///
/// Register map (relative to base):
/// - `0x0000`: `msip` (32-bit, bit 0 only) — drives `mip.MSIP`
/// - `0x4000`: `mtimecmp` (64-bit) — `mtime >= mtimecmp` drives `mip.MTIP`
/// - `0xBFF8`: `mtime` (64-bit) — increments once per tick and backs the `time` CSR
#[derive(Debug, Clone)]
pub struct Clint {
    msip: u32,
    mtimecmp: u64,
    mtime: u64,
}

impl Default for Clint {
    fn default() -> Self {
        Self::new()
    }
}

impl Clint {
    pub fn new() -> Self {
        Self {
            msip: 0,
            // Start with comparator at max so MTIP is deasserted at reset.
            mtimecmp: u64::MAX,
            mtime: 0,
        }
    }

    pub fn msip(&self) -> bool {
        (self.msip & 1) != 0
    }

    pub fn mtip(&self) -> bool {
        self.mtime >= self.mtimecmp
    }

    pub fn mtime(&self) -> u64 {
        self.mtime
    }

    pub fn mtimecmp(&self) -> u64 {
        self.mtimecmp
    }
}

impl Device for Clint {
    fn read(&mut self, offset: u64, len: u64) -> Result<u64, BusError> {
        if len == 0 || len > 8 {
            return Err(BusError);
        }
        let end = offset.checked_add(len).ok_or(BusError)?;
        if end <= CLINT_MSIP_OFFSET + 4 {
            return Ok(read_u64_slice(self.msip as u64, offset, len));
        }
        if offset >= CLINT_MTIMECMP_OFFSET && end <= CLINT_MTIMECMP_OFFSET + 8 {
            return Ok(read_u64_slice(
                self.mtimecmp,
                offset - CLINT_MTIMECMP_OFFSET,
                len,
            ));
        }
        if offset >= CLINT_MTIME_OFFSET && end <= CLINT_MTIME_OFFSET + 8 {
            return Ok(read_u64_slice(self.mtime, offset - CLINT_MTIME_OFFSET, len));
        }
        Ok(0)
    }

    fn write(&mut self, offset: u64, len: u64, value: u64) -> Result<(), BusError> {
        if len == 0 || len > 8 {
            return Err(BusError);
        }
        let end = offset.checked_add(len).ok_or(BusError)?;
        if end <= CLINT_MSIP_OFFSET + 4 {
            let mut reg = self.msip as u64;
            write_u64_slice(&mut reg, offset, len, value);
            self.msip = (reg as u32) & 1;
            return Ok(());
        }
        if offset >= CLINT_MTIMECMP_OFFSET && end <= CLINT_MTIMECMP_OFFSET + 8 {
            write_u64_slice(
                &mut self.mtimecmp,
                offset - CLINT_MTIMECMP_OFFSET,
                len,
                value,
            );
            return Ok(());
        }
        if offset >= CLINT_MTIME_OFFSET && end <= CLINT_MTIME_OFFSET + 8 {
            write_u64_slice(&mut self.mtime, offset - CLINT_MTIME_OFFSET, len, value);
            return Ok(());
        }
        Ok(())
    }

    fn tick(&mut self) {
        self.mtime = self.mtime.wrapping_add(1);
    }

    fn reset(&mut self) {
        self.msip = 0;
        self.mtimecmp = u64::MAX;
        self.mtime = 0;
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
    fn msip_masks_to_bit_zero_and_drives_signal() {
        let mut clint = Clint::new();
        assert!(!clint.msip());

        clint.write(CLINT_MSIP_OFFSET, 4, 0xffff_fffe).unwrap();
        assert!(!clint.msip());
        assert_eq!(clint.read(CLINT_MSIP_OFFSET, 4).unwrap(), 0);

        clint.write(CLINT_MSIP_OFFSET, 4, 0xffff_ffff).unwrap();
        assert!(clint.msip());
        assert_eq!(clint.read(CLINT_MSIP_OFFSET, 4).unwrap(), 1);

        clint.write(CLINT_MSIP_OFFSET, 4, 0).unwrap();
        assert!(!clint.msip());
    }

    #[test]
    fn mtime_and_mtimecmp_raise_and_clear_mtip() {
        let mut clint = Clint::new();
        assert!(!clint.mtip());
        assert_eq!(clint.mtime(), 0);

        // Arm timer 3 ticks ahead using two 32-bit writes (standard RV32 sequence).
        clint.write(CLINT_MTIMECMP_OFFSET, 4, 0xffff_ffff).unwrap();
        clint.write(CLINT_MTIMECMP_OFFSET + 4, 4, 0).unwrap();
        clint.write(CLINT_MTIMECMP_OFFSET, 4, 3).unwrap();
        assert_eq!(clint.read(CLINT_MTIMECMP_OFFSET, 8).unwrap(), 3);
        assert!(!clint.mtip());

        clint.tick();
        clint.tick();
        assert!(!clint.mtip());
        clint.tick();
        assert_eq!(clint.read(CLINT_MTIME_OFFSET, 8).unwrap(), 3);
        assert!(clint.mtip());

        // Writing a larger mtimecmp clears MTIP immediately.
        clint.write(CLINT_MTIMECMP_OFFSET, 8, u64::MAX).unwrap();
        assert!(!clint.mtip());
    }
}
