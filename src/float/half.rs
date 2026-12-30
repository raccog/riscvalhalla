use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Half {
    pub sign: u16,
    pub exponent: i32,
    pub fraction: u16,
}

impl Half {
    pub fn pack(self) -> u16 {
        ((self.sign & H_SIGN_MASK) << H_SIGN_SHIFT)
            | ((self.exponent as u16 & H_EXPONENT_MASK) << H_EXPONENT_SHIFT)
            | (self.fraction & H_FRACTION_MASK)
    }

    pub const fn is_nan(self) -> bool {
        self.exponent == 0x1f && self.fraction != 0
    }

    pub const fn is_snan(self) -> bool {
        self.is_nan() && (self.fraction & H_QNAN_BIT) == 0
    }

    pub const fn is_inf(self) -> bool {
        self.exponent == 0x1f && self.fraction == 0
    }

    pub const fn is_zero(self) -> bool {
        self.exponent == 0 && self.fraction == 0
    }

    /// Normalizes a finite non-zero half so bit 10 of `sig` is set
    /// (`1 << 10 <= sig < 1 << 11`), returning `(exp, sig)` where
    /// value = `(-1)^sign * sig * 2^(exp - 25)`.
    const fn normalized_exp_sig(self) -> (i32, u64) {
        if self.exponent == 0 {
            let lz = self.fraction.leading_zeros() - 5;
            (1 - lz as i32, (self.fraction << lz) as u64)
        } else {
            (self.exponent, (H_IMPLICIT_BIT | self.fraction) as u64)
        }
    }
}

pub fn unpack_half(f: u16) -> Half {
    let sign = f >> H_SIGN_SHIFT;
    let exponent = ((f >> H_EXPONENT_SHIFT) & H_EXPONENT_MASK) as i32;
    let fraction = f & H_FRACTION_MASK;
    Half {
        sign,
        exponent,
        fraction,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HalfResult {
    pub bits: u16,
    pub flags: u64,
}

/// Rounds and packs a non-zero half significand positioned with 3 GRS bits in
/// bits 2..0 (so a normal 11-bit significand sits in bits 13..3, and a subnormal
/// has `exp == 1` with bit 13 clear).
fn round_and_pack_h(sign: u16, mut exp: i32, sig_grs: u64, rm: RoundingMode) -> HalfResult {
    let mut mant = (sig_grs >> 3) as u16;
    let guard = ((sig_grs >> 2) & 1) != 0;
    let round_bit = ((sig_grs >> 1) & 1) != 0;
    let sticky_bit = (sig_grs & 1) != 0;
    let sticky = round_bit || sticky_bit;
    let inexact = guard || sticky;

    // IEEE 754-2008 §7.5 (tininess after rounding, required by RISC-V):
    // a result is tiny iff its rounded magnitude computed with an unbounded
    // exponent range lies strictly below 2^-14.
    let is_tiny = if mant < H_FRACTION_MASK {
        true
    } else if mant == H_FRACTION_MASK {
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
        if mant == (1 << 11) {
            mant >>= 1;
            exp += 1;
        }
    }

    if exp >= 0x1f {
        let overflow_to_inf = match rm {
            RoundingMode::Rne | RoundingMode::Rmm => true,
            RoundingMode::Rtz => false,
            RoundingMode::Rdn => sign == 1,
            RoundingMode::Rup => sign == 0,
        };
        let mag = if overflow_to_inf {
            H_INF_MAG
        } else {
            H_MAX_FINITE_MAG
        };
        return HalfResult {
            bits: (sign << H_SIGN_SHIFT) | mag,
            flags: FFLAGS_OF | FFLAGS_NX,
        };
    }

    let uf = if is_tiny && inexact { FFLAGS_UF } else { 0 };
    let nx = if inexact { FFLAGS_NX } else { 0 };

    if mant < H_IMPLICIT_BIT {
        return HalfResult {
            bits: (sign << H_SIGN_SHIFT) | (mant & H_FRACTION_MASK),
            flags: uf | nx,
        };
    }

    HalfResult {
        bits: Half {
            sign,
            exponent: exp,
            fraction: mant & H_FRACTION_MASK,
        }
        .pack(),
        flags: uf | nx,
    }
}

pub fn fcvt_s_h(a_bits: u16) -> FloatResult {
    let a = unpack_half(a_bits);
    if a.is_nan() {
        return FloatResult {
            bits: CANONICAL_NAN,
            flags: if a.is_snan() { FFLAGS_NV } else { 0 },
        };
    }
    if a.is_inf() {
        return FloatResult {
            bits: ((a.sign as u32) << SIGN_SHIFT) | INF_MAG,
            flags: 0,
        };
    }
    if a.is_zero() {
        return FloatResult {
            bits: (a.sign as u32) << SIGN_SHIFT,
            flags: 0,
        };
    }

    // Every finite non-zero half (including subnormals) is an exact normal single.
    let (exp_a, sig_a) = a.normalized_exp_sig();
    let s_exp = exp_a + (127 - 15);
    let s_frac = ((sig_a as u32) & (H_FRACTION_MASK as u32)) << (EXPONENT_SHIFT - H_EXPONENT_SHIFT);
    FloatResult {
        bits: Float {
            sign: a.sign as u32,
            exponent: s_exp,
            fraction: s_frac,
        }
        .pack(),
        flags: 0,
    }
}

pub fn fcvt_h_s(a_bits: u32, rm: RoundingMode) -> HalfResult {
    let a = unpack_float(a_bits);
    if a.is_nan() {
        return HalfResult {
            bits: H_CANONICAL_NAN,
            flags: if a.is_snan() { FFLAGS_NV } else { 0 },
        };
    }
    if a.is_inf() {
        return HalfResult {
            bits: ((a.sign as u16) << H_SIGN_SHIFT) | H_INF_MAG,
            flags: 0,
        };
    }
    if a.is_zero() {
        return HalfResult {
            bits: (a.sign as u16) << H_SIGN_SHIFT,
            flags: 0,
        };
    }

    let (exp_a, sig_a) = a.normalized_exp_sig();
    let mut res_exp = exp_a - (127 - 15);
    // Align bit 23 of sig_a to bit 13 (11-bit half significand + 3 GRS bits).
    let sig_grs = if res_exp < 1 {
        let extra = (1 - res_exp) as u32;
        res_exp = 1;
        shift_right_jam(sig_a, 10 + extra)
    } else {
        shift_right_jam(sig_a, 10)
    };
    round_and_pack_h(a.sign as u16, res_exp, sig_grs, rm)
}

pub fn fcvt_d_h(a_bits: u16) -> DoubleResult {
    let a = unpack_half(a_bits);
    if a.is_nan() {
        return DoubleResult {
            bits: D_CANONICAL_NAN,
            flags: if a.is_snan() { FFLAGS_NV } else { 0 },
        };
    }
    if a.is_inf() {
        return DoubleResult {
            bits: ((a.sign as u64) << D_SIGN_SHIFT) | D_INF_MAG,
            flags: 0,
        };
    }
    if a.is_zero() {
        return DoubleResult {
            bits: (a.sign as u64) << D_SIGN_SHIFT,
            flags: 0,
        };
    }

    // Every finite non-zero half (including subnormals) is an exact normal double.
    let (exp_a, sig_a) = a.normalized_exp_sig();
    let d_exp = exp_a + (1023 - 15);
    let d_frac = (sig_a & (H_FRACTION_MASK as u64)) << (D_EXPONENT_SHIFT - H_EXPONENT_SHIFT);
    DoubleResult {
        bits: Double {
            sign: a.sign as u64,
            exponent: d_exp,
            fraction: d_frac,
        }
        .pack(),
        flags: 0,
    }
}

pub fn fcvt_h_d(a_bits: u64, rm: RoundingMode) -> HalfResult {
    let a = unpack_double(a_bits);
    if a.is_nan() {
        return HalfResult {
            bits: H_CANONICAL_NAN,
            flags: if a.is_snan() { FFLAGS_NV } else { 0 },
        };
    }
    if a.is_inf() {
        return HalfResult {
            bits: ((a.sign as u16) << H_SIGN_SHIFT) | H_INF_MAG,
            flags: 0,
        };
    }
    if a.is_zero() {
        return HalfResult {
            bits: (a.sign as u16) << H_SIGN_SHIFT,
            flags: 0,
        };
    }

    let (exp_a, sig_a) = a.normalized_exp_sig();
    let mut res_exp = exp_a - (1023 - 15);
    // Align bit 52 of sig_a to bit 13 (11-bit half significand + 3 GRS bits).
    let sig_grs = if res_exp < 1 {
        let extra = (1 - res_exp) as u32;
        res_exp = 1;
        shift_right_jam(sig_a, 39 + extra)
    } else {
        shift_right_jam(sig_a, 39)
    };
    round_and_pack_h(a.sign as u16, res_exp, sig_grs, rm)
}
