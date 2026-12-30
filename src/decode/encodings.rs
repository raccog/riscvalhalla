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
