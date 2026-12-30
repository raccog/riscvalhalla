use super::*;

impl Hart {
    pub(super) fn exec_compressed(&mut self, bus: &mut Bus, instr: Instr) -> Result<u64, Trap> {
        let rd = self.regs.get(instr.rd());
        let illegal_instr = Err(Trap::exception(
            Exception::IllegalInstr,
            (instr.0 & 0xffff) as u64,
        ));
        let rs1 = self.regs.get(instr.rs1_c());
        let rs2 = self.regs.get(instr.rs2_c());
        match instr.quadrant() {
            QUADRANT0 => match instr.funct3_c() {
                FUNCT3C_ADDI4SPN => {
                    if instr.nzuimm() == 0 {
                        return illegal_instr;
                    }
                    self.regs
                        .set(instr.rd_c(), self.regs.get(2).wrapping_add(instr.nzuimm()));
                }
                FUNCT3C_FLD => {
                    if !self.csrs.fp_enabled() {
                        return illegal_instr;
                    }
                    let val = self.load(bus, rs1.wrapping_add(instr.imm_d_c()), 8, Access::Load)?;
                    self.fregs.set(instr.rd_c(), val);
                    self.csrs.mark_fp_dirty();
                }
                FUNCT3C_LW => {
                    let val = sext32(self.load(
                        bus,
                        rs1.wrapping_add(instr.imm_w_c()),
                        4,
                        Access::Load,
                    )?);
                    self.regs.set(instr.rd_c(), val);
                }
                FUNCT3C_FSD => {
                    if !self.csrs.fp_enabled() {
                        return illegal_instr;
                    }
                    self.store(
                        bus,
                        rs1.wrapping_add(instr.imm_d_c()),
                        8,
                        self.fregs.get(instr.rs2_c()),
                    )?;
                }
                FUNCT3C_SW => self.store(bus, rs1.wrapping_add(instr.imm_w_c()), 4, rs2)?,
                FUNCT3C_LD => {
                    let val = self.load(bus, rs1.wrapping_add(instr.imm_d_c()), 8, Access::Load)?;
                    self.regs.set(instr.rd_c(), val);
                }
                FUNCT3C_SD => self.store(bus, rs1.wrapping_add(instr.imm_d_c()), 8, rs2)?,
                FUNCT3C_ZCB => match instr.funct6_c() {
                    FUNCT6C_LBU => {
                        let val =
                            self.load(bus, rs1.wrapping_add(instr.imm_byte_c()), 1, Access::Load)?;
                        self.regs.set(instr.rd_c(), val);
                    }
                    FUNCT6C_LH => {
                        let raw =
                            self.load(bus, rs1.wrapping_add(instr.imm_half_c()), 2, Access::Load)?;
                        let val = if ((instr.0 >> 6) & 1) == 1 {
                            sext(raw, 16) as u64
                        } else {
                            raw
                        };
                        self.regs.set(instr.rd_c(), val);
                    }
                    FUNCT6C_SB => self.store(bus, rs1.wrapping_add(instr.imm_byte_c()), 1, rs2)?,
                    FUNCT6C_SH => {
                        if ((instr.0 >> 6) & 1) == 1 {
                            return illegal_instr;
                        }
                        self.store(bus, rs1.wrapping_add(instr.imm_half_c()), 2, rs2)?;
                    }
                    _ => return illegal_instr,
                },
                _ => return illegal_instr,
            },
            QUADRANT1 => match instr.funct3_c() {
                FUNCT3C_ADDI => self
                    .regs
                    .set(instr.rd(), (rd as i64).wrapping_add(instr.nzimm()) as u64),
                FUNCT3C_ADDIW => {
                    if instr.rd() == 0 {
                        return illegal_instr;
                    }
                    self.regs.set(
                        instr.rd(),
                        sext32((rd as i64).wrapping_add(instr.nzimm()) as u64),
                    );
                }
                FUNCT3C_LI => self.regs.set(instr.rd(), instr.nzimm() as u64),
                FUNCT3C_LUI => {
                    if instr.rd() == 2 {
                        if instr.imm_addi16_sp_c() == 0 {
                            return illegal_instr;
                        }
                        self.regs.set(
                            2,
                            self.regs
                                .get(2)
                                .wrapping_add(instr.imm_addi16_sp_c() as u64),
                        );
                    } else if instr.imm_lui_c() == 0 {
                        // Only Zcmop (c.mop.1..c.mop.15, odd rd < 16) is valid when
                        // nzimm == 0; all other nzimm == 0 encodings (including rd=x0)
                        // are reserved per Zca/Zcmop.
                        if instr.rd().is_multiple_of(2) || instr.rd() >= 16 {
                            return illegal_instr;
                        }
                    } else {
                        self.regs.set(instr.rd(), instr.imm_lui_c() as u64);
                    }
                }
                FUNCT3C_ALU => match instr.funct2_cb() {
                    FUNCT2CB_SRLI => self
                        .regs
                        .set(instr.rs1_c(), rs1.wrapping_shr(instr.shamt_c())),
                    FUNCT2CB_SRAI => self.regs.set(
                        instr.rs1_c(),
                        (rs1 as i64).wrapping_shr(instr.shamt_c()) as u64,
                    ),
                    FUNCT2CB_ANDI => self.regs.set(instr.rs1_c(), rs1 & (instr.nzimm() as u64)),
                    _ => match instr.funct2_word_bit() {
                        FUNCT2_DWORD => match instr.funct2_c() {
                            FUNCT2C_SUB => self.regs.set(instr.rs1_c(), rs1.wrapping_sub(rs2)),
                            FUNCT2C_XOR => self.regs.set(instr.rs1_c(), rs1 ^ rs2),
                            FUNCT2C_OR => self.regs.set(instr.rs1_c(), rs1 | rs2),
                            FUNCT2C_AND => self.regs.set(instr.rs1_c(), rs1 & rs2),
                            _ => return illegal_instr,
                        },
                        FUNCT2_WORD => match instr.funct2_c() {
                            FUNCT2C_SUBW => {
                                self.regs.set(instr.rs1_c(), sext32(rs1.wrapping_sub(rs2)))
                            }
                            FUNCT2C_ADDW => {
                                self.regs.set(instr.rs1_c(), sext32(rs1.wrapping_add(rs2)))
                            }
                            FUNCT2C_MUL => self.regs.set(instr.rs1_c(), rs1.wrapping_mul(rs2)),
                            FUNCT2C_UNARY => match instr.funct3_cb() {
                                FUNCT3CB_ZEXTB => self.regs.set(instr.rs1_c(), rs1 & 0xff),
                                FUNCT3CB_SEXTB => self.regs.set(instr.rs1_c(), sext(rs1, 8) as u64),
                                FUNCT3CB_ZEXTH => self.regs.set(instr.rs1_c(), rs1 & 0xffff),
                                FUNCT3CB_SEXTH => {
                                    self.regs.set(instr.rs1_c(), sext(rs1, 16) as u64)
                                }
                                FUNCT3CB_ZEXTW => self.regs.set(instr.rs1_c(), rs1 & 0xffff_ffff),
                                FUNCT3CB_NOT => self.regs.set(instr.rs1_c(), !rs1),
                                _ => return illegal_instr,
                            },
                            _ => return illegal_instr,
                        },
                        _ => return illegal_instr,
                    },
                },
                FUNCT3C_J => return Ok(self.pc.wrapping_add(instr.imm_j_c() as u64)),
                FUNCT3C_BEQZ => {
                    if rs1 == 0 {
                        return Ok(self.pc.wrapping_add(instr.imm_b_c() as u64));
                    }
                }
                FUNCT3C_BNEZ => {
                    if rs1 != 0 {
                        return Ok(self.pc.wrapping_add(instr.imm_b_c() as u64));
                    }
                }
                _ => return illegal_instr,
            },
            QUADRANT2 => {
                let rs2 = self.regs.get(instr.rs2_cr());
                match instr.funct3_c() {
                    FUNCT3C_SLLI => self.regs.set(instr.rd(), rd.wrapping_shl(instr.shamt_c())),
                    FUNCT3C_FLDSP => {
                        if !self.csrs.fp_enabled() {
                            return illegal_instr;
                        }
                        let val = self.load(
                            bus,
                            self.regs.get(2).wrapping_add(instr.imm_ldsp_c()),
                            8,
                            Access::Load,
                        )?;
                        self.fregs.set(instr.rd(), val);
                        self.csrs.mark_fp_dirty();
                    }
                    FUNCT3C_LWSP => {
                        if instr.rd() == 0 {
                            return illegal_instr;
                        }
                        let val = sext32(self.load(
                            bus,
                            self.regs.get(2).wrapping_add(instr.imm_lwsp_c()),
                            4,
                            Access::Load,
                        )?);
                        self.regs.set(instr.rd(), val);
                    }
                    FUNCT3C_LDSP => {
                        if instr.rd() == 0 {
                            return illegal_instr;
                        }
                        let val = self.load(
                            bus,
                            self.regs.get(2).wrapping_add(instr.imm_ldsp_c()),
                            8,
                            Access::Load,
                        )?;
                        self.regs.set(instr.rd(), val);
                    }
                    FUNCT3C_FSDSP => {
                        if !self.csrs.fp_enabled() {
                            return illegal_instr;
                        }
                        self.store(
                            bus,
                            self.regs.get(2).wrapping_add(instr.imm_sdsp_c()),
                            8,
                            self.fregs.get(instr.rs2_cr()),
                        )?;
                    }
                    FUNCT3C_SWSP => self.store(
                        bus,
                        self.regs.get(2).wrapping_add(instr.imm_swsp_c()),
                        4,
                        rs2,
                    )?,
                    FUNCT3C_SDSP => self.store(
                        bus,
                        self.regs.get(2).wrapping_add(instr.imm_sdsp_c()),
                        8,
                        rs2,
                    )?,
                    FUNCT3C_CR => {
                        if ((instr.0 >> 12) & 1) == 0 {
                            if instr.rs2_cr() != 0 {
                                // C.MV
                                self.regs.set(instr.rd(), rs2);
                            } else if instr.rd() != 0 {
                                // C.JR
                                return Ok(rd & !1);
                            } else {
                                return illegal_instr;
                            }
                        } else {
                            if instr.rs2_cr() != 0 {
                                // C.ADD
                                self.regs.set(instr.rd(), rd.wrapping_add(rs2));
                            } else if instr.rd() != 0 {
                                // C.JALR
                                let target = rd & !1;
                                self.regs.set(1, self.pc.wrapping_add(2));
                                return Ok(target);
                            } else {
                                return Err(Trap::exception(Exception::Breakpoint, self.pc));
                            }
                        }
                    }
                    _ => return illegal_instr,
                }
            }
            _ => {}
        }
        Ok(self.pc.wrapping_add(2))
    }
}
