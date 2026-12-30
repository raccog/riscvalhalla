use super::*;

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
