use super::*;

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
    0xbf80_0000,   //  0: -1.0
    0x0080_0000,   //  1: min positive normal (2^-126)
    0x3780_0000,   //  2: 2^-16
    0x3800_0000,   //  3: 2^-15
    0x3b80_0000,   //  4: 2^-8
    0x3c00_0000,   //  5: 2^-7
    0x3d80_0000,   //  6: 2^-4 (0.0625)
    0x3e00_0000,   //  7: 2^-3 (0.125)
    0x3e80_0000,   //  8: 0.25
    0x3ea0_0000,   //  9: 0.3125
    0x3ec0_0000,   // 10: 0.375
    0x3ee0_0000,   // 11: 0.4375
    0x3f00_0000,   // 12: 0.5
    0x3f20_0000,   // 13: 0.625
    0x3f40_0000,   // 14: 0.75
    0x3f60_0000,   // 15: 0.875
    0x3f80_0000,   // 16: 1.0
    0x3fa0_0000,   // 17: 1.25
    0x3fc0_0000,   // 18: 1.5
    0x3fe0_0000,   // 19: 1.75
    0x4000_0000,   // 20: 2.0
    0x4020_0000,   // 21: 2.5
    0x4040_0000,   // 22: 3.0
    0x4080_0000,   // 23: 4.0
    0x4100_0000,   // 24: 8.0
    0x4180_0000,   // 25: 16.0
    0x4300_0000,   // 26: 128.0
    0x4380_0000,   // 27: 256.0
    0x4700_0000,   // 28: 2^15
    0x4780_0000,   // 29: 2^16
    INF_MAG,       // 30: +inf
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
