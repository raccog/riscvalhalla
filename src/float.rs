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

fn fcvt_int_s(a_bits: u32, rm: RoundingMode, signed: bool, bits: u32) -> IntResult {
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
}
