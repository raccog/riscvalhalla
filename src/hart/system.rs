use super::*;

impl Hart {
    pub(super) fn exec_system(&mut self, bus: &mut Bus, instr: Instr) -> Result<u64, Trap> {
        let illegal_instr: Result<u64, Trap> =
            Err(Trap::exception(Exception::IllegalInstr, instr.0 as u64));
        let with_tval = |mut t: Trap| {
            t.val = instr.0 as u64;
            t
        };

        let rs1 = self.regs.get(instr.rs1());
        let rs2 = self.regs.get(instr.rs2());
        match instr.opcode() {
            OPCODE_SYSTEM => match instr.funct3() {
                0 => match instr.funct12() {
                    FUNCT12_EBREAK => {
                        if instr.rs1() != 0 || instr.rd() != 0 {
                            return illegal_instr;
                        }
                        return Err(Trap::exception(Exception::Breakpoint, self.pc));
                    }
                    FUNCT12_ECALL => {
                        if instr.rs1() != 0 || instr.rd() != 0 {
                            return illegal_instr;
                        }
                        let cause = match self.csrs.privilege {
                            Privilege::Machine => Exception::MEcall,
                            Privilege::Supervisor => Exception::SEcall,
                            Privilege::User => Exception::UEcall,
                        };
                        return Err(Trap::exception(cause, 0));
                    }
                    FUNCT12_SRET => {
                        if instr.rs1() != 0 || instr.rd() != 0 {
                            return illegal_instr;
                        }
                        if self.csrs.privilege == Privilege::User {
                            return illegal_instr;
                        }
                        // mstatus.TSR keeps S-mode from returning on its own, so that
                        // M-mode software can step in on every sret.
                        if self.csrs.privilege == Privilege::Supervisor
                            && (self.csrs.regs[MSTATUS as usize] & MSTATUS_TSR) != 0
                        {
                            return illegal_instr;
                        }
                        self.trap_exit(Privilege::Supervisor);
                        return Ok(self.pc);
                    }
                    FUNCT12_MRET => {
                        if instr.rs1() != 0 || instr.rd() != 0 {
                            return illegal_instr;
                        }
                        if self.csrs.privilege < Privilege::Machine {
                            return illegal_instr;
                        }
                        self.trap_exit(self.csrs.privilege);
                        return Ok(self.pc);
                    }
                    FUNCT12_WRS_NTO => {
                        if instr.rs1() != 0 || instr.rd() != 0 {
                            return illegal_instr;
                        }
                        // Per Zawrs spec, WRS.NTO completes immediately when no reservation
                        // is valid or an enabled interrupt is already pending (WFI rules).
                        let woke = (self.csrs.effective_mip() & self.csrs.regs[MIE as usize]) != 0;
                        // A narrowed hart never waits, so it has nothing to trap.
                        if self.reservation.is_some() && !woke && self.csrs.isa.is_none() {
                            // mstatus.TW=1 in any mode below M traps WRS.NTO with IllegalInstr.
                            if self.csrs.privilege < Privilege::Machine
                                && (self.csrs.regs[MSTATUS as usize] & MSTATUS_TW) != 0
                            {
                                return illegal_instr;
                            }
                            self.wait = Some(WaitState {
                                kind: WaitKind::WrsNto,
                                waited: 0,
                            });
                            return Ok(self.pc);
                        }
                    }
                    FUNCT12_WRS_STO => {
                        if instr.rs1() != 0 || instr.rd() != 0 {
                            return illegal_instr;
                        }
                        // WRS.STO has a short implementation-defined timeout and is
                        // unaffected by mstatus.TW.
                        let woke = (self.csrs.effective_mip() & self.csrs.regs[MIE as usize]) != 0;
                        if self.reservation.is_some() && !woke {
                            self.wait = Some(WaitState {
                                kind: WaitKind::WrsSto,
                                waited: 0,
                            });
                            return Ok(self.pc);
                        }
                    }
                    FUNCT12_WFI => {
                        if instr.rs1() != 0 || instr.rd() != 0 {
                            return illegal_instr;
                        }
                        // When S-mode is implemented, WFI is unavailable in U-mode
                        // (matches `wfi_available_to_user_mode: false` in sail.json).
                        if self.csrs.privilege == Privilege::User {
                            return illegal_instr;
                        }
                        let woke = (self.csrs.effective_mip() & self.csrs.regs[MIE as usize]) != 0;
                        if !woke {
                            // With mstatus.TW=1 in S-mode, use a 0-cycle wait limit.
                            if self.csrs.privilege == Privilege::Supervisor
                                && (self.csrs.regs[MSTATUS as usize] & MSTATUS_TW) != 0
                            {
                                return illegal_instr;
                            }
                            self.wait = Some(WaitState {
                                kind: WaitKind::Wfi,
                                waited: 0,
                            });
                            return Ok(self.pc);
                        }
                    }
                    FUNCT12_SFENCE_W_INVAL | FUNCT12_SFENCE_INVAL_IR => {
                        // Supervisor-only ordering fences for Svinval; unlike sinval.vma
                        // and sfence.vma, these do not trap on mstatus.TVM in S-mode.
                        if instr.rs1() != 0
                            || instr.rd() != 0
                            || self.csrs.privilege < Privilege::Supervisor
                        {
                            return illegal_instr;
                        }
                    }
                    _ => match instr.funct7() {
                        FUNCT7_SFENCE_VMA | FUNCT7_SINVAL_VMA => {
                            // Illegal in U-mode, or in S-mode when mstatus.TVM=1.
                            if instr.rd() != 0
                                || self.csrs.privilege < Privilege::Supervisor
                                || (self.csrs.privilege == Privilege::Supervisor
                                    && (self.csrs.regs[MSTATUS as usize] & MSTATUS_TVM) != 0)
                            {
                                return illegal_instr;
                            }
                            self.tlb.fence(instr.rs1(), rs1, instr.rs2(), rs2);
                        }
                        _ => return illegal_instr,
                    },
                },
                FUNCT3_CSRRC => {
                    let old = self.csrs.read(instr.funct12() as u16).map_err(with_tval)?;
                    if instr.rs1() != 0 {
                        self.csrs
                            .bitclear(instr.funct12() as u16, rs1)
                            .map_err(with_tval)?;
                    }
                    self.regs.set(instr.rd(), old);
                }
                FUNCT3_CSRRCI => {
                    let old = self.csrs.read(instr.funct12() as u16).map_err(with_tval)?;
                    if instr.rs1() != 0 {
                        self.csrs
                            .bitclear(instr.funct12() as u16, instr.rs1() as u64)
                            .map_err(with_tval)?;
                    }
                    self.regs.set(instr.rd(), old);
                }
                FUNCT3_CSRRS => {
                    let old = self.csrs.read(instr.funct12() as u16).map_err(with_tval)?;
                    if instr.rs1() != 0 {
                        self.csrs
                            .bitset(instr.funct12() as u16, rs1)
                            .map_err(with_tval)?;
                    }
                    self.regs.set(instr.rd(), old);
                }
                FUNCT3_CSRRSI => {
                    let old = self.csrs.read(instr.funct12() as u16).map_err(with_tval)?;
                    if instr.rs1() != 0 {
                        self.csrs
                            .bitset(instr.funct12() as u16, instr.rs1() as u64)
                            .map_err(with_tval)?;
                    }
                    self.regs.set(instr.rd(), old);
                }
                FUNCT3_CSRRW => {
                    let old = if instr.rd() != 0 {
                        self.csrs.read(instr.funct12() as u16).map_err(with_tval)?
                    } else {
                        0
                    };
                    self.csrs
                        .write(instr.funct12() as u16, rs1)
                        .map_err(with_tval)?;
                    if instr.rd() != 0 {
                        self.regs.set(instr.rd(), old);
                    }
                }
                FUNCT3_CSRRWI => {
                    let old = if instr.rd() != 0 {
                        self.csrs.read(instr.funct12() as u16).map_err(with_tval)?
                    } else {
                        0
                    };
                    self.csrs
                        .write(instr.funct12() as u16, instr.rs1() as u64)
                        .map_err(with_tval)?;
                    if instr.rd() != 0 {
                        self.regs.set(instr.rd(), old);
                    }
                }
                FUNCT3_ZIMOP => {
                    let is_mop_r =
                        (instr.funct12() & ZIMOP_R_FUNCT12_MASK) == ZIMOP_R_FUNCT12_MATCH;
                    let is_mop_rr =
                        (instr.funct7() & ZIMOP_RR_FUNCT7_MASK) == ZIMOP_RR_FUNCT7_MATCH;
                    if !is_mop_r && !is_mop_rr {
                        return illegal_instr;
                    }
                    let value = if self.csrs.zimt && is_mop_rr {
                        self.exec_tag_instruction(bus, instr, rs1)?
                    } else {
                        0
                    };
                    self.regs.set(instr.rd(), value);
                }
                _ => return illegal_instr,
            },
            OPCODE_MISC_MEM => match instr.funct3() {
                FUNCT3_FENCE | FUNCT3_FENCE_I => {}
                FUNCT3_CBO => {
                    if instr.rd() != 0 {
                        return illegal_instr;
                    }
                    match instr.funct12() {
                        FUNCT12_CBO_INVAL => {
                            if !self.cbo_permitted(ENVCFG_CBIE_MASK) {
                                return illegal_instr;
                            }
                            self.exec_cbo_manage(bus, rs1)?;
                        }
                        FUNCT12_CBO_CLEAN | FUNCT12_CBO_FLUSH => {
                            if !self.cbo_permitted(ENVCFG_CBCFE) {
                                return illegal_instr;
                            }
                            self.exec_cbo_manage(bus, rs1)?;
                        }
                        FUNCT12_CBO_ZERO => {
                            if !self.cbo_permitted(ENVCFG_CBZE) {
                                return illegal_instr;
                            }
                            self.exec_cbo_zero(bus, rs1)?;
                        }
                        _ => return illegal_instr,
                    }
                }
                _ => return illegal_instr,
            },
            _ => return illegal_instr,
        };

        Ok(self.pc.wrapping_add(4))
    }
}
