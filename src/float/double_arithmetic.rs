use super::*;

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
