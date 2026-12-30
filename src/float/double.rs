use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Double {
    pub sign: u64,
    pub exponent: i32,
    pub fraction: u64,
}

impl Double {
    pub fn pack(self) -> u64 {
        ((self.sign & D_SIGN_MASK) << D_SIGN_SHIFT)
            | (((self.exponent as u64) & D_EXPONENT_MASK) << D_EXPONENT_SHIFT)
            | (self.fraction & D_FRACTION_MASK)
    }

    pub const fn is_nan(self) -> bool {
        self.exponent == 0x7ff && self.fraction != 0
    }

    pub const fn is_snan(self) -> bool {
        self.is_nan() && (self.fraction & D_QNAN_BIT) == 0
    }

    pub const fn is_inf(self) -> bool {
        self.exponent == 0x7ff && self.fraction == 0
    }

    pub const fn is_zero(self) -> bool {
        self.exponent == 0 && self.fraction == 0
    }

    /// Returns `(exp, sig)` where value = `(-1)^sign * sig * 2^(exp - 1075)`.
    /// Subnormals share `exp = 1` with the smallest normal so magnitude compares
    /// lexicographically on `(exp, sig)`.
    pub(super) const fn effective_exp_sig(self) -> (i32, u64) {
        if self.exponent == 0 {
            (1, self.fraction)
        } else {
            (self.exponent, D_IMPLICIT_BIT | self.fraction)
        }
    }

    /// Normalizes a finite non-zero double so bit 52 of `sig` is set
    /// (`1 << 52 <= sig < 1 << 53`), returning `(exp, sig)` where
    /// value = `(-1)^sign * sig * 2^(exp - 1075)`.
    pub(super) const fn normalized_exp_sig(self) -> (i32, u64) {
        if self.exponent == 0 {
            let lz = self.fraction.leading_zeros() - 11;
            (1 - lz as i32, self.fraction << lz)
        } else {
            (self.exponent, D_IMPLICIT_BIT | self.fraction)
        }
    }
}

pub fn unpack_double(f: u64) -> Double {
    let sign = f >> D_SIGN_SHIFT;
    let exponent = ((f >> D_EXPONENT_SHIFT) & D_EXPONENT_MASK) as i32;
    let fraction = f & D_FRACTION_MASK;
    Double {
        sign,
        exponent,
        fraction,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DoubleResult {
    pub bits: u64,
    pub flags: u64,
}

/// Maps non-NaN IEEE 754 double-precision encodings to a monotonic unsigned key
/// where `-Inf < ... < -0.0 < +0.0 < ... < +Inf`.
pub(super) const fn total_order_key_d(bits: u64) -> u64 {
    if (bits & (1u64 << D_SIGN_SHIFT)) != 0 {
        !bits
    } else {
        bits ^ (1u64 << D_SIGN_SHIFT)
    }
}

/// 256-bit unsigned integer used to accumulate the full 106-bit product plus
/// aligned addend in double-precision fused multiply-add without premature rounding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct U256(pub(super) u128, pub(super) u128);

impl U256 {
    pub(super) const fn is_zero(self) -> bool {
        self.0 == 0 && self.1 == 0
    }

    pub(super) const fn leading_zeros(self) -> u32 {
        if self.0 != 0 {
            self.0.leading_zeros()
        } else {
            128 + self.1.leading_zeros()
        }
    }

    pub(super) const fn shl(self, shift: u32) -> Self {
        if shift == 0 {
            self
        } else if shift < 128 {
            Self(
                (self.0 << shift) | (self.1 >> (128 - shift)),
                self.1 << shift,
            )
        } else if shift < 256 {
            Self(self.1 << (shift - 128), 0)
        } else {
            Self(0, 0)
        }
    }

    pub(super) const fn shr_jam(self, shift: u32) -> Self {
        if shift == 0 {
            self
        } else if shift < 128 {
            let sticky = ((self.1 & ((1u128 << shift) - 1)) != 0) as u128;
            let lo = (self.1 >> shift) | (self.0 << (128 - shift)) | sticky;
            Self(self.0 >> shift, lo)
        } else if shift == 128 {
            let sticky = (self.1 != 0) as u128;
            Self(0, self.0 | sticky)
        } else if shift < 256 {
            let s = shift - 128;
            let sticky = (self.1 != 0 || (self.0 & ((1u128 << s) - 1)) != 0) as u128;
            Self(0, (self.0 >> s) | sticky)
        } else {
            Self(0, (self.0 != 0 || self.1 != 0) as u128)
        }
    }

    pub(super) const fn add(self, rhs: Self) -> Self {
        let (lo, carry) = self.1.overflowing_add(rhs.1);
        let hi = self.0 + rhs.0 + (carry as u128);
        Self(hi, lo)
    }

    pub(super) const fn sub(self, rhs: Self) -> Self {
        let (lo, borrow) = self.1.overflowing_sub(rhs.1);
        let hi = self.0 - rhs.0 - (borrow as u128);
        Self(hi, lo)
    }
}

/// Rounds and packs a non-zero double significand positioned with 3 GRS bits in
/// bits 2..0 (so a normal 53-bit significand sits in bits 55..3, and a subnormal
/// has `exp == 1` with bit 55 clear).
pub(super) fn round_and_pack_d(
    sign: u64,
    mut exp: i32,
    sig_grs: u64,
    rm: RoundingMode,
) -> DoubleResult {
    let mut mant = sig_grs >> 3;
    let guard = ((sig_grs >> 2) & 1) != 0;
    let round_bit = ((sig_grs >> 1) & 1) != 0;
    let sticky_bit = (sig_grs & 1) != 0;
    let sticky = round_bit || sticky_bit;
    let inexact = guard || sticky;

    // IEEE 754-2008 §7.5 (tininess after rounding, required by RISC-V):
    // a result is tiny iff its rounded magnitude computed with an unbounded
    // exponent range lies strictly below 2^-1022.
    let is_tiny = if mant < D_FRACTION_MASK {
        true
    } else if mant == D_FRACTION_MASK {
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
        if mant == (1u64 << 53) {
            mant >>= 1;
            exp += 1;
        }
    }

    // IEEE 754-2008 §7.4: overflow is checked on the unbounded-exponent rounded result.
    if exp >= 0x7ff {
        let overflow_to_inf = match rm {
            RoundingMode::Rne | RoundingMode::Rmm => true,
            RoundingMode::Rtz => false,
            RoundingMode::Rdn => sign == 1,
            RoundingMode::Rup => sign == 0,
        };
        let mag = if overflow_to_inf {
            D_INF_MAG
        } else {
            D_MAX_FINITE_MAG
        };
        return DoubleResult {
            bits: (sign << D_SIGN_SHIFT) | mag,
            flags: FFLAGS_OF | FFLAGS_NX,
        };
    }

    let uf = if is_tiny && inexact { FFLAGS_UF } else { 0 };
    let nx = if inexact { FFLAGS_NX } else { 0 };

    if mant < D_IMPLICIT_BIT {
        return DoubleResult {
            bits: (sign << D_SIGN_SHIFT) | (mant & D_FRACTION_MASK),
            flags: uf | nx,
        };
    }

    DoubleResult {
        bits: Double {
            sign,
            exponent: exp,
            fraction: mant & D_FRACTION_MASK,
        }
        .pack(),
        flags: uf | nx,
    }
}
