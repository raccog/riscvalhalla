//! RVV 1.0. Element and operand widths are in bits, including EEW=1 for masks.
mod fp;
mod integer;
mod memory;
#[cfg(test)]
mod tests;

use crate::csr::*;
use crate::decode::vector::{Op::*, *};
use crate::decode::{Instr, OPCODE_VECTOR, RM_DYN, sext};
use crate::float::{RoundingMode, nan_box_f32, unbox_f32};
use crate::regs::{ELEN, VLEN};
use crate::{Exception, Hart, Trap};

#[derive(Clone, Copy)]
struct Config {
    sew: usize,
    max: usize,
}

impl Config {
    fn decode(vtype: u64) -> Option<Self> {
        let sew = 8 << ((vtype >> 3) & 7);
        // vlmul is a signed log2, except for the reserved encoding 100.
        // Fractional LMUL supports SEWs through LMUL * ELEN.
        let group_bits = match vtype & 7 {
            4 => return None,
            n @ 0..=3 => VLEN << n,
            n => VLEN >> (8 - n),
        };
        if vtype > 0xff || sew > ELEN || group_bits * ELEN < VLEN * sew {
            return None;
        }
        Some(Self {
            sew,
            max: group_bits / sew,
        })
    }

    fn group(self, reg: usize, width: usize) -> Option<Group> {
        if width == 1 {
            return Some(Group::single(reg, 1));
        }
        // EEW/EMUL = SEW/LMUL, so even a fractional group holds VLMAX elements.
        let bits = width * self.max;
        if !(8..=ELEN).contains(&width) || !(VLEN / 8..=VLEN * 8).contains(&bits) {
            return None;
        }
        let count = bits.div_ceil(VLEN);
        reg.is_multiple_of(count).then_some(Group {
            reg,
            width,
            count,
            fractional: bits < VLEN,
        })
    }
}

#[derive(Clone, Copy)]
struct Group {
    reg: usize,
    width: usize,
    count: usize,
    fractional: bool,
}

impl Group {
    fn single(reg: usize, width: usize) -> Self {
        Self {
            reg,
            width,
            count: 1,
            fractional: false,
        }
    }

    fn end(self) -> usize {
        self.reg + self.count
    }

    fn overlaps(self, other: Self) -> bool {
        self.reg < other.end() && other.reg < self.end()
    }

    fn compatible_source(self, other: Self) -> bool {
        self.width == other.width || !self.overlaps(other)
    }

    // The only legal mixed-width aliases allow low-to-high execution without
    // a write destroying a later source, even when interrupted partway through.
    fn can_write_over(self, src: Self) -> bool {
        self.compatible_source(src)
            || if self.width < src.width {
                self.reg == src.reg
            } else {
                !src.fractional && self.end() == src.end()
            }
    }
}

fn signed(value: u64, width: usize) -> i64 {
    ((value << (64 - width)) as i64) >> (64 - width)
}

fn mask(width: usize) -> u64 {
    u64::MAX >> (64 - width)
}

impl Hart {
    pub(crate) fn exec_vector(&mut self, ins: Instr) -> Result<(), Trap> {
        let illegal = Trap::exception(Exception::IllegalInstr, ins.0 as u64);
        if !self.csrs.vector_enabled() {
            return Err(illegal);
        }
        let cfg = Config::decode(self.csrs.regs[VTYPE as usize]);
        let start = self.csrs.regs[VSTART as usize] as usize;
        let vl = self.csrs.regs[VL as usize] as usize;
        if ins.opcode() != OPCODE_VECTOR {
            self.vector_memory(ins, cfg, start, vl)?;
        } else if ins.funct3() == OPCFG {
            let ty = ins.vector_type(self.regs.get(ins.rs2())).ok_or(illegal)?;
            let mut new = Config::decode(ty);
            let avl = if ins.0 >> 30 == 3 {
                ins.rs1() as u64
            } else if ins.rs1() != 0 {
                self.regs.get(ins.rs1())
            } else if ins.rd() != 0 {
                u64::MAX
            } else {
                // rd=rs1=x0 preserves vl and requires an unchanged VLMAX.
                if cfg.map(|c| c.max) != new.map(|c| c.max) {
                    new = None;
                }
                vl as u64
            };
            let length = new.map_or(0, |c| avl.min(c.max as u64));
            self.csrs.regs[VTYPE as usize] = if new.is_some() { ty } else { VTYPE_VILL };
            self.csrs.regs[VL as usize] = length;
            self.regs.set(ins.rd(), length);
            self.csrs.mark_vector_dirty();
        } else {
            let op = ins.vector_op().ok_or(illegal)?;
            self.vector_arithmetic(ins, op, cfg.ok_or(illegal)?, start, vl)
                .ok_or(illegal)?;
        }
        if start != 0 {
            self.csrs.regs[VSTART as usize] = 0;
            self.csrs.mark_vector_dirty();
        }
        Ok(())
    }

    fn enabled_lane(&self, ins: Instr, i: usize) -> bool {
        !ins.masked() || self.vregs.get(0, i, 1) != 0
    }

    fn vector_arithmetic(
        &mut self,
        ins: Instr,
        op: Op,
        cfg: Config,
        start: usize,
        vl: usize,
    ) -> Option<()> {
        let Config { sew, max } = cfg;
        let (d, s2, s1) = (ins.rd(), ins.rs2(), ins.rs1());
        let fp = matches!(ins.funct3(), OPFVV | OPFVF);
        let rm = if fp {
            // Without full Zvfh, SEW=16 allows only integer halves of widening/narrowing
            // conversions and Zvfhmin FP16<->FP32 conversions (vfwcvt.f.f.v, vfncvt.f.f.w).
            let sew16_ok = matches!((op, s1), (Fwcvt, 10..=12) | (Fncvt, 16 | 17 | 20 | 22 | 23));
            if !self.csrs.fp_enabled() || !(sew >= 32 || sew == 16 && sew16_ok) {
                return None;
            }
            RoundingMode::resolve(RM_DYN, self.csrs.regs[FCSR as usize] >> FRM_SHIFT)?
        } else {
            RoundingMode::Rne
        };
        if op == MvGroup {
            let count = s1 + 1;
            let evl = count * VLEN / sew;
            if !d.is_multiple_of(count) || !s2.is_multiple_of(count) || start >= evl {
                return None;
            }
            for i in start..evl {
                self.vregs.set(d, i, sew, self.vregs.get(s2, i, sew));
            }
            self.csrs.mark_vector_dirty();
            return Some(());
        }
        if start >= max {
            return None;
        }
        let scalar = match ins.funct3() {
            OPIVI => match op {
                Ror => (((ins.funct6() as usize & 1) << 5) | s1) as u64,
                Gather | Slideup | Slidedown | Sll | Srl | Sra | Ssrl | Ssra | Nsrl | Nsra
                | Nclipu | Nclip | Wsll => s1 as u64,
                _ => sext(s1 as u64, 5) as u64,
            },
            OPFVF if sew == 32 => unbox_f32(self.fregs.get(s1)) as u64,
            OPFVF => self.fregs.get(s1),
            _ => self.regs.get(s1),
        };
        match op {
            Extract => {
                let value = self.vregs.get(s2, 0, sew);
                if fp {
                    self.fregs.set(
                        d,
                        if sew == 32 {
                            nan_box_f32(value as u32)
                        } else {
                            value
                        },
                    );
                    self.csrs.mark_fp_dirty();
                } else {
                    self.regs.set(d, signed(value, sew) as u64);
                }
                return Some(());
            }
            Insert => {
                // Only element zero is in the body of a scalar insert.
                if start == 0 && vl != 0 {
                    self.vregs.set(d, 0, sew, scalar);
                    self.csrs.mark_vector_dirty();
                }
                return Some(());
            }
            Cpop | First => {
                if start != 0 {
                    return None;
                }
                let mut set =
                    (0..vl).filter(|&i| self.enabled_lane(ins, i) && self.vregs.get(s2, i, 1) != 0);
                let value = if op == First {
                    set.next().unwrap_or(usize::MAX)
                } else {
                    set.count()
                };
                self.regs.set(d, value as u64);
                return Some(());
            }
            Redsum | Redand | Redor | Redxor | Redminu | Redmin | Redmaxu | Redmax | Wredsumu
            | Wredsum | Fredsum | Fredmin | Fredmax | Fwredsum => {
                if start != 0 {
                    return None;
                }
                return self.vector_reduce(ins, op, cfg, vl, rm);
            }
            Msbf | Msof | Msif | Iota | Compress if start != 0 => return None,
            _ => {}
        }
        let (dst, lhs, rhs) = cfg.operands(ins, op)?;
        let mask_as_data = matches!(op, Adc | Sbc | Madc | Msbc | Merge);
        let vxrm = self.csrs.regs[VCSR as usize] >> 1;
        let mut sat = false;
        let mut flags = 0;
        let mut count = 0;
        let mut wrote = false;
        // Retaining old bits is legal for both agnostic policies. Inactive
        // lanes never contribute exceptions, saturation or prefix counts.
        for i in start..vl {
            let enabled = self.enabled_lane(ins, i);
            if !enabled && !mask_as_data {
                continue;
            }
            let a = lhs.map_or(0, |g| self.vregs.get(g.reg, i, g.width));
            let b = rhs.map_or(scalar, |g| self.vregs.get(g.reg, i, g.width));
            let old = self.vregs.get(d, i, dst.width);
            let mut out = i;
            let value = match op {
                Move => b,
                Merge => {
                    if enabled {
                        b
                    } else {
                        a
                    }
                }
                Adc | Madc | Sbc | Msbc => {
                    let x = a as u128;
                    let y = (b & mask(sew)) as u128 + (ins.masked() && enabled) as u128;
                    match op {
                        Adc => (x + y) as u64,
                        Madc => ((x + y) >> sew) as u64,
                        Sbc => x.wrapping_sub(y) as u64,
                        _ => (x < y) as u64,
                    }
                }
                Id => i as u64,
                Msbf | Msof | Msif | Iota => {
                    let before = count;
                    count += a as usize;
                    match op {
                        Msbf => (count == 0) as u64,
                        Msof => (before == 0 && a != 0) as u64,
                        Msif => (before == 0) as u64,
                        _ => before as u64,
                    }
                }
                Compress => {
                    if b == 0 {
                        continue;
                    }
                    out = count;
                    count += 1;
                    a
                }
                Gather | Gather16 | Slidedown => {
                    let index = if op == Slidedown {
                        b.saturating_add(i as u64)
                    } else {
                        b
                    };
                    if index < max as u64 {
                        self.vregs.get(s2, index as usize, sew)
                    } else {
                        0
                    }
                }
                Slideup => {
                    if b > i as u64 {
                        continue;
                    }
                    self.vregs.get(s2, i - b as usize, sew)
                }
                Slide1up if i > 0 => self.vregs.get(s2, i - 1, sew),
                Slide1down if i + 1 < vl => self.vregs.get(s2, i + 1, sew),
                Slide1up | Slide1down => scalar,
                Zext => a,
                Sext => signed(a, lhs?.width) as u64,
                _ if fp => {
                    let result = fp::element(op, s1, sew, a, b, old, rm);
                    flags |= result.flags;
                    result.bits
                }
                _ => integer::element(op, sew, a, b & mask(sew), old, vxrm, &mut sat),
            };
            self.vregs.set(d, out, dst.width, value);
            wrote = true;
        }
        if sat {
            self.csrs.regs[VCSR as usize] |= 1;
        }
        self.accrue_fflags(flags);
        if wrote {
            self.csrs.mark_vector_dirty();
        }
        Some(())
    }
}

impl Config {
    // Return vd, vs2 and (when vector-valued) vs1. Check all encodings before
    // the first write, even if vl is zero or every lane is masked.
    fn operands(self, ins: Instr, op: Op) -> Option<(Group, Option<Group>, Option<Group>)> {
        let w = self.sew;
        let wide = w * 2;
        let (dw, aw, bw) = match op {
            Madc | Msbc | Mseq | Msne | Msltu | Mslt | Msleu | Msle | Msgtu | Msgt | Mfeq
            | Mfne | Mflt | Mfle | Mfgt | Mfge => (1, w, w),
            Mandn | Mand | Mor | Mxor | Morn | Mnand | Mnor | Mxnor => (1, 1, 1),
            Msbf | Msof | Msif => (1, 1, 0),
            Iota => (w, 1, 0),
            Id => (w, 0, 0),
            Move => (w, 0, w),
            Compress => (w, w, 1),
            Gather16 => (w, w, 16),
            Zext | Sext => {
                let narrow = w >> (4 - ins.rs1() / 2);
                if narrow < 8 {
                    return None;
                }
                (w, narrow, 0)
            }
            Nsrl | Nsra | Nclipu | Nclip => (w, wide, w),
            Waddu | Wadd | Wsubu | Wsub | Wmulu | Wmulsu | Wmul | Wmaccu | Wmacc | Wmaccus
            | Wmaccsu | Wsll | Fwadd | Fwsub | Fwmul | Fwmacc | Fwnmacc | Fwmsac | Fwnmsac => {
                (wide, w, w)
            }
            WadduW | WaddW | WsubuW | WsubW | FwaddW | FwsubW => (wide, wide, w),
            Fwcvt => (wide, w, 0),
            Fncvt => (w, wide, 0),
            Brev8 | Rev8 | Brev | Clz | Ctz | Cpopv | Fcvt | Fsqrt | Frsqrt7 | Frec7 | Fclass => {
                (w, w, 0)
            }
            _ => (w, w, w),
        };
        let dst = self.group(ins.rd(), dw)?;
        let lhs = if aw != 0 {
            Some(self.group(ins.rs2(), aw)?)
        } else {
            None
        };
        let rhs = if bw != 0 && matches!(ins.funct3(), OPIVV | OPMVV | OPFVV) {
            Some(self.group(ins.rs1(), bw)?)
        } else {
            None
        };
        if ins.masked() && dst.reg == 0 && (dw != 1 || matches!(op, Msbf | Msif | Msof)) {
            return None;
        }
        if let (Some(a), Some(b)) = (lhs, rhs)
            && !a.compatible_source(b)
        {
            return None;
        }
        for src in [lhs, rhs].into_iter().flatten() {
            if ins.masked() && src.reg == 0 && src.width != 1 {
                return None;
            }
            if dst.overlaps(src)
                && matches!(
                    op,
                    Gather | Gather16 | Slideup | Slide1up | Compress | Iota | Msbf | Msof | Msif
                )
            {
                return None;
            }
            if !dst.can_write_over(src) {
                return None;
            }
        }
        Some((dst, lhs, rhs))
    }
}

impl Hart {
    fn vector_reduce(
        &mut self,
        ins: Instr,
        op: Op,
        cfg: Config,
        vl: usize,
        rm: RoundingMode,
    ) -> Option<()> {
        let w = cfg.sew;
        let width = if matches!(op, Wredsumu | Wredsum | Fwredsum) {
            2 * w
        } else {
            w
        };
        let src = cfg.group(ins.rs2(), w)?;
        // The initial value and result are scalars, regardless of LMUL.
        if width > ELEN
            || !src.compatible_source(Group::single(ins.rs1(), width))
            || ins.masked() && (ins.rs2() == 0 || ins.rs1() == 0)
        {
            return None;
        }
        if vl == 0 {
            return Some(());
        }
        let mut acc = self.vregs.get(ins.rs1(), 0, width);
        for i in 0..vl {
            if !self.enabled_lane(ins, i) {
                continue;
            }
            let a = self.vregs.get(ins.rs2(), i, w);
            acc = match op {
                Redsum | Wredsumu => acc.wrapping_add(a),
                Wredsum => acc.wrapping_add(signed(a, w) as u64),
                Redand => acc & a,
                Redor => acc | a,
                Redxor => acc ^ a,
                Redminu => acc.min(a),
                Redmaxu => acc.max(a),
                Redmin => signed(acc, w).min(signed(a, w)) as u64,
                Redmax => signed(acc, w).max(signed(a, w)) as u64,
                // A left fold is also a legal tree for unordered sums.
                Fredsum | Fwredsum | Fredmin | Fredmax => {
                    let r = fp::element(op, 0, w, acc, a, 0, rm);
                    self.accrue_fflags(r.flags);
                    r.bits
                }
                _ => unreachable!(),
            };
        }
        self.vregs.set(ins.rd(), 0, width, acc);
        self.csrs.mark_vector_dirty();
        Some(())
    }
}
