use super::*;
use crate::float::*;

fn half(r: HalfResult) -> DoubleResult {
    DoubleResult {
        bits: r.bits as u64,
        flags: r.flags,
    }
}

fn single(r: FloatResult) -> DoubleResult {
    DoubleResult {
        bits: r.bits as u64,
        flags: r.flags,
    }
}

fn int(r: IntResult) -> DoubleResult {
    DoubleResult {
        bits: r.value,
        flags: r.flags,
    }
}

fn exact(bits: u64) -> DoubleResult {
    DoubleResult { bits, flags: 0 }
}

pub(super) fn element(
    op: Op,
    sub: usize,
    w: usize,
    a: u64,
    b: u64,
    old: u64,
    rm: RoundingMode,
) -> DoubleResult {
    match op {
        Fcvt | Fwcvt | Fncvt => return convert(sub, w, a, rm),
        Frec7 | Frsqrt7 => return estimate(op, w, a, rm),
        Fwadd | Fwsub | FwaddW | FwsubW | Fwredsum | Fwmul | Fwmacc | Fwnmacc | Fwmsac
        | Fwnmsac => {
            let x = if matches!(op, FwaddW | FwsubW | Fwredsum) {
                exact(a)
            } else {
                fcvt_d_s(a as u32)
            };
            let y = fcvt_d_s(b as u32);
            let mut r = match op {
                Fwadd | FwaddW | Fwredsum => fadd_d(x.bits, y.bits, rm),
                Fwsub | FwsubW => fsub_d(x.bits, y.bits, rm),
                Fwmul => fmul_d(x.bits, y.bits, rm),
                Fwmacc => fmadd_d(x.bits, y.bits, old, rm),
                Fwnmacc => fnmadd_d(x.bits, y.bits, old, rm),
                Fwmsac => fmsub_d(x.bits, y.bits, old, rm),
                Fwnmsac => fnmsub_d(x.bits, y.bits, old, rm),
                _ => unreachable!(),
            };
            // Widening is exact, but can quiet a signaling NaN.
            r.flags |= x.flags | y.flags;
            return r;
        }
        _ => {}
    }
    let (x, y, z) = (a as u32, b as u32, old as u32);
    if matches!(op, Mfeq | Mfne | Mflt | Mfle | Mfgt | Mfge) {
        let mut r = match (op, w) {
            (Mfeq | Mfne, 32) => feq_s(x, y),
            (Mflt, 32) => flt_s(x, y),
            (Mfle, 32) => fle_s(x, y),
            (Mfgt, 32) => flt_s(y, x),
            (Mfge, 32) => fle_s(y, x),
            (Mfeq | Mfne, 64) => feq_d(a, b),
            (Mflt, 64) => flt_d(a, b),
            (Mfle, 64) => fle_d(a, b),
            (Mfgt, 64) => flt_d(b, a),
            (Mfge, 64) => fle_d(b, a),
            _ => unreachable!(),
        };
        if op == Mfne {
            r.value ^= 1;
        }
        return int(r);
    }
    if w == 32 {
        single(match op {
            Fadd | Fredsum => fadd_s(x, y, rm),
            Fsub => fsub_s(x, y, rm),
            Frsub => fsub_s(y, x, rm),
            Fmin | Fredmin => fmin_s(x, y),
            Fmax | Fredmax => fmax_s(x, y),
            Fsgnj => return exact(fsgnj_s(x, y) as u64),
            Fsgnjn => return exact(fsgnjn_s(x, y) as u64),
            Fsgnjx => return exact(fsgnjx_s(x, y) as u64),
            Fclass => return exact(fclass_s(x)),
            Fsqrt => fsqrt_s(x, rm),
            Fdiv => fdiv_s(x, y, rm),
            Frdiv => fdiv_s(y, x, rm),
            Fmul => fmul_s(x, y, rm),
            Fmadd => fmadd_s(y, z, x, rm),
            Fnmadd => fnmadd_s(y, z, x, rm),
            Fmsub => fmsub_s(y, z, x, rm),
            Fnmsub => fnmsub_s(y, z, x, rm),
            Fmacc => fmadd_s(y, x, z, rm),
            Fnmacc => fnmadd_s(y, x, z, rm),
            Fmsac => fmsub_s(y, x, z, rm),
            Fnmsac => fnmsub_s(y, x, z, rm),
            _ => unreachable!(),
        })
    } else {
        match op {
            Fadd | Fredsum => fadd_d(a, b, rm),
            Fsub => fsub_d(a, b, rm),
            Frsub => fsub_d(b, a, rm),
            Fmin | Fredmin => fmin_d(a, b),
            Fmax | Fredmax => fmax_d(a, b),
            Fsgnj => exact(fsgnj_d(a, b)),
            Fsgnjn => exact(fsgnjn_d(a, b)),
            Fsgnjx => exact(fsgnjx_d(a, b)),
            Fclass => exact(fclass_d(a)),
            Fsqrt => fsqrt_d(a, rm),
            Fdiv => fdiv_d(a, b, rm),
            Frdiv => fdiv_d(b, a, rm),
            Fmul => fmul_d(a, b, rm),
            Fmadd => fmadd_d(b, old, a, rm),
            Fnmadd => fnmadd_d(b, old, a, rm),
            Fmsub => fmsub_d(b, old, a, rm),
            Fnmsub => fnmsub_d(b, old, a, rm),
            Fmacc => fmadd_d(b, a, old, rm),
            Fnmacc => fnmadd_d(b, a, old, rm),
            Fmsac => fmsub_d(b, a, old, rm),
            Fnmsac => fnmsub_d(b, a, old, rm),
            _ => unreachable!(),
        }
    }
}

fn convert(sub: usize, w: usize, a: u64, rm: RoundingMode) -> DoubleResult {
    let rm = if sub & 7 >= 6 { RoundingMode::Rtz } else { rm };
    match (sub, w) {
        (0 | 6, 32) => int(fcvt_wu_s(a as u32, rm)),
        (1 | 7, 32) => int(fcvt_w_s(a as u32, rm)),
        (2, 32) => single(fcvt_s_wu(a, rm)),
        (3, 32) => single(fcvt_s_w(a, rm)),
        (0 | 6, 64) => int(fcvt_lu_d(a, rm)),
        (1 | 7, 64) => int(fcvt_l_d(a, rm)),
        (2, 64) => fcvt_d_lu(a, rm),
        (3, 64) => fcvt_d_l(a, rm),
        (8 | 14, 32) => int(fcvt_lu_s(a as u32, rm)),
        (9 | 15, 32) => int(fcvt_l_s(a as u32, rm)),
        (10, 16) => single(fcvt_s_wu(a, rm)),
        (11, 16) => single(fcvt_s_w(signed(a, 16) as u64, rm)),
        (10, 32) => fcvt_d_wu(a, rm),
        (11, 32) => fcvt_d_w(a, rm),
        (12, 16) => single(fcvt_s_h(a as u16)),
        (12, 32) => fcvt_d_s(a as u32),
        (16 | 17 | 22 | 23, 16) => int(fcvt_int_s(a as u32, rm, sub & 1 != 0, 16)),
        (16 | 22, 32) => int(fcvt_wu_d(a, rm)),
        (17 | 23, 32) => int(fcvt_w_d(a, rm)),
        (18, 32) => single(fcvt_s_lu(a, rm)),
        (19, 32) => single(fcvt_s_l(a, rm)),
        (20, 16) => half(fcvt_h_s(a as u32, rm)),
        (20, 32) => single(fcvt_s_d(a, rm)),
        (21, 32) => {
            // Round-to-odd jams every discarded nonzero bit into the LSB.
            let mut r = fcvt_s_d(a, RoundingMode::Rtz);
            if r.flags & FFLAGS_NX != 0 {
                r.bits |= 1;
            }
            single(r)
        }
        _ => unreachable!(),
    }
}

// RVV 1.0 reciprocal estimates use a fixed seven-bit significand, independent
// of SEW. The square-root index also includes the biased exponent's parity.
const REC7: [u8; 128] = [
    127, 125, 123, 121, 119, 117, 116, 114, 112, 110, 109, 107, 105, 104, 102, 100, 99, 97, 96, 94,
    93, 91, 90, 88, 87, 85, 84, 83, 81, 80, 79, 77, 76, 75, 74, 72, 71, 70, 69, 68, 66, 65, 64, 63,
    62, 61, 60, 59, 58, 57, 56, 55, 54, 53, 52, 51, 50, 49, 48, 47, 46, 45, 44, 43, 42, 41, 40, 40,
    39, 38, 37, 36, 35, 35, 34, 33, 32, 31, 31, 30, 29, 28, 28, 27, 26, 25, 25, 24, 23, 23, 22, 21,
    21, 20, 19, 19, 18, 17, 17, 16, 15, 15, 14, 14, 13, 12, 12, 11, 11, 10, 9, 9, 8, 8, 7, 7, 6, 5,
    5, 4, 4, 3, 3, 2, 2, 1, 1, 0,
];
const RSQRT7: [u8; 128] = [
    52, 51, 50, 48, 47, 46, 44, 43, 42, 41, 40, 39, 38, 36, 35, 34, 33, 32, 31, 30, 30, 29, 28, 27,
    26, 25, 24, 23, 23, 22, 21, 20, 19, 19, 18, 17, 16, 16, 15, 14, 14, 13, 12, 12, 11, 10, 10, 9,
    9, 8, 7, 7, 6, 6, 5, 4, 4, 3, 3, 2, 2, 1, 1, 0, 127, 125, 123, 121, 119, 118, 116, 114, 113,
    111, 109, 108, 106, 105, 103, 102, 100, 99, 97, 96, 95, 93, 92, 91, 90, 88, 87, 86, 85, 84, 83,
    82, 80, 79, 78, 77, 76, 75, 74, 73, 72, 71, 70, 70, 69, 68, 67, 66, 65, 64, 63, 63, 62, 61, 60,
    59, 59, 58, 57, 56, 56, 55, 54, 53,
];

fn estimate(op: Op, w: usize, a: u64, rm: RoundingMode) -> DoubleResult {
    let (frac, bias) = if w == 32 { (23, 127) } else { (52, 1023) };
    let sign = a & (1 << (w - 1));
    let inf = ((2 * bias + 1) as u64) << frac;
    let quiet = 1 << (frac - 1);
    let mag = a ^ sign;
    if mag > inf {
        return DoubleResult {
            bits: inf | quiet,
            flags: if mag & quiet == 0 { FFLAGS_NV } else { 0 },
        };
    }
    if mag == 0 {
        return DoubleResult {
            bits: sign | inf,
            flags: FFLAGS_DZ,
        };
    }
    if op == Frsqrt7 && sign != 0 {
        return DoubleResult {
            bits: inf | quiet,
            flags: FFLAGS_NV,
        };
    }
    if mag == inf {
        return exact(sign);
    }
    let mut exp = (mag >> frac) as i32;
    let mut sig = mag & mask(frac);
    if exp == 0 {
        let shift = sig.leading_zeros() as usize + frac - 63;
        sig = (sig << shift) & mask(frac);
        exp = 1 - shift as i32;
    }
    let (out_exp, entry) = if op == Frsqrt7 {
        let index = ((exp as usize & 1) << 6) | (sig >> (frac - 6)) as usize;
        ((3 * bias - 1 - exp) / 2, RSQRT7[index])
    } else {
        (2 * bias - 1 - exp, REC7[(sig >> (frac - 7)) as usize])
    };
    let significand = (entry as u64) << (frac - 7);
    if out_exp > 2 * bias {
        let finite = match rm {
            RoundingMode::Rtz => true,
            RoundingMode::Rup => sign != 0,
            RoundingMode::Rdn => sign == 0,
            _ => false,
        };
        return DoubleResult {
            bits: sign | (inf - finite as u64),
            flags: FFLAGS_OF | FFLAGS_NX,
        };
    }
    if out_exp <= 0 {
        exact(sign | ((significand | (1 << frac)) >> (1 - out_exp)))
    } else {
        exact(sign | ((out_exp as u64) << frac) | significand)
    }
}
