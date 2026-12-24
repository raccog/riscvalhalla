//! Narrowing the hart to the part of the ISA that a smaller core implements, so
//! that it can be the core's lockstep reference: what the core lacks must trap
//! here too.

use crate::csr::*;
use crate::decode::*;

/// The integer base with U-mode, Zicsr, Zicntr and Zifencei, plus the
/// extensions named here. PMP, H and V are always left out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IsaSubset {
    pub m: bool,
    pub a: bool,
    pub f: bool,
    /// Only with F.
    pub d: bool,
    pub c: bool,
    /// B, and with it the small extensions of RVA23, which have no bits in misa:
    /// Zicond, Zcb, Zimop, Zcmop, Zawrs, Zfa, Zfhmin, Zicbom and Zicboz, and with S-mode
    /// Svinval, Svnapot, Svpbmt, Sstc, Ssnpm and Sscofpmf, with two hpmcounters.
    pub b: bool,
    /// S-mode with Sv39 and Svade.
    pub s: bool,
}

impl IsaSubset {
    /// What the RTL core has.
    pub const RTL: Self = Self {
        m: true,
        a: true,
        f: true,
        d: true,
        c: true,
        b: true,
        s: true,
    };

    /// For `--isa`. `None` leaves the hart whole, as `rva23` asks.
    pub fn from_name(name: &str) -> Result<Option<Self>, String> {
        match name {
            "rva23" => Ok(None),
            "rtl" => Ok(Some(Self::RTL)),
            _ => Err(format!("unknown ISA {name:?} (expected rva23 or rtl)")),
        }
    }

    pub fn from_misa(misa: u64) -> Self {
        Self {
            m: misa & MISA_M != 0,
            a: misa & MISA_A != 0,
            f: misa & MISA_F != 0,
            d: misa & MISA_D != 0,
            c: misa & MISA_C != 0,
            b: misa & MISA_B != 0,
            s: misa & MISA_S != 0,
        }
    }

    pub fn misa(&self) -> u64 {
        [
            (self.m, MISA_M),
            (self.a, MISA_A),
            (self.f, MISA_F),
            (self.d, MISA_D),
            (self.c, MISA_C),
            (self.b, MISA_B),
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
            return self.c && self.permits_compressed(insn);
        }
        let (funct3, funct7) = (insn.funct3(), insn.funct7());
        // The base ISA has one alternate funct7, for SUB, SRA and their W forms.
        const ALTERNATE: u32 = 0b010_0000;
        const MULDIV: u32 = 0b000_0001;
        match insn.opcode() {
            OPCODE_LUI | OPCODE_AUIPC | OPCODE_JAL | OPCODE_JALR | OPCODE_BRANCH | OPCODE_LOAD
            | OPCODE_STORE => true,
            OPCODE_OP_IMM | OPCODE_OP_IMM_32 | OPCODE_OP | OPCODE_OP_32 if self.b => true,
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
            OPCODE_LOAD_FP | OPCODE_STORE_FP => match funct3 {
                FUNCT3_FLH => self.b,
                FUNCT3_FLW => self.f,
                FUNCT3_FLD => self.d,
                _ => false,
            },
            OPCODE_MADD | OPCODE_MSUB | OPCODE_NMSUB | OPCODE_NMADD => self.has_format(insn.fmt()),
            OPCODE_OP_FP => self.permits_fp(insn),
            OPCODE_MISC_MEM => match funct3 {
                FUNCT3_FENCE | FUNCT3_FENCE_I => true,
                FUNCT3_CBO => self.b,
                _ => false,
            },
            OPCODE_SYSTEM => match funct3 {
                0 => match insn.funct12() {
                    FUNCT12_ECALL | FUNCT12_EBREAK | FUNCT12_MRET | FUNCT12_WFI => true,
                    FUNCT12_SRET => self.s,
                    FUNCT12_WRS_NTO | FUNCT12_WRS_STO => self.b,
                    FUNCT12_SFENCE_W_INVAL | FUNCT12_SFENCE_INVAL_IR => self.s && self.b,
                    _ => {
                        let inval = self.b && funct7 == FUNCT7_SINVAL_VMA;
                        self.s && (funct7 == FUNCT7_SFENCE_VMA || inval)
                    }
                },
                // H has the other half of these encodings.
                FUNCT3_ZIMOP => self.b && insn.0 >> 31 == 1,
                _ => true,
            },
            _ => false,
        }
    }

    fn has_format(&self, fmt: u32) -> bool {
        match fmt {
            FMT_S => self.f,
            FMT_D => self.d,
            _ => false,
        }
    }

    /// OP-FP, without half precision and Zfa unless `b` is set.
    fn permits_fp(&self, insn: Instr) -> bool {
        if self.b {
            return true;
        }
        const FMV_TO_FP: u32 = FUNCT7_FMVWX;
        let (funct3, rs2) = (insn.funct3(), insn.rs2());
        self.has_format(insn.fmt())
            && match insn.funct7() & !0b11 {
                FUNCT7_FMINMAXS => matches!(funct3, FUNCT3_FMIN | FUNCT3_FMAX),
                FUNCT7_FCMPS => matches!(funct3, FUNCT3_FLE | FUNCT3_FLT | FUNCT3_FEQ),
                FUNCT7_FCVT_S_FP => self.d && matches!(rs2, RS2_FCVT_S | RS2_FCVT_D),
                FUNCT7_FCVT_INT_S => rs2 <= RS2_FCVT_LU,
                FUNCT7_FMVXW_FCLASS | FMV_TO_FP => rs2 == 0,
                _ => true,
            }
    }

    fn permits_compressed(&self, insn: Instr) -> bool {
        match (insn.quadrant(), insn.funct3_c()) {
            (QUADRANT0, FUNCT3C_FLD | FUNCT3C_FSD) => self.d,
            (QUADRANT2, FUNCT3C_FLDSP | FUNCT3C_FSDSP) => self.d,
            _ if self.b => true,
            (QUADRANT0, FUNCT3C_ZCB) => false,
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
