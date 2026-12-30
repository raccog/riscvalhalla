use super::*;

pub const fn fsgnj_d(a_bits: u64, b_bits: u64) -> u64 {
    (a_bits & !(1u64 << D_SIGN_SHIFT)) | (b_bits & (1u64 << D_SIGN_SHIFT))
}

pub const fn fsgnjn_d(a_bits: u64, b_bits: u64) -> u64 {
    (a_bits & !(1u64 << D_SIGN_SHIFT))
        | ((b_bits ^ (1u64 << D_SIGN_SHIFT)) & (1u64 << D_SIGN_SHIFT))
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
