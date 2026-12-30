use super::*;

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
