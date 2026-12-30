mod double;
mod double_arithmetic;
mod double_comparison;
mod double_conversion;
mod half;
mod single_arithmetic;
mod single_comparison;
mod single_conversion;

pub use double::*;
pub use double_arithmetic::*;
pub use double_comparison::*;
pub use double_conversion::*;
pub use half::*;
pub use single_arithmetic::*;
pub use single_comparison::*;
pub use single_conversion::*;

use crate::csr::{FFLAGS_DZ, FFLAGS_NV, FFLAGS_NX, FFLAGS_OF, FFLAGS_UF};
use crate::decode::{RM_DYN, RM_RDN, RM_RMM, RM_RNE, RM_RTZ, RM_RUP, sext32};

pub const SIGN_SHIFT: u32 = 31;
pub const SIGN_MASK: u32 = 1;
pub const EXPONENT_SHIFT: u32 = 23;
pub const EXPONENT_MASK: u32 = 0xff;
pub const FRACTION_MASK: u32 = 0x7f_ffff;
pub const QNAN_BIT: u32 = 1 << 22;
pub const IMPLICIT_BIT: u32 = 1 << 23;
pub const CANONICAL_NAN: u32 = 0x7fc0_0000;
pub const INF_MAG: u32 = 0x7f80_0000;
pub const MAX_FINITE_MAG: u32 = 0x7f7f_ffff;

pub const D_SIGN_SHIFT: u32 = 63;
pub const D_SIGN_MASK: u64 = 1;
pub const D_EXPONENT_SHIFT: u32 = 52;
pub const D_EXPONENT_MASK: u64 = 0x7ff;
pub const D_FRACTION_MASK: u64 = 0x000f_ffff_ffff_ffff;
pub const D_QNAN_BIT: u64 = 1 << 51;
pub const D_IMPLICIT_BIT: u64 = 1 << 52;
pub const D_CANONICAL_NAN: u64 = 0x7ff8_0000_0000_0000;
pub const D_INF_MAG: u64 = 0x7ff0_0000_0000_0000;
pub const D_MAX_FINITE_MAG: u64 = 0x7fef_ffff_ffff_ffff;

pub const H_SIGN_SHIFT: u32 = 15;
pub const H_SIGN_MASK: u16 = 1;
pub const H_EXPONENT_SHIFT: u32 = 10;
pub const H_EXPONENT_MASK: u16 = 0x1f;
pub const H_FRACTION_MASK: u16 = 0x3ff;
pub const H_QNAN_BIT: u16 = 1 << 9;
pub const H_IMPLICIT_BIT: u16 = 1 << 10;
pub const H_CANONICAL_NAN: u16 = 0x7e00;
pub const H_INF_MAG: u16 = 0x7c00;
pub const H_MAX_FINITE_MAG: u16 = 0x7bff;

pub const NAN_BOX_F16_MASK: u64 = 0xffff_ffff_ffff_0000;
pub const NAN_BOX_F32_MASK: u64 = 0xffff_ffff_0000_0000;

/// NaN-boxes a half-precision value into an FLEN=64 floating-point register
/// by setting bits 63..16 to all 1s.
#[inline]
pub const fn nan_box_f16(bits: u16) -> u64 {
    NAN_BOX_F16_MASK | (bits as u64)
}

/// Unboxes a half-precision value from an FLEN=64 floating-point register;
/// values whose upper 48 bits are not all 1s are treated as the canonical qNaN.
#[inline]
pub const fn unbox_f16(raw: u64) -> u16 {
    if (raw & NAN_BOX_F16_MASK) == NAN_BOX_F16_MASK {
        raw as u16
    } else {
        H_CANONICAL_NAN
    }
}

/// NaN-boxes a single-precision value into an FLEN=64 floating-point register
/// by setting bits 63..32 to all 1s.
#[inline]
pub const fn nan_box_f32(bits: u32) -> u64 {
    NAN_BOX_F32_MASK | (bits as u64)
}

/// Unboxes a single-precision value from an FLEN=64 floating-point register;
/// values whose upper 32 bits are not all 1s are treated as the canonical qNaN.
#[inline]
pub const fn unbox_f32(raw: u64) -> u32 {
    if (raw & NAN_BOX_F32_MASK) == NAN_BOX_F32_MASK {
        raw as u32
    } else {
        CANONICAL_NAN
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RoundingMode {
    Rne,
    Rtz,
    Rdn,
    Rup,
    Rmm,
}

impl RoundingMode {
    /// Resolves the instruction `rm` field (falling back to `frm` for `RM_DYN`),
    /// returning `None` for reserved encodings.
    pub const fn resolve(rm: u32, frm: u64) -> Option<Self> {
        let effective = if rm == RM_DYN { frm as u32 } else { rm };
        match effective {
            RM_RNE => Some(Self::Rne),
            RM_RTZ => Some(Self::Rtz),
            RM_RDN => Some(Self::Rdn),
            RM_RUP => Some(Self::Rup),
            RM_RMM => Some(Self::Rmm),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Float {
    pub sign: u32,
    pub exponent: i32,
    pub fraction: u32,
}

impl Float {
    pub fn pack(self) -> u32 {
        ((self.sign & SIGN_MASK) << SIGN_SHIFT)
            | ((self.exponent as u32 & EXPONENT_MASK) << EXPONENT_SHIFT)
            | (self.fraction & FRACTION_MASK)
    }

    pub const fn is_nan(self) -> bool {
        self.exponent == 0xff && self.fraction != 0
    }

    pub const fn is_snan(self) -> bool {
        self.is_nan() && (self.fraction & QNAN_BIT) == 0
    }

    pub const fn is_inf(self) -> bool {
        self.exponent == 0xff && self.fraction == 0
    }

    pub const fn is_zero(self) -> bool {
        self.exponent == 0 && self.fraction == 0
    }

    /// Returns `(exp, sig)` where value = `(-1)^sign * sig * 2^(exp - 150)`.
    /// Subnormals share `exp = 1` with the smallest normal so magnitude compares
    /// lexicographically on `(exp, sig)`.
    const fn effective_exp_sig(self) -> (i32, u64) {
        if self.exponent == 0 {
            (1, self.fraction as u64)
        } else {
            (self.exponent, (IMPLICIT_BIT | self.fraction) as u64)
        }
    }

    /// Normalizes a finite non-zero float so bit 23 of `sig` is set (`1 << 23 <= sig < 1 << 24`),
    /// returning `(exp, sig)` where value = `(-1)^sign * sig * 2^(exp - 150)`.
    const fn normalized_exp_sig(self) -> (i32, u64) {
        if self.exponent == 0 {
            let lz = self.fraction.leading_zeros() - 8;
            (1 - lz as i32, (self.fraction << lz) as u64)
        } else {
            (self.exponent, (IMPLICIT_BIT | self.fraction) as u64)
        }
    }
}

pub fn unpack_float(f: u32) -> Float {
    let sign = f >> SIGN_SHIFT;
    let exponent = ((f >> EXPONENT_SHIFT) & EXPONENT_MASK) as i32;
    let fraction = f & FRACTION_MASK;
    Float {
        sign,
        exponent,
        fraction,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FloatResult {
    pub bits: u32,
    pub flags: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IntResult {
    pub value: u64,
    pub flags: u64,
}

fn shift_right_jam(val: u64, shift: u32) -> u64 {
    if shift == 0 {
        val
    } else if shift >= 64 {
        u64::from(val != 0)
    } else {
        let sticky = u64::from((val & ((1u64 << shift) - 1)) != 0);
        (val >> shift) | sticky
    }
}

fn shift_right_jam_u128(val: u128, shift: u32) -> u128 {
    if shift == 0 {
        val
    } else if shift >= 128 {
        u128::from(val != 0)
    } else {
        let sticky = u128::from((val & ((1u128 << shift) - 1)) != 0);
        (val >> shift) | sticky
    }
}

/// Maps non-NaN IEEE 754 single-precision encodings to a monotonic unsigned key
/// where `-Inf < ... < -0.0 < +0.0 < ... < +Inf`.
const fn total_order_key(bits: u32) -> u32 {
    if (bits & (1 << SIGN_SHIFT)) != 0 {
        !bits
    } else {
        bits ^ (1 << SIGN_SHIFT)
    }
}

/// Rounds and packs a non-zero significand positioned with 3 GRS bits in bits 2..0
/// (so a normal 24-bit significand sits in bits 26..3, and a subnormal has `exp == 1`
/// with bit 26 clear).
fn round_and_pack(sign: u32, mut exp: i32, sig_grs: u64, rm: RoundingMode) -> FloatResult {
    let mut mant = (sig_grs >> 3) as u32;
    let guard = ((sig_grs >> 2) & 1) != 0;
    let round_bit = ((sig_grs >> 1) & 1) != 0;
    let sticky_bit = (sig_grs & 1) != 0;
    let sticky = round_bit || sticky_bit;
    let inexact = guard || sticky;

    // IEEE 754-2008 §7.5 (tininess after rounding, required by RISC-V):
    // a result is tiny iff its rounded magnitude computed with an unbounded
    // exponent range lies strictly below 2^-126. At exp == 1, a subnormal with
    // mant == MAX_SUBNORMAL only reaches 2^-126 with unbounded exponent if its
    // 24th bit (`guard`, at 2^-150) is 1 and rounding at the 2^-150 ULP carries.
    let is_tiny = if mant < FRACTION_MASK {
        true
    } else if mant == FRACTION_MASK {
        let unbounded_inexact = round_bit || sticky_bit;
        let unbounded_round_up = match rm {
            RoundingMode::Rne => round_bit,
            RoundingMode::Rtz => false,
            RoundingMode::Rdn => sign == 1 && unbounded_inexact,
            RoundingMode::Rup => sign == 0 && unbounded_inexact,
            RoundingMode::Rmm => round_bit,
        };
        !(guard && unbounded_round_up)
    } else {
        false
    };

    let round_up = match rm {
        RoundingMode::Rne => guard && (sticky || (mant & 1) != 0),
        RoundingMode::Rtz => false,
        RoundingMode::Rdn => sign == 1 && inexact,
        RoundingMode::Rup => sign == 0 && inexact,
        RoundingMode::Rmm => guard,
    };

    if round_up {
        mant += 1;
        if mant == (1 << 24) {
            mant >>= 1;
            exp += 1;
        }
    }

    // IEEE 754-2008 §7.4: overflow is checked on the unbounded-exponent rounded result.
    if exp >= 0xff {
        let overflow_to_inf = match rm {
            RoundingMode::Rne | RoundingMode::Rmm => true,
            RoundingMode::Rtz => false,
            RoundingMode::Rdn => sign == 1,
            RoundingMode::Rup => sign == 0,
        };
        let mag = if overflow_to_inf {
            INF_MAG
        } else {
            MAX_FINITE_MAG
        };
        return FloatResult {
            bits: (sign << SIGN_SHIFT) | mag,
            flags: FFLAGS_OF | FFLAGS_NX,
        };
    }

    let uf = if is_tiny && inexact { FFLAGS_UF } else { 0 };
    let nx = if inexact { FFLAGS_NX } else { 0 };

    if mant < IMPLICIT_BIT {
        return FloatResult {
            bits: (sign << SIGN_SHIFT) | (mant & FRACTION_MASK),
            flags: uf | nx,
        };
    }

    FloatResult {
        bits: Float {
            sign,
            exponent: exp,
            fraction: mant & FRACTION_MASK,
        }
        .pack(),
        flags: uf | nx,
    }
}

#[cfg(test)]
mod tests;
