use super::*;

impl Hart {
    pub(super) fn exec_atomic(&mut self, instr: Instr) -> Result<u64, Trap> {
        let illegal_instr: Result<u64, Trap> =
            Err(Trap::exception(Exception::IllegalInstr, instr.0 as u64));
        let rs1 = self.regs.get(instr.rs1());
        let rs2 = self.regs.get(instr.rs2());
        // Alignment faults precede translation, but still report the
        // transformed address in mtval/stval.
        let misaligned = |cause| {
            let (vaddr, _) = self.data_address(rs1);
            Err(Trap::exception(cause, vaddr))
        };
        let amo_size = || {
            Ok(match instr.funct3() {
                FUNCT3_AMO_32 => 4,
                FUNCT3_AMO_64 => 8,
                _ => return illegal_instr,
            })
        };
        match instr.funct5() {
            FUNCT5_LR => {
                if instr.rs2() != 0 {
                    return illegal_instr;
                }
                let size = amo_size()?;
                if !rs1.is_multiple_of(size) {
                    return misaligned(Exception::LoadMisalign);
                }
                let val = self.load(rs1, size, Access::Load)?;
                let paddr = self.translate(rs1, Access::Load)?;
                self.regs
                    .set(instr.rd(), if size == 4 { sext32(val) } else { val });
                self.reserve_size = size;
                self.reserve_addr = paddr;
                self.reserve_valid = true;
            }
            FUNCT5_SC => {
                let size = amo_size()?;
                if !rs1.is_multiple_of(size) {
                    return misaligned(Exception::StoreMisalign);
                }
                // Check translation and physical mapping before testing
                // the reservation so a failing SC still reports page
                // and access faults.
                let paddr = self.check_store(rs1, size)?;
                let reserve_valid = self.reserve_valid;
                let reserve_addr = self.reserve_addr;
                let reserve_size = self.reserve_size;
                self.reserve_valid = false;
                self.reserve_addr = 0;
                self.reserve_size = 0;
                if reserve_valid && reserve_size == size && (reserve_addr & !7) == (paddr & !7) {
                    self.store(rs1, size, rs2)?;
                    self.regs.set(instr.rd(), 0);
                } else {
                    self.regs.set(instr.rd(), 1);
                }
            }
            funct5 => {
                let size = amo_size()?;
                if !matches!(
                    funct5,
                    FUNCT5_AMO_ADD
                        | FUNCT5_AMO_SWAP
                        | FUNCT5_AMO_AND
                        | FUNCT5_AMO_XOR
                        | FUNCT5_AMO_OR
                        | FUNCT5_AMO_MAX
                        | FUNCT5_AMO_MIN
                        | FUNCT5_AMO_MAXU
                        | FUNCT5_AMO_MINU
                ) {
                    return illegal_instr;
                }
                if !rs1.is_multiple_of(size) {
                    return misaligned(Exception::StoreMisalign);
                }

                // Validate the encoding before the read, which may have device side effects.
                // Both halves report store faults. Only a successful store writes rd.
                let old = self.load(rs1, size, Access::Store)?;
                let value = match funct5 {
                    FUNCT5_AMO_ADD => old.wrapping_add(rs2),
                    FUNCT5_AMO_SWAP => rs2,
                    FUNCT5_AMO_AND => old & rs2,
                    FUNCT5_AMO_XOR => old ^ rs2,
                    FUNCT5_AMO_OR => old | rs2,
                    FUNCT5_AMO_MAX if size == 4 => (old as i32).max(rs2 as i32) as u64,
                    FUNCT5_AMO_MIN if size == 4 => (old as i32).min(rs2 as i32) as u64,
                    FUNCT5_AMO_MAXU if size == 4 => (old as u32).max(rs2 as u32) as u64,
                    FUNCT5_AMO_MINU if size == 4 => (old as u32).min(rs2 as u32) as u64,
                    FUNCT5_AMO_MAX => (old as i64).max(rs2 as i64) as u64,
                    FUNCT5_AMO_MIN => (old as i64).min(rs2 as i64) as u64,
                    FUNCT5_AMO_MAXU => old.max(rs2),
                    FUNCT5_AMO_MINU => old.min(rs2),
                    _ => unreachable!(),
                };
                self.store(
                    rs1,
                    size,
                    if size == 4 {
                        value as u32 as u64
                    } else {
                        value
                    },
                )?;
                self.regs
                    .set(instr.rd(), if size == 4 { sext32(old) } else { old });
            }
        }
        Ok(self.pc.wrapping_add(4))
    }
}
