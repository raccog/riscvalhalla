use super::*;

impl Hart {
    // Keep the integer opcode match in the dispatcher. A separate call costs
    // about 4% on qsort and CoreMark on Apple Silicon.
    #[inline(always)]
    pub(super) fn exec_integer(&mut self, bus: &mut Bus, instr: Instr) -> Result<u64, Trap> {
        let illegal_instr: Result<u64, Trap> =
            Err(Trap::exception(Exception::IllegalInstr, instr.0 as u64));
        let rs1 = self.regs.get(instr.rs1());
        let rs2 = self.regs.get(instr.rs2());
        match instr.opcode() {
            OPCODE_LUI => self.regs.set(instr.rd(), sext32(instr.imm_u() as u64)),
            OPCODE_AUIPC => self.regs.set(
                instr.rd(),
                self.pc.wrapping_add(sext32(instr.imm_u() as u64)),
            ),
            OPCODE_JAL => {
                let dest = (self.pc as i64).wrapping_add(instr.imm_j()) as u64;
                if dest & 0b1 != 0 {
                    return Err(Trap::exception(Exception::InstrMisalign, dest));
                }
                self.regs.set(instr.rd(), self.pc.wrapping_add(4));
                self.pc = dest;
                return Ok(self.pc);
            }
            OPCODE_JALR => {
                if instr.funct3() != 0 {
                    return illegal_instr;
                }
                let dest = (rs1 as i64).wrapping_add(instr.imm_i()) as u64 & !1;
                if dest & 0b1 != 0 {
                    return Err(Trap::exception(Exception::InstrMisalign, dest));
                }
                self.regs.set(instr.rd(), self.pc.wrapping_add(4));
                self.pc = dest;
                return Ok(self.pc);
            }
            OPCODE_BRANCH => match instr.funct3() {
                FUNCT3_BEQ => {
                    if rs1 == rs2 {
                        let dest = ((self.pc as i64).wrapping_add(instr.imm_b())) as u64;
                        if dest & 0b1 != 0 {
                            return Err(Trap::exception(Exception::InstrMisalign, dest));
                        }
                        self.pc = dest;
                        return Ok(self.pc);
                    }
                }
                FUNCT3_BNE => {
                    if rs1 != rs2 {
                        let dest = ((self.pc as i64).wrapping_add(instr.imm_b())) as u64;
                        if dest & 0b1 != 0 {
                            return Err(Trap::exception(Exception::InstrMisalign, dest));
                        }
                        self.pc = dest;
                        return Ok(self.pc);
                    }
                }
                FUNCT3_BLT => {
                    if (rs1 as i64) < (rs2 as i64) {
                        let dest = ((self.pc as i64).wrapping_add(instr.imm_b())) as u64;
                        if dest & 0b1 != 0 {
                            return Err(Trap::exception(Exception::InstrMisalign, dest));
                        }
                        self.pc = dest;
                        return Ok(self.pc);
                    }
                }
                FUNCT3_BGE => {
                    if (rs1 as i64) >= (rs2 as i64) {
                        let dest = ((self.pc as i64).wrapping_add(instr.imm_b())) as u64;
                        if dest & 0b1 != 0 {
                            return Err(Trap::exception(Exception::InstrMisalign, dest));
                        }
                        self.pc = dest;
                        return Ok(self.pc);
                    }
                }
                FUNCT3_BLTU => {
                    if rs1 < rs2 {
                        let dest = ((self.pc as i64).wrapping_add(instr.imm_b())) as u64;
                        if dest & 0b1 != 0 {
                            return Err(Trap::exception(Exception::InstrMisalign, dest));
                        }
                        self.pc = dest;
                        return Ok(self.pc);
                    }
                }
                FUNCT3_BGEU => {
                    if rs1 >= rs2 {
                        let dest = ((self.pc as i64).wrapping_add(instr.imm_b())) as u64;
                        if dest & 0b1 != 0 {
                            return Err(Trap::exception(Exception::InstrMisalign, dest));
                        }
                        self.pc = dest;
                        return Ok(self.pc);
                    }
                }
                _ => return illegal_instr,
            },
            OPCODE_LOAD => {
                let addr = (rs1 as i64).wrapping_add(instr.imm_i()) as u64;
                let val = match instr.funct3() {
                    FUNCT3_LB => sext(self.load(bus, addr, 1, Access::Load)?, 8) as u64,
                    FUNCT3_LH => sext(self.load(bus, addr, 2, Access::Load)?, 16) as u64,
                    FUNCT3_LW => sext(self.load(bus, addr, 4, Access::Load)?, 32) as u64,
                    FUNCT3_LD => self.load(bus, addr, 8, Access::Load)?,
                    FUNCT3_LBU => self.load(bus, addr, 1, Access::Load)?,
                    FUNCT3_LHU => self.load(bus, addr, 2, Access::Load)?,
                    FUNCT3_LWU => self.load(bus, addr, 4, Access::Load)?,
                    _ => return illegal_instr,
                };
                self.regs.set(instr.rd(), val);
            }
            OPCODE_STORE => match instr.funct3() {
                FUNCT3_SB => {
                    self.store(bus, (rs1 as i64).wrapping_add(instr.imm_s()) as u64, 1, rs2)?
                }
                FUNCT3_SH => {
                    self.store(bus, (rs1 as i64).wrapping_add(instr.imm_s()) as u64, 2, rs2)?
                }
                FUNCT3_SW => {
                    self.store(bus, (rs1 as i64).wrapping_add(instr.imm_s()) as u64, 4, rs2)?
                }
                FUNCT3_SD => {
                    self.store(bus, (rs1 as i64).wrapping_add(instr.imm_s()) as u64, 8, rs2)?
                }
                _ => return illegal_instr,
            },
            OPCODE_OP_IMM => match instr.funct3() {
                FUNCT3_SLLI => match instr.funct6() {
                    FUNCT6_SLLI => {
                        let shift = instr.shamt();
                        self.regs.set(instr.rd(), rs1 << shift);
                    }
                    FUNCT6_BCLRI => self
                        .regs
                        .set(instr.rd(), rs1 & !(1 << (instr.shamt() & 63))),
                    FUNCT6_BSETI => self.regs.set(instr.rd(), rs1 | (1 << (instr.shamt() & 63))),
                    FUNCT6_BINVI => self.regs.set(instr.rd(), rs1 ^ (1 << (instr.shamt() & 63))),
                    _ => match instr.funct7() {
                        FUNCT7_CLZ => match instr.rs2() as u32 {
                            FUNCT5_CLZ => self.regs.set(instr.rd(), rs1.leading_zeros() as u64),
                            FUNCT5_CPOP => self.regs.set(instr.rd(), rs1.count_ones() as u64),
                            FUNCT5_CTZ => self.regs.set(instr.rd(), rs1.trailing_zeros() as u64),
                            FUNCT5_SEXTB => self.regs.set(instr.rd(), sext(rs1 & 0xff, 8) as u64),
                            FUNCT5_SEXTH => {
                                self.regs.set(instr.rd(), sext(rs1 & 0xffff, 16) as u64)
                            }
                            _ => return illegal_instr,
                        },
                        _ => return illegal_instr,
                    },
                },
                FUNCT3_SLTI => self
                    .regs
                    .set(instr.rd(), if (rs1 as i64) < instr.imm_i() { 1 } else { 0 }),
                FUNCT3_SLTIU => self
                    .regs
                    .set(instr.rd(), if rs1 < instr.imm_i() as u64 { 1 } else { 0 }),
                FUNCT3_ADDI => self.regs.set(
                    instr.rd(),
                    ((rs1 as i64).wrapping_add(instr.imm_i())) as u64,
                ),
                FUNCT3_XORI => self.regs.set(instr.rd(), rs1 ^ instr.imm_i() as u64),
                FUNCT3_ORI => self.regs.set(instr.rd(), rs1 | instr.imm_i() as u64),
                FUNCT3_ANDI => self.regs.set(instr.rd(), rs1 & instr.imm_i() as u64),
                FUNCT3_SRLI_SRAI => match instr.funct6() {
                    FUNCT6_SRLI => self.regs.set(instr.rd(), rs1 >> instr.shamt()),
                    FUNCT6_SRAI => self
                        .regs
                        .set(instr.rd(), (rs1 as i64 >> instr.shamt()) as u64),
                    FUNCT6_RORI => self.regs.set(instr.rd(), rs1.rotate_right(instr.shamt())),
                    FUNCT6_BEXTI => self.regs.set(instr.rd(), (rs1 >> (instr.shamt() & 63)) & 1),
                    _ => match instr.funct12() {
                        FUNCT12_REV8 => self.regs.set(instr.rd(), rs1.swap_bytes()),
                        FUNCT12_ORCB => {
                            let mut result = 0;
                            for i in 0..8 {
                                if (rs1 >> (i * 8)) & 0xff != 0 {
                                    result |= 0xff << (i * 8);
                                }
                            }
                            self.regs.set(instr.rd(), result);
                        }
                        _ => return illegal_instr,
                    },
                },
                _ => return illegal_instr,
            },
            OPCODE_OP_IMM_32 => match instr.funct3() {
                FUNCT3_ADDI => self.regs.set(
                    instr.rd(),
                    sext32(((rs1 as i64).wrapping_add(instr.imm_i())) as u64),
                ),
                FUNCT3_SLLI => match instr.funct6() {
                    FUNCT6_SLLI => {
                        // SLLIW reserves imm[5] = 1 (bit 25).
                        if instr.funct7() != FUNCT7_OP {
                            return illegal_instr;
                        }
                        let shift = instr.shamt();
                        self.regs.set(instr.rd(), sext32(rs1 << shift));
                    }
                    FUNCT6_SLLIUW => self
                        .regs
                        .set(instr.rd(), (rs1 as u32 as u64) << instr.shamt()),
                    _ => match instr.funct7() {
                        FUNCT7_CLZ => match instr.rs2() as u32 {
                            FUNCT5_CLZ => self
                                .regs
                                .set(instr.rd(), (rs1 as u32).leading_zeros() as u64),
                            FUNCT5_CPOP => {
                                self.regs.set(instr.rd(), (rs1 as u32).count_ones() as u64)
                            }
                            FUNCT5_CTZ => self
                                .regs
                                .set(instr.rd(), (rs1 as u32).trailing_zeros() as u64),
                            _ => return illegal_instr,
                        },
                        _ => return illegal_instr,
                    },
                },
                FUNCT3_SRLI_SRAI => match instr.funct7() {
                    FUNCT7_SRLI => self
                        .regs
                        .set(instr.rd(), sext32(((rs1 as u32) >> instr.shamt()) as u64)),
                    FUNCT7_SRAI => self
                        .regs
                        .set(instr.rd(), (rs1 as i32 >> instr.shamt()) as u64),
                    FUNCT7_ROTATE => self.regs.set(
                        instr.rd(),
                        sext32((rs1 as u32).rotate_right(instr.shamt()) as u64),
                    ),
                    _ => return illegal_instr,
                },
                _ => return illegal_instr,
            },
            OPCODE_OP => match instr.funct7() {
                FUNCT7_OP => match instr.funct3() {
                    FUNCT3_ADD => self.regs.set(instr.rd(), rs1.wrapping_add(rs2)),
                    FUNCT3_SLL => self.regs.set(instr.rd(), rs1 << (rs2 & 0x3f)),
                    FUNCT3_SLT => self
                        .regs
                        .set(instr.rd(), if (rs1 as i64) < (rs2 as i64) { 1 } else { 0 }),
                    FUNCT3_SLTU => self.regs.set(instr.rd(), if rs1 < rs2 { 1 } else { 0 }),
                    FUNCT3_XOR => self.regs.set(instr.rd(), rs1 ^ rs2),
                    FUNCT3_OR => self.regs.set(instr.rd(), rs1 | rs2),
                    FUNCT3_SRL => self.regs.set(instr.rd(), rs1 >> (rs2 & 0x3f)),
                    FUNCT3_AND => self.regs.set(instr.rd(), rs1 & rs2),
                    _ => return illegal_instr,
                },
                FUNCT7_OP_ALT => match instr.funct3() {
                    FUNCT3_SUB => self.regs.set(instr.rd(), rs1.wrapping_sub(rs2)),
                    FUNCT3_SRA => self
                        .regs
                        .set(instr.rd(), ((rs1 as i64) >> (rs2 & 0x3f)) as u64),
                    FUNCT3_ANDN => self.regs.set(instr.rd(), rs1 & !rs2),
                    FUNCT3_ORN => self.regs.set(instr.rd(), rs1 | !rs2),
                    FUNCT3_XNOR => self.regs.set(instr.rd(), !(rs1 ^ rs2)),
                    _ => return illegal_instr,
                },
                FUNCT7_MULDIV => match instr.funct3() {
                    FUNCT3_MUL => self.regs.set(instr.rd(), rs1.wrapping_mul(rs2)),
                    FUNCT3_MULH => self.regs.set(
                        instr.rd(),
                        (((rs1 as i64 as i128).wrapping_mul(rs2 as i64 as i128)) >> 64) as u64,
                    ),
                    FUNCT3_MULHSU => self.regs.set(
                        instr.rd(),
                        (((rs1 as i64 as i128).wrapping_mul(rs2 as i128)) >> 64) as u64,
                    ),
                    FUNCT3_MULHU => self.regs.set(
                        instr.rd(),
                        (((rs1 as u128).wrapping_mul(rs2 as u128)) >> 64) as u64,
                    ),
                    FUNCT3_DIV => self.regs.set(
                        instr.rd(),
                        if rs2 == 0 {
                            u64::MAX
                        } else if rs1 == (1 << 63) && rs2 == u64::MAX {
                            rs1
                        } else {
                            ((rs1 as i64).wrapping_div(rs2 as i64)) as u64
                        },
                    ),
                    FUNCT3_DIVU => self.regs.set(
                        instr.rd(),
                        if rs2 == 0 {
                            u64::MAX
                        } else {
                            rs1.wrapping_div(rs2)
                        },
                    ),
                    FUNCT3_REM => self.regs.set(
                        instr.rd(),
                        if rs2 == 0 {
                            rs1
                        } else if rs1 == (1 << 63) && rs2 == u64::MAX {
                            0
                        } else {
                            ((rs1 as i64).wrapping_rem(rs2 as i64)) as u64
                        },
                    ),
                    FUNCT3_REMU => self.regs.set(
                        instr.rd(),
                        if rs2 == 0 { rs1 } else { rs1.wrapping_rem(rs2) },
                    ),
                    _ => return illegal_instr,
                },
                FUNCT7_SHADD => match instr.funct3() {
                    FUNCT3_SH1ADD => self.regs.set(instr.rd(), rs2.wrapping_add(rs1 << 1)),
                    FUNCT3_SH2ADD => self.regs.set(instr.rd(), rs2.wrapping_add(rs1 << 2)),
                    FUNCT3_SH3ADD => self.regs.set(instr.rd(), rs2.wrapping_add(rs1 << 3)),
                    _ => return illegal_instr,
                },
                FUNCT7_ROTATE => match instr.funct3() {
                    FUNCT3_ROL => self
                        .regs
                        .set(instr.rd(), rs1.rotate_left((rs2 & 0x3f) as u32)),
                    FUNCT3_ROR => self
                        .regs
                        .set(instr.rd(), rs1.rotate_right((rs2 & 0x3f) as u32)),
                    _ => return illegal_instr,
                },
                FUNCT7_MINMAX => match instr.funct3() {
                    FUNCT3_MAX => self.regs.set(
                        instr.rd(),
                        if (rs1 as i64) > (rs2 as i64) {
                            rs1
                        } else {
                            rs2
                        },
                    ),
                    FUNCT3_MAXU => self.regs.set(instr.rd(), if rs1 > rs2 { rs1 } else { rs2 }),
                    FUNCT3_MIN => self.regs.set(
                        instr.rd(),
                        if (rs1 as i64) < (rs2 as i64) {
                            rs1
                        } else {
                            rs2
                        },
                    ),
                    FUNCT3_MINU => self.regs.set(instr.rd(), if rs1 < rs2 { rs1 } else { rs2 }),
                    _ => return illegal_instr,
                },
                FUNCT7_BCLR_BEXT => match instr.funct3() {
                    FUNCT3_BCLR => self.regs.set(instr.rd(), rs1 & !(1 << (rs2 & 63))),
                    FUNCT3_BEXT => self.regs.set(instr.rd(), (rs1 >> (rs2 & 63)) & 1),
                    _ => return illegal_instr,
                },
                FUNCT7_BSET => {
                    if instr.funct3() != FUNCT3_BSET {
                        return illegal_instr;
                    }
                    self.regs.set(instr.rd(), rs1 | (1 << (rs2 & 63)));
                }
                FUNCT7_BINV => {
                    if instr.funct3() != FUNCT3_BINV {
                        return illegal_instr;
                    }
                    self.regs.set(instr.rd(), rs1 ^ (1 << (rs2 & 63)));
                }
                FUNCT7_ZICOND => match instr.funct3() {
                    FUNCT3_CZERO_EQZ => self.regs.set(instr.rd(), if rs2 == 0 { 0 } else { rs1 }),
                    FUNCT3_CZERO_NEZ => self.regs.set(instr.rd(), if rs2 != 0 { 0 } else { rs1 }),
                    _ => return illegal_instr,
                },
                _ => return illegal_instr,
            },
            OPCODE_OP_32 => match instr.funct7() {
                FUNCT7_OP => match instr.funct3() {
                    FUNCT3_ADD => self.regs.set(instr.rd(), sext32(rs1.wrapping_add(rs2))),
                    FUNCT3_SLL => self.regs.set(instr.rd(), sext32(rs1 << (rs2 & 0x1f))),
                    FUNCT3_SRL => self
                        .regs
                        .set(instr.rd(), sext32(((rs1 as u32) >> (rs2 & 0x1f)) as u64)),
                    _ => return illegal_instr,
                },
                FUNCT7_OP_ALT => match instr.funct3() {
                    FUNCT3_SUB => self.regs.set(instr.rd(), sext32(rs1.wrapping_sub(rs2))),
                    FUNCT3_SRA => self
                        .regs
                        .set(instr.rd(), sext32(((rs1 as i32) >> (rs2 & 0x1f)) as u64)),
                    _ => return illegal_instr,
                },
                FUNCT7_MULDIV => match instr.funct3() {
                    FUNCT3_MUL => self.regs.set(
                        instr.rd(),
                        sext32((rs1 as u32).wrapping_mul(rs2 as u32) as u64),
                    ),
                    FUNCT3_DIV => self.regs.set(
                        instr.rd(),
                        if (rs2 as i32) == 0 {
                            u64::MAX
                        } else if (rs1 as i32) == i32::MIN && (rs2 as i32) == -1 {
                            sext32(rs1)
                        } else {
                            (rs1 as i32).wrapping_div(rs2 as i32) as u64
                        },
                    ),
                    FUNCT3_DIVU => self.regs.set(
                        instr.rd(),
                        if rs2 as u32 == 0 {
                            u64::MAX
                        } else {
                            sext32((rs1 as u32).wrapping_div(rs2 as u32) as u64)
                        },
                    ),
                    FUNCT3_REM => self.regs.set(
                        instr.rd(),
                        if (rs2 as i32) == 0 {
                            sext32(rs1)
                        } else if (rs1 as i32) == i32::MIN && (rs2 as i32) == -1 {
                            0
                        } else {
                            sext32((rs1 as i32).wrapping_rem(rs2 as i32) as u64)
                        },
                    ),
                    FUNCT3_REMU => self.regs.set(
                        instr.rd(),
                        if (rs2 as u32) == 0 {
                            sext32(rs1)
                        } else {
                            sext32((rs1 as u32).wrapping_rem(rs2 as u32) as u64)
                        },
                    ),
                    _ => return illegal_instr,
                },
                FUNCT7_ADDUW => match instr.funct3() {
                    FUNCT3_ADDUW => self
                        .regs
                        .set(instr.rd(), (rs1 as u32 as u64).wrapping_add(rs2)),
                    FUNCT3_ZEXTH => {
                        if instr.rs2() != 0 {
                            return illegal_instr;
                        }
                        self.regs.set(instr.rd(), rs1 as u16 as u64);
                    }
                    _ => return illegal_instr,
                },
                FUNCT7_SHADD => match instr.funct3() {
                    FUNCT3_SH1ADD => self
                        .regs
                        .set(instr.rd(), rs2.wrapping_add((rs1 as u32 as u64) << 1)),
                    FUNCT3_SH2ADD => self
                        .regs
                        .set(instr.rd(), rs2.wrapping_add((rs1 as u32 as u64) << 2)),
                    FUNCT3_SH3ADD => self
                        .regs
                        .set(instr.rd(), rs2.wrapping_add((rs1 as u32 as u64) << 3)),
                    _ => return illegal_instr,
                },
                FUNCT7_ROTATE => match instr.funct3() {
                    FUNCT3_ROL => self.regs.set(
                        instr.rd(),
                        sext32((rs1 as u32).rotate_left(rs2 as u32 & 0x1f) as u64),
                    ),
                    FUNCT3_ROR => self.regs.set(
                        instr.rd(),
                        sext32((rs1 as u32).rotate_right(rs2 as u32 & 0x1f) as u64),
                    ),
                    _ => return illegal_instr,
                },
                _ => return illegal_instr,
            },
            _ => return illegal_instr,
        };

        Ok(self.pc.wrapping_add(4))
    }
}
