use crate::csr::*;
use crate::decode::*;
use crate::elf::Elf;
use crate::memory::{Access, Memory};
use crate::regs::{FloatRegisters, Registers};
use crate::trap::{Exception, Interrupt, Trap};

pub struct Hart {
    pub memory: Memory,
    pub pc: u64,
    pub regs: Registers,
    pub fregs: FloatRegisters,
    pub csrs: Csrs,
    pub halted: bool,

    pub reserve_valid: bool,
    pub reserve_addr: u64,
    pub reserve_size: u64,

    pub trapped: bool,
    pub last_trap: Option<Trap>,
}

impl Default for Hart {
    fn default() -> Self {
        Self::new()
    }
}

impl Hart {
    pub fn new() -> Self {
        Self {
            memory: Memory::new(),
            pc: 0,
            regs: Registers::default(),
            fregs: FloatRegisters::default(),
            csrs: Csrs::new(),
            halted: false,
            reserve_valid: false,
            reserve_addr: 0,
            reserve_size: 0,
            trapped: false,
            last_trap: None,
        }
    }

    pub fn load_elf(&mut self, elf: &Elf) -> Result<(), &'static str> {
        self.memory.load_elf(elf)?;
        self.pc = elf.header.entry;
        Ok(())
    }

    pub fn reset(&mut self, entry: u64) {
        self.pc = entry;
        self.regs.clear();
        self.fregs.clear();
        self.csrs.reset();
        self.halted = false;
        self.reserve_valid = false;
        self.reserve_addr = 0;
        self.reserve_size = 0;
        self.trapped = false;
        self.last_trap = None;
    }

    pub fn translate(&self, vaddr: u64, _access: Access) -> Result<u64, Trap> {
        let mode = self.csrs.regs[SATP as usize] >> SATP_MODE_SHIFT;
        if self.csrs.privilege == Privilege::Machine || mode == SATP_MODE_BARE {
            return Ok(vaddr);
        }
        todo!("implement Sv39 page-table walk (see Hart::translate in src/rv64gc.cpp)")
    }

    pub fn fetch_instr(&self, vaddr: u64) -> Result<u32, Trap> {
        let paddr = self.translate(vaddr, Access::Fetch)?;
        self.memory.fetch(paddr)
    }

    /// AMOs pass `Access::Store` for their read half so faults report a store/AMO cause.
    pub fn load(&self, vaddr: u64, len: u64, access: Access) -> Result<u64, Trap> {
        let paddr = self.translate(vaddr, access)?;
        self.memory.read(paddr, len, access)
    }

    pub fn store(&mut self, vaddr: u64, len: u64, value: u64) -> Result<(), Trap> {
        let paddr = self.translate(vaddr, Access::Store)?;
        self.memory.write(paddr, len, value, Access::Store)
    }

    pub fn decode(&self) -> Result<Instr, Trap> {
        Ok(Instr(self.fetch_instr(self.pc)?))
    }

    pub fn execute(&mut self) -> Result<u64, Trap> {
        let instr = self.decode()?;
        let illegal_instr: Result<u64, Trap> =
            Err(Trap::exception(Exception::IllegalInstr, instr.0 as u64));

        let rs1 = self.regs.get(instr.rs1());
        let rs2 = self.regs.get(instr.rs2());

        match instr.opcode() {
            OPCODE_LUI => self.regs.set(instr.rd(), sext32(instr.imm_u() as u64)),
            OPCODE_AUIPC => self
                .regs
                .set(instr.rd(), self.pc.wrapping_add(sext32(instr.imm_u() as u64))),
            OPCODE_JAL => {
                self.regs.set(instr.rd(), self.pc + 4);
                self.pc = (self.pc as i64 + instr.imm_j()) as u64;
                return Ok(self.pc);
            }
            OPCODE_JALR => {
                let temp = (rs1 as i64 + instr.imm_i()) as u64 & !1;
                self.regs.set(instr.rd(), self.pc + 4);
                self.pc = temp;
                return Ok(self.pc);
            }
            OPCODE_BRANCH => match instr.funct3() {
                FUNCT3_BEQ => {
                    if rs1 == rs2 {
                        self.pc = ((self.pc as i64).wrapping_add(instr.imm_b())) as u64;
                        return Ok(self.pc);
                    }
                }
                FUNCT3_BNE => {
                    if rs1 != rs2 {
                        self.pc = ((self.pc as i64).wrapping_add(instr.imm_b())) as u64;
                        return Ok(self.pc);
                    }
                }
                FUNCT3_BLT => {
                    if (rs1 as i64) < (rs2 as i64) {
                        self.pc = ((self.pc as i64).wrapping_add(instr.imm_b())) as u64;
                        return Ok(self.pc);
                    }
                }
                FUNCT3_BGE => {
                    if (rs1 as i64) >= (rs2 as i64) {
                        self.pc = ((self.pc as i64).wrapping_add(instr.imm_b())) as u64;
                        return Ok(self.pc);
                    }
                }
                FUNCT3_BLTU => {
                    if rs1 < rs2 {
                        self.pc = ((self.pc as i64).wrapping_add(instr.imm_b())) as u64;
                        return Ok(self.pc);
                    }
                }
                FUNCT3_BGEU => {
                    if rs1 >= rs2 {
                        self.pc = ((self.pc as i64).wrapping_add(instr.imm_b())) as u64;
                        return Ok(self.pc);
                    }
                }
                _ => return illegal_instr,
            },
            OPCODE_LOAD => match instr.funct3() {
                FUNCT3_LB => self.regs.set(
                    instr.rd(),
                    sext(
                        self.load((rs1 as i64 + instr.imm_i()) as u64, 1, Access::Load)?,
                        8,
                    ) as u64,
                ),
                FUNCT3_LH => self.regs.set(
                    instr.rd(),
                    sext(
                        self.load((rs1 as i64 + instr.imm_i()) as u64, 2, Access::Load)?,
                        16,
                    ) as u64,
                ),
                FUNCT3_LW => self.regs.set(
                    instr.rd(),
                    sext(
                        self.load((rs1 as i64 + instr.imm_i()) as u64, 4, Access::Load)?,
                        32,
                    ) as u64,
                ),
                FUNCT3_LD => self.regs.set(
                    instr.rd(),
                    self.load((rs1 as i64 + instr.imm_i()) as u64, 8, Access::Load)?,
                ),
                FUNCT3_LBU => self.regs.set(
                    instr.rd(),
                    self.load((rs1 as i64 + instr.imm_i()) as u64, 1, Access::Load)?,
                ),
                FUNCT3_LHU => self.regs.set(
                    instr.rd(),
                    self.load((rs1 as i64 + instr.imm_i()) as u64, 2, Access::Load)?,
                ),
                FUNCT3_LWU => self.regs.set(
                    instr.rd(),
                    self.load((rs1 as i64 + instr.imm_i()) as u64, 4, Access::Load)?,
                ),
                _ => return illegal_instr,
            },
            OPCODE_STORE => match instr.funct3() {
                FUNCT3_SB => self.store((rs1 as i64 + instr.imm_s()) as u64, 1, rs2)?,
                FUNCT3_SH => self.store((rs1 as i64 + instr.imm_s()) as u64, 2, rs2)?,
                FUNCT3_SW => self.store((rs1 as i64 + instr.imm_s()) as u64, 4, rs2)?,
                FUNCT3_SD => self.store((rs1 as i64 + instr.imm_s()) as u64, 8, rs2)?,
                _ => return illegal_instr,
            },
            OPCODE_OP_IMM => match instr.funct3() {
                FUNCT3_SLLI => match instr.funct6() {
                    FUNCT6_SLLI => {
                        let shift = instr.shamt();
                        self.regs.set(instr.rd(), rs1 << shift);
                    }
                    _ => return illegal_instr,
                },
                FUNCT3_SLTI => self.regs.set(
                    instr.rd(),
                    if (rs1 as i64) < (instr.imm_i() as i64) {
                        1
                    } else {
                        0
                    },
                ),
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
                    _ => return illegal_instr,
                },
                _ => return illegal_instr,
            },
            OPCODE_OP_IMM_32 => match instr.funct3() {
                FUNCT3_ADDI => self.regs.set(
                    instr.rd(),
                    sext32(((rs1 as i64).wrapping_add(instr.imm_i())) as u64),
                ),
                FUNCT3_SLLI => match instr.funct7() {
                    FUNCT7_SLLI => {
                        let shift = instr.shamt() & 0x1f;
                        self.regs.set(instr.rd(), sext32(rs1 << shift));
                    }
                    _ => return illegal_instr,
                },
                FUNCT3_SRLI_SRAI => match instr.funct7() {
                    FUNCT7_SRLI => self
                        .regs
                        .set(instr.rd(), sext32(((rs1 as u32) >> instr.shamt()) as u64)),
                    FUNCT7_SRAI => self
                        .regs
                        .set(instr.rd(), (rs1 as i32 >> instr.shamt()) as u64),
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
                    _ => return illegal_instr,
                },
                _ => return illegal_instr,
            },
            OPCODE_OP_32 => match instr.funct7() {
                FUNCT7_OP => match instr.funct3() {
                    FUNCT3_ADD => self.regs.set(instr.rd(), sext32(rs1.wrapping_add(rs2))),
                    FUNCT3_SLL => self.regs.set(instr.rd(), sext32(rs1 << (rs2 & 0x1f))),
                    FUNCT3_SRL => self.regs.set(instr.rd(), sext32(((rs1 as u32) >> (rs2 & 0x1f)) as u64)),
                    _ => return illegal_instr,
                },
                FUNCT7_OP_ALT => match instr.funct3() {
                    FUNCT3_SUB => self.regs.set(instr.rd(), sext32(rs1.wrapping_sub(rs2))),
                    FUNCT3_SRA => self
                        .regs
                        .set(instr.rd(), sext32(((rs1 as i32) >> (rs2 & 0x1f)) as u64)),
                    _ => return illegal_instr,
                },
                _ => return illegal_instr,
            },
            OPCODE_SYSTEM => match instr.funct3() {
                0 => match instr.funct12() {
                    FUNCT12_EBREAK => return Err(Trap::exception(Exception::Breakpoint, self.pc)),
                    FUNCT12_ECALL => match self.csrs.privilege {
                        Privilege::Machine => return Err(Trap::exception(Exception::MEcall, 0)),
                        Privilege::Supervisor => return Err(Trap::exception(Exception::SEcall, 0)),
                        Privilege::User => return Err(Trap::exception(Exception::UEcall, 0)),
                    },
                    FUNCT12_MRET => {
                        self.trap_exit(self.csrs.privilege);
                        return Ok(self.pc);
                    },
                    _ => return illegal_instr,
                },
                FUNCT3_CSRRC => {
                    let old = self.csrs.read(instr.funct12() as u16)?;
                    if instr.rs1() != 0 {
                        self.csrs.bitclear(instr.funct12() as u16, rs1)?;
                    }
                    self.regs.set(instr.rd(), old);
                }
                FUNCT3_CSRRCI => {
                    let old = self.csrs.read(instr.funct12() as u16)?;
                    if instr.rs1() != 0 {
                        self.csrs
                            .bitclear(instr.funct12() as u16, instr.rs1() as u64)?;
                    }
                    self.regs.set(instr.rd(), old);
                }
                FUNCT3_CSRRS => {
                    let old = self.csrs.read(instr.funct12() as u16)?;
                    if instr.rs1() != 0 {
                        self.csrs.bitset(instr.funct12() as u16, rs1)?;
                    }
                    self.regs.set(instr.rd(), old);
                }
                FUNCT3_CSRRSI => {
                    let old = self.csrs.read(instr.funct12() as u16)?;
                    if instr.rs1() != 0 {
                        self.csrs
                            .bitset(instr.funct12() as u16, instr.rs1() as u64)?;
                    }
                    self.regs.set(instr.rd(), old);
                }
                FUNCT3_CSRRW => {
                    let old = if instr.rd() != 0 {
                        self.csrs.read(instr.funct12() as u16)?
                    } else {
                        0
                    };
                    self.csrs.write(instr.funct12() as u16, rs1)?;
                    if instr.rd() != 0 {
                        self.regs.set(instr.rd(), old);
                    }
                }
                FUNCT3_CSRRWI => {
                    let old = if instr.rd() != 0 {
                        self.csrs.read(instr.funct12() as u16)?
                    } else {
                        0
                    };
                    self.csrs
                        .write(instr.funct12() as u16, instr.rs1() as u64)?;
                    if instr.rd() != 0 {
                        self.regs.set(instr.rd(), old);
                    }
                }
                _ => return illegal_instr,
            },
            OPCODE_MISC_MEM => {}
            _ => return illegal_instr,
        };

        Ok(self.pc + 4)
    }

    pub fn pending_interrupt(&self) -> Option<Interrupt> {
        // TODO: port MIP & MIE + MIDELEG priority ordering from src/rv64gc.cpp
        None
    }

    pub fn trap_entry(&mut self, trap: Trap) {
        let deleg = if trap.interrupt {
            self.csrs.regs[MIDELEG as usize]
        } else {
            self.csrs.regs[MEDELEG as usize]
        };
        if self.csrs.privilege <= Privilege::Supervisor && ((deleg >> (trap.code & 0x3f)) & 1) != 0
        {
            return;
        }

        self.csrs.regs[MEPC as usize] = self.pc;
        self.csrs.regs[MCAUSE as usize] =
            (trap.code & 0x3f) | if trap.interrupt { 1 << 63 } else { 0 };
        self.csrs.regs[MTVAL as usize] = trap.val;

        let mut mstatus = self.csrs.regs[MSTATUS as usize];
        // Save privilege
        mstatus = (mstatus & !(3 << 11)) | ((self.csrs.privilege as u64) << 11);
        // Save interrupt enable bit
        mstatus = (mstatus & !(1 << 7)) | (((mstatus >> 3) & 1) << 7);
        // Disable interrupts
        mstatus &= !(1 << 3);
        self.csrs.regs[MSTATUS as usize] = mstatus;

        self.csrs.privilege = Privilege::Machine;
        let base = self.csrs.read(MTVEC).unwrap() & !3;
        self.pc = if trap.interrupt && (self.csrs.read(MTVEC).unwrap() & 3) == 1 {
            base + 4 * (trap.code & 0x3f)
        } else {
            base
        };
    }

    pub fn trap_exit(&mut self, from: Privilege) {
        if from == Privilege::Supervisor {
            return;
        }

        // Restore interrupts
        let mut mstatus = self.csrs.read(MSTATUS).unwrap() & !(1 << 3);
        mstatus |= ((mstatus >> 7) & 1) << 3;
        mstatus |= 1 << 7;
        self.csrs.write(MSTATUS, mstatus).unwrap();

        let privilege = (mstatus >> 11) & 3;
        let privilege = match privilege {
            0 => Privilege::User,
            1 => Privilege::Supervisor,
            3 => Privilege::Machine,
            _ => return,
        };
        if privilege != Privilege::Machine {
            self.csrs.bitclear(MSTATUS, MSTATUS_MPRV).unwrap();
        }
        self.csrs.privilege = privilege;
        // Clear MPP
        self.csrs.regs[MSTATUS as usize] &= !(3 << 11);

        // Jump to return address
        self.pc = self.csrs.regs[MEPC as usize];
    }

    pub fn step(&mut self) {
        self.trapped = false;
        self.last_trap = None;

        if let Some(irq) = self.pending_interrupt() {
            let trap = Trap::interrupt(irq);
            self.trapped = true;
            self.last_trap = Some(trap);
            self.trap_entry(trap);
            self.csrs.tick_counters(false);
            return;
        }

        match self.execute() {
            Ok(next_pc) => {
                if !self.halted {
                    self.pc = next_pc;
                }
                self.csrs.tick_counters(true);
            }
            Err(trap) => {
                self.trapped = true;
                self.last_trap = Some(trap);
                self.trap_entry(trap);
                self.csrs.tick_counters(false);
            }
        }
    }
}
