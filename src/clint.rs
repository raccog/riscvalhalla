use std::any::Any;

use crate::bus::{BusError, Device};
use crate::platform::MAX_HARTS;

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

/// SiFive-compatible Core-Local Interruptor (CLINT).
///
/// Register map (relative to base), for hart `h`:
/// - `0x0000 + 4 * h`: `msip` (32-bit, bit 0 only) — drives `mip.MSIP`
/// - `0x4000 + 8 * h`: `mtimecmp` (64-bit) — `mtime >= mtimecmp` drives `mip.MTIP`
/// - `0xBFF8`: `mtime` (64-bit) — increments once per tick and backs the `time` CSR
#[derive(Debug, Clone)]
pub struct Clint {
    harts: usize,
    msip: [bool; MAX_HARTS],
    mtimecmp: [u64; MAX_HARTS],
    mtime: u64,
}

impl Default for Clint {
    fn default() -> Self {
        Self::new()
    }
}

impl Clint {
    pub fn new() -> Self {
        Self::with_harts(1)
    }

    pub fn with_harts(harts: usize) -> Self {
        assert!((1..=MAX_HARTS).contains(&harts));
        Self {
            harts,
            msip: [false; MAX_HARTS],
            // Start with comparators at max so MTIP is deasserted at reset.
            mtimecmp: [u64::MAX; MAX_HARTS],
            mtime: 0,
        }
    }

    /// The line of a hart; one that the CLINT does not have is never raised.
    #[inline]
    pub fn msip(&self, hart: usize) -> bool {
        self.msip[hart]
    }

    #[inline]
    pub fn mtip(&self, hart: usize) -> bool {
        self.mtime >= self.mtimecmp[hart]
    }

    #[inline]
    pub fn mtime(&self) -> u64 {
        self.mtime
    }

    pub fn mtimecmp(&self, hart: usize) -> u64 {
        self.mtimecmp[hart]
    }

    fn msip_end(&self) -> u64 {
        CLINT_MSIP_OFFSET + 4 * self.harts as u64
    }

    /// The hart whose `mtimecmp` holds all of an access, and where in it.
    fn mtimecmp_at(&self, offset: u64, end: u64) -> Option<(usize, u64)> {
        let at = offset.checked_sub(CLINT_MTIMECMP_OFFSET)?;
        let hart = (at / 8) as usize;
        (hart < self.harts && end <= CLINT_MTIMECMP_OFFSET + 8 * (at / 8 + 1))
            .then_some((hart, at % 8))
    }
}

impl Device for Clint {
    fn read(&mut self, offset: u64, len: u64) -> Result<u64, BusError> {
        if len == 0 || len > 8 {
            return Err(BusError);
        }
        let end = offset.checked_add(len).ok_or(BusError)?;
        if offset < self.msip_end() {
            // Only the lowest byte of each register can be other than zero.
            return Ok((offset..end.min(self.msip_end()))
                .filter(|at| at % 4 == 0 && self.msip[(at / 4) as usize])
                .fold(0, |value, at| value | 1 << (8 * (at - offset))));
        }
        if let Some((hart, at)) = self.mtimecmp_at(offset, end) {
            return Ok(read_u64_slice(self.mtimecmp[hart], at, len));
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
        if offset < self.msip_end() {
            for at in (offset..end.min(self.msip_end())).filter(|at| at % 4 == 0) {
                self.msip[(at / 4) as usize] = value >> (8 * (at - offset)) & 1 != 0;
            }
            return Ok(());
        }
        if let Some((hart, at)) = self.mtimecmp_at(offset, end) {
            write_u64_slice(&mut self.mtimecmp[hart], at, len, value);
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
        *self = Self::with_harts(self.harts);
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
}
