use super::*;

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
