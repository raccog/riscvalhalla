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
    /// Bus ticks per `mtime` increment (default 1; `4 * harts` matches the SoC's 48 MHz / 12 MHz).
    divider: u64,
    subticks: u64,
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
            divider: 1,
            subticks: 0,
        }
    }

    /// Sets how many bus ticks elapse per `mtime` increment (must be at least 1).
    pub fn set_divider(&mut self, divider: u64) {
        assert!(divider >= 1);
        self.divider = divider;
        self.subticks = 0;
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
        if self.divider == 1 {
            self.mtime = self.mtime.wrapping_add(1);
            return;
        }
        self.subticks += 1;
        if self.subticks >= self.divider {
            self.subticks = 0;
            self.mtime = self.mtime.wrapping_add(1);
        }
    }

    fn reset(&mut self) {
        let divider = self.divider;
        *self = Self::with_harts(self.harts);
        self.divider = divider;
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

#[cfg(test)]
mod tests;
