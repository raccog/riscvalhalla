pub(crate) mod vector;

pub const QUADRANT0: u32 = 0b00;
pub const QUADRANT1: u32 = 0b01;
pub const QUADRANT2: u32 = 0b10;

pub const OPCODE_LOAD: u32 = 0b000_0011;
pub const OPCODE_LOAD_FP: u32 = 0b000_0111;
pub const OPCODE_MISC_MEM: u32 = 0b000_1111;
pub const OPCODE_OP_IMM: u32 = 0b001_0011;
pub const OPCODE_AUIPC: u32 = 0b001_0111;
pub const OPCODE_OP_IMM_32: u32 = 0b001_1011;
pub const OPCODE_STORE: u32 = 0b010_0011;
pub const OPCODE_STORE_FP: u32 = 0b010_0111;
pub const OPCODE_AMO: u32 = 0b010_1111;
pub const OPCODE_OP: u32 = 0b011_0011;
pub const OPCODE_LUI: u32 = 0b011_0111;
pub const OPCODE_OP_32: u32 = 0b011_1011;
pub const OPCODE_MADD: u32 = 0b100_0011;
pub const OPCODE_MSUB: u32 = 0b100_0111;
pub const OPCODE_NMSUB: u32 = 0b100_1011;
pub const OPCODE_NMADD: u32 = 0b100_1111;
pub const OPCODE_OP_FP: u32 = 0b101_0011;
pub const OPCODE_VECTOR: u32 = 0b101_0111;
pub const OPCODE_BRANCH: u32 = 0b110_0011;
pub const OPCODE_JALR: u32 = 0b110_0111;
pub const OPCODE_JAL: u32 = 0b110_1111;
pub const OPCODE_SYSTEM: u32 = 0b111_0011;

pub const FUNCT2CB_SRLI: u32 = 0b00;
pub const FUNCT2CB_SRAI: u32 = 0b01;
pub const FUNCT2CB_ANDI: u32 = 0b10;

pub const FUNCT2_DWORD: u32 = 0b0;
pub const FUNCT2_WORD: u32 = 0b1;

pub const FUNCT2C_SUB: u32 = 0b00;
pub const FUNCT2C_XOR: u32 = 0b01;
pub const FUNCT2C_OR: u32 = 0b10;
pub const FUNCT2C_AND: u32 = 0b11;

pub const FUNCT2C_SUBW: u32 = 0b00;
pub const FUNCT2C_ADDW: u32 = 0b01;
pub const FUNCT2C_MUL: u32 = 0b10;
pub const FUNCT2C_UNARY: u32 = 0b11;

pub const FUNCT3_LB: u32 = 0b000;
pub const FUNCT3_LH: u32 = 0b001;
pub const FUNCT3_LW: u32 = 0b010;
pub const FUNCT3_LD: u32 = 0b011;
pub const FUNCT3_LBU: u32 = 0b100;
pub const FUNCT3_LHU: u32 = 0b101;
pub const FUNCT3_LWU: u32 = 0b110;

pub const FUNCT3_SB: u32 = 0b000;
pub const FUNCT3_SH: u32 = 0b001;
pub const FUNCT3_SW: u32 = 0b010;
pub const FUNCT3_SD: u32 = 0b011;

pub const FUNCT3_ADD: u32 = 0b000;
pub const FUNCT3_SLL: u32 = 0b001;
pub const FUNCT3_SLT: u32 = 0b010;
pub const FUNCT3_SLTU: u32 = 0b011;
pub const FUNCT3_XOR: u32 = 0b100;
pub const FUNCT3_SRL: u32 = 0b101;
pub const FUNCT3_OR: u32 = 0b110;
pub const FUNCT3_AND: u32 = 0b111;

pub const FUNCT3_SUB: u32 = 0b000;
pub const FUNCT3_SRA: u32 = 0b101;
pub const FUNCT3_ANDN: u32 = 0b111;
pub const FUNCT3_ORN: u32 = 0b110;
pub const FUNCT3_XNOR: u32 = 0b100;

pub const FUNCT3_ADDI: u32 = 0b000;
pub const FUNCT3_SLLI: u32 = 0b001;
pub const FUNCT3_SLTI: u32 = 0b010;
pub const FUNCT3_SLTIU: u32 = 0b011;
pub const FUNCT3_XORI: u32 = 0b100;
pub const FUNCT3_SRLI_SRAI: u32 = 0b101;
pub const FUNCT3_ORI: u32 = 0b110;
pub const FUNCT3_ANDI: u32 = 0b111;

pub const FUNCT3_BEQ: u32 = 0b000;
pub const FUNCT3_BNE: u32 = 0b001;
pub const FUNCT3_BLT: u32 = 0b100;
pub const FUNCT3_BGE: u32 = 0b101;
pub const FUNCT3_BLTU: u32 = 0b110;
pub const FUNCT3_BGEU: u32 = 0b111;

pub const FUNCT3_CSRRW: u32 = 0b001;
pub const FUNCT3_CSRRS: u32 = 0b010;
pub const FUNCT3_CSRRC: u32 = 0b011;
pub const FUNCT3_CSRRWI: u32 = 0b101;
pub const FUNCT3_CSRRSI: u32 = 0b110;
pub const FUNCT3_CSRRCI: u32 = 0b111;
pub const FUNCT3_ZIMOP: u32 = 0b100;

pub const FUNCT3_FENCE: u32 = 0b000;
pub const FUNCT3_FENCE_I: u32 = 0b001;
pub const FUNCT3_CBO: u32 = 0b010;

// Zimop encodings within SYSTEM (funct3 = 0b100):
// MOP.R.n  (32 variants): funct12 matches 1-00--0111--
// MOP.RR.n ( 8 variants): funct7  matches 1-00--1
pub const ZIMOP_R_FUNCT12_MASK: u32 = 0xb3c;
pub const ZIMOP_R_FUNCT12_MATCH: u32 = 0x81c;
pub const ZIMOP_RR_FUNCT7_MASK: u32 = 0x59;
pub const ZIMOP_RR_FUNCT7_MATCH: u32 = 0x41;

pub const FUNCT3_MUL: u32 = 0b000;
pub const FUNCT3_MULH: u32 = 0b001;
pub const FUNCT3_MULHSU: u32 = 0b010;
pub const FUNCT3_MULHU: u32 = 0b011;
pub const FUNCT3_DIV: u32 = 0b100;
pub const FUNCT3_DIVU: u32 = 0b101;
pub const FUNCT3_REM: u32 = 0b110;
pub const FUNCT3_REMU: u32 = 0b111;

pub const FUNCT3_AMO_32: u32 = 0b010;
pub const FUNCT3_AMO_64: u32 = 0b011;

pub const FUNCT3_ADDUW: u32 = 0b000;
pub const FUNCT3_ZEXTH: u32 = 0b100;

pub const FUNCT3_SH1ADD: u32 = 0b010;
pub const FUNCT3_SH2ADD: u32 = 0b100;
pub const FUNCT3_SH3ADD: u32 = 0b110;

pub const FUNCT3_ROL: u32 = 0b001;
pub const FUNCT3_ROR: u32 = 0b101;

pub const FUNCT3_MAX: u32 = 0b110;
pub const FUNCT3_MAXU: u32 = 0b111;
pub const FUNCT3_MIN: u32 = 0b100;
pub const FUNCT3_MINU: u32 = 0b101;

pub const FUNCT3_BCLR: u32 = 0b001;
pub const FUNCT3_BEXT: u32 = 0b101;

pub const FUNCT3_BSET: u32 = 0b001;
pub const FUNCT3_BINV: u32 = 0b001;

pub const FUNCT3_CZERO_EQZ: u32 = 0b101;
pub const FUNCT3_CZERO_NEZ: u32 = 0b111;

pub const FUNCT3_FLH: u32 = 0b001;
pub const FUNCT3_FLW: u32 = 0b010;
pub const FUNCT3_FLD: u32 = 0b011;
pub const FUNCT3_FSH: u32 = 0b001;
pub const FUNCT3_FSW: u32 = 0b010;
pub const FUNCT3_FSD: u32 = 0b011;
pub const FUNCT3_FSGNJ: u32 = 0b000;
pub const FUNCT3_FSGNJN: u32 = 0b001;
pub const FUNCT3_FSGNJX: u32 = 0b010;
pub const FUNCT3_FMIN: u32 = 0b000;
pub const FUNCT3_FMAX: u32 = 0b001;
pub const FUNCT3_FMINM: u32 = 0b010;
pub const FUNCT3_FMAXM: u32 = 0b011;
pub const FUNCT3_FLE: u32 = 0b000;
pub const FUNCT3_FLT: u32 = 0b001;
pub const FUNCT3_FEQ: u32 = 0b010;
pub const FUNCT3_FLEQ: u32 = 0b100;
pub const FUNCT3_FLTQ: u32 = 0b101;
pub const FUNCT3_FMVXW: u32 = 0b000;
pub const FUNCT3_FMVXD: u32 = 0b000;
pub const FUNCT3_FMVXH: u32 = 0b000;
pub const FUNCT3_FCLASS: u32 = 0b001;
pub const FUNCT3_FMVWX: u32 = 0b000;
pub const FUNCT3_FMVDX: u32 = 0b000;
pub const FUNCT3_FMVHX: u32 = 0b000;

pub const FMT_S: u32 = 0b00;
pub const FMT_D: u32 = 0b01;
pub const FMT_H: u32 = 0b10;

pub const RS2_FCVT_S: usize = 0b00000;
pub const RS2_FCVT_D: usize = 0b00001;
pub const RS2_FCVT_H: usize = 0b00010;
pub const RS2_FROUND: usize = 0b00100;
pub const RS2_FROUNDNX: usize = 0b00101;
pub const RS2_FCVT_W: usize = 0b00000;
pub const RS2_FCVT_WU: usize = 0b00001;
pub const RS2_FCVT_L: usize = 0b00010;
pub const RS2_FCVT_LU: usize = 0b00011;
pub const RS2_FCVTMOD_W: usize = 0b01000;
pub const RS2_FLI: usize = 0b00001;

pub const FUNCT3C_ADDI4SPN: u32 = 0b000;
pub const FUNCT3C_FLD: u32 = 0b001;
pub const FUNCT3C_LW: u32 = 0b010;
pub const FUNCT3C_FSD: u32 = 0b101;
pub const FUNCT3C_SW: u32 = 0b110;
pub const FUNCT3C_LD: u32 = 0b011;
pub const FUNCT3C_SD: u32 = 0b111;
pub const FUNCT3C_ZCB: u32 = 0b100;

pub const FUNCT3C_ADDI: u32 = 0b000;
pub const FUNCT3C_ADDIW: u32 = 0b001;
pub const FUNCT3C_LI: u32 = 0b010;
pub const FUNCT3C_ADDI16SP: u32 = 0b011;
pub const FUNCT3C_LUI: u32 = 0b011;
pub const FUNCT3C_ALU: u32 = 0b100;
pub const FUNCT3C_J: u32 = 0b101;
pub const FUNCT3C_BEQZ: u32 = 0b110;
pub const FUNCT3C_BNEZ: u32 = 0b111;

pub const FUNCT3C_SLLI: u32 = 0b000;
pub const FUNCT3C_FLDSP: u32 = 0b001;
pub const FUNCT3C_LWSP: u32 = 0b010;
pub const FUNCT3C_LDSP: u32 = 0b011;
pub const FUNCT3C_CR: u32 = 0b100;
pub const FUNCT3C_FSDSP: u32 = 0b101;
pub const FUNCT3C_SWSP: u32 = 0b110;
pub const FUNCT3C_SDSP: u32 = 0b111;

pub const FUNCT3CB_ZEXTB: u32 = 0b000;
pub const FUNCT3CB_SEXTB: u32 = 0b001;
pub const FUNCT3CB_ZEXTH: u32 = 0b010;
pub const FUNCT3CB_SEXTH: u32 = 0b011;
pub const FUNCT3CB_ZEXTW: u32 = 0b100;
pub const FUNCT3CB_NOT: u32 = 0b101;

pub const FUNCT5_LR: u32 = 0b0_0010;
pub const FUNCT5_SC: u32 = 0b0_0011;
pub const FUNCT5_AMO_SWAP: u32 = 0b0_0001;
pub const FUNCT5_AMO_ADD: u32 = 0b0_0000;
pub const FUNCT5_AMO_XOR: u32 = 0b0_0100;
pub const FUNCT5_AMO_AND: u32 = 0b0_1100;
pub const FUNCT5_AMO_OR: u32 = 0b0_1000;
pub const FUNCT5_AMO_MIN: u32 = 0b1_0000;
pub const FUNCT5_AMO_MINU: u32 = 0b1_1000;
pub const FUNCT5_AMO_MAX: u32 = 0b1_0100;
pub const FUNCT5_AMO_MAXU: u32 = 0b1_1100;

pub const FUNCT5_CLZ: u32 = 0b0_0000;
pub const FUNCT5_CPOP: u32 = 0b0_0010;
pub const FUNCT5_CTZ: u32 = 0b0_0001;
pub const FUNCT5_SEXTB: u32 = 0b0_0100;
pub const FUNCT5_SEXTH: u32 = 0b0_0101;

pub const FUNCT6_SRLI: u32 = 0b00_0000;
pub const FUNCT6_SRAI: u32 = 0b01_0000;
pub const FUNCT6_RORI: u32 = 0b01_1000;
pub const FUNCT6_BEXTI: u32 = 0b01_0010;

pub const FUNCT6_SLLI: u32 = 0b00_0000;
pub const FUNCT6_SLLIUW: u32 = 0b00_0010;
pub const FUNCT6_BCLRI: u32 = 0b01_0010;
pub const FUNCT6_BSETI: u32 = 0b00_1010;
pub const FUNCT6_BINVI: u32 = 0b01_1010;

pub const FUNCT6C_LBU: u32 = 0b10_0000;
pub const FUNCT6C_LH: u32 = 0b10_0001;
pub const FUNCT6C_SB: u32 = 0b10_0010;
pub const FUNCT6C_SH: u32 = 0b10_0011;

pub const FUNCT7_CLZ: u32 = 0b011_0000;

pub const FUNCT7_SRLI: u32 = 0b000_0000;
pub const FUNCT7_SRAI: u32 = 0b010_0000;
pub const FUNCT7_REV8: u32 = 0b011_0101;
pub const FUNCT7_ORCB: u32 = 0b001_0100;

pub const FUNCT7_OP: u32 = 0b000_0000;
pub const FUNCT7_MULDIV: u32 = 0b000_0001;
pub const FUNCT7_OP_ALT: u32 = 0b010_0000;
pub const FUNCT7_ADDUW: u32 = 0b000_0100;
pub const FUNCT7_SHADD: u32 = 0b001_0000;
pub const FUNCT7_ROTATE: u32 = 0b011_0000;
pub const FUNCT7_MINMAX: u32 = 0b000_0101;
pub const FUNCT7_BCLR_BEXT: u32 = 0b010_0100;
pub const FUNCT7_BSET: u32 = 0b001_0100;
pub const FUNCT7_BINV: u32 = 0b011_0100;
pub const FUNCT7_ZICOND: u32 = 0b000_0111;

pub const FUNCT7_SFENCE_VMA: u32 = 0b000_1001;
pub const FUNCT7_SINVAL_VMA: u32 = 0b000_1011;
pub const FUNCT7_HFENCE_VVMA: u32 = 0b001_0001;
pub const FUNCT7_HINVAL_VVMA: u32 = 0b001_0011;
pub const FUNCT7_HFENCE_GVMA: u32 = 0b011_0001;
pub const FUNCT7_HINVAL_GVMA: u32 = 0b011_0011;

// Hypervisor virtual-machine store encodings within SYSTEM (funct3 = 0b100, rd = 0)
pub const FUNCT7_HSV_B: u32 = 0b011_0001;
pub const FUNCT7_HSV_H: u32 = 0b011_0011;
pub const FUNCT7_HSV_W: u32 = 0b011_0101;
pub const FUNCT7_HSV_D: u32 = 0b011_0111;

// Hypervisor virtual-machine load encodings within SYSTEM (funct3 = 0b100)
pub const FUNCT12_HLV_B: u32 = 0x600;
pub const FUNCT12_HLV_BU: u32 = 0x601;
pub const FUNCT12_HLV_H: u32 = 0x640;
pub const FUNCT12_HLV_HU: u32 = 0x641;
pub const FUNCT12_HLVX_HU: u32 = 0x643;
pub const FUNCT12_HLV_W: u32 = 0x680;
pub const FUNCT12_HLV_WU: u32 = 0x681;
pub const FUNCT12_HLVX_WU: u32 = 0x683;
pub const FUNCT12_HLV_D: u32 = 0x6c0;

pub const FUNCT7_FADDS: u32 = 0b000_0000;
pub const FUNCT7_FADDD: u32 = 0b000_0001;
pub const FUNCT7_FSUBS: u32 = 0b000_0100;
pub const FUNCT7_FSUBD: u32 = 0b000_0101;
pub const FUNCT7_FMULS: u32 = 0b000_1000;
pub const FUNCT7_FMULD: u32 = 0b000_1001;
pub const FUNCT7_FDIVS: u32 = 0b000_1100;
pub const FUNCT7_FDIVD: u32 = 0b000_1101;
pub const FUNCT7_FSGNJS: u32 = 0b001_0000;
pub const FUNCT7_FSGNJD: u32 = 0b001_0001;
pub const FUNCT7_FMINMAXS: u32 = 0b001_0100;
pub const FUNCT7_FMINMAXD: u32 = 0b001_0101;
pub const FUNCT7_FCVT_S_FP: u32 = 0b010_0000;
pub const FUNCT7_FCVT_D_FP: u32 = 0b010_0001;
pub const FUNCT7_FCVT_H_FP: u32 = 0b010_0010;
pub const FUNCT7_FSQRTS: u32 = 0b010_1100;
pub const FUNCT7_FSQRTD: u32 = 0b010_1101;
pub const FUNCT7_FCMPS: u32 = 0b101_0000;
pub const FUNCT7_FCMPD: u32 = 0b101_0001;
pub const FUNCT7_FCVT_INT_S: u32 = 0b110_0000;
pub const FUNCT7_FCVT_INT_D: u32 = 0b110_0001;
pub const FUNCT7_FCVT_S_INT: u32 = 0b110_1000;
pub const FUNCT7_FCVT_D_INT: u32 = 0b110_1001;
pub const FUNCT7_FMVXW_FCLASS: u32 = 0b111_0000;
pub const FUNCT7_FMVXD_FCLASS: u32 = 0b111_0001;
pub const FUNCT7_FMVXH: u32 = 0b111_0010;
pub const FUNCT7_FMVWX: u32 = 0b111_1000;
pub const FUNCT7_FMVDX: u32 = 0b111_1001;
pub const FUNCT7_FMVHX: u32 = 0b111_1010;

pub const RM_RNE: u32 = 0b000;
pub const RM_RTZ: u32 = 0b001;
pub const RM_RDN: u32 = 0b010;
pub const RM_RUP: u32 = 0b011;
pub const RM_RMM: u32 = 0b100;
pub const RM_DYN: u32 = 0b111;

pub const FUNCT12_ECALL: u32 = 0x000;
pub const FUNCT12_EBREAK: u32 = 0x001;
pub const FUNCT12_WRS_NTO: u32 = 0x00d;
pub const FUNCT12_WRS_STO: u32 = 0x01d;
pub const FUNCT12_CBO_INVAL: u32 = 0x000;
pub const FUNCT12_CBO_CLEAN: u32 = 0x001;
pub const FUNCT12_CBO_FLUSH: u32 = 0x002;
pub const FUNCT12_CBO_ZERO: u32 = 0x004;
pub const FUNCT12_SRET: u32 = 0x102;
pub const FUNCT12_WFI: u32 = 0x105;
pub const FUNCT12_SFENCE_W_INVAL: u32 = 0x180;
pub const FUNCT12_SFENCE_INVAL_IR: u32 = 0x181;
pub const FUNCT12_ORCB: u32 = 0x287;
pub const FUNCT12_MRET: u32 = 0x302;
pub const FUNCT12_REV8: u32 = 0x6b8;

#[inline]
pub const fn sext(value: u64, bits: u32) -> i64 {
    debug_assert!(bits > 0 && bits < 64);
    let shift = 64 - bits;
    ((value << shift) as i64) >> shift
}

#[inline]
pub const fn sext16(value: u64) -> u64 {
    (value as i16) as i64 as u64
}

#[inline]
pub const fn sext32(value: u64) -> u64 {
    (value as i32) as i64 as u64
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StoreInfo {
    pub base: usize,
    pub src: usize,
    pub offset: i64,
    pub len: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Instr(pub u32);

impl Instr {
    #[inline]
    pub const fn raw_c(self) -> u16 {
        (self.0 & 0xffff) as u16
    }

    #[inline]
    pub const fn is_compressed(self) -> bool {
        self.quadrant() != 0b11
    }

    #[inline]
    pub const fn quadrant(self) -> u32 {
        self.0 & 0b11
    }

    #[inline]
    pub const fn rs1_c(self) -> usize {
        (((self.0 >> 7) & 0b111) | 0b1000) as usize
    }

    #[inline]
    pub const fn rs2_c(self) -> usize {
        (((self.0 >> 2) & 0b111) | 0b1000) as usize
    }

    #[inline]
    pub const fn rs2_cr(self) -> usize {
        ((self.0 >> 2) & 0b11111) as usize
    }

    #[inline]
    pub const fn rd_c(self) -> usize {
        self.funct3_cb() as usize | 0b1000
    }

    #[inline]
    pub const fn funct2_word_bit(self) -> u32 {
        (self.0 >> 12) & 1
    }

    #[inline]
    pub const fn funct2_c(self) -> u32 {
        (self.0 >> 5) & 0b11
    }

    #[inline]
    pub const fn funct2_cb(self) -> u32 {
        (self.0 >> 10) & 0b11
    }

    #[inline]
    pub const fn funct3_c(self) -> u32 {
        (self.0 >> 13) & 0b111
    }

    #[inline]
    pub const fn funct3_cb(self) -> u32 {
        (self.0 >> 2) & 0b111
    }

    #[inline]
    pub const fn funct6_c(self) -> u32 {
        (self.0 >> 10) & 0b111111
    }

    #[inline]
    pub const fn nzimm(self) -> i64 {
        sext((((self.0 >> 2) & 0x1f) | ((self.0 >> 7) & 0x20)) as u64, 6)
    }

    #[inline]
    pub const fn nzuimm(self) -> u64 {
        (((self.0 >> 4) & 4)
            | ((self.0 >> 2) & 8)
            | ((self.0 >> 1) & 0x3c0)
            | ((self.0 >> 7) & 0x30)) as u64
    }

    #[inline]
    pub const fn imm_lui_c(self) -> i64 {
        sext(
            (((self.0 << 5) & 0x2_0000) | ((self.0 << 10) & 0x1_f000)) as u64,
            18,
        )
    }

    #[inline]
    pub const fn imm_j_c(self) -> i64 {
        sext(
            (((self.0 << 3) & 0x20)
                | ((self.0 >> 2) & 0xe)
                | ((self.0 >> 1) & 0xb40)
                | ((self.0 << 1) & 0x80)
                | ((self.0 << 2) & 0x400)
                | ((self.0 >> 7) & 0x10)) as u64,
            12,
        )
    }

    #[inline]
    pub const fn imm_b_c(self) -> i64 {
        sext(
            (((self.0 >> 4) & 0x100)
                | ((self.0 >> 7) & 0x18)
                | ((self.0 << 1) & 0xc0)
                | ((self.0 >> 2) & 6)
                | ((self.0 << 3) & 0x20)) as u64,
            9,
        )
    }

    #[inline]
    pub const fn imm_addi16_sp_c(self) -> i64 {
        sext(
            (((self.0 >> 3) & 0x200)
                | ((self.0 >> 2) & 0x10)
                | ((self.0 << 1) & 0x40)
                | ((self.0 << 4) & 0x180)
                | ((self.0 << 3) & 0x20)) as u64,
            10,
        )
    }

    #[inline]
    pub const fn imm_w_c(self) -> u64 {
        (((self.0 >> 4) & 4) | ((self.0 << 1) & 0x40) | ((self.0 >> 7) & 0x38)) as u64
    }

    #[inline]
    pub const fn imm_d_c(self) -> u64 {
        (((self.0 << 1) & 0xc0) | ((self.0 >> 7) & 0x38)) as u64
    }

    #[inline]
    pub const fn imm_lwsp_c(self) -> u64 {
        (((self.0 >> 7) & 0x20) | ((self.0 >> 2) & 0x1c) | ((self.0 << 4) & 0xc0)) as u64
    }

    #[inline]
    pub const fn imm_ldsp_c(self) -> u64 {
        (((self.0 >> 7) & 0x20) | ((self.0 >> 2) & 0x18) | ((self.0 << 4) & 0x1c0)) as u64
    }

    #[inline]
    pub const fn imm_swsp_c(self) -> u64 {
        (((self.0 >> 7) & 0x3c) | ((self.0 >> 1) & 0xc0)) as u64
    }

    #[inline]
    pub const fn imm_sdsp_c(self) -> u64 {
        (((self.0 >> 7) & 0x38) | ((self.0 >> 1) & 0x1c0)) as u64
    }

    #[inline]
    pub const fn imm_byte_c(self) -> u64 {
        (((self.0 >> 6) & 1) | ((self.0 >> 4) & 2)) as u64
    }

    #[inline]
    pub const fn imm_half_c(self) -> u64 {
        ((self.0 >> 4) & 2) as u64
    }

    #[inline]
    pub const fn byte_len(self) -> u64 {
        if self.is_compressed() { 2 } else { 4 }
    }

    pub const fn store_info(self) -> Option<StoreInfo> {
        if self.is_compressed() {
            match (self.quadrant(), self.funct3_c()) {
                (QUADRANT0, FUNCT3C_SW) => Some(StoreInfo {
                    base: self.rs1_c(),
                    src: self.rs2_c(),
                    offset: self.imm_w_c() as i64,
                    len: 4,
                }),
                (QUADRANT0, FUNCT3C_SD) => Some(StoreInfo {
                    base: self.rs1_c(),
                    src: self.rs2_c(),
                    offset: self.imm_d_c() as i64,
                    len: 8,
                }),
                (QUADRANT2, FUNCT3C_SWSP) => Some(StoreInfo {
                    base: 2,
                    src: self.rs2_cr(),
                    offset: self.imm_swsp_c() as i64,
                    len: 4,
                }),
                (QUADRANT2, FUNCT3C_SDSP) => Some(StoreInfo {
                    base: 2,
                    src: self.rs2_cr(),
                    offset: self.imm_sdsp_c() as i64,
                    len: 8,
                }),
                _ => match (self.quadrant(), self.funct6_c()) {
                    (QUADRANT0, FUNCT6C_SB) => Some(StoreInfo{
                        base: self.rs1_c(),
                        src: self.rs2_c(),
                        offset: self.imm_byte_c() as i64,
                        len: 1
                    }),
                    (QUADRANT0, FUNCT6C_SH) if ((self.0 >> 6) & 1) == 0 => Some(StoreInfo {
                        base: self.rs1_c(),
                        src: self.rs2_c(),
                        offset: self.imm_half_c() as i64,
                        len: 2,
                    }),
                    _ => None
                },
            }
        } else if self.opcode() == OPCODE_STORE {
            let len = match self.funct3() {
                FUNCT3_SB => 1,
                FUNCT3_SH => 2,
                FUNCT3_SW => 4,
                FUNCT3_SD => 8,
                _ => return None,
            };
            Some(StoreInfo {
                base: self.rs1(),
                src: self.rs2(),
                offset: self.imm_s(),
                len,
            })
        } else {
            None
        }
    }

    #[inline]
    pub const fn opcode(self) -> u32 {
        self.0 & 0x7f
    }

    #[inline]
    pub const fn rd(self) -> usize {
        ((self.0 >> 7) & 0x1f) as usize
    }

    #[inline]
    pub const fn rs1(self) -> usize {
        ((self.0 >> 15) & 0x1f) as usize
    }

    #[inline]
    pub const fn rs2(self) -> usize {
        ((self.0 >> 20) & 0x1f) as usize
    }

    #[inline]
    pub const fn rs3(self) -> usize {
        ((self.0 >> 27) & 0x1f) as usize
    }

    #[inline]
    pub const fn fmt(self) -> u32 {
        (self.0 >> 25) & 0b11
    }

    #[inline]
    pub const fn funct3(self) -> u32 {
        (self.0 >> 12) & 0x7
    }

    #[inline]
    pub const fn rm(self) -> u32 {
        self.funct3()
    }

    #[inline]
    pub const fn funct5(self) -> u32 {
        (self.0 >> 27) & 0x1f
    }

    #[inline]
    pub const fn funct6(self) -> u32 {
        (self.0 >> 26) & 0x3f
    }

    #[inline]
    pub const fn funct7(self) -> u32 {
        (self.0 >> 25) & 0x7f
    }

    #[inline]
    pub const fn funct12(self) -> u32 {
        (self.0 >> 20) & 0xfff
    }

    #[inline]
    pub const fn shamt(self) -> u32 {
        (self.0 >> 20) & 0x3f
    }

    #[inline]
    pub const fn shamt_c(self) -> u32 {
        ((self.0 >> 7) & 0x20) | ((self.0 >> 2) & 0x1f)
    }

    #[inline]
    pub const fn imm_i(self) -> i64 {
        sext((self.0 >> 20) as u64, 12)
    }

    #[inline]
    pub const fn imm_s(self) -> i64 {
        let lo = (self.0 >> 7) & 0x1f;
        let hi = (self.0 >> 25) & 0x7f;
        sext(((hi << 5) | lo) as u64, 12)
    }

    #[inline]
    pub const fn imm_b(self) -> i64 {
        let b11 = (self.0 >> 7) & 0x1;
        let b4_1 = (self.0 >> 8) & 0xf;
        let b10_5 = (self.0 >> 25) & 0x3f;
        let b12 = (self.0 >> 31) & 0x1;
        let raw = (b12 << 12) | (b11 << 11) | (b10_5 << 5) | (b4_1 << 1);
        sext(raw as u64, 13)
    }

    #[inline]
    pub const fn imm_u(self) -> i64 {
        (self.0 & 0xffff_f000) as i32 as i64
    }

    #[inline]
    pub const fn imm_j(self) -> i64 {
        let b19_12 = (self.0 >> 12) & 0xff;
        let b11 = (self.0 >> 20) & 0x1;
        let b10_1 = (self.0 >> 21) & 0x3ff;
        let b20 = (self.0 >> 31) & 0x1;
        let raw = (b20 << 20) | (b19_12 << 12) | (b11 << 11) | (b10_1 << 1);
        sext(raw as u64, 21)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_jal_and_negative_immediates() {
        // j +0x50 (0x0500_006f)
        let j = Instr(0x0500_006f);
        assert_eq!(j.opcode(), OPCODE_JAL);
        assert_eq!(j.rd(), 0);
        assert_eq!(j.imm_j(), 0x50);

        // addi x1, x0, -1 (0xfff0_0093)
        let addi = Instr(0xfff0_0093);
        assert_eq!(addi.opcode(), OPCODE_OP_IMM);
        assert_eq!(addi.rd(), 1);
        assert_eq!(addi.imm_i(), -1);
    }

    #[test]
    fn decodes_store_info_for_32bit_and_compressed() {
        // sb x10, -4(x11)
        let sb = Instr(0xfea5_8e23);
        assert_eq!(
            sb.store_info(),
            Some(StoreInfo {
                base: 11,
                src: 10,
                offset: -4,
                len: 1,
            })
        );

        // c.sw x11, 4(x8) -> funct3=110, uimm[5:3]=0, rs1'=0(x8), uimm[2|6]=10, rs2'=3(x11), q=00
        let c_sw = Instr(0xc04c);
        assert_eq!(
            c_sw.store_info(),
            Some(StoreInfo {
                base: 8,
                src: 11,
                offset: 4,
                len: 4,
            })
        );

        // c.sd x11, 208(x10) (0xe96c)
        let c_sd = Instr(0xe96c);
        assert_eq!(
            c_sd.store_info(),
            Some(StoreInfo {
                base: 10,
                src: 11,
                offset: 208,
                len: 8,
            })
        );

        // c.swsp x1, 12(sp) -> funct3=110, uimm[5:2|7:6]=001100, rs2=1, q=10
        let c_swsp = Instr(0xc606);
        assert_eq!(
            c_swsp.store_info(),
            Some(StoreInfo {
                base: 2,
                src: 1,
                offset: 12,
                len: 4,
            })
        );

        // c.sdsp x8, 24(sp) -> funct3=111, uimm[5:3|8:6]=011000, rs2=8, q=10
        let c_sdsp = Instr(0xec22);
        assert_eq!(
            c_sdsp.store_info(),
            Some(StoreInfo {
                base: 2,
                src: 8,
                offset: 24,
                len: 8,
            })
        );

        // c.nop (0x0001) is not a store
        assert_eq!(Instr(0x0001).store_info(), None);
    }
}
