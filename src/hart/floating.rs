use super::*;

impl Hart {
    pub(super) fn exec_floating(&mut self, bus: &mut Bus, instr: Instr) -> Result<u64, Trap> {
        let illegal_instr: Result<u64, Trap> =
            Err(Trap::exception(Exception::IllegalInstr, instr.0 as u64));
        let rs1 = self.regs.get(instr.rs1());
        match instr.opcode() {
            OPCODE_LOAD_FP => {
                if !self.csrs.fp_enabled() {
                    return illegal_instr;
                }
                let addr = rs1.wrapping_add(instr.imm_i() as u64);
                let val = match instr.funct3() {
                    FUNCT3_FLH => nan_box_f16(self.load(bus, addr, 2, Access::Load)? as u16),
                    FUNCT3_FLW => nan_box_f32(self.load(bus, addr, 4, Access::Load)? as u32),
                    FUNCT3_FLD => self.load(bus, addr, 8, Access::Load)?,
                    _ => return illegal_instr,
                };
                self.fregs.set(instr.rd(), val);
                self.csrs.mark_fp_dirty();
            }
            OPCODE_STORE_FP => {
                if !self.csrs.fp_enabled() {
                    return illegal_instr;
                }
                let addr = rs1.wrapping_add(instr.imm_s() as u64);
                let len = match instr.funct3() {
                    FUNCT3_FSH => 2,
                    FUNCT3_FSW => 4,
                    FUNCT3_FSD => 8,
                    _ => return illegal_instr,
                };
                self.store(bus, addr, len, self.fregs.get(instr.rs2()))?;
            }
            OPCODE_MADD | OPCODE_MSUB | OPCODE_NMSUB | OPCODE_NMADD => {
                if !self.csrs.fp_enabled() {
                    return illegal_instr;
                }
                let frm = (self.csrs.regs[FCSR as usize] >> FRM_SHIFT) & FRM_MASK;
                match instr.fmt() {
                    FMT_S => {
                        let Some(rm) = RoundingMode::resolve(instr.rm(), frm) else {
                            return illegal_instr;
                        };
                        let a = unbox_f32(self.fregs.get(instr.rs1()));
                        let b = unbox_f32(self.fregs.get(instr.rs2()));
                        let c = unbox_f32(self.fregs.get(instr.rs3()));
                        let res = match instr.opcode() {
                            OPCODE_MADD => fmadd_s(a, b, c, rm),
                            OPCODE_MSUB => fmsub_s(a, b, c, rm),
                            OPCODE_NMSUB => fnmsub_s(a, b, c, rm),
                            OPCODE_NMADD => fnmadd_s(a, b, c, rm),
                            _ => unreachable!(),
                        };
                        self.fregs.set(instr.rd(), nan_box_f32(res.bits));
                        self.csrs.regs[FCSR as usize] |= res.flags;
                        self.csrs.mark_fp_dirty();
                    }
                    FMT_D => {
                        let Some(rm) = RoundingMode::resolve(instr.rm(), frm) else {
                            return illegal_instr;
                        };
                        let a = self.fregs.get(instr.rs1());
                        let b = self.fregs.get(instr.rs2());
                        let c = self.fregs.get(instr.rs3());
                        let res = match instr.opcode() {
                            OPCODE_MADD => fmadd_d(a, b, c, rm),
                            OPCODE_MSUB => fmsub_d(a, b, c, rm),
                            OPCODE_NMSUB => fnmsub_d(a, b, c, rm),
                            OPCODE_NMADD => fnmadd_d(a, b, c, rm),
                            _ => unreachable!(),
                        };
                        self.fregs.set(instr.rd(), res.bits);
                        self.csrs.regs[FCSR as usize] |= res.flags;
                        self.csrs.mark_fp_dirty();
                    }
                    _ => return illegal_instr,
                }
            }
            OPCODE_OP_FP => {
                if !self.csrs.fp_enabled() {
                    return illegal_instr;
                }
                let frm = (self.csrs.regs[FCSR as usize] >> FRM_SHIFT) & FRM_MASK;
                match instr.funct7() {
                    FUNCT7_FADDS | FUNCT7_FSUBS | FUNCT7_FMULS | FUNCT7_FDIVS => {
                        let Some(rm) = RoundingMode::resolve(instr.rm(), frm) else {
                            return illegal_instr;
                        };
                        let a = unbox_f32(self.fregs.get(instr.rs1()));
                        let b = unbox_f32(self.fregs.get(instr.rs2()));
                        let res = match instr.funct7() {
                            FUNCT7_FADDS => fadd_s(a, b, rm),
                            FUNCT7_FSUBS => fsub_s(a, b, rm),
                            FUNCT7_FMULS => fmul_s(a, b, rm),
                            FUNCT7_FDIVS => fdiv_s(a, b, rm),
                            _ => unreachable!(),
                        };
                        self.fregs.set(instr.rd(), nan_box_f32(res.bits));
                        self.csrs.regs[FCSR as usize] |= res.flags;
                        self.csrs.mark_fp_dirty();
                    }
                    FUNCT7_FADDD | FUNCT7_FSUBD | FUNCT7_FMULD | FUNCT7_FDIVD => {
                        let Some(rm) = RoundingMode::resolve(instr.rm(), frm) else {
                            return illegal_instr;
                        };
                        let a = self.fregs.get(instr.rs1());
                        let b = self.fregs.get(instr.rs2());
                        let res = match instr.funct7() {
                            FUNCT7_FADDD => fadd_d(a, b, rm),
                            FUNCT7_FSUBD => fsub_d(a, b, rm),
                            FUNCT7_FMULD => fmul_d(a, b, rm),
                            FUNCT7_FDIVD => fdiv_d(a, b, rm),
                            _ => unreachable!(),
                        };
                        self.fregs.set(instr.rd(), res.bits);
                        self.csrs.regs[FCSR as usize] |= res.flags;
                        self.csrs.mark_fp_dirty();
                    }
                    FUNCT7_FSQRTS => {
                        if instr.rs2() != 0 {
                            return illegal_instr;
                        }
                        let Some(rm) = RoundingMode::resolve(instr.rm(), frm) else {
                            return illegal_instr;
                        };
                        let a = unbox_f32(self.fregs.get(instr.rs1()));
                        let res = fsqrt_s(a, rm);
                        self.fregs.set(instr.rd(), nan_box_f32(res.bits));
                        self.csrs.regs[FCSR as usize] |= res.flags;
                        self.csrs.mark_fp_dirty();
                    }
                    FUNCT7_FSQRTD => {
                        if instr.rs2() != 0 {
                            return illegal_instr;
                        }
                        let Some(rm) = RoundingMode::resolve(instr.rm(), frm) else {
                            return illegal_instr;
                        };
                        let a = self.fregs.get(instr.rs1());
                        let res = fsqrt_d(a, rm);
                        self.fregs.set(instr.rd(), res.bits);
                        self.csrs.regs[FCSR as usize] |= res.flags;
                        self.csrs.mark_fp_dirty();
                    }
                    FUNCT7_FSGNJS => {
                        let a = unbox_f32(self.fregs.get(instr.rs1()));
                        let b = unbox_f32(self.fregs.get(instr.rs2()));
                        let bits = match instr.funct3() {
                            FUNCT3_FSGNJ => fsgnj_s(a, b),
                            FUNCT3_FSGNJN => fsgnjn_s(a, b),
                            FUNCT3_FSGNJX => fsgnjx_s(a, b),
                            _ => return illegal_instr,
                        };
                        self.fregs.set(instr.rd(), nan_box_f32(bits));
                        self.csrs.mark_fp_dirty();
                    }
                    FUNCT7_FSGNJD => {
                        let a = self.fregs.get(instr.rs1());
                        let b = self.fregs.get(instr.rs2());
                        let bits = match instr.funct3() {
                            FUNCT3_FSGNJ => fsgnj_d(a, b),
                            FUNCT3_FSGNJN => fsgnjn_d(a, b),
                            FUNCT3_FSGNJX => fsgnjx_d(a, b),
                            _ => return illegal_instr,
                        };
                        self.fregs.set(instr.rd(), bits);
                        self.csrs.mark_fp_dirty();
                    }
                    FUNCT7_FMINMAXS => {
                        let a = unbox_f32(self.fregs.get(instr.rs1()));
                        let b = unbox_f32(self.fregs.get(instr.rs2()));
                        let res = match instr.funct3() {
                            FUNCT3_FMIN => fmin_s(a, b),
                            FUNCT3_FMAX => fmax_s(a, b),
                            FUNCT3_FMINM => fminm_s(a, b),
                            FUNCT3_FMAXM => fmaxm_s(a, b),
                            _ => return illegal_instr,
                        };
                        self.fregs.set(instr.rd(), nan_box_f32(res.bits));
                        self.csrs.regs[FCSR as usize] |= res.flags;
                        self.csrs.mark_fp_dirty();
                    }
                    FUNCT7_FMINMAXD => {
                        let a = self.fregs.get(instr.rs1());
                        let b = self.fregs.get(instr.rs2());
                        let res = match instr.funct3() {
                            FUNCT3_FMIN => fmin_d(a, b),
                            FUNCT3_FMAX => fmax_d(a, b),
                            FUNCT3_FMINM => fminm_d(a, b),
                            FUNCT3_FMAXM => fmaxm_d(a, b),
                            _ => return illegal_instr,
                        };
                        self.fregs.set(instr.rd(), res.bits);
                        self.csrs.regs[FCSR as usize] |= res.flags;
                        self.csrs.mark_fp_dirty();
                    }
                    FUNCT7_FCVT_S_FP => {
                        let Some(rm) = RoundingMode::resolve(instr.rm(), frm) else {
                            return illegal_instr;
                        };
                        let res = match instr.rs2() {
                            RS2_FCVT_D => fcvt_s_d(self.fregs.get(instr.rs1()), rm),
                            // Widening f16 -> f32 is always exact, but reserved rm still traps.
                            RS2_FCVT_H => fcvt_s_h(unbox_f16(self.fregs.get(instr.rs1()))),
                            RS2_FROUND => fround_s(unbox_f32(self.fregs.get(instr.rs1())), rm),
                            RS2_FROUNDNX => froundnx_s(unbox_f32(self.fregs.get(instr.rs1())), rm),
                            _ => return illegal_instr,
                        };
                        self.fregs.set(instr.rd(), nan_box_f32(res.bits));
                        self.csrs.regs[FCSR as usize] |= res.flags;
                        self.csrs.mark_fp_dirty();
                    }
                    FUNCT7_FCVT_D_FP => {
                        let Some(rm) = RoundingMode::resolve(instr.rm(), frm) else {
                            return illegal_instr;
                        };
                        let res = match instr.rs2() {
                            RS2_FCVT_S => fcvt_d_s(unbox_f32(self.fregs.get(instr.rs1()))),
                            RS2_FCVT_H => fcvt_d_h(unbox_f16(self.fregs.get(instr.rs1()))),
                            RS2_FROUND => fround_d(self.fregs.get(instr.rs1()), rm),
                            RS2_FROUNDNX => froundnx_d(self.fregs.get(instr.rs1()), rm),
                            _ => return illegal_instr,
                        };
                        self.fregs.set(instr.rd(), res.bits);
                        self.csrs.regs[FCSR as usize] |= res.flags;
                        self.csrs.mark_fp_dirty();
                    }
                    FUNCT7_FCVT_H_FP => {
                        let Some(rm) = RoundingMode::resolve(instr.rm(), frm) else {
                            return illegal_instr;
                        };
                        let res = match instr.rs2() {
                            RS2_FCVT_S => fcvt_h_s(unbox_f32(self.fregs.get(instr.rs1())), rm),
                            RS2_FCVT_D => fcvt_h_d(self.fregs.get(instr.rs1()), rm),
                            _ => return illegal_instr,
                        };
                        self.fregs.set(instr.rd(), nan_box_f16(res.bits));
                        self.csrs.regs[FCSR as usize] |= res.flags;
                        self.csrs.mark_fp_dirty();
                    }
                    FUNCT7_FCMPS => {
                        let a = unbox_f32(self.fregs.get(instr.rs1()));
                        let b = unbox_f32(self.fregs.get(instr.rs2()));
                        let res = match instr.funct3() {
                            FUNCT3_FLE => fle_s(a, b),
                            FUNCT3_FLT => flt_s(a, b),
                            FUNCT3_FEQ => feq_s(a, b),
                            FUNCT3_FLEQ => fleq_s(a, b),
                            FUNCT3_FLTQ => fltq_s(a, b),
                            _ => return illegal_instr,
                        };
                        self.regs.set(instr.rd(), res.value);
                        self.accrue_fflags(res.flags);
                    }
                    FUNCT7_FCMPD => {
                        let a = self.fregs.get(instr.rs1());
                        let b = self.fregs.get(instr.rs2());
                        let res = match instr.funct3() {
                            FUNCT3_FLE => fle_d(a, b),
                            FUNCT3_FLT => flt_d(a, b),
                            FUNCT3_FEQ => feq_d(a, b),
                            FUNCT3_FLEQ => fleq_d(a, b),
                            FUNCT3_FLTQ => fltq_d(a, b),
                            _ => return illegal_instr,
                        };
                        self.regs.set(instr.rd(), res.value);
                        self.accrue_fflags(res.flags);
                    }
                    FUNCT7_FCVT_INT_S => {
                        let Some(rm) = RoundingMode::resolve(instr.rm(), frm) else {
                            return illegal_instr;
                        };
                        let a = unbox_f32(self.fregs.get(instr.rs1()));
                        let res = match instr.rs2() {
                            RS2_FCVT_W => fcvt_w_s(a, rm),
                            RS2_FCVT_WU => fcvt_wu_s(a, rm),
                            RS2_FCVT_L => fcvt_l_s(a, rm),
                            RS2_FCVT_LU => fcvt_lu_s(a, rm),
                            _ => return illegal_instr,
                        };
                        self.regs.set(instr.rd(), res.value);
                        self.accrue_fflags(res.flags);
                    }
                    FUNCT7_FCVT_INT_D => {
                        let a = self.fregs.get(instr.rs1());
                        let res = if instr.rs2() == RS2_FCVTMOD_W {
                            // Zfa requires rm to be statically encoded as RTZ; any other rm
                            // (including DYN, even when frm == RTZ) is reserved and must trap.
                            if instr.rm() != RM_RTZ {
                                return illegal_instr;
                            }
                            fcvtmod_w_d(a)
                        } else {
                            let Some(rm) = RoundingMode::resolve(instr.rm(), frm) else {
                                return illegal_instr;
                            };
                            match instr.rs2() {
                                RS2_FCVT_W => fcvt_w_d(a, rm),
                                RS2_FCVT_WU => fcvt_wu_d(a, rm),
                                RS2_FCVT_L => fcvt_l_d(a, rm),
                                RS2_FCVT_LU => fcvt_lu_d(a, rm),
                                _ => return illegal_instr,
                            }
                        };
                        self.regs.set(instr.rd(), res.value);
                        self.accrue_fflags(res.flags);
                    }
                    FUNCT7_FCVT_S_INT => {
                        let Some(rm) = RoundingMode::resolve(instr.rm(), frm) else {
                            return illegal_instr;
                        };
                        let res = match instr.rs2() {
                            RS2_FCVT_W => fcvt_s_w(rs1, rm),
                            RS2_FCVT_WU => fcvt_s_wu(rs1, rm),
                            RS2_FCVT_L => fcvt_s_l(rs1, rm),
                            RS2_FCVT_LU => fcvt_s_lu(rs1, rm),
                            _ => return illegal_instr,
                        };
                        self.fregs.set(instr.rd(), nan_box_f32(res.bits));
                        self.csrs.regs[FCSR as usize] |= res.flags;
                        self.csrs.mark_fp_dirty();
                    }
                    FUNCT7_FCVT_D_INT => {
                        let Some(rm) = RoundingMode::resolve(instr.rm(), frm) else {
                            return illegal_instr;
                        };
                        let res = match instr.rs2() {
                            RS2_FCVT_W => fcvt_d_w(rs1, rm),
                            RS2_FCVT_WU => fcvt_d_wu(rs1, rm),
                            RS2_FCVT_L => fcvt_d_l(rs1, rm),
                            RS2_FCVT_LU => fcvt_d_lu(rs1, rm),
                            _ => return illegal_instr,
                        };
                        self.fregs.set(instr.rd(), res.bits);
                        self.csrs.regs[FCSR as usize] |= res.flags;
                        self.csrs.mark_fp_dirty();
                    }
                    FUNCT7_FMVXW_FCLASS => {
                        if instr.rs2() != 0 {
                            return illegal_instr;
                        }
                        match instr.funct3() {
                            FUNCT3_FMVXW => {
                                self.regs
                                    .set(instr.rd(), sext32(self.fregs.get(instr.rs1())));
                            }
                            FUNCT3_FCLASS => {
                                let a = unbox_f32(self.fregs.get(instr.rs1()));
                                self.regs.set(instr.rd(), fclass_s(a));
                            }
                            _ => return illegal_instr,
                        }
                    }
                    FUNCT7_FMVXD_FCLASS => {
                        if instr.rs2() != 0 {
                            return illegal_instr;
                        }
                        match instr.funct3() {
                            FUNCT3_FMVXD => {
                                self.regs.set(instr.rd(), self.fregs.get(instr.rs1()));
                            }
                            FUNCT3_FCLASS => {
                                let a = self.fregs.get(instr.rs1());
                                self.regs.set(instr.rd(), fclass_d(a));
                            }
                            _ => return illegal_instr,
                        }
                    }
                    FUNCT7_FMVXH => {
                        // Zfhmin implements FMV.X.H only; FCLASS.H (funct3 = 0b001) requires full Zfh.
                        if instr.rs2() != 0 || instr.funct3() != FUNCT3_FMVXH {
                            return illegal_instr;
                        }
                        self.regs
                            .set(instr.rd(), sext16(self.fregs.get(instr.rs1())));
                    }
                    FUNCT7_FMVWX => {
                        if instr.funct3() != FUNCT3_FMVWX {
                            return illegal_instr;
                        }
                        let bits = match instr.rs2() {
                            0 => rs1 as u32,
                            RS2_FLI => fli_s(instr.rs1()),
                            _ => return illegal_instr,
                        };
                        self.fregs.set(instr.rd(), nan_box_f32(bits));
                        self.csrs.mark_fp_dirty();
                    }
                    FUNCT7_FMVDX => {
                        if instr.funct3() != FUNCT3_FMVDX {
                            return illegal_instr;
                        }
                        let bits = match instr.rs2() {
                            0 => rs1,
                            RS2_FLI => fli_d(instr.rs1()),
                            _ => return illegal_instr,
                        };
                        self.fregs.set(instr.rd(), bits);
                        self.csrs.mark_fp_dirty();
                    }
                    FUNCT7_FMVHX => {
                        if instr.rs2() != 0 || instr.funct3() != FUNCT3_FMVHX {
                            return illegal_instr;
                        }
                        self.fregs.set(instr.rd(), nan_box_f16(rs1 as u16));
                        self.csrs.mark_fp_dirty();
                    }
                    _ => return illegal_instr,
                }
            }
            _ => return illegal_instr,
        };

        Ok(self.pc.wrapping_add(4))
    }
}
