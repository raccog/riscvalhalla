//! Narrowing the hart to the part of the ISA that a smaller core implements, so
//! that it can be the core's lockstep reference: what the core lacks must trap
//! here too.

use crate::csr::*;
use crate::decode::*;

/// The integer base with U-mode, Zicsr, Zicntr and Zifencei, plus the
/// extensions named here. PMP, H, F, D, V, B and the smaller RVA23 extensions
/// are always left out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IsaSubset {
    pub m: bool,
    pub a: bool,
    pub c: bool,
    /// S-mode with Sv39 and Svade.
    pub s: bool,
}

impl IsaSubset {
    /// What the RTL core has.
    pub const RV64IMAC: Self = Self {
        m: true,
        a: true,
        c: true,
        s: true,
    };

    /// For `--isa`. `None` leaves the hart whole, as `rva23` asks.
    pub fn from_name(name: &str) -> Result<Option<Self>, String> {
        match name {
            "rva23" => Ok(None),
            "rv64imac" => Ok(Some(Self::RV64IMAC)),
            _ => Err(format!("unknown ISA {name:?} (expected rva23 or rv64imac)")),
        }
    }

    pub fn from_misa(misa: u64) -> Self {
        Self {
            m: misa & MISA_M != 0,
            a: misa & MISA_A != 0,
            c: misa & MISA_C != 0,
            s: misa & MISA_S != 0,
        }
    }

    pub fn misa(&self) -> u64 {
        [
            (self.m, MISA_M),
            (self.a, MISA_A),
            (self.c, MISA_C),
            (self.s, MISA_S),
        ]
        .into_iter()
        .filter(|(present, _)| *present)
        .fold(MISA_64 | MISA_I | MISA_U, |misa, (_, bit)| misa | bit)
    }

    /// Whether `insn` belongs to the subset. Encodings that are reserved in the
    /// full ISA may come out either way, since the hart rejects them itself.
    pub fn permits(&self, insn: Instr) -> bool {
        if insn.is_compressed() {
            return self.c && Self::permits_compressed(insn);
        }
        let (funct3, funct7) = (insn.funct3(), insn.funct7());
        // The base ISA has one alternate funct7, for SUB, SRA and their W forms.
        const ALTERNATE: u32 = 0b010_0000;
        const MULDIV: u32 = 0b000_0001;
        match insn.opcode() {
            OPCODE_LUI | OPCODE_AUIPC | OPCODE_JAL | OPCODE_JALR | OPCODE_BRANCH | OPCODE_LOAD
            | OPCODE_STORE => true,
            OPCODE_OP_IMM => match funct3 {
                0b001 => funct7 >> 1 == 0,
                0b101 => funct7 >> 1 == 0 || funct7 >> 1 == ALTERNATE >> 1,
                _ => true,
            },
            OPCODE_OP_IMM_32 => match funct3 {
                0b000 => true,
                0b001 => funct7 == 0,
                0b101 => funct7 == 0 || funct7 == ALTERNATE,
                _ => false,
            },
            OPCODE_OP | OPCODE_OP_32 => match funct7 {
                0 => true,
                ALTERNATE => matches!(funct3, 0b000 | 0b101),
                MULDIV => self.m,
                _ => false,
            },
            OPCODE_AMO => self.a,
            OPCODE_MISC_MEM => matches!(funct3, FUNCT3_FENCE | FUNCT3_FENCE_I),
            OPCODE_SYSTEM => match funct3 {
                0 => match insn.funct12() {
                    FUNCT12_ECALL | FUNCT12_EBREAK | FUNCT12_MRET | FUNCT12_WFI => true,
                    FUNCT12_SRET => self.s,
                    _ => self.s && funct7 == FUNCT7_SFENCE_VMA,
                },
                FUNCT3_ZIMOP => false,
                _ => true,
            },
            _ => false,
        }
    }

    fn permits_compressed(insn: Instr) -> bool {
        match (insn.quadrant(), insn.funct3_c()) {
            (QUADRANT0, FUNCT3C_FLD | FUNCT3C_FSD | FUNCT3C_ZCB) => false,
            (QUADRANT2, FUNCT3C_FLDSP | FUNCT3C_FSDSP) => false,
            // Zcmop
            (QUADRANT1, FUNCT3C_LUI) => insn.rd() == 2 || insn.imm_lui_c() != 0,
            // Zcb's c.mul and unary operations
            (QUADRANT1, FUNCT3C_ALU) => {
                matches!(
                    insn.funct2_cb(),
                    FUNCT2CB_SRLI | FUNCT2CB_SRAI | FUNCT2CB_ANDI
                ) || insn.funct2_word_bit() != FUNCT2_WORD
                    || matches!(insn.funct2_c(), FUNCT2C_SUBW | FUNCT2C_ADDW)
            }
            _ => true,
        }
    }
}
