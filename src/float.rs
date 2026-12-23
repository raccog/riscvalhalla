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

pub fn fadd_s(a_bits: u32, b_bits: u32, rm: RoundingMode) -> FloatResult {
    let a = unpack_float(a_bits);
    let b = unpack_float(b_bits);

    // RISC-V always produces the canonical qNaN; NV is raised if either operand is sNaN.
    if a.is_nan() || b.is_nan() {
        let flags = if a.is_snan() || b.is_snan() {
            FFLAGS_NV
        } else {
            0
        };
        return FloatResult {
            bits: CANONICAL_NAN,
            flags,
        };
    }

    if a.is_inf() || b.is_inf() {
        if a.is_inf() && b.is_inf() && a.sign != b.sign {
            return FloatResult {
                bits: CANONICAL_NAN,
                flags: FFLAGS_NV,
            };
        }
        let bits = if a.is_inf() { a_bits } else { b_bits };
        return FloatResult { bits, flags: 0 };
    }

    if a.is_zero() && b.is_zero() {
        // IEEE 754-2008 §6.3: (+0) + (-0) is -0 only under RDN, +0 otherwise.
        let sign = if a.sign == b.sign {
            a.sign
        } else {
            u32::from(rm == RoundingMode::Rdn)
        };
        return FloatResult {
            bits: sign << SIGN_SHIFT,
            flags: 0,
        };
    }
    if a.is_zero() {
        return FloatResult {
            bits: b_bits,
            flags: 0,
        };
    }
    if b.is_zero() {
        return FloatResult {
            bits: a_bits,
            flags: 0,
        };
    }

    let (mut exp_a, mut sig_a) = a.effective_exp_sig();
    let (mut exp_b, mut sig_b) = b.effective_exp_sig();
    let same_sign = a.sign == b.sign;
    let mut res_sign = a.sign;

    if (exp_a, sig_a) < (exp_b, sig_b) {
        res_sign = b.sign;
        core::mem::swap(&mut exp_a, &mut exp_b);
        core::mem::swap(&mut sig_a, &mut sig_b);
    }

    let diff = (exp_a - exp_b) as u32;
    let sig_a_grs = sig_a << 3;
    let sig_b_grs = shift_right_jam(sig_b << 3, diff);

    let mut res_exp = exp_a;
    let mut res_sig = if same_sign {
        sig_a_grs + sig_b_grs
    } else {
        sig_a_grs - sig_b_grs
    };

    if res_sig == 0 {
        let sign = u32::from(rm == RoundingMode::Rdn);
        return FloatResult {
            bits: sign << SIGN_SHIFT,
            flags: 0,
        };
    }

    if res_sig >= (1 << 27) {
        res_sig = shift_right_jam(res_sig, 1);
        res_exp += 1;
    } else if res_sig < (1 << 26) {
        let leading = res_sig.leading_zeros() as i32 - (64 - 27);
        let shift = leading.min(res_exp - 1);
        res_sig <<= shift as u32;
        res_exp -= shift;
    }

    round_and_pack(res_sign, res_exp, res_sig, rm)
}

pub fn fsub_s(a_bits: u32, b_bits: u32, rm: RoundingMode) -> FloatResult {
    fadd_s(a_bits, b_bits ^ (1 << SIGN_SHIFT), rm)
}

pub fn fmul_s(a_bits: u32, b_bits: u32, rm: RoundingMode) -> FloatResult {
    let a = unpack_float(a_bits);
    let b = unpack_float(b_bits);
    let res_sign = a.sign ^ b.sign;

    if a.is_nan() || b.is_nan() {
        let flags = if a.is_snan() || b.is_snan() {
            FFLAGS_NV
        } else {
            0
        };
        return FloatResult {
            bits: CANONICAL_NAN,
            flags,
        };
    }

    if (a.is_inf() && b.is_zero()) || (a.is_zero() && b.is_inf()) {
        return FloatResult {
            bits: CANONICAL_NAN,
            flags: FFLAGS_NV,
        };
    }

    if a.is_inf() || b.is_inf() {
        return FloatResult {
            bits: (res_sign << SIGN_SHIFT) | INF_MAG,
            flags: 0,
        };
    }

    if a.is_zero() || b.is_zero() {
        return FloatResult {
            bits: res_sign << SIGN_SHIFT,
            flags: 0,
        };
    }

    let (exp_a, sig_a) = a.normalized_exp_sig();
    let (exp_b, sig_b) = b.normalized_exp_sig();
    let prod = sig_a * sig_b; // 2^46 <= prod < 2^48
    let mut res_exp = exp_a + exp_b - 127;

    let base_shift = if prod >= (1 << 47) {
        res_exp += 1;
        21
    } else {
        20
    };

    let sig_grs = if res_exp < 1 {
        let extra = (1 - res_exp) as u32;
        res_exp = 1;
        shift_right_jam(prod, base_shift + extra)
    } else {
        shift_right_jam(prod, base_shift)
    };

    round_and_pack(res_sign, res_exp, sig_grs, rm)
}

pub fn fdiv_s(a_bits: u32, b_bits: u32, rm: RoundingMode) -> FloatResult {
    let a = unpack_float(a_bits);
    let b = unpack_float(b_bits);
    let res_sign = a.sign ^ b.sign;

    if a.is_nan() || b.is_nan() {
        let flags = if a.is_snan() || b.is_snan() {
            FFLAGS_NV
        } else {
            0
        };
        return FloatResult {
            bits: CANONICAL_NAN,
            flags,
        };
    }

    if (a.is_inf() && b.is_inf()) || (a.is_zero() && b.is_zero()) {
        return FloatResult {
            bits: CANONICAL_NAN,
            flags: FFLAGS_NV,
        };
    }

    if a.is_inf() {
        return FloatResult {
            bits: (res_sign << SIGN_SHIFT) | INF_MAG,
            flags: 0,
        };
    }

    if b.is_inf() || a.is_zero() {
        return FloatResult {
            bits: res_sign << SIGN_SHIFT,
            flags: 0,
        };
    }

    if b.is_zero() {
        return FloatResult {
            bits: (res_sign << SIGN_SHIFT) | INF_MAG,
            flags: FFLAGS_DZ,
        };
    }

    let (exp_a, mut sig_a) = a.normalized_exp_sig();
    let (exp_b, sig_b) = b.normalized_exp_sig();
    let mut res_exp = exp_a - exp_b + 127;

    if sig_a < sig_b {
        sig_a <<= 1;
        res_exp -= 1;
    }

    // 1 <= sig_a / sig_b < 2, so (sig_a << 26) / sig_b sits in [2^26, 2^27):
    // 24 significand bits in 26..3 plus guard/round/sticky in 2..0.
    let num = sig_a << 26;
    let q = num / sig_b;
    let rem = num % sig_b;
    let q_grs = q | u64::from(rem != 0);

    let sig_grs = if res_exp < 1 {
        let extra = (1 - res_exp) as u32;
        res_exp = 1;
        shift_right_jam(q_grs, extra)
    } else {
        q_grs
    };

    round_and_pack(res_sign, res_exp, sig_grs, rm)
}

pub fn fsqrt_s(a_bits: u32, rm: RoundingMode) -> FloatResult {
    let a = unpack_float(a_bits);

    if a.is_nan() {
        let flags = if a.is_snan() { FFLAGS_NV } else { 0 };
        return FloatResult {
            bits: CANONICAL_NAN,
            flags,
        };
    }

    // IEEE 754-2008 §5.4.1: sqrt(-0.0) = -0.0, sqrt(+0.0) = +0.0.
    if a.is_zero() {
        return FloatResult {
            bits: a_bits,
            flags: 0,
        };
    }

    if a.sign == 1 {
        return FloatResult {
            bits: CANONICAL_NAN,
            flags: FFLAGS_NV,
        };
    }

    if a.is_inf() {
        return FloatResult {
            bits: INF_MAG,
            flags: 0,
        };
    }

    let (exp_a, sig_a) = a.normalized_exp_sig();
    let unbiased = exp_a - 127;
    // Split unbiased = 2 * res_unbiased + odd (odd in {0, 1}), so the radicand
    // lies in [1, 4) and its scaled integer root has bit 26 set (24 sig + 3 GRS).
    let res_exp = (unbiased >> 1) + 127;
    let rad = sig_a << (29 + (unbiased & 1) as u32);
    let q = rad.isqrt();
    let sig_grs = q | u64::from(q * q != rad);

    round_and_pack(0, res_exp, sig_grs, rm)
}

pub fn fmadd_s(a_bits: u32, b_bits: u32, c_bits: u32, rm: RoundingMode) -> FloatResult {
    let a = unpack_float(a_bits);
    let b = unpack_float(b_bits);
    let c = unpack_float(c_bits);
    let prod_sign = a.sign ^ b.sign;

    // RISC-V F spec: fused multiply-add must raise NV on 0 * Inf even when the
    // addend is a quiet NaN.
    let inf_zero = (a.is_inf() && b.is_zero()) || (a.is_zero() && b.is_inf());
    if a.is_nan() || b.is_nan() || c.is_nan() {
        let flags = if a.is_snan() || b.is_snan() || c.is_snan() || inf_zero {
            FFLAGS_NV
        } else {
            0
        };
        return FloatResult {
            bits: CANONICAL_NAN,
            flags,
        };
    }

    if inf_zero {
        return FloatResult {
            bits: CANONICAL_NAN,
            flags: FFLAGS_NV,
        };
    }

    let prod_is_inf = a.is_inf() || b.is_inf();
    if prod_is_inf || c.is_inf() {
        if prod_is_inf && c.is_inf() && prod_sign != c.sign {
            return FloatResult {
                bits: CANONICAL_NAN,
                flags: FFLAGS_NV,
            };
        }
        let bits = if prod_is_inf {
            (prod_sign << SIGN_SHIFT) | INF_MAG
        } else {
            c_bits
        };
        return FloatResult { bits, flags: 0 };
    }

    let prod_is_zero = a.is_zero() || b.is_zero();
    if prod_is_zero && c.is_zero() {
        let sign = if prod_sign == c.sign {
            prod_sign
        } else {
            u32::from(rm == RoundingMode::Rdn)
        };
        return FloatResult {
            bits: sign << SIGN_SHIFT,
            flags: 0,
        };
    }
    if prod_is_zero {
        return FloatResult {
            bits: c_bits,
            flags: 0,
        };
    }
    if c.is_zero() {
        return fmul_s(a_bits, b_bits, rm);
    }

    let (exp_a, sig_a) = a.normalized_exp_sig();
    let (exp_b, sig_b) = b.normalized_exp_sig();
    let (exp_c, sig_c) = c.normalized_exp_sig();

    // Represent both product and addend as normalized 48-bit significands
    // (2^47 <= sig < 2^48) with value = sig * 2^(exp - 174).
    let raw_prod = sig_a * sig_b; // 2^46 <= raw_prod < 2^48
    let (p_exp, p_sig) = if raw_prod >= (1 << 47) {
        (exp_a + exp_b - 126, raw_prod)
    } else {
        (exp_a + exp_b - 127, raw_prod << 1)
    };
    let c_exp = exp_c;
    let c_sig = sig_c << 24;

    let (mut big_exp, mut big_sig, mut big_sign) = (p_exp, p_sig, prod_sign);
    let (mut small_exp, mut small_sig, mut small_sign) = (c_exp, c_sig, c.sign);
    if (big_exp, big_sig) < (small_exp, small_sig) {
        core::mem::swap(&mut big_exp, &mut small_exp);
        core::mem::swap(&mut big_sig, &mut small_sig);
        core::mem::swap(&mut big_sign, &mut small_sign);
    }

    let same_sign = big_sign == small_sign;
    let diff = (big_exp - small_exp) as u32;
    // Place big_sig's MSB at bit 111 so 64 fractional bits sit below its 48-bit
    // significand; any bits shifted past bit 0 are well below GRS even after
    // cancellation.
    let big_wide = (big_sig as u128) << 64;
    let small_wide = shift_right_jam_u128((small_sig as u128) << 64, diff);

    let res_wide = if same_sign {
        big_wide + small_wide
    } else {
        big_wide - small_wide
    };

    if res_wide == 0 {
        let sign = u32::from(rm == RoundingMode::Rdn);
        return FloatResult {
            bits: sign << SIGN_SHIFT,
            flags: 0,
        };
    }

    let msb = 127 - res_wide.leading_zeros() as i32;
    let mut res_exp = big_exp + (msb - 111);
    let mut shift = msb - 26;
    if res_exp < 1 {
        shift += 1 - res_exp;
        res_exp = 1;
    }

    let sig_grs = if shift >= 0 {
        shift_right_jam_u128(res_wide, shift as u32) as u64
    } else {
        (res_wide << (-shift) as u32) as u64
    };

    round_and_pack(big_sign, res_exp, sig_grs, rm)
}

pub fn fmsub_s(a_bits: u32, b_bits: u32, c_bits: u32, rm: RoundingMode) -> FloatResult {
    fmadd_s(a_bits, b_bits, c_bits ^ (1 << SIGN_SHIFT), rm)
}

pub fn fnmsub_s(a_bits: u32, b_bits: u32, c_bits: u32, rm: RoundingMode) -> FloatResult {
    fmadd_s(a_bits ^ (1 << SIGN_SHIFT), b_bits, c_bits, rm)
}

pub fn fnmadd_s(a_bits: u32, b_bits: u32, c_bits: u32, rm: RoundingMode) -> FloatResult {
    fmadd_s(
        a_bits ^ (1 << SIGN_SHIFT),
        b_bits,
        c_bits ^ (1 << SIGN_SHIFT),
        rm,
    )
}

pub const fn fsgnj_s(a_bits: u32, b_bits: u32) -> u32 {
    (a_bits & !(1 << SIGN_SHIFT)) | (b_bits & (1 << SIGN_SHIFT))
}

pub const fn fsgnjn_s(a_bits: u32, b_bits: u32) -> u32 {
    (a_bits & !(1 << SIGN_SHIFT)) | ((b_bits ^ (1 << SIGN_SHIFT)) & (1 << SIGN_SHIFT))
}

pub const fn fsgnjx_s(a_bits: u32, b_bits: u32) -> u32 {
    a_bits ^ (b_bits & (1 << SIGN_SHIFT))
}

pub fn fmin_s(a_bits: u32, b_bits: u32) -> FloatResult {
    let a = unpack_float(a_bits);
    let b = unpack_float(b_bits);
    let flags = if a.is_snan() || b.is_snan() {
        FFLAGS_NV
    } else {
        0
    };
    if a.is_nan() && b.is_nan() {
        return FloatResult {
            bits: CANONICAL_NAN,
            flags,
        };
    }
    if a.is_nan() {
        return FloatResult {
            bits: b_bits,
            flags,
        };
    }
    if b.is_nan() {
        return FloatResult {
            bits: a_bits,
            flags,
        };
    }
    let bits = if total_order_key(a_bits) <= total_order_key(b_bits) {
        a_bits
    } else {
        b_bits
    };
    FloatResult { bits, flags }
}

pub fn fmax_s(a_bits: u32, b_bits: u32) -> FloatResult {
    let a = unpack_float(a_bits);
    let b = unpack_float(b_bits);
    let flags = if a.is_snan() || b.is_snan() {
        FFLAGS_NV
    } else {
        0
    };
    if a.is_nan() && b.is_nan() {
        return FloatResult {
            bits: CANONICAL_NAN,
            flags,
        };
    }
    if a.is_nan() {
        return FloatResult {
            bits: b_bits,
            flags,
        };
    }
    if b.is_nan() {
        return FloatResult {
            bits: a_bits,
            flags,
        };
    }
    let bits = if total_order_key(a_bits) >= total_order_key(b_bits) {
        a_bits
    } else {
        b_bits
    };
    FloatResult { bits, flags }
}

pub fn feq_s(a_bits: u32, b_bits: u32) -> IntResult {
    let a = unpack_float(a_bits);
    let b = unpack_float(b_bits);
    if a.is_nan() || b.is_nan() {
        let flags = if a.is_snan() || b.is_snan() {
            FFLAGS_NV
        } else {
            0
        };
        return IntResult { value: 0, flags };
    }
    let eq = (a.is_zero() && b.is_zero()) || a_bits == b_bits;
    IntResult {
        value: u64::from(eq),
        flags: 0,
    }
}

pub fn flt_s(a_bits: u32, b_bits: u32) -> IntResult {
    let a = unpack_float(a_bits);
    let b = unpack_float(b_bits);
    if a.is_nan() || b.is_nan() {
        return IntResult {
            value: 0,
            flags: FFLAGS_NV,
        };
    }
    if a.is_zero() && b.is_zero() {
        return IntResult { value: 0, flags: 0 };
    }
    IntResult {
        value: u64::from(total_order_key(a_bits) < total_order_key(b_bits)),
        flags: 0,
    }
}

pub fn fle_s(a_bits: u32, b_bits: u32) -> IntResult {
    let a = unpack_float(a_bits);
    let b = unpack_float(b_bits);
    if a.is_nan() || b.is_nan() {
        return IntResult {
            value: 0,
            flags: FFLAGS_NV,
        };
    }
    if a.is_zero() && b.is_zero() {
        return IntResult { value: 1, flags: 0 };
    }
    IntResult {
        value: u64::from(total_order_key(a_bits) <= total_order_key(b_bits)),
        flags: 0,
    }
}

// Zfa 32-entry constant table for FLI.S indexed by the 5-bit rs1 field.
const FLI_S_TABLE: [u32; 32] = [
    0xbf80_0000, //  0: -1.0
    0x0080_0000, //  1: min positive normal (2^-126)
    0x3780_0000, //  2: 2^-16
    0x3800_0000, //  3: 2^-15
    0x3b80_0000, //  4: 2^-8
    0x3c00_0000, //  5: 2^-7
    0x3d80_0000, //  6: 2^-4 (0.0625)
    0x3e00_0000, //  7: 2^-3 (0.125)
    0x3e80_0000, //  8: 0.25
    0x3ea0_0000, //  9: 0.3125
    0x3ec0_0000, // 10: 0.375
    0x3ee0_0000, // 11: 0.4375
    0x3f00_0000, // 12: 0.5
    0x3f20_0000, // 13: 0.625
    0x3f40_0000, // 14: 0.75
    0x3f60_0000, // 15: 0.875
    0x3f80_0000, // 16: 1.0
    0x3fa0_0000, // 17: 1.25
    0x3fc0_0000, // 18: 1.5
    0x3fe0_0000, // 19: 1.75
    0x4000_0000, // 20: 2.0
    0x4020_0000, // 21: 2.5
    0x4040_0000, // 22: 3.0
    0x4080_0000, // 23: 4.0
    0x4100_0000, // 24: 8.0
    0x4180_0000, // 25: 16.0
    0x4300_0000, // 26: 128.0
    0x4380_0000, // 27: 256.0
    0x4700_0000, // 28: 2^15
    0x4780_0000, // 29: 2^16
    INF_MAG,     // 30: +inf
    CANONICAL_NAN, // 31: canonical qNaN
];

pub const fn fli_s(imm: usize) -> u32 {
    FLI_S_TABLE[imm & 0x1f]
}

pub fn fminm_s(a_bits: u32, b_bits: u32) -> FloatResult {
    let a = unpack_float(a_bits);
    let b = unpack_float(b_bits);
    if a.is_nan() || b.is_nan() {
        return FloatResult {
            bits: CANONICAL_NAN,
            flags: if a.is_snan() || b.is_snan() {
                FFLAGS_NV
            } else {
                0
            },
        };
    }
    let bits = if total_order_key(a_bits) <= total_order_key(b_bits) {
        a_bits
    } else {
        b_bits
    };
    FloatResult { bits, flags: 0 }
}

pub fn fmaxm_s(a_bits: u32, b_bits: u32) -> FloatResult {
    let a = unpack_float(a_bits);
    let b = unpack_float(b_bits);
    if a.is_nan() || b.is_nan() {
        return FloatResult {
            bits: CANONICAL_NAN,
            flags: if a.is_snan() || b.is_snan() {
                FFLAGS_NV
            } else {
                0
            },
        };
    }
    let bits = if total_order_key(a_bits) >= total_order_key(b_bits) {
        a_bits
    } else {
        b_bits
    };
    FloatResult { bits, flags: 0 }
}

fn fround_s_impl(a_bits: u32, rm: RoundingMode, signal_inexact: bool) -> FloatResult {
    let a = unpack_float(a_bits);
    if a.is_nan() {
        return FloatResult {
            bits: CANONICAL_NAN,
            flags: if a.is_snan() { FFLAGS_NV } else { 0 },
        };
    }
    if a.is_inf() || a.is_zero() {
        return FloatResult {
            bits: a_bits,
            flags: 0,
        };
    }

    let exp_unbiased = a.exponent - 127;
    if exp_unbiased >= 23 {
        return FloatResult {
            bits: a_bits,
            flags: 0,
        };
    }

    let sign_bit = (a.sign & SIGN_MASK) << SIGN_SHIFT;
    let flags = if signal_inexact { FFLAGS_NX } else { 0 };
    if exp_unbiased < 0 {
        // |x| < 1: IEEE 754-2019 roundToIntegral* always preserves the input sign,
        // including when rounding a negative value to -0.0 under RUP.
        let round_up = match rm {
            RoundingMode::Rtz => false,
            RoundingMode::Rdn => a.sign == 1,
            RoundingMode::Rup => a.sign == 0,
            RoundingMode::Rne => exp_unbiased == -1 && a.fraction != 0,
            RoundingMode::Rmm => exp_unbiased == -1,
        };
        let bits = if round_up {
            sign_bit | (127u32 << EXPONENT_SHIFT)
        } else {
            sign_bit
        };
        return FloatResult { bits, flags };
    }

    let frac_bits = (23 - exp_unbiased) as u32;
    let frac_mask = (1u32 << frac_bits) - 1;
    let frac = a_bits & frac_mask;
    if frac == 0 {
        return FloatResult {
            bits: a_bits,
            flags: 0,
        };
    }

    let half_bit = 1u32 << (frac_bits - 1);
    let trunc = a_bits & !frac_mask;
    let int_lsb = if exp_unbiased == 0 {
        1
    } else {
        (trunc >> frac_bits) & 1
    };
    let round_up = match rm {
        RoundingMode::Rtz => false,
        RoundingMode::Rdn => a.sign == 1,
        RoundingMode::Rup => a.sign == 0,
        RoundingMode::Rne => frac > half_bit || (frac == half_bit && int_lsb != 0),
        RoundingMode::Rmm => frac >= half_bit,
    };
    // Adding 1 ULP at the integer boundary carries directly into the exponent
    // field when all integer fraction bits are set.
    let bits = if round_up {
        trunc + (1u32 << frac_bits)
    } else {
        trunc
    };
    FloatResult { bits, flags }
}

pub fn fround_s(a_bits: u32, rm: RoundingMode) -> FloatResult {
    fround_s_impl(a_bits, rm, false)
}

pub fn froundnx_s(a_bits: u32, rm: RoundingMode) -> FloatResult {
    fround_s_impl(a_bits, rm, true)
}

pub fn fltq_s(a_bits: u32, b_bits: u32) -> IntResult {
    let a = unpack_float(a_bits);
    let b = unpack_float(b_bits);
    if a.is_nan() || b.is_nan() {
        return IntResult {
            value: 0,
            flags: if a.is_snan() || b.is_snan() {
                FFLAGS_NV
            } else {
                0
            },
        };
    }
    if a.is_zero() && b.is_zero() {
        return IntResult { value: 0, flags: 0 };
    }
    IntResult {
        value: u64::from(total_order_key(a_bits) < total_order_key(b_bits)),
        flags: 0,
    }
}

pub fn fleq_s(a_bits: u32, b_bits: u32) -> IntResult {
    let a = unpack_float(a_bits);
    let b = unpack_float(b_bits);
    if a.is_nan() || b.is_nan() {
        return IntResult {
            value: 0,
            flags: if a.is_snan() || b.is_snan() {
                FFLAGS_NV
            } else {
                0
            },
        };
    }
    if a.is_zero() && b.is_zero() {
        return IntResult { value: 1, flags: 0 };
    }
    IntResult {
        value: u64::from(total_order_key(a_bits) <= total_order_key(b_bits)),
        flags: 0,
    }
}

pub fn fclass_s(a_bits: u32) -> u64 {
    let a = unpack_float(a_bits);
    if a.is_nan() {
        if a.is_snan() { 1 << 8 } else { 1 << 9 }
    } else if a.is_inf() {
        if a.sign == 1 { 1 << 0 } else { 1 << 7 }
    } else if a.is_zero() {
        if a.sign == 1 { 1 << 3 } else { 1 << 4 }
    } else if a.exponent == 0 {
        if a.sign == 1 { 1 << 2 } else { 1 << 5 }
    } else if a.sign == 1 {
        1 << 1
    } else {
        1 << 6
    }
}

pub(crate) fn fcvt_int_s(a_bits: u32, rm: RoundingMode, signed: bool, bits: u32) -> IntResult {
    let (min_val, max_val, min_out, max_out) = match (signed, bits) {
        (true, 16) => (
            i16::MIN as i128,
            i16::MAX as i128,
            i16::MIN as u64,
            i16::MAX as u64,
        ),
        (false, 16) => (0, u16::MAX as i128, 0, u16::MAX as u64),
        (true, 32) => (
            i32::MIN as i128,
            i32::MAX as i128,
            sext32(i32::MIN as u32 as u64),
            i32::MAX as u64,
        ),
        (false, 32) => (0i128, u32::MAX as i128, 0u64, sext32(u32::MAX as u64)),
        (true, 64) => (
            i64::MIN as i128,
            i64::MAX as i128,
            i64::MIN as u64,
            i64::MAX as u64,
        ),
        (false, 64) => (0i128, u64::MAX as i128, 0u64, u64::MAX),
        _ => unreachable!(),
    };

    let a = unpack_float(a_bits);
    // RISC-V F spec: NaN converts to the maximum positive integer (like +Inf) and raises NV.
    if a.is_nan() {
        return IntResult {
            value: max_out,
            flags: FFLAGS_NV,
        };
    }
    if a.is_inf() {
        return IntResult {
            value: if a.sign == 1 { min_out } else { max_out },
            flags: FFLAGS_NV,
        };
    }
    if a.is_zero() {
        return IntResult { value: 0, flags: 0 };
    }

    let (exp_a, sig_a) = a.normalized_exp_sig();
    // Magnitude >= 2^64 exceeds every 32/64-bit signed and unsigned bound.
    if exp_a - 127 >= 64 {
        return IntResult {
            value: if a.sign == 1 { min_out } else { max_out },
            flags: FFLAGS_NV,
        };
    }

    let shift = exp_a - 150;
    let (mag, inexact) = if shift >= 0 {
        ((sig_a as u128) << (shift as u32), false)
    } else {
        let rshift = (-shift) as u32;
        let (int_part, guard, sticky) = if rshift > 24 {
            (0u64, false, true)
        } else if rshift == 1 {
            (sig_a >> 1, (sig_a & 1) != 0, false)
        } else {
            let guard = ((sig_a >> (rshift - 1)) & 1) != 0;
            let sticky = (sig_a & ((1u64 << (rshift - 1)) - 1)) != 0;
            (sig_a >> rshift, guard, sticky)
        };
        let inexact = guard || sticky;
        let round_up = match rm {
            RoundingMode::Rne => guard && (sticky || (int_part & 1) != 0),
            RoundingMode::Rtz => false,
            RoundingMode::Rdn => a.sign == 1 && inexact,
            RoundingMode::Rup => a.sign == 0 && inexact,
            RoundingMode::Rmm => guard,
        };
        ((int_part as u128) + u128::from(round_up), inexact)
    };

    // Out-of-range checks apply after rounding (e.g. -0.4 rounds to 0 under RNE,
    // which is in range for unsigned conversions with NX rather than NV).
    let rounded = if a.sign == 1 {
        -(mag as i128)
    } else {
        mag as i128
    };
    if rounded < min_val {
        return IntResult {
            value: min_out,
            flags: FFLAGS_NV,
        };
    }
    if rounded > max_val {
        return IntResult {
            value: max_out,
            flags: FFLAGS_NV,
        };
    }

    let raw = rounded as u64;
    let value = if bits == 32 { sext32(raw) } else { raw };
    IntResult {
        value,
        flags: if inexact { FFLAGS_NX } else { 0 },
    }
}

pub fn fcvt_w_s(a_bits: u32, rm: RoundingMode) -> IntResult {
    fcvt_int_s(a_bits, rm, true, 32)
}

pub fn fcvt_wu_s(a_bits: u32, rm: RoundingMode) -> IntResult {
    fcvt_int_s(a_bits, rm, false, 32)
}

pub fn fcvt_l_s(a_bits: u32, rm: RoundingMode) -> IntResult {
    fcvt_int_s(a_bits, rm, true, 64)
}

pub fn fcvt_lu_s(a_bits: u32, rm: RoundingMode) -> IntResult {
    fcvt_int_s(a_bits, rm, false, 64)
}

fn fcvt_s_u64_signed(sign: u32, mag: u64, rm: RoundingMode) -> FloatResult {
    if mag == 0 {
        return FloatResult { bits: 0, flags: 0 };
    }
    let msb = 63 - mag.leading_zeros();
    let exp = 127 + msb as i32;
    let sig_grs = if msb <= 26 {
        mag << (26 - msb)
    } else {
        shift_right_jam(mag, msb - 26)
    };
    round_and_pack(sign, exp, sig_grs, rm)
}

pub fn fcvt_s_w(val: u64, rm: RoundingMode) -> FloatResult {
    let v = val as i32;
    fcvt_s_u64_signed(u32::from(v < 0), v.unsigned_abs() as u64, rm)
}

pub fn fcvt_s_wu(val: u64, rm: RoundingMode) -> FloatResult {
    fcvt_s_u64_signed(0, (val as u32) as u64, rm)
}

pub fn fcvt_s_l(val: u64, rm: RoundingMode) -> FloatResult {
    let v = val as i64;
    fcvt_s_u64_signed(u32::from(v < 0), v.unsigned_abs(), rm)
}

pub fn fcvt_s_lu(val: u64, rm: RoundingMode) -> FloatResult {
    fcvt_s_u64_signed(0, val, rm)
}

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
    const fn effective_exp_sig(self) -> (i32, u64) {
        if self.exponent == 0 {
            (1, self.fraction)
        } else {
            (self.exponent, D_IMPLICIT_BIT | self.fraction)
        }
    }

    /// Normalizes a finite non-zero double so bit 52 of `sig` is set
    /// (`1 << 52 <= sig < 1 << 53`), returning `(exp, sig)` where
    /// value = `(-1)^sign * sig * 2^(exp - 1075)`.
    const fn normalized_exp_sig(self) -> (i32, u64) {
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
const fn total_order_key_d(bits: u64) -> u64 {
    if (bits & (1u64 << D_SIGN_SHIFT)) != 0 {
        !bits
    } else {
        bits ^ (1u64 << D_SIGN_SHIFT)
    }
}

/// 256-bit unsigned integer used to accumulate the full 106-bit product plus
/// aligned addend in double-precision fused multiply-add without premature rounding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct U256(u128, u128);

impl U256 {
    const fn is_zero(self) -> bool {
        self.0 == 0 && self.1 == 0
    }

    const fn leading_zeros(self) -> u32 {
        if self.0 != 0 {
            self.0.leading_zeros()
        } else {
            128 + self.1.leading_zeros()
        }
    }

    const fn shl(self, shift: u32) -> Self {
        if shift == 0 {
            self
        } else if shift < 128 {
            Self((self.0 << shift) | (self.1 >> (128 - shift)), self.1 << shift)
        } else if shift < 256 {
            Self(self.1 << (shift - 128), 0)
        } else {
            Self(0, 0)
        }
    }

    const fn shr_jam(self, shift: u32) -> Self {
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

    const fn add(self, rhs: Self) -> Self {
        let (lo, carry) = self.1.overflowing_add(rhs.1);
        let hi = self.0 + rhs.0 + (carry as u128);
        Self(hi, lo)
    }

    const fn sub(self, rhs: Self) -> Self {
        let (lo, borrow) = self.1.overflowing_sub(rhs.1);
        let hi = self.0 - rhs.0 - (borrow as u128);
        Self(hi, lo)
    }
}

/// Rounds and packs a non-zero double significand positioned with 3 GRS bits in
/// bits 2..0 (so a normal 53-bit significand sits in bits 55..3, and a subnormal
/// has `exp == 1` with bit 55 clear).
fn round_and_pack_d(sign: u64, mut exp: i32, sig_grs: u64, rm: RoundingMode) -> DoubleResult {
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

pub fn fadd_d(a_bits: u64, b_bits: u64, rm: RoundingMode) -> DoubleResult {
    let a = unpack_double(a_bits);
    let b = unpack_double(b_bits);

    if a.is_nan() || b.is_nan() {
        let flags = if a.is_snan() || b.is_snan() {
            FFLAGS_NV
        } else {
            0
        };
        return DoubleResult {
            bits: D_CANONICAL_NAN,
            flags,
        };
    }

    if a.is_inf() || b.is_inf() {
        if a.is_inf() && b.is_inf() && a.sign != b.sign {
            return DoubleResult {
                bits: D_CANONICAL_NAN,
                flags: FFLAGS_NV,
            };
        }
        let bits = if a.is_inf() { a_bits } else { b_bits };
        return DoubleResult { bits, flags: 0 };
    }

    if a.is_zero() && b.is_zero() {
        let sign = if a.sign == b.sign {
            a.sign
        } else {
            u64::from(rm == RoundingMode::Rdn)
        };
        return DoubleResult {
            bits: sign << D_SIGN_SHIFT,
            flags: 0,
        };
    }
    if a.is_zero() {
        return DoubleResult {
            bits: b_bits,
            flags: 0,
        };
    }
    if b.is_zero() {
        return DoubleResult {
            bits: a_bits,
            flags: 0,
        };
    }

    let (mut exp_a, mut sig_a) = a.effective_exp_sig();
    let (mut exp_b, mut sig_b) = b.effective_exp_sig();
    let same_sign = a.sign == b.sign;
    let mut res_sign = a.sign;

    if (exp_a, sig_a) < (exp_b, sig_b) {
        res_sign = b.sign;
        core::mem::swap(&mut exp_a, &mut exp_b);
        core::mem::swap(&mut sig_a, &mut sig_b);
    }

    let diff = (exp_a - exp_b) as u32;
    let sig_a_grs = sig_a << 3;
    let sig_b_grs = shift_right_jam(sig_b << 3, diff);

    let mut res_exp = exp_a;
    let mut res_sig = if same_sign {
        sig_a_grs + sig_b_grs
    } else {
        sig_a_grs - sig_b_grs
    };

    if res_sig == 0 {
        let sign = u64::from(rm == RoundingMode::Rdn);
        return DoubleResult {
            bits: sign << D_SIGN_SHIFT,
            flags: 0,
        };
    }

    if res_sig >= (1u64 << 56) {
        res_sig = shift_right_jam(res_sig, 1);
        res_exp += 1;
    } else if res_sig < (1u64 << 55) {
        let leading = res_sig.leading_zeros() as i32 - (64 - 56);
        let shift = leading.min(res_exp - 1);
        res_sig <<= shift as u32;
        res_exp -= shift;
    }

    round_and_pack_d(res_sign, res_exp, res_sig, rm)
}

pub fn fsub_d(a_bits: u64, b_bits: u64, rm: RoundingMode) -> DoubleResult {
    fadd_d(a_bits, b_bits ^ (1u64 << D_SIGN_SHIFT), rm)
}

pub fn fmul_d(a_bits: u64, b_bits: u64, rm: RoundingMode) -> DoubleResult {
    let a = unpack_double(a_bits);
    let b = unpack_double(b_bits);
    let res_sign = a.sign ^ b.sign;

    if a.is_nan() || b.is_nan() {
        let flags = if a.is_snan() || b.is_snan() {
            FFLAGS_NV
        } else {
            0
        };
        return DoubleResult {
            bits: D_CANONICAL_NAN,
            flags,
        };
    }

    if (a.is_inf() && b.is_zero()) || (a.is_zero() && b.is_inf()) {
        return DoubleResult {
            bits: D_CANONICAL_NAN,
            flags: FFLAGS_NV,
        };
    }

    if a.is_inf() || b.is_inf() {
        return DoubleResult {
            bits: (res_sign << D_SIGN_SHIFT) | D_INF_MAG,
            flags: 0,
        };
    }

    if a.is_zero() || b.is_zero() {
        return DoubleResult {
            bits: res_sign << D_SIGN_SHIFT,
            flags: 0,
        };
    }

    let (exp_a, sig_a) = a.normalized_exp_sig();
    let (exp_b, sig_b) = b.normalized_exp_sig();
    let prod = (sig_a as u128) * (sig_b as u128); // 2^104 <= prod < 2^106
    let mut res_exp = exp_a + exp_b - 1023;

    let base_shift = if prod >= (1u128 << 105) {
        res_exp += 1;
        50
    } else {
        49
    };

    let sig_grs = if res_exp < 1 {
        let extra = (1 - res_exp) as u32;
        res_exp = 1;
        shift_right_jam_u128(prod, base_shift + extra) as u64
    } else {
        shift_right_jam_u128(prod, base_shift) as u64
    };

    round_and_pack_d(res_sign, res_exp, sig_grs, rm)
}

pub fn fdiv_d(a_bits: u64, b_bits: u64, rm: RoundingMode) -> DoubleResult {
    let a = unpack_double(a_bits);
    let b = unpack_double(b_bits);
    let res_sign = a.sign ^ b.sign;

    if a.is_nan() || b.is_nan() {
        let flags = if a.is_snan() || b.is_snan() {
            FFLAGS_NV
        } else {
            0
        };
        return DoubleResult {
            bits: D_CANONICAL_NAN,
            flags,
        };
    }

    if (a.is_inf() && b.is_inf()) || (a.is_zero() && b.is_zero()) {
        return DoubleResult {
            bits: D_CANONICAL_NAN,
            flags: FFLAGS_NV,
        };
    }

    if a.is_inf() {
        return DoubleResult {
            bits: (res_sign << D_SIGN_SHIFT) | D_INF_MAG,
            flags: 0,
        };
    }

    if b.is_inf() || a.is_zero() {
        return DoubleResult {
            bits: res_sign << D_SIGN_SHIFT,
            flags: 0,
        };
    }

    if b.is_zero() {
        return DoubleResult {
            bits: (res_sign << D_SIGN_SHIFT) | D_INF_MAG,
            flags: FFLAGS_DZ,
        };
    }

    let (exp_a, mut sig_a) = a.normalized_exp_sig();
    let (exp_b, sig_b) = b.normalized_exp_sig();
    let mut res_exp = exp_a - exp_b + 1023;

    if sig_a < sig_b {
        sig_a <<= 1;
        res_exp -= 1;
    }

    // 1 <= sig_a / sig_b < 2, so (sig_a << 55) / sig_b sits in [2^55, 2^56):
    // 53 significand bits in 55..3 plus guard/round/sticky in 2..0.
    let num = (sig_a as u128) << 55;
    let denom = sig_b as u128;
    let q = (num / denom) as u64;
    let rem = num % denom;
    let q_grs = q | u64::from(rem != 0);

    let sig_grs = if res_exp < 1 {
        let extra = (1 - res_exp) as u32;
        res_exp = 1;
        shift_right_jam(q_grs, extra)
    } else {
        q_grs
    };

    round_and_pack_d(res_sign, res_exp, sig_grs, rm)
}

pub fn fsqrt_d(a_bits: u64, rm: RoundingMode) -> DoubleResult {
    let a = unpack_double(a_bits);

    if a.is_nan() {
        let flags = if a.is_snan() { FFLAGS_NV } else { 0 };
        return DoubleResult {
            bits: D_CANONICAL_NAN,
            flags,
        };
    }

    if a.is_zero() {
        return DoubleResult {
            bits: a_bits,
            flags: 0,
        };
    }

    if a.sign == 1 {
        return DoubleResult {
            bits: D_CANONICAL_NAN,
            flags: FFLAGS_NV,
        };
    }

    if a.is_inf() {
        return DoubleResult {
            bits: D_INF_MAG,
            flags: 0,
        };
    }

    let (exp_a, sig_a) = a.normalized_exp_sig();
    let unbiased = exp_a - 1023;
    // Split unbiased = 2 * res_unbiased + odd (odd in {0, 1}), so the radicand
    // lies in [1, 4) and its scaled integer root has bit 55 set (53 sig + 3 GRS).
    let res_exp = (unbiased >> 1) + 1023;
    let rad = (sig_a as u128) << (58 + (unbiased & 1) as u32);
    let q = rad.isqrt();
    let sig_grs = (q as u64) | u64::from(q * q != rad);

    round_and_pack_d(0, res_exp, sig_grs, rm)
}

pub fn fmadd_d(a_bits: u64, b_bits: u64, c_bits: u64, rm: RoundingMode) -> DoubleResult {
    let a = unpack_double(a_bits);
    let b = unpack_double(b_bits);
    let c = unpack_double(c_bits);
    let prod_sign = a.sign ^ b.sign;

    // RISC-V F/D spec: fused multiply-add must raise NV on 0 * Inf even when
    // the addend is a quiet NaN.
    let inf_zero = (a.is_inf() && b.is_zero()) || (a.is_zero() && b.is_inf());
    if a.is_nan() || b.is_nan() || c.is_nan() {
        let flags = if a.is_snan() || b.is_snan() || c.is_snan() || inf_zero {
            FFLAGS_NV
        } else {
            0
        };
        return DoubleResult {
            bits: D_CANONICAL_NAN,
            flags,
        };
    }

    if inf_zero {
        return DoubleResult {
            bits: D_CANONICAL_NAN,
            flags: FFLAGS_NV,
        };
    }

    let prod_is_inf = a.is_inf() || b.is_inf();
    if prod_is_inf || c.is_inf() {
        if prod_is_inf && c.is_inf() && prod_sign != c.sign {
            return DoubleResult {
                bits: D_CANONICAL_NAN,
                flags: FFLAGS_NV,
            };
        }
        let bits = if prod_is_inf {
            (prod_sign << D_SIGN_SHIFT) | D_INF_MAG
        } else {
            c_bits
        };
        return DoubleResult { bits, flags: 0 };
    }

    let prod_is_zero = a.is_zero() || b.is_zero();
    if prod_is_zero && c.is_zero() {
        let sign = if prod_sign == c.sign {
            prod_sign
        } else {
            u64::from(rm == RoundingMode::Rdn)
        };
        return DoubleResult {
            bits: sign << D_SIGN_SHIFT,
            flags: 0,
        };
    }
    if prod_is_zero {
        return DoubleResult {
            bits: c_bits,
            flags: 0,
        };
    }
    if c.is_zero() {
        return fmul_d(a_bits, b_bits, rm);
    }

    let (exp_a, sig_a) = a.normalized_exp_sig();
    let (exp_b, sig_b) = b.normalized_exp_sig();
    let (exp_c, sig_c) = c.normalized_exp_sig();

    // Represent both product and addend as normalized 106-bit significands
    // (2^105 <= sig < 2^106) with value = sig * 2^(exp - 1128).
    let raw_prod = (sig_a as u128) * (sig_b as u128);
    let (p_exp, p_sig) = if raw_prod >= (1u128 << 105) {
        (exp_a + exp_b - 1022, raw_prod)
    } else {
        (exp_a + exp_b - 1023, raw_prod << 1)
    };
    let c_exp = exp_c;
    let c_sig = (sig_c as u128) << 53;

    let (mut big_exp, mut big_sig, mut big_sign) = (p_exp, p_sig, prod_sign);
    let (mut small_exp, mut small_sig, mut small_sign) = (c_exp, c_sig, c.sign);
    if (big_exp, big_sig) < (small_exp, small_sig) {
        core::mem::swap(&mut big_exp, &mut small_exp);
        core::mem::swap(&mut big_sig, &mut small_sig);
        core::mem::swap(&mut big_sign, &mut small_sign);
    }

    let same_sign = big_sign == small_sign;
    let diff = (big_exp - small_exp) as u32;
    // Place big_sig's MSB at bit 233 so 128 fractional bits sit below its
    // 106-bit significand: whenever diff < 128 no bits jam, and whenever
    // diff >= 128 subtraction leaves msb >= 232 so sticky stays well below GRS.
    let big_wide = U256(big_sig, 0);
    let small_wide = U256(small_sig, 0).shr_jam(diff);

    let res_wide = if same_sign {
        big_wide.add(small_wide)
    } else {
        big_wide.sub(small_wide)
    };

    if res_wide.is_zero() {
        let sign = u64::from(rm == RoundingMode::Rdn);
        return DoubleResult {
            bits: sign << D_SIGN_SHIFT,
            flags: 0,
        };
    }

    let msb = 255 - res_wide.leading_zeros() as i32;
    let mut res_exp = big_exp + (msb - 233);
    let mut shift = msb - 55;
    if res_exp < 1 {
        shift += 1 - res_exp;
        res_exp = 1;
    }

    let sig_grs = if shift >= 0 {
        res_wide.shr_jam(shift as u32).1 as u64
    } else {
        res_wide.shl((-shift) as u32).1 as u64
    };

    round_and_pack_d(big_sign, res_exp, sig_grs, rm)
}

pub fn fmsub_d(a_bits: u64, b_bits: u64, c_bits: u64, rm: RoundingMode) -> DoubleResult {
    fmadd_d(a_bits, b_bits, c_bits ^ (1u64 << D_SIGN_SHIFT), rm)
}

pub fn fnmsub_d(a_bits: u64, b_bits: u64, c_bits: u64, rm: RoundingMode) -> DoubleResult {
    fmadd_d(a_bits ^ (1u64 << D_SIGN_SHIFT), b_bits, c_bits, rm)
}

pub fn fnmadd_d(a_bits: u64, b_bits: u64, c_bits: u64, rm: RoundingMode) -> DoubleResult {
    fmadd_d(
        a_bits ^ (1u64 << D_SIGN_SHIFT),
        b_bits,
        c_bits ^ (1u64 << D_SIGN_SHIFT),
        rm,
    )
}

pub const fn fsgnj_d(a_bits: u64, b_bits: u64) -> u64 {
    (a_bits & !(1u64 << D_SIGN_SHIFT)) | (b_bits & (1u64 << D_SIGN_SHIFT))
}

pub const fn fsgnjn_d(a_bits: u64, b_bits: u64) -> u64 {
    (a_bits & !(1u64 << D_SIGN_SHIFT)) | ((b_bits ^ (1u64 << D_SIGN_SHIFT)) & (1u64 << D_SIGN_SHIFT))
}

pub const fn fsgnjx_d(a_bits: u64, b_bits: u64) -> u64 {
    a_bits ^ (b_bits & (1u64 << D_SIGN_SHIFT))
}

pub fn fmin_d(a_bits: u64, b_bits: u64) -> DoubleResult {
    let a = unpack_double(a_bits);
    let b = unpack_double(b_bits);
    let flags = if a.is_snan() || b.is_snan() {
        FFLAGS_NV
    } else {
        0
    };
    if a.is_nan() && b.is_nan() {
        return DoubleResult {
            bits: D_CANONICAL_NAN,
            flags,
        };
    }
    if a.is_nan() {
        return DoubleResult {
            bits: b_bits,
            flags,
        };
    }
    if b.is_nan() {
        return DoubleResult {
            bits: a_bits,
            flags,
        };
    }
    let bits = if total_order_key_d(a_bits) <= total_order_key_d(b_bits) {
        a_bits
    } else {
        b_bits
    };
    DoubleResult { bits, flags }
}

pub fn fmax_d(a_bits: u64, b_bits: u64) -> DoubleResult {
    let a = unpack_double(a_bits);
    let b = unpack_double(b_bits);
    let flags = if a.is_snan() || b.is_snan() {
        FFLAGS_NV
    } else {
        0
    };
    if a.is_nan() && b.is_nan() {
        return DoubleResult {
            bits: D_CANONICAL_NAN,
            flags,
        };
    }
    if a.is_nan() {
        return DoubleResult {
            bits: b_bits,
            flags,
        };
    }
    if b.is_nan() {
        return DoubleResult {
            bits: a_bits,
            flags,
        };
    }
    let bits = if total_order_key_d(a_bits) >= total_order_key_d(b_bits) {
        a_bits
    } else {
        b_bits
    };
    DoubleResult { bits, flags }
}

pub fn feq_d(a_bits: u64, b_bits: u64) -> IntResult {
    let a = unpack_double(a_bits);
    let b = unpack_double(b_bits);
    if a.is_nan() || b.is_nan() {
        let flags = if a.is_snan() || b.is_snan() {
            FFLAGS_NV
        } else {
            0
        };
        return IntResult { value: 0, flags };
    }
    let eq = (a.is_zero() && b.is_zero()) || a_bits == b_bits;
    IntResult {
        value: u64::from(eq),
        flags: 0,
    }
}

pub fn flt_d(a_bits: u64, b_bits: u64) -> IntResult {
    let a = unpack_double(a_bits);
    let b = unpack_double(b_bits);
    if a.is_nan() || b.is_nan() {
        return IntResult {
            value: 0,
            flags: FFLAGS_NV,
        };
    }
    if a.is_zero() && b.is_zero() {
        return IntResult { value: 0, flags: 0 };
    }
    IntResult {
        value: u64::from(total_order_key_d(a_bits) < total_order_key_d(b_bits)),
        flags: 0,
    }
}

pub fn fle_d(a_bits: u64, b_bits: u64) -> IntResult {
    let a = unpack_double(a_bits);
    let b = unpack_double(b_bits);
    if a.is_nan() || b.is_nan() {
        return IntResult {
            value: 0,
            flags: FFLAGS_NV,
        };
    }
    if a.is_zero() && b.is_zero() {
        return IntResult { value: 1, flags: 0 };
    }
    IntResult {
        value: u64::from(total_order_key_d(a_bits) <= total_order_key_d(b_bits)),
        flags: 0,
    }
}

// Zfa 32-entry constant table for FLI.D indexed by the 5-bit rs1 field.
const FLI_D_TABLE: [u64; 32] = [
    0xbff0_0000_0000_0000, //  0: -1.0
    0x0010_0000_0000_0000, //  1: min positive normal (2^-1022)
    0x3ef0_0000_0000_0000, //  2: 2^-16
    0x3f00_0000_0000_0000, //  3: 2^-15
    0x3f70_0000_0000_0000, //  4: 2^-8
    0x3f80_0000_0000_0000, //  5: 2^-7
    0x3fb0_0000_0000_0000, //  6: 2^-4 (0.0625)
    0x3fc0_0000_0000_0000, //  7: 2^-3 (0.125)
    0x3fd0_0000_0000_0000, //  8: 0.25
    0x3fd4_0000_0000_0000, //  9: 0.3125
    0x3fd8_0000_0000_0000, // 10: 0.375
    0x3fdc_0000_0000_0000, // 11: 0.4375
    0x3fe0_0000_0000_0000, // 12: 0.5
    0x3fe4_0000_0000_0000, // 13: 0.625
    0x3fe8_0000_0000_0000, // 14: 0.75
    0x3fec_0000_0000_0000, // 15: 0.875
    0x3ff0_0000_0000_0000, // 16: 1.0
    0x3ff4_0000_0000_0000, // 17: 1.25
    0x3ff8_0000_0000_0000, // 18: 1.5
    0x3ffc_0000_0000_0000, // 19: 1.75
    0x4000_0000_0000_0000, // 20: 2.0
    0x4004_0000_0000_0000, // 21: 2.5
    0x4008_0000_0000_0000, // 22: 3.0
    0x4010_0000_0000_0000, // 23: 4.0
    0x4020_0000_0000_0000, // 24: 8.0
    0x4030_0000_0000_0000, // 25: 16.0
    0x4060_0000_0000_0000, // 26: 128.0
    0x4070_0000_0000_0000, // 27: 256.0
    0x40e0_0000_0000_0000, // 28: 2^15
    0x40f0_0000_0000_0000, // 29: 2^16
    D_INF_MAG,             // 30: +inf
    D_CANONICAL_NAN,       // 31: canonical qNaN
];

pub const fn fli_d(imm: usize) -> u64 {
    FLI_D_TABLE[imm & 0x1f]
}

pub fn fminm_d(a_bits: u64, b_bits: u64) -> DoubleResult {
    let a = unpack_double(a_bits);
    let b = unpack_double(b_bits);
    if a.is_nan() || b.is_nan() {
        return DoubleResult {
            bits: D_CANONICAL_NAN,
            flags: if a.is_snan() || b.is_snan() {
                FFLAGS_NV
            } else {
                0
            },
        };
    }
    let bits = if total_order_key_d(a_bits) <= total_order_key_d(b_bits) {
        a_bits
    } else {
        b_bits
    };
    DoubleResult { bits, flags: 0 }
}

pub fn fmaxm_d(a_bits: u64, b_bits: u64) -> DoubleResult {
    let a = unpack_double(a_bits);
    let b = unpack_double(b_bits);
    if a.is_nan() || b.is_nan() {
        return DoubleResult {
            bits: D_CANONICAL_NAN,
            flags: if a.is_snan() || b.is_snan() {
                FFLAGS_NV
            } else {
                0
            },
        };
    }
    let bits = if total_order_key_d(a_bits) >= total_order_key_d(b_bits) {
        a_bits
    } else {
        b_bits
    };
    DoubleResult { bits, flags: 0 }
}

fn fround_d_impl(a_bits: u64, rm: RoundingMode, signal_inexact: bool) -> DoubleResult {
    let a = unpack_double(a_bits);
    if a.is_nan() {
        return DoubleResult {
            bits: D_CANONICAL_NAN,
            flags: if a.is_snan() { FFLAGS_NV } else { 0 },
        };
    }
    if a.is_inf() || a.is_zero() {
        return DoubleResult {
            bits: a_bits,
            flags: 0,
        };
    }

    let exp_unbiased = a.exponent - 1023;
    if exp_unbiased >= 52 {
        return DoubleResult {
            bits: a_bits,
            flags: 0,
        };
    }

    let sign_bit = (a.sign & D_SIGN_MASK) << D_SIGN_SHIFT;
    let flags = if signal_inexact { FFLAGS_NX } else { 0 };
    if exp_unbiased < 0 {
        let round_up = match rm {
            RoundingMode::Rtz => false,
            RoundingMode::Rdn => a.sign == 1,
            RoundingMode::Rup => a.sign == 0,
            RoundingMode::Rne => exp_unbiased == -1 && a.fraction != 0,
            RoundingMode::Rmm => exp_unbiased == -1,
        };
        let bits = if round_up {
            sign_bit | (1023u64 << D_EXPONENT_SHIFT)
        } else {
            sign_bit
        };
        return DoubleResult { bits, flags };
    }

    let frac_bits = (52 - exp_unbiased) as u32;
    let frac_mask = (1u64 << frac_bits) - 1;
    let frac = a_bits & frac_mask;
    if frac == 0 {
        return DoubleResult {
            bits: a_bits,
            flags: 0,
        };
    }

    let half_bit = 1u64 << (frac_bits - 1);
    let trunc = a_bits & !frac_mask;
    let int_lsb = if exp_unbiased == 0 {
        1
    } else {
        (trunc >> frac_bits) & 1
    };
    let round_up = match rm {
        RoundingMode::Rtz => false,
        RoundingMode::Rdn => a.sign == 1,
        RoundingMode::Rup => a.sign == 0,
        RoundingMode::Rne => frac > half_bit || (frac == half_bit && int_lsb != 0),
        RoundingMode::Rmm => frac >= half_bit,
    };
    let bits = if round_up {
        trunc + (1u64 << frac_bits)
    } else {
        trunc
    };
    DoubleResult { bits, flags }
}

pub fn fround_d(a_bits: u64, rm: RoundingMode) -> DoubleResult {
    fround_d_impl(a_bits, rm, false)
}

pub fn froundnx_d(a_bits: u64, rm: RoundingMode) -> DoubleResult {
    fround_d_impl(a_bits, rm, true)
}

pub fn fltq_d(a_bits: u64, b_bits: u64) -> IntResult {
    let a = unpack_double(a_bits);
    let b = unpack_double(b_bits);
    if a.is_nan() || b.is_nan() {
        return IntResult {
            value: 0,
            flags: if a.is_snan() || b.is_snan() {
                FFLAGS_NV
            } else {
                0
            },
        };
    }
    if a.is_zero() && b.is_zero() {
        return IntResult { value: 0, flags: 0 };
    }
    IntResult {
        value: u64::from(total_order_key_d(a_bits) < total_order_key_d(b_bits)),
        flags: 0,
    }
}

pub fn fleq_d(a_bits: u64, b_bits: u64) -> IntResult {
    let a = unpack_double(a_bits);
    let b = unpack_double(b_bits);
    if a.is_nan() || b.is_nan() {
        return IntResult {
            value: 0,
            flags: if a.is_snan() || b.is_snan() {
                FFLAGS_NV
            } else {
                0
            },
        };
    }
    if a.is_zero() && b.is_zero() {
        return IntResult { value: 1, flags: 0 };
    }
    IntResult {
        value: u64::from(total_order_key_d(a_bits) <= total_order_key_d(b_bits)),
        flags: 0,
    }
}

pub fn fclass_d(a_bits: u64) -> u64 {
    let a = unpack_double(a_bits);
    if a.is_nan() {
        if a.is_snan() { 1 << 8 } else { 1 << 9 }
    } else if a.is_inf() {
        if a.sign == 1 { 1 << 0 } else { 1 << 7 }
    } else if a.is_zero() {
        if a.sign == 1 { 1 << 3 } else { 1 << 4 }
    } else if a.exponent == 0 {
        if a.sign == 1 { 1 << 2 } else { 1 << 5 }
    } else if a.sign == 1 {
        1 << 1
    } else {
        1 << 6
    }
}

pub fn fcvt_d_s(a_bits: u32) -> DoubleResult {
    let a = unpack_float(a_bits);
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

    // Every finite non-zero single (including subnormals) is an exact normal double.
    let (exp_a, sig_a) = a.normalized_exp_sig();
    let d_exp = exp_a + (1023 - 127);
    let d_frac = (sig_a & (FRACTION_MASK as u64)) << (D_EXPONENT_SHIFT - EXPONENT_SHIFT);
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

pub fn fcvt_s_d(a_bits: u64, rm: RoundingMode) -> FloatResult {
    let a = unpack_double(a_bits);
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

    let (exp_a, sig_a) = a.normalized_exp_sig();
    let mut res_exp = exp_a - (1023 - 127);
    // Align bit 52 of sig_a to bit 26 (24-bit single significand + 3 GRS bits).
    let sig_grs = if res_exp < 1 {
        let extra = (1 - res_exp) as u32;
        res_exp = 1;
        shift_right_jam(sig_a, 26 + extra)
    } else {
        shift_right_jam(sig_a, 26)
    };
    round_and_pack(a.sign as u32, res_exp, sig_grs, rm)
}

fn fcvt_int_d(a_bits: u64, rm: RoundingMode, signed: bool, bits: u32) -> IntResult {
    let (min_val, max_val, min_out, max_out) = match (signed, bits) {
        (true, 32) => (
            i32::MIN as i128,
            i32::MAX as i128,
            sext32(i32::MIN as u32 as u64),
            i32::MAX as u64,
        ),
        (false, 32) => (0i128, u32::MAX as i128, 0u64, sext32(u32::MAX as u64)),
        (true, 64) => (
            i64::MIN as i128,
            i64::MAX as i128,
            i64::MIN as u64,
            i64::MAX as u64,
        ),
        (false, 64) => (0i128, u64::MAX as i128, 0u64, u64::MAX),
        _ => unreachable!(),
    };

    let a = unpack_double(a_bits);
    if a.is_nan() {
        return IntResult {
            value: max_out,
            flags: FFLAGS_NV,
        };
    }
    if a.is_inf() {
        return IntResult {
            value: if a.sign == 1 { min_out } else { max_out },
            flags: FFLAGS_NV,
        };
    }
    if a.is_zero() {
        return IntResult { value: 0, flags: 0 };
    }

    let (exp_a, sig_a) = a.normalized_exp_sig();
    if exp_a - 1023 >= 64 {
        return IntResult {
            value: if a.sign == 1 { min_out } else { max_out },
            flags: FFLAGS_NV,
        };
    }

    let shift = exp_a - 1075;
    let (mag, inexact) = if shift >= 0 {
        ((sig_a as u128) << (shift as u32), false)
    } else {
        let rshift = (-shift) as u32;
        let (int_part, guard, sticky) = if rshift > 53 {
            (0u64, false, true)
        } else if rshift == 1 {
            (sig_a >> 1, (sig_a & 1) != 0, false)
        } else {
            let guard = ((sig_a >> (rshift - 1)) & 1) != 0;
            let sticky = (sig_a & ((1u64 << (rshift - 1)) - 1)) != 0;
            (sig_a >> rshift, guard, sticky)
        };
        let inexact = guard || sticky;
        let round_up = match rm {
            RoundingMode::Rne => guard && (sticky || (int_part & 1) != 0),
            RoundingMode::Rtz => false,
            RoundingMode::Rdn => a.sign == 1 && inexact,
            RoundingMode::Rup => a.sign == 0 && inexact,
            RoundingMode::Rmm => guard,
        };
        ((int_part as u128) + u128::from(round_up), inexact)
    };

    let rounded = if a.sign == 1 {
        -(mag as i128)
    } else {
        mag as i128
    };
    if rounded < min_val {
        return IntResult {
            value: min_out,
            flags: FFLAGS_NV,
        };
    }
    if rounded > max_val {
        return IntResult {
            value: max_out,
            flags: FFLAGS_NV,
        };
    }

    let raw = rounded as u64;
    let value = if bits == 32 { sext32(raw) } else { raw };
    IntResult {
        value,
        flags: if inexact { FFLAGS_NX } else { 0 },
    }
}

pub fn fcvt_w_d(a_bits: u64, rm: RoundingMode) -> IntResult {
    fcvt_int_d(a_bits, rm, true, 32)
}

pub fn fcvt_wu_d(a_bits: u64, rm: RoundingMode) -> IntResult {
    fcvt_int_d(a_bits, rm, false, 32)
}

pub fn fcvt_l_d(a_bits: u64, rm: RoundingMode) -> IntResult {
    fcvt_int_d(a_bits, rm, true, 64)
}

pub fn fcvt_lu_d(a_bits: u64, rm: RoundingMode) -> IntResult {
    fcvt_int_d(a_bits, rm, false, 64)
}

/// Zfa `FCVTMOD.W.D`: truncates toward zero, takes bits 31:0 of the unbounded
/// two's-complement integer (0 for ±∞ and NaN), sign-extends to 64 bits, and
/// raises the exact same exception flags as `FCVT.W.D` with RTZ.
pub fn fcvtmod_w_d(a_bits: u64) -> IntResult {
    let a = unpack_double(a_bits);
    if a.is_nan() || a.is_inf() {
        return IntResult {
            value: 0,
            flags: FFLAGS_NV,
        };
    }
    if a.is_zero() {
        return IntResult { value: 0, flags: 0 };
    }

    let (exp_a, sig_a) = a.normalized_exp_sig();
    let e = exp_a - 1023;
    if e < 0 {
        return IntResult {
            value: 0,
            flags: FFLAGS_NX,
        };
    }
    if e < 52 {
        let rshift = (52 - e) as u32;
        let mag = sig_a >> rshift;
        let has_frac = (sig_a & ((1u64 << rshift) - 1)) != 0;
        let signed_val = if a.sign == 1 {
            -(mag as i64)
        } else {
            mag as i64
        };
        let flags = if signed_val < i32::MIN as i64 || signed_val > i32::MAX as i64 {
            FFLAGS_NV
        } else if has_frac {
            FFLAGS_NX
        } else {
            0
        };
        return IntResult {
            value: sext32((signed_val as u32) as u64),
            flags,
        };
    }
    // |a| >= 2^52 is always an exact integer out of i32 range -> NV.
    if e < 84 {
        let lshift = (e - 52) as u32;
        let mag_mod = (sig_a as u32).wrapping_shl(lshift);
        let res32 = if a.sign == 1 {
            mag_mod.wrapping_neg()
        } else {
            mag_mod
        };
        return IntResult {
            value: sext32(res32 as u64),
            flags: FFLAGS_NV,
        };
    }
    IntResult {
        value: 0,
        flags: FFLAGS_NV,
    }
}

fn fcvt_d_u64_signed(sign: u64, mag: u64, rm: RoundingMode) -> DoubleResult {
    if mag == 0 {
        return DoubleResult { bits: 0, flags: 0 };
    }
    let msb = 63 - mag.leading_zeros();
    let exp = 1023 + msb as i32;
    let sig_grs = if msb <= 55 {
        mag << (55 - msb)
    } else {
        shift_right_jam(mag, msb - 55)
    };
    round_and_pack_d(sign, exp, sig_grs, rm)
}

pub fn fcvt_d_w(val: u64, rm: RoundingMode) -> DoubleResult {
    let v = val as i32;
    fcvt_d_u64_signed(u64::from(v < 0), v.unsigned_abs() as u64, rm)
}

pub fn fcvt_d_wu(val: u64, rm: RoundingMode) -> DoubleResult {
    fcvt_d_u64_signed(0, (val as u32) as u64, rm)
}

pub fn fcvt_d_l(val: u64, rm: RoundingMode) -> DoubleResult {
    let v = val as i64;
    fcvt_d_u64_signed(u64::from(v < 0), v.unsigned_abs(), rm)
}

pub fn fcvt_d_lu(val: u64, rm: RoundingMode) -> DoubleResult {
    fcvt_d_u64_signed(0, val, rm)
}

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

#[cfg(test)]
mod tests {
    use super::*;

    const POS_ZERO: u32 = 0x0000_0000;
    const NEG_ZERO: u32 = 0x8000_0000;
    const POS_INF: u32 = 0x7f80_0000;
    const NEG_INF: u32 = 0xff80_0000;
    const FLT_MAX: u32 = 0x7f7f_ffff;
    const NEG_FLT_MAX: u32 = 0xff7f_ffff;
    const MIN_SUBNORMAL: u32 = 0x0000_0001;
    const MAX_SUBNORMAL: u32 = 0x007f_ffff;
    const MIN_NORMAL: u32 = 0x0080_0000;
    const ALL_RMS: [RoundingMode; 5] = [
        RoundingMode::Rne,
        RoundingMode::Rtz,
        RoundingMode::Rdn,
        RoundingMode::Rup,
        RoundingMode::Rmm,
    ];

    #[test]
    fn fadd_s_matches_riscv_test_vectors() {
        let cases = [
            (2.5f32, 1.0f32, 3.5f32, 0),
            (-1235.1f32, 1.1f32, -1234.0f32, FFLAGS_NX),
            (core::f32::consts::PI, 0.00000001f32, core::f32::consts::PI, FFLAGS_NX),
        ];
        for (a, b, expected, flags) in cases {
            let res = fadd_s(a.to_bits(), b.to_bits(), RoundingMode::Rne);
            assert_eq!(res.bits, expected.to_bits());
            assert_eq!(res.flags, flags);
        }
    }

    #[test]
    fn fadd_s_nans_and_infinities() {
        let qnan_payload = 0xffc0_1234;
        let snan = 0x7f80_0001;
        let neg_snan = 0xffbf_ffff;
        let one = 1.0f32.to_bits();

        for rm in ALL_RMS {
            // Any qNaN produces canonical NaN with no flags.
            assert_eq!(
                fadd_s(qnan_payload, one, rm),
                FloatResult {
                    bits: CANONICAL_NAN,
                    flags: 0,
                }
            );
            assert_eq!(
                fadd_s(one, qnan_payload, rm),
                FloatResult {
                    bits: CANONICAL_NAN,
                    flags: 0,
                }
            );
            assert_eq!(
                fadd_s(qnan_payload, POS_INF, rm),
                FloatResult {
                    bits: CANONICAL_NAN,
                    flags: 0,
                }
            );

            // Any sNaN raises NV even when the other operand is a qNaN or Inf.
            for (a, b) in [
                (snan, one),
                (one, snan),
                (qnan_payload, snan),
                (snan, qnan_payload),
                (neg_snan, POS_INF),
                (NEG_INF, snan),
            ] {
                assert_eq!(
                    fadd_s(a, b, rm),
                    FloatResult {
                        bits: CANONICAL_NAN,
                        flags: FFLAGS_NV,
                    }
                );
            }

            // Infinities of same sign preserve infinity; opposite signs raise NV.
            assert_eq!(
                fadd_s(POS_INF, POS_INF, rm),
                FloatResult {
                    bits: POS_INF,
                    flags: 0,
                }
            );
            assert_eq!(
                fadd_s(NEG_INF, NEG_INF, rm),
                FloatResult {
                    bits: NEG_INF,
                    flags: 0,
                }
            );
            assert_eq!(
                fadd_s(POS_INF, one, rm),
                FloatResult {
                    bits: POS_INF,
                    flags: 0,
                }
            );
            assert_eq!(
                fadd_s(one, NEG_INF, rm),
                FloatResult {
                    bits: NEG_INF,
                    flags: 0,
                }
            );
            assert_eq!(
                fadd_s(POS_INF, NEG_INF, rm),
                FloatResult {
                    bits: CANONICAL_NAN,
                    flags: FFLAGS_NV,
                }
            );
            assert_eq!(
                fadd_s(NEG_INF, POS_INF, rm),
                FloatResult {
                    bits: CANONICAL_NAN,
                    flags: FFLAGS_NV,
                }
            );
        }
    }

    #[test]
    fn fadd_s_signed_zeros_and_cancellation() {
        for rm in ALL_RMS {
            let expected_opposite_zero = if rm == RoundingMode::Rdn {
                NEG_ZERO
            } else {
                POS_ZERO
            };
            assert_eq!(
                fadd_s(POS_ZERO, POS_ZERO, rm),
                FloatResult {
                    bits: POS_ZERO,
                    flags: 0,
                }
            );
            assert_eq!(
                fadd_s(NEG_ZERO, NEG_ZERO, rm),
                FloatResult {
                    bits: NEG_ZERO,
                    flags: 0,
                }
            );
            assert_eq!(
                fadd_s(POS_ZERO, NEG_ZERO, rm),
                FloatResult {
                    bits: expected_opposite_zero,
                    flags: 0,
                }
            );
            assert_eq!(
                fadd_s(NEG_ZERO, POS_ZERO, rm),
                FloatResult {
                    bits: expected_opposite_zero,
                    flags: 0,
                }
            );

            // Exact cancellation of normal and subnormal operands.
            for mag in [1.5f32.to_bits(), MIN_NORMAL, MAX_SUBNORMAL, MIN_SUBNORMAL] {
                let neg = mag | NEG_ZERO;
                assert_eq!(
                    fadd_s(mag, neg, rm),
                    FloatResult {
                        bits: expected_opposite_zero,
                        flags: 0,
                    }
                );
                assert_eq!(
                    fadd_s(neg, mag, rm),
                    FloatResult {
                        bits: expected_opposite_zero,
                        flags: 0,
                    }
                );
            }

            // Adding zero to a subnormal is exact and raises no flags.
            assert_eq!(
                fadd_s(MIN_SUBNORMAL, NEG_ZERO, rm),
                FloatResult {
                    bits: MIN_SUBNORMAL,
                    flags: 0,
                }
            );
            assert_eq!(
                fadd_s(POS_ZERO, MIN_SUBNORMAL | NEG_ZERO, rm),
                FloatResult {
                    bits: MIN_SUBNORMAL | NEG_ZERO,
                    flags: 0,
                }
            );
        }
    }

    #[test]
    fn fadd_s_rounding_modes_ties_and_subtraction_sticky() {
        // Exact tie at 1.0 (even LSB = 0): 1.0 + 2^-24
        let one = 1.0f32.to_bits(); // 0x3f80_0000 (even)
        let one_next = 0x3f80_0001; // 1.0 + 2^-23
        let half_ulp = f32::from_bits(0x3380_0000).to_bits(); // 2^-24

        assert_eq!(
            fadd_s(one, half_ulp, RoundingMode::Rne),
            FloatResult {
                bits: one,
                flags: FFLAGS_NX,
            }
        );
        assert_eq!(
            fadd_s(one, half_ulp, RoundingMode::Rmm),
            FloatResult {
                bits: one_next,
                flags: FFLAGS_NX,
            }
        );
        assert_eq!(
            fadd_s(one, half_ulp, RoundingMode::Rtz),
            FloatResult {
                bits: one,
                flags: FFLAGS_NX,
            }
        );
        assert_eq!(
            fadd_s(one, half_ulp, RoundingMode::Rdn),
            FloatResult {
                bits: one,
                flags: FFLAGS_NX,
            }
        );
        assert_eq!(
            fadd_s(one, half_ulp, RoundingMode::Rup),
            FloatResult {
                bits: one_next,
                flags: FFLAGS_NX,
            }
        );

        // Exact tie at odd LSB (1.0 + 2^-23) + 2^-24 -> RNE rounds up to 0x3f80_0002.
        let one_next2 = 0x3f80_0002;
        assert_eq!(
            fadd_s(one_next, half_ulp, RoundingMode::Rne),
            FloatResult {
                bits: one_next2,
                flags: FFLAGS_NX,
            }
        );

        // Negative tie at even LSB: (-1.0) + (-2^-24)
        let neg_one = one | NEG_ZERO;
        let neg_one_next = one_next | NEG_ZERO;
        let neg_half_ulp = half_ulp | NEG_ZERO;
        assert_eq!(
            fadd_s(neg_one, neg_half_ulp, RoundingMode::Rne),
            FloatResult {
                bits: neg_one,
                flags: FFLAGS_NX,
            }
        );
        assert_eq!(
            fadd_s(neg_one, neg_half_ulp, RoundingMode::Rmm),
            FloatResult {
                bits: neg_one_next,
                flags: FFLAGS_NX,
            }
        );
        assert_eq!(
            fadd_s(neg_one, neg_half_ulp, RoundingMode::Rtz),
            FloatResult {
                bits: neg_one,
                flags: FFLAGS_NX,
            }
        );
        assert_eq!(
            fadd_s(neg_one, neg_half_ulp, RoundingMode::Rdn),
            FloatResult {
                bits: neg_one_next,
                flags: FFLAGS_NX,
            }
        );
        assert_eq!(
            fadd_s(neg_one, neg_half_ulp, RoundingMode::Rup),
            FloatResult {
                bits: neg_one,
                flags: FFLAGS_NX,
            }
        );

        // Effective subtraction with 1-bit left normalization and sticky bit:
        // Below 1.0, ULP is 2^-24 and midpoint between 0x3f7f_ffff and 1.0 is 1.0 - 2^-25.
        let below_one = 0x3f7f_ffff;
        let neg_2m25 = 0xb300_0000; // -2^-25 (exact tie, odd LSB -> RNE/RMM/RUP go to 1.0)
        assert_eq!(
            fadd_s(one, neg_2m25, RoundingMode::Rne),
            FloatResult {
                bits: one,
                flags: FFLAGS_NX,
            }
        );
        assert_eq!(
            fadd_s(one, neg_2m25, RoundingMode::Rtz),
            FloatResult {
                bits: below_one,
                flags: FFLAGS_NX,
            }
        );
        assert_eq!(
            fadd_s(one, neg_2m25, RoundingMode::Rdn),
            FloatResult {
                bits: below_one,
                flags: FFLAGS_NX,
            }
        );
        assert_eq!(
            fadd_s(one, neg_2m25, RoundingMode::Rup),
            FloatResult {
                bits: one,
                flags: FFLAGS_NX,
            }
        );
        assert_eq!(
            fadd_s(one, neg_2m25, RoundingMode::Rmm),
            FloatResult {
                bits: one,
                flags: FFLAGS_NX,
            }
        );

        // Slightly more subtracted (1.0 - (2^-25 + 2^-48)): strictly below midpoint.
        let neg_above_2m25 = 0xb300_0001;
        assert_eq!(
            fadd_s(one, neg_above_2m25, RoundingMode::Rne),
            FloatResult {
                bits: below_one,
                flags: FFLAGS_NX,
            }
        );
        assert_eq!(
            fadd_s(one, neg_above_2m25, RoundingMode::Rmm),
            FloatResult {
                bits: below_one,
                flags: FFLAGS_NX,
            }
        );
        assert_eq!(
            fadd_s(one, neg_above_2m25, RoundingMode::Rup),
            FloatResult {
                bits: one,
                flags: FFLAGS_NX,
            }
        );

        // Slightly less subtracted (1.0 - (2^-25 - 2^-49)): strictly above midpoint.
        let neg_below_2m25 = 0xb2ff_ffff;
        assert_eq!(
            fadd_s(one, neg_below_2m25, RoundingMode::Rne),
            FloatResult {
                bits: one,
                flags: FFLAGS_NX,
            }
        );
        assert_eq!(
            fadd_s(one, neg_below_2m25, RoundingMode::Rtz),
            FloatResult {
                bits: below_one,
                flags: FFLAGS_NX,
            }
        );
    }

    #[test]
    fn fadd_s_overflow_and_subnormal_boundaries() {
        // FLT_MAX + FLT_MAX overflows in all modes, with mode-dependent result.
        assert_eq!(
            fadd_s(FLT_MAX, FLT_MAX, RoundingMode::Rne),
            FloatResult {
                bits: POS_INF,
                flags: FFLAGS_OF | FFLAGS_NX,
            }
        );
        assert_eq!(
            fadd_s(FLT_MAX, FLT_MAX, RoundingMode::Rmm),
            FloatResult {
                bits: POS_INF,
                flags: FFLAGS_OF | FFLAGS_NX,
            }
        );
        assert_eq!(
            fadd_s(FLT_MAX, FLT_MAX, RoundingMode::Rup),
            FloatResult {
                bits: POS_INF,
                flags: FFLAGS_OF | FFLAGS_NX,
            }
        );
        assert_eq!(
            fadd_s(FLT_MAX, FLT_MAX, RoundingMode::Rtz),
            FloatResult {
                bits: FLT_MAX,
                flags: FFLAGS_OF | FFLAGS_NX,
            }
        );
        assert_eq!(
            fadd_s(FLT_MAX, FLT_MAX, RoundingMode::Rdn),
            FloatResult {
                bits: FLT_MAX,
                flags: FFLAGS_OF | FFLAGS_NX,
            }
        );
        assert_eq!(
            fadd_s(NEG_FLT_MAX, NEG_FLT_MAX, RoundingMode::Rdn),
            FloatResult {
                bits: NEG_INF,
                flags: FFLAGS_OF | FFLAGS_NX,
            }
        );
        assert_eq!(
            fadd_s(NEG_FLT_MAX, NEG_FLT_MAX, RoundingMode::Rup),
            FloatResult {
                bits: NEG_FLT_MAX,
                flags: FFLAGS_OF | FFLAGS_NX,
            }
        );

        // FLT_MAX + half_ulp(FLT_MAX) (= 2^103, exp=230): overflows under RNE/RMM/RUP,
        // but rounds to FLT_MAX without OF under RTZ/RDN.
        let half_ulp_max = 230u32 << EXPONENT_SHIFT;
        assert_eq!(
            fadd_s(FLT_MAX, half_ulp_max, RoundingMode::Rne),
            FloatResult {
                bits: POS_INF,
                flags: FFLAGS_OF | FFLAGS_NX,
            }
        );
        assert_eq!(
            fadd_s(FLT_MAX, half_ulp_max, RoundingMode::Rtz),
            FloatResult {
                bits: FLT_MAX,
                flags: FFLAGS_NX,
            }
        );
        assert_eq!(
            fadd_s(FLT_MAX, half_ulp_max, RoundingMode::Rdn),
            FloatResult {
                bits: FLT_MAX,
                flags: FFLAGS_NX,
            }
        );

        // Subnormal <-> normal transitions (always exact in binary addition).
        assert_eq!(
            fadd_s(MAX_SUBNORMAL, MIN_SUBNORMAL, RoundingMode::Rne),
            FloatResult {
                bits: MIN_NORMAL,
                flags: 0,
            }
        );
        assert_eq!(
            fadd_s(MIN_NORMAL, MIN_SUBNORMAL | NEG_ZERO, RoundingMode::Rne),
            FloatResult {
                bits: MAX_SUBNORMAL,
                flags: 0,
            }
        );
        assert_eq!(
            fadd_s(0x0100_0000, 0x8080_0001, RoundingMode::Rne),
            FloatResult {
                bits: MAX_SUBNORMAL,
                flags: 0,
            }
        );
    }

    #[test]
    fn fadd_s_matches_hardware_f32_rne_across_edge_corpus() {
        let corpus: &[u32] = &[
            POS_ZERO,
            NEG_ZERO,
            MIN_SUBNORMAL,
            MIN_SUBNORMAL | NEG_ZERO,
            0x0000_0002,
            0x0040_0000,
            MAX_SUBNORMAL,
            MAX_SUBNORMAL | NEG_ZERO,
            MIN_NORMAL,
            MIN_NORMAL | NEG_ZERO,
            0x0080_0001,
            0x0100_0000,
            0x3300_0000, // 2^-25
            0x3300_0001,
            0x3380_0000, // 2^-24
            0x33ff_ffff,
            0x3f7f_ffff, // 1 - 2^-24
            0x3f80_0000, // 1.0
            0x3f80_0001, // 1 + 2^-23
            0x4000_0000, // 2.0
            0xbf80_0000, // -1.0
            0xbf80_0001,
            0x7300_0000, // 2^103
            0x7380_0000, // 2^104
            FLT_MAX,
            NEG_FLT_MAX,
            POS_INF,
            NEG_INF,
            CANONICAL_NAN,
            0x7f80_0001, // sNaN
            0xffc0_0042, // negative qNaN with payload
        ];

        for &a in corpus {
            for &b in corpus {
                let got = fadd_s(a, b, RoundingMode::Rne);
                let expected = f32::from_bits(a) + f32::from_bits(b);
                if expected.is_nan() {
                    assert_eq!(got.bits, CANONICAL_NAN, "a={a:#010x} b={b:#010x}");
                } else {
                    assert_eq!(
                        got.bits,
                        expected.to_bits(),
                        "a={a:#010x} b={b:#010x} got={:#010x} expected={:#010x}",
                        got.bits,
                        expected.to_bits()
                    );
                }

                let got_sub = fsub_s(a, b, RoundingMode::Rne);
                let expected_sub = f32::from_bits(a) - f32::from_bits(b);
                if expected_sub.is_nan() {
                    assert_eq!(got_sub.bits, CANONICAL_NAN, "sub a={a:#010x} b={b:#010x}");
                } else {
                    assert_eq!(
                        got_sub.bits,
                        expected_sub.to_bits(),
                        "sub a={a:#010x} b={b:#010x}"
                    );
                }

                let got_mul = fmul_s(a, b, RoundingMode::Rne);
                let expected_mul = f32::from_bits(a) * f32::from_bits(b);
                if expected_mul.is_nan() {
                    assert_eq!(got_mul.bits, CANONICAL_NAN, "mul a={a:#010x} b={b:#010x}");
                } else {
                    assert_eq!(
                        got_mul.bits,
                        expected_mul.to_bits(),
                        "mul a={a:#010x} b={b:#010x} got={:#010x} expected={:#010x}",
                        got_mul.bits,
                        expected_mul.to_bits()
                    );
                }
            }
        }
    }

    #[test]
    fn fmul_s_tininess_after_rounding_and_special_cases() {
        // 0 * Inf -> canonical NaN + NV
        assert_eq!(
            fmul_s(POS_ZERO, POS_INF, RoundingMode::Rne),
            FloatResult {
                bits: CANONICAL_NAN,
                flags: FFLAGS_NV,
            }
        );
        assert_eq!(
            fmul_s(NEG_INF, NEG_ZERO, RoundingMode::Rne),
            FloatResult {
                bits: CANONICAL_NAN,
                flags: FFLAGS_NV,
            }
        );

        // Exact subnormal product raises no UF/NX.
        let two_m23 = 104u32 << EXPONENT_SHIFT;
        assert_eq!(
            fmul_s(MIN_NORMAL, two_m23, RoundingMode::Rne),
            FloatResult {
                bits: MIN_SUBNORMAL,
                flags: 0,
            }
        );

        // Half of MIN_SUBNORMAL (2^-150): underflows to 0 under RNE/RTZ/RDN, MIN_SUBNORMAL under RUP/RMM.
        let two_m24 = 103u32 << EXPONENT_SHIFT;
        assert_eq!(
            fmul_s(MIN_NORMAL, two_m24, RoundingMode::Rne),
            FloatResult {
                bits: POS_ZERO,
                flags: FFLAGS_UF | FFLAGS_NX,
            }
        );
        assert_eq!(
            fmul_s(MIN_NORMAL, two_m24, RoundingMode::Rup),
            FloatResult {
                bits: MIN_SUBNORMAL,
                flags: FFLAGS_UF | FFLAGS_NX,
            }
        );

        // Tininess after rounding (IEEE 754-2008 §7.5):
        // 1) (1 - 2^-24) * 2^-126 = 2^-126 - 2^-150 is exact at unbounded exponent
        //    (strictly < 2^-126), so even though it rounds to MIN_NORMAL under RNE,
        //    it is still tiny after rounding and raises UF | NX.
        let just_below_one = 0x3f7f_ffff;
        assert_eq!(
            fmul_s(just_below_one, MIN_NORMAL, RoundingMode::Rne),
            FloatResult {
                bits: MIN_NORMAL,
                flags: FFLAGS_UF | FFLAGS_NX,
            }
        );
        assert_eq!(
            fmul_s(just_below_one, MIN_NORMAL, RoundingMode::Rtz),
            FloatResult {
                bits: MAX_SUBNORMAL,
                flags: FFLAGS_UF | FFLAGS_NX,
            }
        );
        // 2) (1 + 2^-23) * (1 - 2^-23) * 2^-126 = 2^-126 - 2^-172 rounds up to
        //    2^-126 even with an unbounded exponent under RNE/RUP, so it does NOT raise UF.
        assert_eq!(
            fmul_s(0x0080_0001, 0x3f7f_fffe, RoundingMode::Rne),
            FloatResult {
                bits: MIN_NORMAL,
                flags: FFLAGS_NX,
            }
        );
        assert_eq!(
            fmul_s(0x0080_0001, 0x3f7f_fffe, RoundingMode::Rup),
            FloatResult {
                bits: MIN_NORMAL,
                flags: FFLAGS_NX,
            }
        );
        assert_eq!(
            fmul_s(0x0080_0001, 0x3f7f_fffe, RoundingMode::Rtz),
            FloatResult {
                bits: MAX_SUBNORMAL,
                flags: FFLAGS_UF | FFLAGS_NX,
            }
        );
    }

    #[test]
    fn fdiv_s_and_fsqrt_s_edge_cases_and_hardware_rne() {
        let snan = 0x7f80_0001;
        let qnan = 0xffc0_1234;
        let one = 1.0f32.to_bits();
        let two = 2.0f32.to_bits();
        let four = 4.0f32.to_bits();

        // Division special cases: 0/0, Inf/Inf -> NV; finite/0 -> DZ; Inf/0 -> Inf (no DZ).
        assert_eq!(
            fdiv_s(POS_ZERO, NEG_ZERO, RoundingMode::Rne),
            FloatResult {
                bits: CANONICAL_NAN,
                flags: FFLAGS_NV,
            }
        );
        assert_eq!(
            fdiv_s(POS_INF, NEG_INF, RoundingMode::Rne),
            FloatResult {
                bits: CANONICAL_NAN,
                flags: FFLAGS_NV,
            }
        );
        assert_eq!(
            fdiv_s(one, NEG_ZERO, RoundingMode::Rne),
            FloatResult {
                bits: NEG_INF,
                flags: FFLAGS_DZ,
            }
        );
        assert_eq!(
            fdiv_s(POS_INF, NEG_ZERO, RoundingMode::Rne),
            FloatResult {
                bits: NEG_INF,
                flags: 0,
            }
        );
        // Exact subnormal quotient raises no UF/NX.
        assert_eq!(
            fdiv_s(MIN_NORMAL, two, RoundingMode::Rne),
            FloatResult {
                bits: 0x0040_0000,
                flags: 0,
            }
        );

        // Sqrt special cases: sqrt(-0.0) = -0.0; negative non-zero -> NV.
        for rm in ALL_RMS {
            assert_eq!(
                fsqrt_s(POS_ZERO, rm),
                FloatResult {
                    bits: POS_ZERO,
                    flags: 0,
                }
            );
            assert_eq!(
                fsqrt_s(NEG_ZERO, rm),
                FloatResult {
                    bits: NEG_ZERO,
                    flags: 0,
                }
            );
            assert_eq!(
                fsqrt_s(MIN_SUBNORMAL | NEG_ZERO, rm),
                FloatResult {
                    bits: CANONICAL_NAN,
                    flags: FFLAGS_NV,
                }
            );
            assert_eq!(
                fsqrt_s(NEG_INF, rm),
                FloatResult {
                    bits: CANONICAL_NAN,
                    flags: FFLAGS_NV,
                }
            );
            assert_eq!(
                fsqrt_s(POS_INF, rm),
                FloatResult {
                    bits: POS_INF,
                    flags: 0,
                }
            );
            assert_eq!(
                fsqrt_s(four, rm),
                FloatResult {
                    bits: two,
                    flags: 0,
                }
            );
            assert_eq!(
                fsqrt_s(qnan, rm),
                FloatResult {
                    bits: CANONICAL_NAN,
                    flags: 0,
                }
            );
            assert_eq!(
                fsqrt_s(snan, rm),
                FloatResult {
                    bits: CANONICAL_NAN,
                    flags: FFLAGS_NV,
                }
            );
        }

        // sqrt(2.0): 0x3fb5_04f3 (exact value is ~0x3fb5_04f3.3f9...)
        assert_eq!(
            fsqrt_s(two, RoundingMode::Rne),
            FloatResult {
                bits: 0x3fb5_04f3,
                flags: FFLAGS_NX,
            }
        );
        assert_eq!(
            fsqrt_s(two, RoundingMode::Rup),
            FloatResult {
                bits: 0x3fb5_04f4,
                flags: FFLAGS_NX,
            }
        );
        assert_eq!(
            fsqrt_s(two, RoundingMode::Rdn),
            FloatResult {
                bits: 0x3fb5_04f3,
                flags: FFLAGS_NX,
            }
        );

        let corpus: &[u32] = &[
            POS_ZERO,
            NEG_ZERO,
            MIN_SUBNORMAL,
            MIN_SUBNORMAL | NEG_ZERO,
            MAX_SUBNORMAL,
            MIN_NORMAL,
            0x3f7f_ffff,
            one,
            0x3f80_0001,
            two,
            3.0f32.to_bits(),
            four,
            0xbf80_0000,
            FLT_MAX,
            NEG_FLT_MAX,
            POS_INF,
            NEG_INF,
            CANONICAL_NAN,
            snan,
            qnan,
        ];
        for &a in corpus {
            let got_sqrt = fsqrt_s(a, RoundingMode::Rne);
            let exp_sqrt = f32::from_bits(a).sqrt();
            if exp_sqrt.is_nan() {
                assert_eq!(got_sqrt.bits, CANONICAL_NAN, "sqrt a={a:#010x}");
            } else {
                assert_eq!(got_sqrt.bits, exp_sqrt.to_bits(), "sqrt a={a:#010x}");
            }
            for &b in corpus {
                let got_div = fdiv_s(a, b, RoundingMode::Rne);
                let exp_div = f32::from_bits(a) / f32::from_bits(b);
                if exp_div.is_nan() {
                    assert_eq!(got_div.bits, CANONICAL_NAN, "div a={a:#010x} b={b:#010x}");
                } else {
                    assert_eq!(
                        got_div.bits,
                        exp_div.to_bits(),
                        "div a={a:#010x} b={b:#010x}"
                    );
                }
            }
        }
    }

    #[test]
    fn fmadd_s_special_cases_cancellation_and_hardware_rne() {
        let qnan = 0xffc0_0042;
        let one = 1.0f32.to_bits();
        let two = 2.0f32.to_bits();

        // RISC-V F spec: 0 * Inf + qNaN must still raise NV.
        assert_eq!(
            fmadd_s(POS_ZERO, POS_INF, qnan, RoundingMode::Rne),
            FloatResult {
                bits: CANONICAL_NAN,
                flags: FFLAGS_NV,
            }
        );
        assert_eq!(
            fmadd_s(qnan, POS_INF, POS_ZERO, RoundingMode::Rne),
            FloatResult {
                bits: CANONICAL_NAN,
                flags: 0,
            }
        );

        // Intermediate overflow cancelled by addend: FLT_MAX * 2.0 - FLT_MAX = FLT_MAX (exact).
        assert_eq!(
            fmsub_s(FLT_MAX, two, FLT_MAX, RoundingMode::Rne),
            FloatResult {
                bits: FLT_MAX,
                flags: 0,
            }
        );

        // Extreme subnormal cancellation: MIN_SUBNORMAL^2 - MIN_SUBNORMAL.
        assert_eq!(
            fmsub_s(MIN_SUBNORMAL, MIN_SUBNORMAL, MIN_SUBNORMAL, RoundingMode::Rne),
            FloatResult {
                bits: MIN_SUBNORMAL | NEG_ZERO,
                flags: FFLAGS_UF | FFLAGS_NX,
            }
        );
        assert_eq!(
            fmsub_s(MIN_SUBNORMAL, MIN_SUBNORMAL, MIN_SUBNORMAL, RoundingMode::Rtz),
            FloatResult {
                bits: NEG_ZERO,
                flags: FFLAGS_UF | FFLAGS_NX,
            }
        );
        // Tininess after rounding: MIN_SUBNORMAL^2 - MIN_NORMAL rounds to -MIN_NORMAL without UF under RNE.
        assert_eq!(
            fmsub_s(MIN_SUBNORMAL, MIN_SUBNORMAL, MIN_NORMAL, RoundingMode::Rne),
            FloatResult {
                bits: MIN_NORMAL | NEG_ZERO,
                flags: FFLAGS_NX,
            }
        );
        assert_eq!(
            fmsub_s(MIN_SUBNORMAL, MIN_SUBNORMAL, MIN_NORMAL, RoundingMode::Rtz),
            FloatResult {
                bits: MAX_SUBNORMAL | NEG_ZERO,
                flags: FFLAGS_UF | FFLAGS_NX,
            }
        );
        // Unbounded-exponent tininess check: -(MAX_SUBNORMAL + tiny) rounds to -MIN_NORMAL
        // under RDN, yet with an unbounded exponent it rounds to -(2^-126 - 2^-150) < 2^-126,
        // so it must still raise UF | NX.
        assert_eq!(
            fmsub_s(MIN_NORMAL, 0x8dce_28e2, MAX_SUBNORMAL, RoundingMode::Rdn),
            FloatResult {
                bits: MIN_NORMAL | NEG_ZERO,
                flags: FFLAGS_UF | FFLAGS_NX,
            }
        );

        // Signed-zero behavior for fnmadd: -(a*b) - c.
        assert_eq!(
            fnmadd_s(POS_ZERO, POS_ZERO, POS_ZERO, RoundingMode::Rne),
            FloatResult {
                bits: NEG_ZERO,
                flags: 0,
            }
        );
        assert_eq!(
            fnmadd_s(POS_ZERO, NEG_ZERO, POS_ZERO, RoundingMode::Rne),
            FloatResult {
                bits: POS_ZERO,
                flags: 0,
            }
        );
        assert_eq!(
            fnmadd_s(POS_ZERO, NEG_ZERO, POS_ZERO, RoundingMode::Rdn),
            FloatResult {
                bits: NEG_ZERO,
                flags: 0,
            }
        );

        let corpus: &[u32] = &[
            POS_ZERO,
            NEG_ZERO,
            MIN_SUBNORMAL,
            MAX_SUBNORMAL,
            MIN_NORMAL,
            0x3f7f_ffff,
            one,
            0x3f80_0001,
            two,
            0xbf80_0000,
            FLT_MAX,
            NEG_FLT_MAX,
            POS_INF,
            NEG_INF,
            CANONICAL_NAN,
        ];
        for &a in corpus {
            for &b in corpus {
                for &c in corpus {
                    let fa = f32::from_bits(a);
                    let fb = f32::from_bits(b);
                    let fc = f32::from_bits(c);
                    let checks = [
                        (fmadd_s(a, b, c, RoundingMode::Rne), fa.mul_add(fb, fc)),
                        (fmsub_s(a, b, c, RoundingMode::Rne), fa.mul_add(fb, -fc)),
                        (fnmsub_s(a, b, c, RoundingMode::Rne), (-fa).mul_add(fb, fc)),
                        (fnmadd_s(a, b, c, RoundingMode::Rne), (-fa).mul_add(fb, -fc)),
                    ];
                    for (got, exp) in checks {
                        if exp.is_nan() {
                            assert_eq!(got.bits, CANONICAL_NAN, "a={a:#x} b={b:#x} c={c:#x}");
                        } else {
                            assert_eq!(
                                got.bits,
                                exp.to_bits(),
                                "a={a:#x} b={b:#x} c={c:#x} got={:#x} exp={:#x}",
                                got.bits,
                                exp.to_bits()
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn fsgnj_fmin_fmax_fcmp_fclass_and_fcvt_edge_cases() {
        let qnan = 0x7fc0_1234;
        let snan = 0x7f80_0001;
        let one = 1.0f32.to_bits();

        // Sign injection preserves NaN payload without canonicalizing.
        assert_eq!(fsgnj_s(qnan, NEG_ZERO), 0xffc0_1234);
        assert_eq!(fsgnjn_s(qnan, NEG_ZERO), 0x7fc0_1234);
        assert_eq!(fsgnjx_s(0xffc0_1234, NEG_ZERO), 0x7fc0_1234);

        // fmin/fmax: -0.0 < +0.0, single NaN returns non-NaN, sNaN raises NV.
        assert_eq!(
            fmin_s(POS_ZERO, NEG_ZERO),
            FloatResult {
                bits: NEG_ZERO,
                flags: 0,
            }
        );
        assert_eq!(
            fmax_s(NEG_ZERO, POS_ZERO),
            FloatResult {
                bits: POS_ZERO,
                flags: 0,
            }
        );
        assert_eq!(
            fmin_s(snan, one),
            FloatResult {
                bits: one,
                flags: FFLAGS_NV,
            }
        );
        assert_eq!(
            fmax_s(qnan, snan),
            FloatResult {
                bits: CANONICAL_NAN,
                flags: FFLAGS_NV,
            }
        );
        assert_eq!(
            fmin_s(qnan, qnan),
            FloatResult {
                bits: CANONICAL_NAN,
                flags: 0,
            }
        );

        // Comparisons: feq is quiet on qNaN; flt/fle signal on any NaN; -0 == +0.
        assert_eq!(feq_s(POS_ZERO, NEG_ZERO), IntResult { value: 1, flags: 0 });
        assert_eq!(flt_s(NEG_ZERO, POS_ZERO), IntResult { value: 0, flags: 0 });
        assert_eq!(fle_s(POS_ZERO, NEG_ZERO), IntResult { value: 1, flags: 0 });
        assert_eq!(feq_s(qnan, one), IntResult { value: 0, flags: 0 });
        assert_eq!(
            feq_s(snan, one),
            IntResult {
                value: 0,
                flags: FFLAGS_NV,
            }
        );
        assert_eq!(
            flt_s(qnan, one),
            IntResult {
                value: 0,
                flags: FFLAGS_NV,
            }
        );
        assert_eq!(
            fle_s(qnan, one),
            IntResult {
                value: 0,
                flags: FFLAGS_NV,
            }
        );

        // fclass covers all 10 classes.
        let classes = [
            (NEG_INF, 1 << 0),
            (0xbf80_0000, 1 << 1),
            (MIN_SUBNORMAL | NEG_ZERO, 1 << 2),
            (NEG_ZERO, 1 << 3),
            (POS_ZERO, 1 << 4),
            (MIN_SUBNORMAL, 1 << 5),
            (one, 1 << 6),
            (POS_INF, 1 << 7),
            (snan, 1 << 8),
            (qnan, 1 << 9),
        ];
        for (bits, expected) in classes {
            assert_eq!(fclass_s(bits), expected, "bits={bits:#010x}");
        }

        // Float-to-int: post-rounding range check on -0.5 for unsigned conversions.
        let neg_half = (-0.5f32).to_bits();
        assert_eq!(
            fcvt_wu_s(neg_half, RoundingMode::Rne),
            IntResult {
                value: 0,
                flags: FFLAGS_NX,
            }
        );
        assert_eq!(
            fcvt_wu_s(neg_half, RoundingMode::Rmm),
            IntResult {
                value: 0,
                flags: FFLAGS_NV,
            }
        );
        assert_eq!(
            fcvt_lu_s(neg_half, RoundingMode::Rdn),
            IntResult {
                value: 0,
                flags: FFLAGS_NV,
            }
        );
        assert_eq!(
            fcvt_lu_s(neg_half, RoundingMode::Rup),
            IntResult {
                value: 0,
                flags: FFLAGS_NX,
            }
        );

        // RV64 FCVT.WU.S sign-extends bit 31 to 64 bits (including 2^31 and NaN saturation).
        let two_31 = 0x4f00_0000; // 2^31
        assert_eq!(
            fcvt_wu_s(two_31, RoundingMode::Rne),
            IntResult {
                value: 0xffff_ffff_8000_0000,
                flags: 0,
            }
        );
        assert_eq!(
            fcvt_w_s(two_31, RoundingMode::Rne),
            IntResult {
                value: i32::MAX as u64,
                flags: FFLAGS_NV,
            }
        );
        assert_eq!(
            fcvt_wu_s(CANONICAL_NAN, RoundingMode::Rne),
            IntResult {
                value: u64::MAX,
                flags: FFLAGS_NV,
            }
        );
        assert_eq!(
            fcvt_l_s(0xdf00_0000, RoundingMode::Rne), // -2^63
            IntResult {
                value: i64::MIN as u64,
                flags: 0,
            }
        );
        assert_eq!(
            fcvt_l_s(0x5f00_0000, RoundingMode::Rne), // +2^63 overflows i64
            IntResult {
                value: i64::MAX as u64,
                flags: FFLAGS_NV,
            }
        );
        assert_eq!(
            fcvt_lu_s(0x5f00_0000, RoundingMode::Rne), // +2^63 fits in u64
            IntResult {
                value: 1u64 << 63,
                flags: 0,
            }
        );
        assert_eq!(
            fcvt_lu_s(0x5f80_0000, RoundingMode::Rne), // +2^64 overflows u64
            IntResult {
                value: u64::MAX,
                flags: FFLAGS_NV,
            }
        );

        // Int-to-float rounding modes on u64::MAX and i32::MIN.
        assert_eq!(
            fcvt_s_lu(u64::MAX, RoundingMode::Rne),
            FloatResult {
                bits: 0x5f80_0000, // 2^64
                flags: FFLAGS_NX,
            }
        );
        assert_eq!(
            fcvt_s_lu(u64::MAX, RoundingMode::Rtz),
            FloatResult {
                bits: 0x5f7f_ffff,
                flags: FFLAGS_NX,
            }
        );
        assert_eq!(
            fcvt_s_w(i32::MIN as u32 as u64, RoundingMode::Rne),
            FloatResult {
                bits: 0xcf00_0000, // -2^31
                flags: 0,
            }
        );
        assert_eq!(
            fcvt_s_l(0, RoundingMode::Rdn),
            FloatResult {
                bits: POS_ZERO,
                flags: 0,
            }
        );
    }

    #[test]
    fn nan_boxing_and_unboxing_f32() {
        assert_eq!(nan_box_f32(0x3f80_0000), 0xffff_ffff_3f80_0000);
        assert_eq!(unbox_f32(0xffff_ffff_3f80_0000), 0x3f80_0000);
        assert_eq!(unbox_f32(0x0000_0000_3f80_0000), CANONICAL_NAN);
        assert_eq!(unbox_f32(0xffff_fffe_3f80_0000), CANONICAL_NAN);
        assert_eq!(unbox_f32(0x7ff8_0000_0000_0000), CANONICAL_NAN);
    }

    #[test]
    fn double_ops_match_hardware_f64_rne_across_edge_corpus() {
        const D_POS_ZERO: u64 = 0x0000_0000_0000_0000;
        const D_NEG_ZERO: u64 = 0x8000_0000_0000_0000;
        const D_MIN_SUB: u64 = 0x0000_0000_0000_0001;
        const D_MAX_SUB: u64 = 0x000f_ffff_ffff_ffff;
        const D_MIN_NORM: u64 = 0x0010_0000_0000_0000;
        const D_POS_INF: u64 = 0x7ff0_0000_0000_0000;
        const D_NEG_INF: u64 = 0xfff0_0000_0000_0000;

        let corpus: &[u64] = &[
            D_POS_ZERO,
            D_NEG_ZERO,
            D_MIN_SUB,
            D_MIN_SUB | D_NEG_ZERO,
            D_MAX_SUB,
            D_MAX_SUB | D_NEG_ZERO,
            D_MIN_NORM,
            D_MIN_NORM | D_NEG_ZERO,
            0x0010_0000_0000_0001,
            0x3ca0_0000_0000_0000, // 2^-53
            0x3c90_0000_0000_0000, // 2^-54
            0x3fef_ffff_ffff_ffff, // 1 - 2^-53
            0x3ff0_0000_0000_0000, // 1.0
            0x3ff0_0000_0000_0001, // 1 + 2^-52
            0x4000_0000_0000_0000, // 2.0
            0xbff0_0000_0000_0000, // -1.0
            D_MAX_FINITE_MAG,
            D_MAX_FINITE_MAG | D_NEG_ZERO,
            D_POS_INF,
            D_NEG_INF,
            D_CANONICAL_NAN,
            0x7ff0_0000_0000_0001, // sNaN
            0xfff8_0000_0000_0042, // negative qNaN with payload
        ];

        for &a in corpus {
            let got_sqrt = fsqrt_d(a, RoundingMode::Rne);
            let exp_sqrt = f64::from_bits(a).sqrt();
            if exp_sqrt.is_nan() {
                assert_eq!(got_sqrt.bits, D_CANONICAL_NAN, "sqrt a={a:#018x}");
            } else {
                assert_eq!(got_sqrt.bits, exp_sqrt.to_bits(), "sqrt a={a:#018x}");
            }

            let got_sd = fcvt_s_d(a, RoundingMode::Rne);
            let exp_sd = f64::from_bits(a) as f32;
            if exp_sd.is_nan() {
                assert_eq!(got_sd.bits, CANONICAL_NAN, "fcvt.s.d a={a:#018x}");
            } else {
                assert_eq!(got_sd.bits, exp_sd.to_bits(), "fcvt.s.d a={a:#018x}");
            }

            for &b in corpus {
                for (name, got, expected) in [
                    ("add", fadd_d(a, b, RoundingMode::Rne), f64::from_bits(a) + f64::from_bits(b)),
                    ("sub", fsub_d(a, b, RoundingMode::Rne), f64::from_bits(a) - f64::from_bits(b)),
                    ("mul", fmul_d(a, b, RoundingMode::Rne), f64::from_bits(a) * f64::from_bits(b)),
                    ("div", fdiv_d(a, b, RoundingMode::Rne), f64::from_bits(a) / f64::from_bits(b)),
                ] {
                    if expected.is_nan() {
                        assert_eq!(got.bits, D_CANONICAL_NAN, "{name} a={a:#018x} b={b:#018x}");
                    } else {
                        assert_eq!(
                            got.bits,
                            expected.to_bits(),
                            "{name} a={a:#018x} b={b:#018x} got={:#018x} expected={:#018x}",
                            got.bits,
                            expected.to_bits()
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn double_fma_tininess_and_conversions() {
        const D_MIN_NORM: u64 = 0x0010_0000_0000_0000;
        const D_MAX_SUB: u64 = 0x000f_ffff_ffff_ffff;

        // Tininess after rounding for binary64:
        // (1 - 2^-53) * 2^-1022 rounds to D_MIN_NORM under RNE but is still tiny -> UF | NX.
        assert_eq!(
            fmul_d(0x3fef_ffff_ffff_ffff, D_MIN_NORM, RoundingMode::Rne),
            DoubleResult {
                bits: D_MIN_NORM,
                flags: FFLAGS_UF | FFLAGS_NX,
            }
        );
        assert_eq!(
            fmul_d(0x3fef_ffff_ffff_ffff, D_MIN_NORM, RoundingMode::Rtz),
            DoubleResult {
                bits: D_MAX_SUB,
                flags: FFLAGS_UF | FFLAGS_NX,
            }
        );
        // (1 + 2^-52) * (1 - 2^-52) * 2^-1022 rounds to 2^-1022 even with unbounded exponent -> NX only.
        assert_eq!(
            fmul_d(0x0010_0000_0000_0001, 0x3fef_ffff_ffff_fffe, RoundingMode::Rne),
            DoubleResult {
                bits: D_MIN_NORM,
                flags: FFLAGS_NX,
            }
        );

        // FMA exact cancellation of a 106-bit product with a distant addend:
        // (1 + 2^-52) * (1 + 2^-52) - (1 + 2^-51) = 2^-104 (would vanish if rounded between mul & add).
        let one_plus_ulp = 0x3ff0_0000_0000_0001u64;
        let neg_one_plus_2ulp = 0xbff0_0000_0000_0002u64;
        assert_eq!(
            fmadd_d(one_plus_ulp, one_plus_ulp, neg_one_plus_2ulp, RoundingMode::Rne),
            DoubleResult {
                bits: (1023 - 104) << D_EXPONENT_SHIFT,
                flags: 0,
            }
        );
        // FMA 0 * Inf + qNaN must raise NV.
        assert_eq!(
            fmadd_d(0, D_INF_MAG, D_CANONICAL_NAN, RoundingMode::Rne),
            DoubleResult {
                bits: D_CANONICAL_NAN,
                flags: FFLAGS_NV,
            }
        );

        // fcvt.d.s widens subnormal single to exact normal double and preserves -0.0.
        assert_eq!(
            fcvt_d_s(MIN_SUBNORMAL),
            DoubleResult {
                bits: (1023 - 149) << D_EXPONENT_SHIFT,
                flags: 0,
            }
        );
        assert_eq!(
            fcvt_d_s(NEG_ZERO),
            DoubleResult {
                bits: 1u64 << D_SIGN_SHIFT,
                flags: 0,
            }
        );
        assert_eq!(
            fcvt_d_s(0x7f80_0001), // sNaN
            DoubleResult {
                bits: D_CANONICAL_NAN,
                flags: FFLAGS_NV,
            }
        );

        // fcvt.s.d tininess after rounding:
        // (1 - 2^-24) * 2^-126 = 2^-127 * (2 - 2^-23) -> MIN_NORMAL with UF | NX;
        // (1 - 2^-25) * 2^-126 = 2^-127 * (2 - 2^-24) -> MIN_NORMAL with NX only.
        let tiny_uf = f64::from_bits(((1023 - 127) << D_EXPONENT_SHIFT) | ((1u64 << 52) - (1u64 << 29)));
        let tiny_no_uf = f64::from_bits(((1023 - 127) << D_EXPONENT_SHIFT) | ((1u64 << 52) - (1u64 << 28)));
        assert_eq!(
            fcvt_s_d(tiny_uf.to_bits(), RoundingMode::Rne),
            FloatResult {
                bits: MIN_NORMAL,
                flags: FFLAGS_UF | FFLAGS_NX,
            }
        );
        assert_eq!(
            fcvt_s_d(tiny_no_uf.to_bits(), RoundingMode::Rne),
            FloatResult {
                bits: MIN_NORMAL,
                flags: FFLAGS_NX,
            }
        );

        // fcvt.{w,wu,l,lu}.d and fcvt.d.{w,wu,l,lu}
        assert_eq!(
            fcvt_d_lu(u64::MAX, RoundingMode::Rne),
            DoubleResult {
                bits: (1023 + 64) << D_EXPONENT_SHIFT,
                flags: FFLAGS_NX,
            }
        );
        assert_eq!(
            fcvt_d_lu(u64::MAX, RoundingMode::Rtz),
            DoubleResult {
                bits: ((1023 + 63) << D_EXPONENT_SHIFT) | D_FRACTION_MASK,
                flags: FFLAGS_NX,
            }
        );
        assert_eq!(
            fcvt_wu_d((-0.5f64).to_bits(), RoundingMode::Rne),
            IntResult {
                value: 0,
                flags: FFLAGS_NX,
            }
        );
        assert_eq!(
            fcvt_wu_d((-0.5f64).to_bits(), RoundingMode::Rmm),
            IntResult {
                value: 0,
                flags: FFLAGS_NV,
            }
        );
        assert_eq!(
            fcvt_l_d((-9223372036854775808.0f64).to_bits(), RoundingMode::Rne),
            IntResult {
                value: i64::MIN as u64,
                flags: 0,
            }
        );
    }

    #[test]
    fn double_compare_minmax_class_and_int_conversion_boundaries() {
        const D_POS_ZERO: u64 = 0x0000_0000_0000_0000;
        const D_NEG_ZERO: u64 = 0x8000_0000_0000_0000;
        const D_MIN_SUB: u64 = 0x0000_0000_0000_0001;
        const D_MIN_NORM: u64 = 0x0010_0000_0000_0000;
        const D_POS_INF: u64 = 0x7ff0_0000_0000_0000;
        const D_NEG_INF: u64 = 0xfff0_0000_0000_0000;
        const D_SNAN: u64 = 0x7ff0_0000_0000_0001;
        const D_QNAN: u64 = 0xfff8_0000_0000_0123;

        // fmin_d / fmax_d: signed-zero ordering and NaN propagation/canonicalization.
        assert_eq!(
            fmin_d(D_POS_ZERO, D_NEG_ZERO),
            DoubleResult {
                bits: D_NEG_ZERO,
                flags: 0,
            }
        );
        assert_eq!(
            fmax_d(D_NEG_ZERO, D_POS_ZERO),
            DoubleResult {
                bits: D_POS_ZERO,
                flags: 0,
            }
        );
        assert_eq!(
            fmin_d(D_SNAN, 1.0f64.to_bits()),
            DoubleResult {
                bits: 1.0f64.to_bits(),
                flags: FFLAGS_NV,
            }
        );
        assert_eq!(
            fmax_d(D_QNAN, D_QNAN),
            DoubleResult {
                bits: D_CANONICAL_NAN,
                flags: 0,
            }
        );
        assert_eq!(
            fmin_d(D_QNAN, D_SNAN),
            DoubleResult {
                bits: D_CANONICAL_NAN,
                flags: FFLAGS_NV,
            }
        );

        // feq_d / flt_d / fle_d: -0.0 == +0.0, qNaN quiet on feq and NV on flt/fle.
        assert_eq!(feq_d(D_NEG_ZERO, D_POS_ZERO), IntResult { value: 1, flags: 0 });
        assert_eq!(flt_d(D_NEG_ZERO, D_POS_ZERO), IntResult { value: 0, flags: 0 });
        assert_eq!(fle_d(D_NEG_ZERO, D_POS_ZERO), IntResult { value: 1, flags: 0 });
        assert_eq!(feq_d(D_QNAN, D_QNAN), IntResult { value: 0, flags: 0 });
        assert_eq!(feq_d(D_SNAN, 1.0f64.to_bits()), IntResult { value: 0, flags: FFLAGS_NV });
        assert_eq!(flt_d(D_QNAN, 1.0f64.to_bits()), IntResult { value: 0, flags: FFLAGS_NV });
        assert_eq!(fle_d(D_QNAN, 1.0f64.to_bits()), IntResult { value: 0, flags: FFLAGS_NV });

        // fclass_d covers all 10 IEEE 754 classes.
        let classes = [
            (D_NEG_INF, 1 << 0),
            ((-1.0f64).to_bits(), 1 << 1),
            (D_MIN_SUB | D_NEG_ZERO, 1 << 2),
            (D_NEG_ZERO, 1 << 3),
            (D_POS_ZERO, 1 << 4),
            (D_MIN_SUB, 1 << 5),
            (D_MIN_NORM, 1 << 6),
            (D_POS_INF, 1 << 7),
            (D_SNAN, 1 << 8),
            (D_QNAN, 1 << 9),
        ];
        for (bits, expected) in classes {
            assert_eq!(fclass_d(bits), expected, "bits={bits:#018x}");
        }

        // fcvt.{w,wu,l,lu}.d boundary rounding across all 5 modes.
        let max_i32_plus_half = (i32::MAX as f64 + 0.5).to_bits();
        assert_eq!(
            fcvt_w_d(max_i32_plus_half, RoundingMode::Rtz),
            IntResult {
                value: i32::MAX as u64,
                flags: FFLAGS_NX,
            }
        );
        assert_eq!(
            fcvt_w_d(max_i32_plus_half, RoundingMode::Rdn),
            IntResult {
                value: i32::MAX as u64,
                flags: FFLAGS_NX,
            }
        );
        for rm in [RoundingMode::Rne, RoundingMode::Rmm, RoundingMode::Rup] {
            assert_eq!(
                fcvt_w_d(max_i32_plus_half, rm),
                IntResult {
                    value: i32::MAX as u64,
                    flags: FFLAGS_NV,
                }
            );
        }

        let min_i32_minus_half = (i32::MIN as f64 - 0.5).to_bits();
        assert_eq!(
            fcvt_w_d(min_i32_minus_half, RoundingMode::Rne),
            IntResult {
                value: sext32(i32::MIN as u32 as u64),
                flags: FFLAGS_NX,
            }
        );
        assert_eq!(
            fcvt_w_d(min_i32_minus_half, RoundingMode::Rmm),
            IntResult {
                value: sext32(i32::MIN as u32 as u64),
                flags: FFLAGS_NV,
            }
        );
        assert_eq!(
            fcvt_w_d(min_i32_minus_half, RoundingMode::Rdn),
            IntResult {
                value: sext32(i32::MIN as u32 as u64),
                flags: FFLAGS_NV,
            }
        );

        // fcvt.wu.d sign-extends in-range values >= 2^31 and saturates NaN to u64::MAX.
        assert_eq!(
            fcvt_wu_d((u32::MAX as f64).to_bits(), RoundingMode::Rne),
            IntResult {
                value: u64::MAX,
                flags: 0,
            }
        );
        assert_eq!(
            fcvt_wu_d(D_QNAN, RoundingMode::Rne),
            IntResult {
                value: u64::MAX,
                flags: FFLAGS_NV,
            }
        );
        assert_eq!(
            fcvt_lu_d(D_NEG_INF, RoundingMode::Rne),
            IntResult {
                value: 0,
                flags: FFLAGS_NV,
            }
        );
        assert_eq!(
            fcvt_lu_d((-0.5f64).to_bits(), RoundingMode::Rdn),
            IntResult {
                value: 0,
                flags: FFLAGS_NV,
            }
        );
        assert_eq!(
            fcvt_lu_d((-0.5f64).to_bits(), RoundingMode::Rtz),
            IntResult {
                value: 0,
                flags: FFLAGS_NX,
            }
        );

        // fcvt.s.d overflow respects all 5 rounding modes.
        let huge = f64::from_bits(0x4800_0000_0000_0000); // 2^129 > FLT_MAX
        assert_eq!(
            fcvt_s_d(huge.to_bits(), RoundingMode::Rne),
            FloatResult {
                bits: POS_INF,
                flags: FFLAGS_OF | FFLAGS_NX,
            }
        );
        assert_eq!(
            fcvt_s_d(huge.to_bits(), RoundingMode::Rtz),
            FloatResult {
                bits: FLT_MAX,
                flags: FFLAGS_OF | FFLAGS_NX,
            }
        );
        assert_eq!(
            fcvt_s_d(huge.to_bits(), RoundingMode::Rdn),
            FloatResult {
                bits: FLT_MAX,
                flags: FFLAGS_OF | FFLAGS_NX,
            }
        );
        assert_eq!(
            fcvt_s_d((-huge).to_bits(), RoundingMode::Rup),
            FloatResult {
                bits: NEG_FLT_MAX,
                flags: FFLAGS_OF | FFLAGS_NX,
            }
        );
        assert_eq!(
            fcvt_s_d((-huge).to_bits(), RoundingMode::Rdn),
            FloatResult {
                bits: NEG_INF,
                flags: FFLAGS_OF | FFLAGS_NX,
            }
        );

        // fsqrt_d on MIN_SUBNORMAL is exact (2^-537), and negative subnormal raises NV.
        assert_eq!(
            fsqrt_d(D_MIN_SUB, RoundingMode::Rne),
            DoubleResult {
                bits: (1023 - 537) << D_EXPONENT_SHIFT,
                flags: 0,
            }
        );
        assert_eq!(
            fsqrt_d(D_MIN_SUB | D_NEG_ZERO, RoundingMode::Rne),
            DoubleResult {
                bits: D_CANONICAL_NAN,
                flags: FFLAGS_NV,
            }
        );
        // fmadd_d: (+0) + (-0) is -0 under RDN and +0 under RNE.
        assert_eq!(
            fmadd_d(D_POS_ZERO, 1.0f64.to_bits(), D_NEG_ZERO, RoundingMode::Rdn),
            DoubleResult {
                bits: D_NEG_ZERO,
                flags: 0,
            }
        );
        assert_eq!(
            fmadd_d(D_POS_ZERO, 1.0f64.to_bits(), D_NEG_ZERO, RoundingMode::Rne),
            DoubleResult {
                bits: D_POS_ZERO,
                flags: 0,
            }
        );
    }

    #[test]
    fn half_nan_boxing_and_exhaustive_roundtrip() {
        assert_eq!(nan_box_f16(0x3c00), 0xffff_ffff_ffff_3c00);
        assert_eq!(unbox_f16(0xffff_ffff_ffff_3c00), 0x3c00);
        assert_eq!(unbox_f16(0xffff_ffff_fffe_3c00), H_CANONICAL_NAN);
        assert_eq!(unbox_f16(0x0000_0000_ffff_3c00), H_CANONICAL_NAN);

        // Exhaustively verify all 65,536 binary16 encodings:
        // - fcvt_d_h agrees with fcvt_d_s(fcvt_s_h(h))
        // - Every non-NaN value round-trips bit-identically through both f32 and f64 under all RMs
        // - Every NaN canonicalizes and raises NV iff signaling
        for h in 0u16..=u16::MAX {
            let s = fcvt_s_h(h);
            let d = fcvt_d_h(h);
            let ds = fcvt_d_s(s.bits);
            assert_eq!(d.bits, ds.bits, "h={h:#06x}");

            let half = unpack_half(h);
            if half.is_nan() {
                let expected_flags = if half.is_snan() { FFLAGS_NV } else { 0 };
                assert_eq!(s, FloatResult { bits: CANONICAL_NAN, flags: expected_flags });
                assert_eq!(d, DoubleResult { bits: D_CANONICAL_NAN, flags: expected_flags });
            } else {
                assert_eq!(s.flags, 0, "h={h:#06x}");
                assert_eq!(d.flags, 0, "h={h:#06x}");
                for rm in ALL_RMS {
                    assert_eq!(
                        fcvt_h_s(s.bits, rm),
                        HalfResult { bits: h, flags: 0 },
                        "f32 roundtrip h={h:#06x} rm={rm:?}"
                    );
                    assert_eq!(
                        fcvt_h_d(d.bits, rm),
                        HalfResult { bits: h, flags: 0 },
                        "f64 roundtrip h={h:#06x} rm={rm:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn half_narrowing_rounding_overflow_and_tininess() {
        const H_POS_ZERO: u16 = 0x0000;
        const H_NEG_ZERO: u16 = 0x8000;
        const H_POS_INF: u16 = 0x7c00;
        const H_NEG_INF: u16 = 0xfc00;
        const H_MIN_SUB: u16 = 0x0001;
        const H_MAX_SUB: u16 = 0x03ff;
        const H_MIN_NORM: u16 = 0x0400;
        const H_MAX_FIN: u16 = 0x7bff;

        // NaNs (sNaN sets NV; qNaN does not) and infinities / zeros.
        for rm in ALL_RMS {
            assert_eq!(
                fcvt_h_s(0x7f80_0001, rm),
                HalfResult { bits: H_CANONICAL_NAN, flags: FFLAGS_NV }
            );
            assert_eq!(
                fcvt_h_s(0xffc0_0042, rm),
                HalfResult { bits: H_CANONICAL_NAN, flags: 0 }
            );
            assert_eq!(
                fcvt_h_d(0x7ff0_0000_0000_0001, rm),
                HalfResult { bits: H_CANONICAL_NAN, flags: FFLAGS_NV }
            );
            assert_eq!(
                fcvt_h_d(0xfff8_0000_0000_0042, rm),
                HalfResult { bits: H_CANONICAL_NAN, flags: 0 }
            );
        }

        // Tininess after rounding (IEEE 754-2008 §7.5):
        // 0x387f_f000 = (2 - 2^-11) * 2^-15 rounds to 2^-14 even with unbounded exponent -> NX only.
        assert_eq!(
            fcvt_h_s(0x387f_f000, RoundingMode::Rne),
            HalfResult { bits: H_MIN_NORM, flags: FFLAGS_NX }
        );
        assert_eq!(
            fcvt_h_d(fcvt_d_s(0x387f_f000).bits, RoundingMode::Rne),
            HalfResult { bits: H_MIN_NORM, flags: FFLAGS_NX }
        );
        // 0x387f_e800 = (2 - 2^-10 - 2^-12) * 2^-15 rounds to 2^-14 in subnormal range under RNE,
        // but with unbounded exponent rounds to (2 - 2^-10) * 2^-15 < 2^-14 -> UF | NX.
        assert_eq!(
            fcvt_h_s(0x387f_e800, RoundingMode::Rne),
            HalfResult { bits: H_MIN_NORM, flags: FFLAGS_UF | FFLAGS_NX }
        );
        assert_eq!(
            fcvt_h_d(fcvt_d_s(0x387f_e800).bits, RoundingMode::Rne),
            HalfResult { bits: H_MIN_NORM, flags: FFLAGS_UF | FFLAGS_NX }
        );
        assert_eq!(
            fcvt_h_s(0x387f_f000, RoundingMode::Rtz),
            HalfResult { bits: H_MAX_SUB, flags: FFLAGS_UF | FFLAGS_NX }
        );

        // Overflow boundary: 65520.0 = (2 - 2^-11) * 2^15 overflows under RNE/RMM/RUP,
        // rounds to H_MAX_FIN without OF under RTZ/RDN.
        assert_eq!(
            fcvt_h_s(65520.0f32.to_bits(), RoundingMode::Rne),
            HalfResult { bits: H_POS_INF, flags: FFLAGS_OF | FFLAGS_NX }
        );
        assert_eq!(
            fcvt_h_s(65520.0f32.to_bits(), RoundingMode::Rtz),
            HalfResult { bits: H_MAX_FIN, flags: FFLAGS_NX }
        );
        assert_eq!(
            fcvt_h_s(65536.0f32.to_bits(), RoundingMode::Rtz),
            HalfResult { bits: H_MAX_FIN, flags: FFLAGS_OF | FFLAGS_NX }
        );
        assert_eq!(
            fcvt_h_s((-65520.0f32).to_bits(), RoundingMode::Rdn),
            HalfResult { bits: H_NEG_INF, flags: FFLAGS_OF | FFLAGS_NX }
        );
        assert_eq!(
            fcvt_h_s((-65520.0f32).to_bits(), RoundingMode::Rup),
            HalfResult { bits: H_MAX_FIN | H_NEG_ZERO, flags: FFLAGS_NX }
        );

        // Extreme underflow: smallest f32/f64 subnormals preserve sign and round away from 0 under RUP/RDN.
        assert_eq!(
            fcvt_h_s(MIN_SUBNORMAL, RoundingMode::Rne),
            HalfResult { bits: H_POS_ZERO, flags: FFLAGS_UF | FFLAGS_NX }
        );
        assert_eq!(
            fcvt_h_s(MIN_SUBNORMAL, RoundingMode::Rup),
            HalfResult { bits: H_MIN_SUB, flags: FFLAGS_UF | FFLAGS_NX }
        );
        assert_eq!(
            fcvt_h_d(1u64 | (1u64 << D_SIGN_SHIFT), RoundingMode::Rne),
            HalfResult { bits: H_NEG_ZERO, flags: FFLAGS_UF | FFLAGS_NX }
        );
        assert_eq!(
            fcvt_h_d(1u64 | (1u64 << D_SIGN_SHIFT), RoundingMode::Rdn),
            HalfResult { bits: H_MIN_SUB | H_NEG_ZERO, flags: FFLAGS_UF | FFLAGS_NX }
        );

        // No double rounding in fcvt_h_d: 1.0 + 2^-11 + 2^-52 is strictly above the midpoint
        // between 0x3c00 (1.0) and 0x3c01 (1.0 + 2^-10); converting via f32 would drop 2^-52
        // and wrongly tie-to-even back to 0x3c00.
        let just_above_mid = 0x3ff0_0200_0000_0001u64;
        assert_eq!(
            fcvt_h_d(just_above_mid, RoundingMode::Rne),
            HalfResult { bits: 0x3c01, flags: FFLAGS_NX }
        );
        let exact_mid = 0x3ff0_0200_0000_0000u64;
        assert_eq!(
            fcvt_h_d(exact_mid, RoundingMode::Rne),
            HalfResult { bits: 0x3c00, flags: FFLAGS_NX }
        );
        assert_eq!(
            fcvt_h_d(exact_mid, RoundingMode::Rmm),
            HalfResult { bits: 0x3c01, flags: FFLAGS_NX }
        );
    }

    #[test]
    fn zfa_fli_tables_match_spec() {
        let expected_s: [u32; 32] = [
            (-1.0f32).to_bits(),
            f32::MIN_POSITIVE.to_bits(),
            (2.0f32).powi(-16).to_bits(),
            (2.0f32).powi(-15).to_bits(),
            (2.0f32).powi(-8).to_bits(),
            (2.0f32).powi(-7).to_bits(),
            0.0625f32.to_bits(),
            0.125f32.to_bits(),
            0.25f32.to_bits(),
            0.3125f32.to_bits(),
            0.375f32.to_bits(),
            0.4375f32.to_bits(),
            0.5f32.to_bits(),
            0.625f32.to_bits(),
            0.75f32.to_bits(),
            0.875f32.to_bits(),
            1.0f32.to_bits(),
            1.25f32.to_bits(),
            1.5f32.to_bits(),
            1.75f32.to_bits(),
            2.0f32.to_bits(),
            2.5f32.to_bits(),
            3.0f32.to_bits(),
            4.0f32.to_bits(),
            8.0f32.to_bits(),
            16.0f32.to_bits(),
            128.0f32.to_bits(),
            256.0f32.to_bits(),
            32768.0f32.to_bits(),
            65536.0f32.to_bits(),
            f32::INFINITY.to_bits(),
            CANONICAL_NAN,
        ];
        let expected_d: [u64; 32] = [
            (-1.0f64).to_bits(),
            f64::MIN_POSITIVE.to_bits(),
            (2.0f64).powi(-16).to_bits(),
            (2.0f64).powi(-15).to_bits(),
            (2.0f64).powi(-8).to_bits(),
            (2.0f64).powi(-7).to_bits(),
            0.0625f64.to_bits(),
            0.125f64.to_bits(),
            0.25f64.to_bits(),
            0.3125f64.to_bits(),
            0.375f64.to_bits(),
            0.4375f64.to_bits(),
            0.5f64.to_bits(),
            0.625f64.to_bits(),
            0.75f64.to_bits(),
            0.875f64.to_bits(),
            1.0f64.to_bits(),
            1.25f64.to_bits(),
            1.5f64.to_bits(),
            1.75f64.to_bits(),
            2.0f64.to_bits(),
            2.5f64.to_bits(),
            3.0f64.to_bits(),
            4.0f64.to_bits(),
            8.0f64.to_bits(),
            16.0f64.to_bits(),
            128.0f64.to_bits(),
            256.0f64.to_bits(),
            32768.0f64.to_bits(),
            65536.0f64.to_bits(),
            f64::INFINITY.to_bits(),
            D_CANONICAL_NAN,
        ];
        for i in 0..32 {
            assert_eq!(fli_s(i), expected_s[i], "fli_s({i})");
            assert_eq!(fli_d(i), expected_d[i], "fli_d({i})");
        }
    }

    #[test]
    fn zfa_fminm_fmaxm_and_quiet_comparisons() {
        let snan_s = 0x7f80_0001u32;
        let qnan_s = 0xffc0_0042u32;
        let snan_d = 0x7ff0_0000_0000_0001u64;
        let qnan_d = 0xfff8_0000_0000_0042u64;

        // IEEE 754-2019 minimum/maximum: any NaN yields canonical NaN; sNaN sets NV.
        assert_eq!(
            fminm_s(1.0f32.to_bits(), qnan_s),
            FloatResult { bits: CANONICAL_NAN, flags: 0 }
        );
        assert_eq!(
            fmaxm_s(qnan_s, 1.0f32.to_bits()),
            FloatResult { bits: CANONICAL_NAN, flags: 0 }
        );
        assert_eq!(
            fminm_s(1.0f32.to_bits(), snan_s),
            FloatResult { bits: CANONICAL_NAN, flags: FFLAGS_NV }
        );
        assert_eq!(
            fminm_s((-0.0f32).to_bits(), 0.0f32.to_bits()),
            FloatResult { bits: (-0.0f32).to_bits(), flags: 0 }
        );
        assert_eq!(
            fmaxm_s((-0.0f32).to_bits(), 0.0f32.to_bits()),
            FloatResult { bits: 0.0f32.to_bits(), flags: 0 }
        );

        assert_eq!(
            fminm_d(1.0f64.to_bits(), qnan_d),
            DoubleResult { bits: D_CANONICAL_NAN, flags: 0 }
        );
        assert_eq!(
            fmaxm_d(snan_d, 1.0f64.to_bits()),
            DoubleResult { bits: D_CANONICAL_NAN, flags: FFLAGS_NV }
        );
        assert_eq!(
            fminm_d((-0.0f64).to_bits(), 0.0f64.to_bits()),
            DoubleResult { bits: (-0.0f64).to_bits(), flags: 0 }
        );
        assert_eq!(
            fmaxm_d((-0.0f64).to_bits(), 0.0f64.to_bits()),
            DoubleResult { bits: 0.0f64.to_bits(), flags: 0 }
        );

        // Quiet comparisons: qNaN returns 0 without NV; sNaN sets NV.
        assert_eq!(fleq_s(qnan_s, 1.0f32.to_bits()), IntResult { value: 0, flags: 0 });
        assert_eq!(fltq_s(1.0f32.to_bits(), qnan_s), IntResult { value: 0, flags: 0 });
        assert_eq!(fleq_s(snan_s, 1.0f32.to_bits()), IntResult { value: 0, flags: FFLAGS_NV });
        assert_eq!(fltq_s(1.0f32.to_bits(), snan_s), IntResult { value: 0, flags: FFLAGS_NV });
        assert_eq!(
            fleq_s((-0.0f32).to_bits(), 0.0f32.to_bits()),
            IntResult { value: 1, flags: 0 }
        );
        assert_eq!(
            fltq_s((-0.0f32).to_bits(), 0.0f32.to_bits()),
            IntResult { value: 0, flags: 0 }
        );

        assert_eq!(fleq_d(qnan_d, 1.0f64.to_bits()), IntResult { value: 0, flags: 0 });
        assert_eq!(fltq_d(1.0f64.to_bits(), qnan_d), IntResult { value: 0, flags: 0 });
        assert_eq!(fleq_d(snan_d, 1.0f64.to_bits()), IntResult { value: 0, flags: FFLAGS_NV });
        assert_eq!(fltq_d(1.0f64.to_bits(), snan_d), IntResult { value: 0, flags: FFLAGS_NV });
    }

    #[test]
    fn zfa_fround_and_froundnx_edge_cases() {
        // Sign preservation for zeros, sub-unit negative values under RUP, and infinities.
        assert_eq!(
            fround_s((-0.25f32).to_bits(), RoundingMode::Rup),
            FloatResult { bits: (-0.0f32).to_bits(), flags: 0 }
        );
        assert_eq!(
            froundnx_s((-0.25f32).to_bits(), RoundingMode::Rup),
            FloatResult { bits: (-0.0f32).to_bits(), flags: FFLAGS_NX }
        );
        assert_eq!(
            froundnx_s((-0.5f32).to_bits(), RoundingMode::Rne),
            FloatResult { bits: (-0.0f32).to_bits(), flags: FFLAGS_NX }
        );
        assert_eq!(
            froundnx_s((-0.5f32).to_bits(), RoundingMode::Rmm),
            FloatResult { bits: (-1.0f32).to_bits(), flags: FFLAGS_NX }
        );
        assert_eq!(
            froundnx_s(1.5f32.to_bits(), RoundingMode::Rne),
            FloatResult { bits: 2.0f32.to_bits(), flags: FFLAGS_NX }
        );
        assert_eq!(
            froundnx_s(2.5f32.to_bits(), RoundingMode::Rne),
            FloatResult { bits: 2.0f32.to_bits(), flags: FFLAGS_NX }
        );
        assert_eq!(
            froundnx_s(2.5f32.to_bits(), RoundingMode::Rmm),
            FloatResult { bits: 3.0f32.to_bits(), flags: FFLAGS_NX }
        );
        assert_eq!(
            froundnx_s(f32::NEG_INFINITY.to_bits(), RoundingMode::Rup),
            FloatResult { bits: f32::NEG_INFINITY.to_bits(), flags: 0 }
        );
        assert_eq!(
            froundnx_s(0x7f80_0001, RoundingMode::Rne),
            FloatResult { bits: CANONICAL_NAN, flags: FFLAGS_NV }
        );
        assert_eq!(
            froundnx_s(0xffc0_0005, RoundingMode::Rne),
            FloatResult { bits: CANONICAL_NAN, flags: 0 }
        );
        // Exponent carry across 2^23 - 0.5 -> 2^23 and exact large integers.
        assert_eq!(
            froundnx_s(8_388_607.5f32.to_bits(), RoundingMode::Rne),
            FloatResult { bits: 8_388_608.0f32.to_bits(), flags: FFLAGS_NX }
        );
        assert_eq!(
            froundnx_s(8_388_608.0f32.to_bits(), RoundingMode::Rne),
            FloatResult { bits: 8_388_608.0f32.to_bits(), flags: 0 }
        );

        // Double-precision equivalents.
        assert_eq!(
            fround_d((-0.25f64).to_bits(), RoundingMode::Rup),
            DoubleResult { bits: (-0.0f64).to_bits(), flags: 0 }
        );
        assert_eq!(
            froundnx_d((-0.25f64).to_bits(), RoundingMode::Rup),
            DoubleResult { bits: (-0.0f64).to_bits(), flags: FFLAGS_NX }
        );
        assert_eq!(
            froundnx_d(((1u64 << 52) as f64 - 0.5).to_bits(), RoundingMode::Rne),
            DoubleResult { bits: ((1u64 << 52) as f64).to_bits(), flags: FFLAGS_NX }
        );
        assert_eq!(
            froundnx_d(1.5f64.to_bits(), RoundingMode::Rne),
            DoubleResult { bits: 2.0f64.to_bits(), flags: FFLAGS_NX }
        );
        assert_eq!(
            froundnx_d(2.5f64.to_bits(), RoundingMode::Rne),
            DoubleResult { bits: 2.0f64.to_bits(), flags: FFLAGS_NX }
        );
    }

    #[test]
    fn zfa_fcvtmod_w_d_edge_cases() {
        // ±∞ and NaNs -> 0 with NV.
        assert_eq!(
            fcvtmod_w_d(f64::INFINITY.to_bits()),
            IntResult { value: 0, flags: FFLAGS_NV }
        );
        assert_eq!(
            fcvtmod_w_d(f64::NEG_INFINITY.to_bits()),
            IntResult { value: 0, flags: FFLAGS_NV }
        );
        assert_eq!(
            fcvtmod_w_d(D_CANONICAL_NAN),
            IntResult { value: 0, flags: FFLAGS_NV }
        );
        // Zero and fractional sub-unit.
        assert_eq!(fcvtmod_w_d((-0.0f64).to_bits()), IntResult { value: 0, flags: 0 });
        assert_eq!(
            fcvtmod_w_d((-0.9f64).to_bits()),
            IntResult { value: 0, flags: FFLAGS_NX }
        );
        // Boundary around i32::MIN / i32::MAX (RTZ).
        assert_eq!(
            fcvtmod_w_d((-2_147_483_648.9f64).to_bits()),
            IntResult { value: sext32(0x8000_0000), flags: FFLAGS_NX }
        );
        assert_eq!(
            fcvtmod_w_d(2_147_483_647.9f64.to_bits()),
            IntResult { value: 0x7fff_ffff, flags: FFLAGS_NX }
        );
        assert_eq!(
            fcvtmod_w_d(2_147_483_648.0f64.to_bits()),
            IntResult { value: sext32(0x8000_0000), flags: FFLAGS_NV }
        );
        assert_eq!(
            fcvtmod_w_d((-2_147_483_649.0f64).to_bits()),
            IntResult { value: 0x7fff_ffff, flags: FFLAGS_NV }
        );
        // Large exact integer modulo 2^32: 2^32 + 5 -> 5 with NV; -(2^32 + 5) -> -5 with NV.
        assert_eq!(
            fcvtmod_w_d(((1u64 << 32) as f64 + 5.0).to_bits()),
            IntResult { value: 5, flags: FFLAGS_NV }
        );
        assert_eq!(
            fcvtmod_w_d((-((1u64 << 32) as f64 + 5.0)).to_bits()),
            IntResult { value: (-5i64) as u64, flags: FFLAGS_NV }
        );
        // Exponent 83: LSB of significand lands in bit 31 -> 0x8000_0000 sign-extended.
        let exp83_odd = ((1023u64 + 83) << D_EXPONENT_SHIFT) | 1;
        assert_eq!(
            fcvtmod_w_d(exp83_odd),
            IntResult { value: sext32(0x8000_0000), flags: FFLAGS_NV }
        );
        // Exponent >= 84: multiple of 2^32 -> 0 with NV.
        let exp84_odd = ((1023u64 + 84) << D_EXPONENT_SHIFT) | 1;
        assert_eq!(
            fcvtmod_w_d(exp84_odd),
            IntResult { value: 0, flags: FFLAGS_NV }
        );
    }
}
