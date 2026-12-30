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
        (
            core::f32::consts::PI,
            0.00000001f32,
            core::f32::consts::PI,
            FFLAGS_NX,
        ),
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
        fmsub_s(
            MIN_SUBNORMAL,
            MIN_SUBNORMAL,
            MIN_SUBNORMAL,
            RoundingMode::Rne
        ),
        FloatResult {
            bits: MIN_SUBNORMAL | NEG_ZERO,
            flags: FFLAGS_UF | FFLAGS_NX,
        }
    );
    assert_eq!(
        fmsub_s(
            MIN_SUBNORMAL,
            MIN_SUBNORMAL,
            MIN_SUBNORMAL,
            RoundingMode::Rtz
        ),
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
                (
                    "add",
                    fadd_d(a, b, RoundingMode::Rne),
                    f64::from_bits(a) + f64::from_bits(b),
                ),
                (
                    "sub",
                    fsub_d(a, b, RoundingMode::Rne),
                    f64::from_bits(a) - f64::from_bits(b),
                ),
                (
                    "mul",
                    fmul_d(a, b, RoundingMode::Rne),
                    f64::from_bits(a) * f64::from_bits(b),
                ),
                (
                    "div",
                    fdiv_d(a, b, RoundingMode::Rne),
                    f64::from_bits(a) / f64::from_bits(b),
                ),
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
        fmul_d(
            0x0010_0000_0000_0001,
            0x3fef_ffff_ffff_fffe,
            RoundingMode::Rne
        ),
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
        fmadd_d(
            one_plus_ulp,
            one_plus_ulp,
            neg_one_plus_2ulp,
            RoundingMode::Rne
        ),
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
    let tiny_uf =
        f64::from_bits(((1023 - 127) << D_EXPONENT_SHIFT) | ((1u64 << 52) - (1u64 << 29)));
    let tiny_no_uf =
        f64::from_bits(((1023 - 127) << D_EXPONENT_SHIFT) | ((1u64 << 52) - (1u64 << 28)));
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
    assert_eq!(
        feq_d(D_NEG_ZERO, D_POS_ZERO),
        IntResult { value: 1, flags: 0 }
    );
    assert_eq!(
        flt_d(D_NEG_ZERO, D_POS_ZERO),
        IntResult { value: 0, flags: 0 }
    );
    assert_eq!(
        fle_d(D_NEG_ZERO, D_POS_ZERO),
        IntResult { value: 1, flags: 0 }
    );
    assert_eq!(feq_d(D_QNAN, D_QNAN), IntResult { value: 0, flags: 0 });
    assert_eq!(
        feq_d(D_SNAN, 1.0f64.to_bits()),
        IntResult {
            value: 0,
            flags: FFLAGS_NV
        }
    );
    assert_eq!(
        flt_d(D_QNAN, 1.0f64.to_bits()),
        IntResult {
            value: 0,
            flags: FFLAGS_NV
        }
    );
    assert_eq!(
        fle_d(D_QNAN, 1.0f64.to_bits()),
        IntResult {
            value: 0,
            flags: FFLAGS_NV
        }
    );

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
            assert_eq!(
                s,
                FloatResult {
                    bits: CANONICAL_NAN,
                    flags: expected_flags
                }
            );
            assert_eq!(
                d,
                DoubleResult {
                    bits: D_CANONICAL_NAN,
                    flags: expected_flags
                }
            );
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
            HalfResult {
                bits: H_CANONICAL_NAN,
                flags: FFLAGS_NV
            }
        );
        assert_eq!(
            fcvt_h_s(0xffc0_0042, rm),
            HalfResult {
                bits: H_CANONICAL_NAN,
                flags: 0
            }
        );
        assert_eq!(
            fcvt_h_d(0x7ff0_0000_0000_0001, rm),
            HalfResult {
                bits: H_CANONICAL_NAN,
                flags: FFLAGS_NV
            }
        );
        assert_eq!(
            fcvt_h_d(0xfff8_0000_0000_0042, rm),
            HalfResult {
                bits: H_CANONICAL_NAN,
                flags: 0
            }
        );
    }

    // Tininess after rounding (IEEE 754-2008 §7.5):
    // 0x387f_f000 = (2 - 2^-11) * 2^-15 rounds to 2^-14 even with unbounded exponent -> NX only.
    assert_eq!(
        fcvt_h_s(0x387f_f000, RoundingMode::Rne),
        HalfResult {
            bits: H_MIN_NORM,
            flags: FFLAGS_NX
        }
    );
    assert_eq!(
        fcvt_h_d(fcvt_d_s(0x387f_f000).bits, RoundingMode::Rne),
        HalfResult {
            bits: H_MIN_NORM,
            flags: FFLAGS_NX
        }
    );
    // 0x387f_e800 = (2 - 2^-10 - 2^-12) * 2^-15 rounds to 2^-14 in subnormal range under RNE,
    // but with unbounded exponent rounds to (2 - 2^-10) * 2^-15 < 2^-14 -> UF | NX.
    assert_eq!(
        fcvt_h_s(0x387f_e800, RoundingMode::Rne),
        HalfResult {
            bits: H_MIN_NORM,
            flags: FFLAGS_UF | FFLAGS_NX
        }
    );
    assert_eq!(
        fcvt_h_d(fcvt_d_s(0x387f_e800).bits, RoundingMode::Rne),
        HalfResult {
            bits: H_MIN_NORM,
            flags: FFLAGS_UF | FFLAGS_NX
        }
    );
    assert_eq!(
        fcvt_h_s(0x387f_f000, RoundingMode::Rtz),
        HalfResult {
            bits: H_MAX_SUB,
            flags: FFLAGS_UF | FFLAGS_NX
        }
    );

    // Overflow boundary: 65520.0 = (2 - 2^-11) * 2^15 overflows under RNE/RMM/RUP,
    // rounds to H_MAX_FIN without OF under RTZ/RDN.
    assert_eq!(
        fcvt_h_s(65520.0f32.to_bits(), RoundingMode::Rne),
        HalfResult {
            bits: H_POS_INF,
            flags: FFLAGS_OF | FFLAGS_NX
        }
    );
    assert_eq!(
        fcvt_h_s(65520.0f32.to_bits(), RoundingMode::Rtz),
        HalfResult {
            bits: H_MAX_FIN,
            flags: FFLAGS_NX
        }
    );
    assert_eq!(
        fcvt_h_s(65536.0f32.to_bits(), RoundingMode::Rtz),
        HalfResult {
            bits: H_MAX_FIN,
            flags: FFLAGS_OF | FFLAGS_NX
        }
    );
    assert_eq!(
        fcvt_h_s((-65520.0f32).to_bits(), RoundingMode::Rdn),
        HalfResult {
            bits: H_NEG_INF,
            flags: FFLAGS_OF | FFLAGS_NX
        }
    );
    assert_eq!(
        fcvt_h_s((-65520.0f32).to_bits(), RoundingMode::Rup),
        HalfResult {
            bits: H_MAX_FIN | H_NEG_ZERO,
            flags: FFLAGS_NX
        }
    );

    // Extreme underflow: smallest f32/f64 subnormals preserve sign and round away from 0 under RUP/RDN.
    assert_eq!(
        fcvt_h_s(MIN_SUBNORMAL, RoundingMode::Rne),
        HalfResult {
            bits: H_POS_ZERO,
            flags: FFLAGS_UF | FFLAGS_NX
        }
    );
    assert_eq!(
        fcvt_h_s(MIN_SUBNORMAL, RoundingMode::Rup),
        HalfResult {
            bits: H_MIN_SUB,
            flags: FFLAGS_UF | FFLAGS_NX
        }
    );
    assert_eq!(
        fcvt_h_d(1u64 | (1u64 << D_SIGN_SHIFT), RoundingMode::Rne),
        HalfResult {
            bits: H_NEG_ZERO,
            flags: FFLAGS_UF | FFLAGS_NX
        }
    );
    assert_eq!(
        fcvt_h_d(1u64 | (1u64 << D_SIGN_SHIFT), RoundingMode::Rdn),
        HalfResult {
            bits: H_MIN_SUB | H_NEG_ZERO,
            flags: FFLAGS_UF | FFLAGS_NX
        }
    );

    // No double rounding in fcvt_h_d: 1.0 + 2^-11 + 2^-52 is strictly above the midpoint
    // between 0x3c00 (1.0) and 0x3c01 (1.0 + 2^-10); converting via f32 would drop 2^-52
    // and wrongly tie-to-even back to 0x3c00.
    let just_above_mid = 0x3ff0_0200_0000_0001u64;
    assert_eq!(
        fcvt_h_d(just_above_mid, RoundingMode::Rne),
        HalfResult {
            bits: 0x3c01,
            flags: FFLAGS_NX
        }
    );
    let exact_mid = 0x3ff0_0200_0000_0000u64;
    assert_eq!(
        fcvt_h_d(exact_mid, RoundingMode::Rne),
        HalfResult {
            bits: 0x3c00,
            flags: FFLAGS_NX
        }
    );
    assert_eq!(
        fcvt_h_d(exact_mid, RoundingMode::Rmm),
        HalfResult {
            bits: 0x3c01,
            flags: FFLAGS_NX
        }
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
        FloatResult {
            bits: CANONICAL_NAN,
            flags: 0
        }
    );
    assert_eq!(
        fmaxm_s(qnan_s, 1.0f32.to_bits()),
        FloatResult {
            bits: CANONICAL_NAN,
            flags: 0
        }
    );
    assert_eq!(
        fminm_s(1.0f32.to_bits(), snan_s),
        FloatResult {
            bits: CANONICAL_NAN,
            flags: FFLAGS_NV
        }
    );
    assert_eq!(
        fminm_s((-0.0f32).to_bits(), 0.0f32.to_bits()),
        FloatResult {
            bits: (-0.0f32).to_bits(),
            flags: 0
        }
    );
    assert_eq!(
        fmaxm_s((-0.0f32).to_bits(), 0.0f32.to_bits()),
        FloatResult {
            bits: 0.0f32.to_bits(),
            flags: 0
        }
    );

    assert_eq!(
        fminm_d(1.0f64.to_bits(), qnan_d),
        DoubleResult {
            bits: D_CANONICAL_NAN,
            flags: 0
        }
    );
    assert_eq!(
        fmaxm_d(snan_d, 1.0f64.to_bits()),
        DoubleResult {
            bits: D_CANONICAL_NAN,
            flags: FFLAGS_NV
        }
    );
    assert_eq!(
        fminm_d((-0.0f64).to_bits(), 0.0f64.to_bits()),
        DoubleResult {
            bits: (-0.0f64).to_bits(),
            flags: 0
        }
    );
    assert_eq!(
        fmaxm_d((-0.0f64).to_bits(), 0.0f64.to_bits()),
        DoubleResult {
            bits: 0.0f64.to_bits(),
            flags: 0
        }
    );

    // Quiet comparisons: qNaN returns 0 without NV; sNaN sets NV.
    assert_eq!(
        fleq_s(qnan_s, 1.0f32.to_bits()),
        IntResult { value: 0, flags: 0 }
    );
    assert_eq!(
        fltq_s(1.0f32.to_bits(), qnan_s),
        IntResult { value: 0, flags: 0 }
    );
    assert_eq!(
        fleq_s(snan_s, 1.0f32.to_bits()),
        IntResult {
            value: 0,
            flags: FFLAGS_NV
        }
    );
    assert_eq!(
        fltq_s(1.0f32.to_bits(), snan_s),
        IntResult {
            value: 0,
            flags: FFLAGS_NV
        }
    );
    assert_eq!(
        fleq_s((-0.0f32).to_bits(), 0.0f32.to_bits()),
        IntResult { value: 1, flags: 0 }
    );
    assert_eq!(
        fltq_s((-0.0f32).to_bits(), 0.0f32.to_bits()),
        IntResult { value: 0, flags: 0 }
    );

    assert_eq!(
        fleq_d(qnan_d, 1.0f64.to_bits()),
        IntResult { value: 0, flags: 0 }
    );
    assert_eq!(
        fltq_d(1.0f64.to_bits(), qnan_d),
        IntResult { value: 0, flags: 0 }
    );
    assert_eq!(
        fleq_d(snan_d, 1.0f64.to_bits()),
        IntResult {
            value: 0,
            flags: FFLAGS_NV
        }
    );
    assert_eq!(
        fltq_d(1.0f64.to_bits(), snan_d),
        IntResult {
            value: 0,
            flags: FFLAGS_NV
        }
    );
}

#[test]
fn zfa_fround_and_froundnx_edge_cases() {
    // Sign preservation for zeros, sub-unit negative values under RUP, and infinities.
    assert_eq!(
        fround_s((-0.25f32).to_bits(), RoundingMode::Rup),
        FloatResult {
            bits: (-0.0f32).to_bits(),
            flags: 0
        }
    );
    assert_eq!(
        froundnx_s((-0.25f32).to_bits(), RoundingMode::Rup),
        FloatResult {
            bits: (-0.0f32).to_bits(),
            flags: FFLAGS_NX
        }
    );
    assert_eq!(
        froundnx_s((-0.5f32).to_bits(), RoundingMode::Rne),
        FloatResult {
            bits: (-0.0f32).to_bits(),
            flags: FFLAGS_NX
        }
    );
    assert_eq!(
        froundnx_s((-0.5f32).to_bits(), RoundingMode::Rmm),
        FloatResult {
            bits: (-1.0f32).to_bits(),
            flags: FFLAGS_NX
        }
    );
    assert_eq!(
        froundnx_s(1.5f32.to_bits(), RoundingMode::Rne),
        FloatResult {
            bits: 2.0f32.to_bits(),
            flags: FFLAGS_NX
        }
    );
    assert_eq!(
        froundnx_s(2.5f32.to_bits(), RoundingMode::Rne),
        FloatResult {
            bits: 2.0f32.to_bits(),
            flags: FFLAGS_NX
        }
    );
    assert_eq!(
        froundnx_s(2.5f32.to_bits(), RoundingMode::Rmm),
        FloatResult {
            bits: 3.0f32.to_bits(),
            flags: FFLAGS_NX
        }
    );
    assert_eq!(
        froundnx_s(f32::NEG_INFINITY.to_bits(), RoundingMode::Rup),
        FloatResult {
            bits: f32::NEG_INFINITY.to_bits(),
            flags: 0
        }
    );
    assert_eq!(
        froundnx_s(0x7f80_0001, RoundingMode::Rne),
        FloatResult {
            bits: CANONICAL_NAN,
            flags: FFLAGS_NV
        }
    );
    assert_eq!(
        froundnx_s(0xffc0_0005, RoundingMode::Rne),
        FloatResult {
            bits: CANONICAL_NAN,
            flags: 0
        }
    );
    // Exponent carry across 2^23 - 0.5 -> 2^23 and exact large integers.
    assert_eq!(
        froundnx_s(8_388_607.5f32.to_bits(), RoundingMode::Rne),
        FloatResult {
            bits: 8_388_608.0f32.to_bits(),
            flags: FFLAGS_NX
        }
    );
    assert_eq!(
        froundnx_s(8_388_608.0f32.to_bits(), RoundingMode::Rne),
        FloatResult {
            bits: 8_388_608.0f32.to_bits(),
            flags: 0
        }
    );

    // Double-precision equivalents.
    assert_eq!(
        fround_d((-0.25f64).to_bits(), RoundingMode::Rup),
        DoubleResult {
            bits: (-0.0f64).to_bits(),
            flags: 0
        }
    );
    assert_eq!(
        froundnx_d((-0.25f64).to_bits(), RoundingMode::Rup),
        DoubleResult {
            bits: (-0.0f64).to_bits(),
            flags: FFLAGS_NX
        }
    );
    assert_eq!(
        froundnx_d(((1u64 << 52) as f64 - 0.5).to_bits(), RoundingMode::Rne),
        DoubleResult {
            bits: ((1u64 << 52) as f64).to_bits(),
            flags: FFLAGS_NX
        }
    );
    assert_eq!(
        froundnx_d(1.5f64.to_bits(), RoundingMode::Rne),
        DoubleResult {
            bits: 2.0f64.to_bits(),
            flags: FFLAGS_NX
        }
    );
    assert_eq!(
        froundnx_d(2.5f64.to_bits(), RoundingMode::Rne),
        DoubleResult {
            bits: 2.0f64.to_bits(),
            flags: FFLAGS_NX
        }
    );
}

#[test]
fn zfa_fcvtmod_w_d_edge_cases() {
    // ±∞ and NaNs -> 0 with NV.
    assert_eq!(
        fcvtmod_w_d(f64::INFINITY.to_bits()),
        IntResult {
            value: 0,
            flags: FFLAGS_NV
        }
    );
    assert_eq!(
        fcvtmod_w_d(f64::NEG_INFINITY.to_bits()),
        IntResult {
            value: 0,
            flags: FFLAGS_NV
        }
    );
    assert_eq!(
        fcvtmod_w_d(D_CANONICAL_NAN),
        IntResult {
            value: 0,
            flags: FFLAGS_NV
        }
    );
    // Zero and fractional sub-unit.
    assert_eq!(
        fcvtmod_w_d((-0.0f64).to_bits()),
        IntResult { value: 0, flags: 0 }
    );
    assert_eq!(
        fcvtmod_w_d((-0.9f64).to_bits()),
        IntResult {
            value: 0,
            flags: FFLAGS_NX
        }
    );
    // Boundary around i32::MIN / i32::MAX (RTZ).
    assert_eq!(
        fcvtmod_w_d((-2_147_483_648.9f64).to_bits()),
        IntResult {
            value: sext32(0x8000_0000),
            flags: FFLAGS_NX
        }
    );
    assert_eq!(
        fcvtmod_w_d(2_147_483_647.9f64.to_bits()),
        IntResult {
            value: 0x7fff_ffff,
            flags: FFLAGS_NX
        }
    );
    assert_eq!(
        fcvtmod_w_d(2_147_483_648.0f64.to_bits()),
        IntResult {
            value: sext32(0x8000_0000),
            flags: FFLAGS_NV
        }
    );
    assert_eq!(
        fcvtmod_w_d((-2_147_483_649.0f64).to_bits()),
        IntResult {
            value: 0x7fff_ffff,
            flags: FFLAGS_NV
        }
    );
    // Large exact integer modulo 2^32: 2^32 + 5 -> 5 with NV; -(2^32 + 5) -> -5 with NV.
    assert_eq!(
        fcvtmod_w_d(((1u64 << 32) as f64 + 5.0).to_bits()),
        IntResult {
            value: 5,
            flags: FFLAGS_NV
        }
    );
    assert_eq!(
        fcvtmod_w_d((-((1u64 << 32) as f64 + 5.0)).to_bits()),
        IntResult {
            value: (-5i64) as u64,
            flags: FFLAGS_NV
        }
    );
    // Exponent 83: LSB of significand lands in bit 31 -> 0x8000_0000 sign-extended.
    let exp83_odd = ((1023u64 + 83) << D_EXPONENT_SHIFT) | 1;
    assert_eq!(
        fcvtmod_w_d(exp83_odd),
        IntResult {
            value: sext32(0x8000_0000),
            flags: FFLAGS_NV
        }
    );
    // Exponent >= 84: multiple of 2^32 -> 0 with NV.
    let exp84_odd = ((1023u64 + 84) << D_EXPONENT_SHIFT) | 1;
    assert_eq!(
        fcvtmod_w_d(exp84_odd),
        IntResult {
            value: 0,
            flags: FFLAGS_NV
        }
    );
}
