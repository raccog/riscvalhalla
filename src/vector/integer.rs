use super::*;

// Keep the unrounded result wide enough for both a full signed product
// and the carry out of an unsigned sum. Arithmetic shifts round toward -inf.
fn round(value: i128, shift: usize, mode: u64) -> i128 {
    if shift == 0 {
        return value;
    }
    let kept = value >> shift;
    let discarded = value & ((1 << shift) - 1);
    let half = 1 << (shift - 1);
    let increment = match mode {
        0 => discarded >= half,                                      // rnu
        1 => discarded > half || discarded == half && kept & 1 != 0, // rne
        2 => false,                                                  // rdn
        3 => discarded != 0 && kept & 1 == 0,                        // rod
        _ => unreachable!(),
    };
    kept + increment as i128
}

fn saturate(value: i128, width: usize, signed: bool, sat: &mut bool) -> u64 {
    let top = 1i128 << (width - signed as usize);
    let result = value.clamp(if signed { -top } else { 0 }, top - 1);
    *sat |= value != result;
    result as u64
}

pub(super) fn element(
    op: Op,
    w: usize,
    a: u64,
    b: u64,
    old: u64,
    vxrm: u64,
    sat: &mut bool,
) -> u64 {
    let x = signed(a, w);
    let y = signed(b, w);
    let shift = b as usize & (w - 1);
    let wide_shift = b as usize & (2 * w - 1);
    match op {
        Add | Waddu | WadduW => a.wrapping_add(b),
        Sub | Wsubu | WsubuW => a.wrapping_sub(b),
        Rsub => b.wrapping_sub(a),
        Wadd => (x + y) as u64,
        Wsub => (x - y) as u64,
        WaddW => a.wrapping_add_signed(y),
        WsubW => a.wrapping_sub_signed(y),
        Minu => a.min(b),
        Maxu => a.max(b),
        Min => x.min(y) as u64,
        Max => x.max(y) as u64,
        And | Mand => a & b,
        Andn | Mandn => a & !b,
        Or | Mor => a | b,
        Xor | Mxor => a ^ b,
        Morn => a | !b,
        Mnand => !(a & b),
        Mnor => !(a | b),
        Mxnor => !(a ^ b),
        Mseq => (a == b) as u64,
        Msne => (a != b) as u64,
        Msltu => (a < b) as u64,
        Mslt => (x < y) as u64,
        Msleu => (a <= b) as u64,
        Msle => (x <= y) as u64,
        Msgtu => (a > b) as u64,
        Msgt => (x > y) as u64,
        Sll => a << shift,
        Wsll => a << wide_shift,
        Srl => a >> shift,
        Sra => (x >> shift) as u64,
        Ror => match w {
            8 => (a as u8).rotate_right(shift as u32) as u64,
            16 => (a as u16).rotate_right(shift as u32) as u64,
            32 => (a as u32).rotate_right(shift as u32) as u64,
            64 => a.rotate_right(shift as u32),
            _ => unreachable!(),
        },
        Rol => match w {
            8 => (a as u8).rotate_left(shift as u32) as u64,
            16 => (a as u16).rotate_left(shift as u32) as u64,
            32 => (a as u32).rotate_left(shift as u32) as u64,
            64 => a.rotate_left(shift as u32),
            _ => unreachable!(),
        },
        Brev8 => {
            let mut out = 0u64;
            for byte in 0..(w / 8) {
                let s = byte * 8;
                out |= (((a >> s) as u8).reverse_bits() as u64) << s;
            }
            out
        }
        Rev8 => match w {
            8 => a,
            16 => (a as u16).swap_bytes() as u64,
            32 => (a as u32).swap_bytes() as u64,
            64 => a.swap_bytes(),
            _ => unreachable!(),
        },
        Brev => a.reverse_bits() >> (64 - w),
        Clz => (a.leading_zeros() as usize - (64 - w)) as u64,
        Ctz => (a.trailing_zeros() as usize).min(w) as u64,
        Cpopv => a.count_ones() as u64,
        Nsrl => a >> wide_shift,
        Nsra => (signed(a, 2 * w) >> wide_shift) as u64,
        Divu => a.checked_div(b).unwrap_or(u64::MAX),
        Remu => a.checked_rem(b).unwrap_or(a),
        Div if y == 0 => u64::MAX,
        Div => x.wrapping_div(y) as u64,
        Rem if y == 0 => a,
        Rem => x.wrapping_rem(y) as u64,
        Mulhu => ((a as u128 * b as u128) >> w) as u64,
        Mulhsu => ((x as i128 * b as i128) >> w) as u64,
        Mulh => ((x as i128 * y as i128) >> w) as u64,
        Mul | Wmulu => a.wrapping_mul(b),
        Wmulsu => (x as u64).wrapping_mul(b),
        Wmul => (x * y) as u64,
        Madd => b.wrapping_mul(old).wrapping_add(a),
        Nmsub => a.wrapping_sub(b.wrapping_mul(old)),
        Macc | Wmaccu => old.wrapping_add(a.wrapping_mul(b)),
        Nmsac => old.wrapping_sub(a.wrapping_mul(b)),
        Wmacc => old.wrapping_add_signed(x * y),
        Wmaccus => old.wrapping_add((x as u64).wrapping_mul(b)),
        Wmaccsu => old.wrapping_add(a.wrapping_mul(y as u64)),
        Saddu => saturate(a as i128 + b as i128, w, false, sat),
        Sadd => saturate(x as i128 + y as i128, w, true, sat),
        Ssubu => saturate(a as i128 - b as i128, w, false, sat),
        Ssub => saturate(x as i128 - y as i128, w, true, sat),
        Aaddu => round(a as i128 + b as i128, 1, vxrm) as u64,
        Aadd => round(x as i128 + y as i128, 1, vxrm) as u64,
        Asubu => round(a as i128 - b as i128, 1, vxrm) as u64,
        Asub => round(x as i128 - y as i128, 1, vxrm) as u64,
        Ssrl => round(a as i128, shift, vxrm) as u64,
        Ssra => round(x as i128, shift, vxrm) as u64,
        Smul => saturate(round(x as i128 * y as i128, w - 1, vxrm), w, true, sat),
        Nclipu => saturate(round(a as i128, wide_shift, vxrm), w, false, sat),
        Nclip => saturate(
            round(signed(a, 2 * w) as i128, wide_shift, vxrm),
            w,
            true,
            sat,
        ),
        _ => unreachable!(),
    }
}
