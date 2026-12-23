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

    #[inline]
    pub fn msip(&self) -> bool {
        (self.msip & 1) != 0
    }

    #[inline]
    pub fn mtip(&self) -> bool {
        self.mtime >= self.mtimecmp
    }

    #[inline]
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
        if offset < CLINT_MSIP_OFFSET + 4 {
            let overlap = end.min(CLINT_MSIP_OFFSET + 4) - offset;
            return Ok(read_u64_slice(self.msip as u64, offset, overlap));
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
        if offset < CLINT_MSIP_OFFSET + 4 {
            let overlap = end.min(CLINT_MSIP_OFFSET + 4) - offset;
            let mut reg = self.msip as u64;
            write_u64_slice(&mut reg, offset, overlap, value);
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

    #[inline]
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

    #[test]
    fn msip_64bit_subword_and_wraparound_edge_cases() {
        let mut clint = Clint::new();

        // 64-bit store/load at offset 0 accesses hart 0 msip in the low 32 bits.
        clint
            .write(CLINT_MSIP_OFFSET, 8, 0xffff_ffff_0000_0001)
            .unwrap();
        assert!(clint.msip());
        assert_eq!(clint.read(CLINT_MSIP_OFFSET, 8).unwrap(), 1);
        clint
            .write(CLINT_MSIP_OFFSET, 8, 0xffff_ffff_0000_0000)
            .unwrap();
        assert!(!clint.msip());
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
        assert!(clint.mtip());
        clint.tick();
        assert_eq!(clint.mtime(), 0);
        assert!(!clint.mtip());

        // Unmapped offsets inside CLINT read 0 and ignore writes; invalid lengths error.
        assert_eq!(clint.read(0x1000, 4).unwrap(), 0);
        assert!(clint.write(0x1000, 4, 0xdead_beef).is_ok());
        assert_eq!(clint.read(CLINT_MSIP_OFFSET, 0), Err(BusError));
        assert_eq!(clint.read(CLINT_MSIP_OFFSET, 9), Err(BusError));
        assert_eq!(clint.write(CLINT_MSIP_OFFSET, 0, 1), Err(BusError));
        assert_eq!(clint.write(CLINT_MSIP_OFFSET, 9, 1), Err(BusError));
    }
}
