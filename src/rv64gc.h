#pragma once

#include "common.h"
#include "elf.h"
#include "softfp.h"

#include <array>
#include <bitset>
#include <functional>
#include <cassert>
#include <map>
#include <memory>
#include <optional>
#include <string>
#include <unordered_set>
#include <vector>

constexpr u64 EXCEPTION_INSTR_MISALIGN = 0;
constexpr u64 EXCEPTION_INSTR_ACCESS = 1;
constexpr u64 EXCEPTION_ILLEGAL_INSTR = 2;
constexpr u64 EXCEPTION_BREAKPOINT = 3;
constexpr u64 EXCEPTION_LOAD_MISALIGN = 4;
constexpr u64 EXCEPTION_LOAD_ACCESS = 5;
constexpr u64 EXCEPTION_STORE_MISALIGN = 6;
constexpr u64 EXCEPTION_STORE_ACCESS = 7;
constexpr u64 EXCEPTION_U_ECALL = 8;
constexpr u64 EXCEPTION_S_ECALL = 9;
constexpr u64 EXCEPTION_M_ECALL = 11;
constexpr u64 EXCEPTION_INSTR_PAGE = 12;
constexpr u64 EXCEPTION_LOAD_PAGE = 13;
constexpr u64 EXCEPTION_STORE_PAGE = 15;
constexpr u64 EXCEPTION_DOUBLE_TRAP = 16;
// H's causes: an ECALL from VS-mode, the guest-page faults G-stage
// translation raises (stval/mtval the guest virtual address, htval/mtval2
// the guest physical one >> 2), and the virtual-instruction exception, which
// VS and VU take for what HS-mode could have done but the hypervisor has to
// see first.
constexpr u64 EXCEPTION_VS_ECALL = 10;
constexpr u64 EXCEPTION_INSTR_GUEST_PAGE = 20;
constexpr u64 EXCEPTION_LOAD_GUEST_PAGE = 21;
constexpr u64 EXCEPTION_VIRTUAL_INSTR = 22;
constexpr u64 EXCEPTION_STORE_GUEST_PAGE = 23;
// The software-check exception (Zicfiss/Zicfilp's cause), which Zimt raises
// for a tag mismatch with tval SWCHECK_TAG_MISMATCH.
constexpr u64 EXCEPTION_SOFTWARE_CHECK = 18;
constexpr u64 SWCHECK_TAG_MISMATCH = 4;

constexpr u32 OPCODE_LOAD = 0b0000011;
constexpr u32 OPCODE_LOAD_FP = 0b0000111;
constexpr u32 OPCODE_MISC_MEM = 0b0001111;
constexpr u32 OPCODE_OP_IMM = 0b0010011;
constexpr u32 OPCODE_AUIPC = 0b0010111;
constexpr u32 OPCODE_OP_IMM_32 = 0b0011011;
constexpr u32 OPCODE_STORE = 0b0100011;
constexpr u32 OPCODE_STORE_FP = 0b0100111;
constexpr u32 OPCODE_AMO = 0b0101111;
constexpr u32 OPCODE_OP = 0b0110011;
constexpr u32 OPCODE_LUI = 0b0110111;
constexpr u32 OPCODE_OP_32 = 0b0111011;
constexpr u32 OPCODE_MADD = 0b1000011;
constexpr u32 OPCODE_MSUB = 0b1000111;
constexpr u32 OPCODE_NMSUB = 0b1001011;
constexpr u32 OPCODE_NMADD = 0b1001111;
constexpr u32 OPCODE_OP_FP = 0b1010011;
constexpr u32 OPCODE_BRANCH = 0b1100011;
constexpr u32 OPCODE_JALR = 0b1100111;
constexpr u32 OPCODE_JAL = 0b1101111;
constexpr u32 OPCODE_SYSTEM = 0b1110011;
// V: the arithmetic and vset{i}vl{i}. Vector loads and stores share
// LOAD-FP and STORE-FP, at the widths F and D leave free (VWIDTH_*).
constexpr u32 OPCODE_OP_V = 0b1010111;

constexpr u32 FUNCT12_CLZ = 0x600;
constexpr u32 FUNCT12_CTZ = 0x601;
constexpr u32 FUNCT12_CPOP = 0x602;
constexpr u32 FUNCT12_SEXT_B = 0x604;
constexpr u32 FUNCT12_SEXT_H = 0x605;
constexpr u32 FUNCT12_ORC_B = 0x287;
constexpr u32 FUNCT12_REV8 = 0x6b8;
constexpr u32 FUNCT12_WRS_NTO = 0x0d;
constexpr u32 FUNCT12_WRS_STO = 0x1d;

constexpr u32 FUNCT7_OP = 0b0000000;
constexpr u32 FUNCT7_MULDIV = 0b0000001;
constexpr u32 FUNCT7_ADD_UW = 0b0000100;
constexpr u32 FUNCT7_MIN_MAX = 0b0000101;
constexpr u32 FUNCT7_SHADD = 0b0010000;
constexpr u32 FUNCT7_OP_ALT = 0b0100000;
constexpr u32 FUNCT7_SRLI = 0b0000000;
constexpr u32 FUNCT7_SRAI = 0b0100000;
constexpr u32 FUNCT7_ROTATE = 0b0110000;
constexpr u32 FUNCT7_BSET = 0b0010100;
constexpr u32 FUNCT7_BCLR_BEXT = 0b0100100;
constexpr u32 FUNCT7_BINV = 0b0110100;
constexpr u32 FUNCT7_SFENCE_VMA = 0b0001001;
constexpr u32 FUNCT7_SINVAL_VMA = 0b0001011;
constexpr u32 FUNCT7_SFENCE_W_INVAL_IR = 0b0001100;
constexpr u32 FUNCT7_HFENCE_VVMA = 0b0010001;
constexpr u32 FUNCT7_HFENCE_GVMA = 0b0110001;
constexpr u32 FUNCT7_HINVAL_VVMA = 0b0010011;
constexpr u32 FUNCT7_HINVAL_GVMA = 0b0110011;
constexpr u32 FUNCT7_ZICOND = 0b0000111;

constexpr u32 FUNCT6_SLLI = 0b000000;
constexpr u32 FUNCT6_SRLI = 0b000000;
constexpr u32 FUNCT6_SRAI = 0b010000;
constexpr u32 FUNCT6_RORI = 0b011000;
constexpr u32 FUNCT6_SLLI_UW = 0b000010;
constexpr u32 FUNCT6_SLLIW = 0b000000;
constexpr u32 FUNCT6_BSETI = 0b001010;
constexpr u32 FUNCT6_BCLRI_BEXTI = 0b010010;
constexpr u32 FUNCT6_BINVI = 0b011010;

constexpr u32 FUNCT5_LR = 0b00010;
constexpr u32 FUNCT5_SC = 0b00011;
constexpr u32 FUNCT5_SWAP = 0b00001;
constexpr u32 FUNCT5_ADD = 0b00000;
constexpr u32 FUNCT5_XOR = 0b00100;
constexpr u32 FUNCT5_AND = 0b01100;
constexpr u32 FUNCT5_OR = 0b01000;
constexpr u32 FUNCT5_MIN = 0b10000;
constexpr u32 FUNCT5_MAX = 0b10100;
constexpr u32 FUNCT5_MINU = 0b11000;
constexpr u32 FUNCT5_MAXU = 0b11100;

constexpr u32 FUNCT3_LB = 0b000;
constexpr u32 FUNCT3_LH = 0b001;
constexpr u32 FUNCT3_LW = 0b010;
constexpr u32 FUNCT3_LD = 0b011;
constexpr u32 FUNCT3_LBU = 0b100;
constexpr u32 FUNCT3_LHU = 0b101;
constexpr u32 FUNCT3_LWU = 0b110;

constexpr u32 FUNCT3_SB = 0b000;
constexpr u32 FUNCT3_SH = 0b001;
constexpr u32 FUNCT3_SW = 0b010;
constexpr u32 FUNCT3_SD = 0b011;

constexpr u32 FUNCT3_ADD = 0b000;
constexpr u32 FUNCT3_SUB = 0b000;
constexpr u32 FUNCT3_SLL = 0b001;
constexpr u32 FUNCT3_SLT = 0b010;
constexpr u32 FUNCT3_SLTU = 0b011;
constexpr u32 FUNCT3_XOR = 0b100;
constexpr u32 FUNCT3_SRL = 0b101;
constexpr u32 FUNCT3_SRA = 0b101;
constexpr u32 FUNCT3_OR = 0b110;
constexpr u32 FUNCT3_AND = 0b111;

constexpr u32 FUNCT3_MIN = 0b100;
constexpr u32 FUNCT3_MINU = 0b101;
constexpr u32 FUNCT3_MAX = 0b110;
constexpr u32 FUNCT3_MAXU = 0b111;

constexpr u32 FUNCT3_ANDN = 0b111;
constexpr u32 FUNCT3_ORN = 0b110;
constexpr u32 FUNCT3_XNOR = 0b100;

constexpr u32 FUNCT3_ROL = 0b001;
constexpr u32 FUNCT3_ROR = 0b101;

constexpr u32 FUNCT3_BSET = 0b001;
constexpr u32 FUNCT3_BCLR = 0b001;
constexpr u32 FUNCT3_BINV = 0b001;
constexpr u32 FUNCT3_BEXT = 0b101;

constexpr u32 FUNCT3_ADD_UW = 0b000;
constexpr u32 FUNCT3_ZEXT_H = 0b100;
constexpr u32 FUNCT3_SH1ADD = 0b010;
constexpr u32 FUNCT3_SH2ADD = 0b100;
constexpr u32 FUNCT3_SH3ADD = 0b110;

constexpr u32 FUNCT3_MUL = 0b000;
constexpr u32 FUNCT3_MULH = 0b001;
constexpr u32 FUNCT3_MULHU = 0b011;
constexpr u32 FUNCT3_MULHSU = 0b010;
constexpr u32 FUNCT3_DIV = 0b100;
constexpr u32 FUNCT3_DIVU = 0b101;
constexpr u32 FUNCT3_REM = 0b110;
constexpr u32 FUNCT3_REMU = 0b111;

constexpr u32 FUNCT3_MULW = 0b000;
constexpr u32 FUNCT3_DIVW = 0b100;
constexpr u32 FUNCT3_DIVUW = 0b101;
constexpr u32 FUNCT3_REMW = 0b110;
constexpr u32 FUNCT3_REMUW = 0b111;

constexpr u32 FUNCT3_ADDI = 0b000;
constexpr u32 FUNCT3_SLTI = 0b010;
constexpr u32 FUNCT3_SLTIU = 0b011;
constexpr u32 FUNCT3_XORI = 0b100;
constexpr u32 FUNCT3_ORI = 0b110;
constexpr u32 FUNCT3_ANDI = 0b111;
constexpr u32 FUNCT3_SLLI = 0b001;
constexpr u32 FUNCT3_SRLI_SRAI = 0b101;

constexpr u32 FUNCT3_ADDIW = 0b000;
constexpr u32 FUNCT3_SRLIW_SRAIW = 0b101;

constexpr u32 FUNCT3_ADDW = 0b000;
constexpr u32 FUNCT3_SUBW = 0b000;
constexpr u32 FUNCT3_SLLW = 0b001;
constexpr u32 FUNCT3_SRLW = 0b101;
constexpr u32 FUNCT3_SRAW = 0b101;

constexpr u32 FUNCT3_AMO_32 = 0b010;
constexpr u32 FUNCT3_AMO_64 = 0b011;

constexpr u32 FUNCT3_BEQ = 0b000;
constexpr u32 FUNCT3_BNE = 0b001;
constexpr u32 FUNCT3_BLT = 0b100;
constexpr u32 FUNCT3_BGE = 0b101;
constexpr u32 FUNCT3_BLTU = 0b110;
constexpr u32 FUNCT3_BGEU = 0b111;

constexpr u32 FUNCT3_CZERO_EQZ = 0b101;
constexpr u32 FUNCT3_CZERO_NEZ = 0b111;

// F, D and Zfhmin. LOAD-FP/STORE-FP pick the width with funct3; the R4-type
// fused ops and OP-FP pick the format with the two bits at 26:25 (funct7's
// low bits), leaving the operation in funct5. S and D decode everywhere; H
// only for Zfhmin's loads, stores, moves and conversions; Q not at all.
constexpr u32 FUNCT3_FLH = 0b001;
constexpr u32 FUNCT3_FLW = 0b010;
constexpr u32 FUNCT3_FLD = 0b011;
constexpr u32 FUNCT3_FSH = 0b001;
constexpr u32 FUNCT3_FSW = 0b010;
constexpr u32 FUNCT3_FSD = 0b011;
constexpr u32 FMT_S = 0b00;
constexpr u32 FMT_D = 0b01;
constexpr u32 FMT_H = 0b10;

// OP-FP's funct5. Those that round take their rounding mode from funct3; the
// rest use funct3 to choose among themselves. FCVT_FP converts between
// formats, naming the destination in fmt and the source in rs2.
constexpr u32 FUNCT5_FADD = 0b00000;
constexpr u32 FUNCT5_FSUB = 0b00001;
constexpr u32 FUNCT5_FMUL = 0b00010;
constexpr u32 FUNCT5_FDIV = 0b00011;
constexpr u32 FUNCT5_FSQRT = 0b01011;
constexpr u32 FUNCT5_FSGNJ = 0b00100;
constexpr u32 FUNCT5_FMINMAX = 0b00101;
constexpr u32 FUNCT5_FCVT_FP = 0b01000;
constexpr u32 FUNCT5_FCMP = 0b10100;
constexpr u32 FUNCT5_FCVT_INT_FP = 0b11000;
constexpr u32 FUNCT5_FCVT_FP_INT = 0b11010;
constexpr u32 FUNCT5_FMV_X_FCLASS = 0b11100;
constexpr u32 FUNCT5_FMV_FP_X = 0b11110;

constexpr u32 FUNCT3_FSGNJ = 0b000;
constexpr u32 FUNCT3_FSGNJN = 0b001;
constexpr u32 FUNCT3_FSGNJX = 0b010;
constexpr u32 FUNCT3_FMIN = 0b000;
constexpr u32 FUNCT3_FMAX = 0b001;
constexpr u32 FUNCT3_FLE = 0b000;
constexpr u32 FUNCT3_FLT = 0b001;
constexpr u32 FUNCT3_FEQ = 0b010;
constexpr u32 FUNCT3_FMV_X = 0b000;
constexpr u32 FUNCT3_FCLASS = 0b001;
constexpr u32 FUNCT3_FMV_FP_X = 0b000;

// The FCVT integer side, in rs2.
constexpr u32 RS2_FCVT_W = 0b00000;
constexpr u32 RS2_FCVT_WU = 0b00001;
constexpr u32 RS2_FCVT_L = 0b00010;
constexpr u32 RS2_FCVT_LU = 0b00011;

// Zfa, which fits into OP-FP's existing groups: FMINM/FMAXM and FLTQ/FLEQ
// take funct3 values FMINMAX and FCMP left free, FROUND/FROUNDNX and
// FCVTMOD.W.D take rs2 values the conversions left free (FCVTMOD's rm must
// be RTZ), and FLI is FMV.W.X/FMV.D.X with rs2 = 1 and rs1 indexing the
// constant table. FMVH.X.D and FMVP.D.X exist only on RV32.
constexpr u32 FUNCT3_FMINM = 0b010;
constexpr u32 FUNCT3_FMAXM = 0b011;
constexpr u32 FUNCT3_FLEQ = 0b100;
constexpr u32 FUNCT3_FLTQ = 0b101;
constexpr u32 RS2_FROUND = 0b00100;
constexpr u32 RS2_FROUNDNX = 0b00101;
constexpr u32 RS2_FCVTMOD_W = 0b01000;
constexpr u32 RS2_FLI = 0b00001;
constexpr u32 FUNCT3_FLI = 0b000;
constexpr u32 FUNCT3_FCVTMOD_RM = 0b001;

// The vector loads' and stores' width field (funct3 of LOAD-FP/STORE-FP),
// the element width of the data or, for an indexed access, of the indices.
// FLH/FLW/FLD hold 001, 010 and 011, which is how the two families share
// the opcodes.
constexpr u32 VWIDTH_8 = 0b000;
constexpr u32 VWIDTH_16 = 0b101;
constexpr u32 VWIDTH_32 = 0b110;
constexpr u32 VWIDTH_64 = 0b111;

// frm sits above fflags in fcsr. The rounding modes themselves are numbered
// in softfp.h.
constexpr unsigned FCSR_FRM_SHIFT = 5;
constexpr u64 FCSR_FFLAGS_MASK = 0x1f;

// MISC-MEM
constexpr u32 FUNCT3_FENCE = 0b000;
constexpr u32 FUNCT3_FENCE_I = 0b001;
// The CBO.* instructions: funct3 010 with rd = x0, the operation in the
// immediate and the address in rs1 with no offset.
constexpr u32 FUNCT3_CBO = 0b010;
constexpr u32 FUNCT12_CBO_INVAL = 0b000;
constexpr u32 FUNCT12_CBO_CLEAN = 0b001;
constexpr u32 FUNCT12_CBO_FLUSH = 0b010;
constexpr u32 FUNCT12_CBO_ZERO = 0b100;
// Zic64b: the block every CBO.* names is the 64 bytes around rs1. Stated
// again as CACHE_BLOCK_SIZE in the DUT yaml, cache_block_size_exp in
// sail.json and the riscv,cbo*-block-size properties in the device tree.
constexpr u64 CACHE_BLOCK_SIZE = 64;

constexpr u32 FUNCT12_ECALL = 0;
constexpr u32 FUNCT12_EBREAK = 1;
constexpr u32 FUNCT12_MRET = 0x302;
constexpr u32 FUNCT12_SRET = 0x102;
constexpr u32 FUNCT12_WFI = 0x105;

constexpr unsigned CSR_REGS = 4096;

constexpr u32 FUNCT3_CSRRW = 0b001;
constexpr u32 FUNCT3_CSRRS = 0b010;
constexpr u32 FUNCT3_CSRRC = 0b011;
constexpr u32 FUNCT3_CSRRWI = 0b101;
constexpr u32 FUNCT3_CSRRSI = 0b110;
constexpr u32 FUNCT3_CSRRCI = 0b111;

constexpr u16 QUADRANT0 = 0b00;
constexpr u16 QUADRANT1 = 0b01;
constexpr u16 QUADRANT2 = 0b10;

constexpr u16 FUNCT3C_ADDI4SPN = 0b000;
constexpr u16 FUNCT3C_FLD = 0b001;
constexpr u16 FUNCT3C_FSD = 0b101;
constexpr u16 FUNCT3C_LW = 0b010;
constexpr u16 FUNCT3C_LD = 0b011;
constexpr u16 FUNCT3C_SW = 0b110;
constexpr u16 FUNCT3C_SD = 0b111;

constexpr u16 FUNCT3C_ADDI = 0b000;
constexpr u16 FUNCT3C_ADDIW = 0b001;
constexpr u16 FUNCT3C_LI = 0b010;
constexpr u16 FUNCT3C_ADDI16SP = 0b011;
constexpr u16 FUNCT3C_LUI = 0b011;
constexpr u16 FUNCT3C_ALU = 0b100;
constexpr u16 FUNCT3C_J = 0b101;
constexpr u16 FUNCT3C_BEQZ = 0b110;
constexpr u16 FUNCT3C_BNEZ = 0b111;

constexpr u16 FUNCT3C_SLLI = 0b000;
constexpr u16 FUNCT3C_FLDSP = 0b001;
constexpr u16 FUNCT3C_FSDSP = 0b101;
constexpr u16 FUNCT3C_LWSP = 0b010;
constexpr u16 FUNCT3C_LDSP = 0b011;
constexpr u16 FUNCT3C_CR = 0b100;
constexpr u16 FUNCT3C_SWSP = 0b110;
constexpr u16 FUNCT3C_SDSP = 0b111;

constexpr u16 FUNCT2CB_SRLI = 0b00;
constexpr u16 FUNCT2CB_SRAI = 0b01;
constexpr u16 FUNCT2CB_ANDI = 0b10;

constexpr u16 FUNCT2C_SUB = 0b00;
constexpr u16 FUNCT2C_XOR = 0b01;
constexpr u16 FUNCT2C_OR = 0b10;
constexpr u16 FUNCT2C_AND = 0b11;
constexpr u16 FUNCT2C_SUBW = 0b00;
constexpr u16 FUNCT2C_ADDW = 0b01;

// Zcb. Its quadrant-0 loads and stores share funct3 0b100 and are told apart
// by bits 15:10, after which bit 6 splits C.LH from C.LHU and is reserved in
// C.SH (each halfword access encodes only offset[1]).
constexpr u16 FUNCT3C_ZCB = 0b100;
constexpr u16 FUNCT6C_LBU = 0b100000;
constexpr u16 FUNCT6C_LH = 0b100001;
constexpr u16 FUNCT6C_SB = 0b100010;
constexpr u16 FUNCT6C_SH = 0b100011;
// Its quadrant-1 ops fill the rest of the word-wide CA group beside
// C.SUBW/C.ADDW: funct2 0b10 is C.MUL, and 0b11 is the unary ops, which pick
// their operation with the rs2' field (bits 4:2) since they have no rs2.
constexpr u16 FUNCT2C_MUL = 0b10;
constexpr u16 FUNCT2C_UNARY = 0b11;
constexpr u16 UNARYC_ZEXT_B = 0b000;
constexpr u16 UNARYC_SEXT_B = 0b001;
constexpr u16 UNARYC_ZEXT_H = 0b010;
constexpr u16 UNARYC_SEXT_H = 0b011;
constexpr u16 UNARYC_ZEXT_W = 0b100;
constexpr u16 UNARYC_NOT = 0b101;

// Zimop's MOP.R.n and MOP.RR.n share OPCODE_SYSTEM/FUNCT3_MOP with no
// dedicated funct7 per instruction: n is scattered across funct7 bits 6, 5,
// 2, 1 (and, for MOP.R, rs2 bits 1:0 too), with funct7 bits 4:3 reserved at
// 0 and bit 0 selecting MOP.R (0) vs MOP.RR (1). MOP.R further requires rs2
// bits 4:2 fixed at 0b111 so the field can't be mistaken for a real operand.
constexpr u32 FUNCT3_MOP = 0b100;
constexpr u32 FUNCT7_HLSV_TOP = 0b0110;   // funct7[6:3] of HLV, HLVX and HSV
constexpr u32 FUNCT7_MOP_FIXED_MASK = 0b1011000;
constexpr u32 FUNCT7_MOP_FIXED_BITS = 0b1000000;
constexpr u32 FUNCT7_MOP_RR_BIT = 0b0000001;
constexpr u32 RS2_MOP_R_FIXED_MASK = 0b11100;
constexpr u32 RS2_MOP_R_FIXED_BITS = 0b11100;
// Zimt's instructions, in MOP.RR.0 (settag) and MOP.RR.1 (gentag, addtag,
// checktag), with rs2's top bit 0 and its low four bits an immediate.
constexpr u32 FUNCT7_MOP_RR0 = 0b1000001;
constexpr u32 FUNCT7_MOP_RR1 = 0b1000011;

constexpr u64 PRIV_U = 0b00;
constexpr u64 PRIV_S = 0b01;
constexpr u64 PRIV_M = 0b11;
// A mode as the counters' inhibit bits see it: a privilege, with this bit
// set for VS and VU (Csrs::mode).
constexpr u64 MODE_VIRT = 0b100;

// satp.MODE. Only Bare and Sv39 are supported; Sv48 and Sv57 are not, and
// writing either of them leaves satp untouched.
constexpr u64 SATP_MODE_SHIFT = 60;
constexpr u64 SATP_MODE_BARE = 0;
constexpr u64 SATP_MODE_SV39 = 8;
// satp.PPN is bits 43:0 and ASID 59:44, all 16 of its bits writable
// (ASIDLEN 16, the most Sv39 allows): Linux takes up its ASID allocator only
// when there are more ASIDs than harts to hand them to.
constexpr u64 SATP_PPN_MASK = 0xfffffffffffull;
constexpr unsigned SATP_ASID_SHIFT = 44;
constexpr u64 SATP_ASID_MASK = 0xffff;

// Floating Point CSRs
constexpr unsigned FFLAGS = 0x001;
constexpr unsigned FRM = 0x002;
constexpr unsigned FCSR = 0x003;
// Vector CSRs. vxsat and vxrm are fields of vcsr, as fflags and frm are of
// fcsr; vl, vtype and vlenb are read-only, and only vset{i}vl{i} (and a
// fault-only-first load trimming vl) change the first two.
constexpr unsigned VSTART = 0x008;
constexpr unsigned VXSAT = 0x009;
constexpr unsigned VXRM = 0x00a;
constexpr unsigned VCSR = 0x00f;
constexpr unsigned VL = 0xc20;
constexpr unsigned VTYPE = 0xc21;
constexpr unsigned VLENB = 0xc22;
// The vector unit's shape: VLEN 128 (Zvl128b, what V requires) and ELEN 64
// (Zve64d). VLMAX is at most VLEN at SEW 8 and LMUL 8, so vstart needs 7
// bits, all of them writable.
constexpr unsigned VLEN = 128;
constexpr unsigned VLEN_BYTES = VLEN / 8;
constexpr unsigned ELEN = 64;
constexpr u64 VSTART_MASK = VLEN - 1;
// vtype: vill in the top bit, the rest reserved above vma.
constexpr u64 VTYPE_VILL = 1ull << 63;
constexpr unsigned VTYPE_VMA_SHIFT = 7;
constexpr unsigned VTYPE_VTA_SHIFT = 6;
constexpr unsigned VTYPE_VSEW_SHIFT = 3;
constexpr u64 VTYPE_RESERVED = ~0ull << 8;
constexpr unsigned VCSR_VXRM_SHIFT = 1;
// The fixed-point rounding modes vxrm names.
constexpr unsigned VXRM_RNU = 0;
constexpr unsigned VXRM_RNE = 1;
constexpr unsigned VXRM_RDN = 2;
constexpr unsigned VXRM_ROD = 3;
// Unprivileged Counter/Timers
constexpr unsigned CYCLE = 0xc00;
constexpr unsigned TIME = 0xc01;
constexpr unsigned INSTRET = 0xc02;
// Supervisor Trap Setup
constexpr unsigned SSTATUS = 0x100;
constexpr unsigned SIE = 0x104;
constexpr unsigned STVEC = 0x105;
constexpr unsigned SCOUNTEREN = 0x106;
// Supervisor Configuration
constexpr unsigned SENVCFG = 0x10a;
// Ssstateen. sstateenN is the low half of mstateenN as S-mode sees it.
constexpr unsigned SSTATEEN0 = 0x10c;
constexpr unsigned SSTATEEN3 = 0x10f;
// Supervisor Trap Handling
constexpr unsigned SSCRATCH = 0x140;
constexpr unsigned SEPC = 0x141;
constexpr unsigned SCAUSE = 0x142;
constexpr unsigned STVAL = 0x143;
constexpr unsigned SIP = 0x144;
// Supervisor Timer Compare (Sstc)
constexpr unsigned STIMECMP = 0x14d;
// Supervisor Protection and Translation
constexpr unsigned SATP = 0x180;

// Hypervisor (H). HS-mode reaches these and the VS CSRs below; from VS or VU
// any access HS-mode could make is a virtual-instruction exception instead.
constexpr unsigned HSTATUS = 0x600;
constexpr unsigned HEDELEG = 0x602;
constexpr unsigned HIDELEG = 0x603;
constexpr unsigned HIE = 0x604;
constexpr unsigned HTIMEDELTA = 0x605;
constexpr unsigned HCOUNTEREN = 0x606;
constexpr unsigned HGEIE = 0x607;
constexpr unsigned HENVCFG = 0x60a;
constexpr unsigned HSTATEEN0 = 0x60c;
constexpr unsigned HSTATEEN3 = 0x60f;
constexpr unsigned HTVAL = 0x643;
constexpr unsigned HIP = 0x644;
constexpr unsigned HVIP = 0x645;
constexpr unsigned HTINST = 0x64a;
constexpr unsigned HGATP = 0x680;
constexpr unsigned HGEIP = 0xe12;
// The VS CSRs: VS-mode's own copies of the supervisor CSRs. An access to
// one of those from VS-mode lands on its copy here (Csrs::virtualAlias),
// and the hardware reads the copies whenever V = 1 -- vsatp for the
// VS-stage walk, vstvec for a trap taken in VS-mode, and so on.
constexpr unsigned VSSTATUS = 0x200;
constexpr unsigned VSIE = 0x204;
constexpr unsigned VSTVEC = 0x205;
constexpr unsigned VSSCRATCH = 0x240;
constexpr unsigned VSEPC = 0x241;
constexpr unsigned VSCAUSE = 0x242;
constexpr unsigned VSTVAL = 0x243;
constexpr unsigned VSIP = 0x244;
constexpr unsigned VSTIMECMP = 0x24d;
constexpr unsigned VSATP = 0x280;
// What a trap into M-mode adds with H: the guest physical address of a
// guest-page fault, and the (transformed) trapping instruction.
constexpr unsigned MTINST = 0x34a;
constexpr unsigned MTVAL2 = 0x34b;

// hstatus. VSXL (33:32) is read-only 2, VS-mode being 64-bit only; VSBE is
// read-only zero, and so is VGEIN with no guest external interrupts
// (GEILEN 0). SPV and SPVP are what SRET returns to, and GVA says the trap
// just taken wrote a guest virtual address to stval. HU lets U-mode run the
// hypervisor loads and stores. HUPMM is Ssnpm's pointer masking for those
// loads and stores when U-mode makes them.
constexpr u64 HSTATUS_GVA = 1ull << 6;
constexpr u64 HSTATUS_SPV = 1ull << 7;
constexpr u64 HSTATUS_SPVP = 1ull << 8;
constexpr u64 HSTATUS_HU = 1ull << 9;
constexpr u64 HSTATUS_VTVM = 1ull << 20;
constexpr u64 HSTATUS_VTW = 1ull << 21;
constexpr u64 HSTATUS_VTSR = 1ull << 22;
constexpr unsigned HSTATUS_HUPMM_SHIFT = 48;
constexpr u64 HSTATUS_HUPMM_MASK = 3ull << HSTATUS_HUPMM_SHIFT;
constexpr u64 HSTATUS_VSXL_64 = 2ull << 32;
constexpr u64 HSTATUS_WRITABLE = HSTATUS_GVA | HSTATUS_SPV | HSTATUS_SPVP | HSTATUS_HU
                                 | HSTATUS_VTVM | HSTATUS_VTW | HSTATUS_VTSR | HSTATUS_HUPMM_MASK;

// hgatp. Sv39x4 is Sv39 with a root table four times the size, so a guest
// physical address has 41 bits and the root page number's low two bits are
// zero. VMID is 14 bits, the most RV64 allows. Bare and Sv39x4 are the only
// modes; a write of any other keeps the old mode.
constexpr u64 HGATP_MODE_SV39X4 = 8;
constexpr unsigned HGATP_VMID_SHIFT = 44;
constexpr u64 HGATP_VMID_MASK = 0x3fff;
constexpr u64 HGATP_PPN_MASK = 0xfffffffffffull & ~3ull;
constexpr unsigned GPA_BITS = 41;
// The pseudoinstruction htinst/mtinst names for a guest-page fault raised by
// a VS-stage page-table read: an RV64 load, as the spec encodes implicit
// accesses (0x3020 would be a write, and the walk never writes a PTE).
constexpr u64 TINST_VS_PT_READ = 0x3000;

// Machine Memory Protection. 16 entries, as Spike and the RVA23 sail config
// have (OpenSBI probes for however many there are), at G = 0: every region
// is a multiple of 4 bytes and NA4 is selectable. On RV64 only the even pmpcfg exist, each holding
// eight entries' configuration bytes, so 16 entries need pmpcfg0 and 2.
constexpr unsigned PMPCFG0 = 0x3a0;
constexpr unsigned PMPCFG2 = 0x3a2;
constexpr unsigned PMPADDR0 = 0x3b0;
constexpr unsigned PMP_ENTRIES = 16;
// pmpaddr holds bits 55:2 of a 56-bit physical address.
constexpr u64 PMPADDR_MASK = (1ull << 54) - 1;
constexpr unsigned PMP_SHIFT = 2;
// One entry's configuration byte. Bits 6:5 are reserved and read zero.
constexpr u8 PMP_R = 1u << 0;
constexpr u8 PMP_W = 1u << 1;
constexpr u8 PMP_X = 1u << 2;
constexpr unsigned PMP_A_SHIFT = 3;
constexpr u8 PMP_A_MASK = 3u << PMP_A_SHIFT;
constexpr u8 PMP_L = 1u << 7;
constexpr u8 PMP_CFG_WRITABLE = PMP_L | PMP_A_MASK | PMP_X | PMP_W | PMP_R;
constexpr u8 PMP_A_OFF = 0;
constexpr u8 PMP_A_TOR = 1;
constexpr u8 PMP_A_NA4 = 2;
constexpr u8 PMP_A_NAPOT = 3;

// Machine Information Registers
constexpr unsigned MVENDORID = 0xf11;
constexpr unsigned MARCHID = 0xf12;
constexpr unsigned MIMPID = 0xf13;
constexpr unsigned MHARTID = 0xf14;
constexpr unsigned MCONFIGPTR = 0xf15;
// Machine Trap Setup
constexpr unsigned MSTATUS = 0x300;
// The mstatus fields address translation reads. SUM lets S-mode reach a U page
// for a load or store but never a fetch; MXR makes an execute-only page
// readable; MPRV runs loads and stores at MPP's privilege rather than the
// current one.
constexpr u64 MSTATUS_MPRV = 1ull << 17;
// Timeout Wait: WFI from S-mode traps rather than waiting.
constexpr u64 MSTATUS_TW = 1ull << 21;
constexpr u64 MSTATUS_SUM = 1ull << 18;
constexpr u64 MSTATUS_MXR = 1ull << 19;
constexpr unsigned MSTATUS_MPP_SHIFT = 11;
constexpr u64 MSTATUS_MPP_MASK = 0b11;
// mstatus.FS is the floating-point unit's state: Off, Initial, Clean or Dirty.
// Off is what a hart without an FPU reports permanently, and it makes every FP
// instruction and every fflags/frm/fcsr access trap; any other value enables
// them. The rest of the encoding only matters to software deciding whether the
// register file is worth saving, so nothing here distinguishes Initial from
// Clean -- an FP write goes straight to Dirty either way.
constexpr unsigned MSTATUS_VS_SHIFT = 9;
constexpr unsigned MSTATUS_FS_SHIFT = 13;
constexpr u64 MSTATUS_FS_MASK = 0b11;
constexpr u64 MSTATUS_FS_OFF = 0;
constexpr u64 MSTATUS_FS_INITIAL = 1;
constexpr u64 MSTATUS_FS_CLEAN = 2;
constexpr u64 MSTATUS_FS_DIRTY = 3;
// mstatus.VS is the same for the vector unit, with the same four values;
// Off makes every vector instruction and vector CSR access illegal.
// SD summarizes the extension state fields: read-only 1 while any of them is
// Dirty. FS and VS are the ones this hart has -- XS is read-only zero -- so
// SD is FS == Dirty or VS == Dirty.
constexpr u64 MSTATUS_SD = 1ull << 63;
// H: MPV is the V an MRET returns to, as MPP is the privilege, and GVA says
// the trap into M-mode wrote a guest virtual address to mtval.
constexpr u64 MSTATUS_GVA = 1ull << 38;
constexpr u64 MSTATUS_MPV = 1ull << 39;
// The fields both mstatus and vsstatus hold, at the same places.
constexpr u64 MSTATUS_SIE = 1ull << 1;
constexpr u64 MSTATUS_MIE = 1ull << 3;
constexpr u64 MSTATUS_SPIE = 1ull << 5;
constexpr u64 MSTATUS_MPIE = 1ull << 7;
constexpr u64 MSTATUS_SPP = 1ull << 8;
constexpr u64 MSTATUS_TVM = 1ull << 20;
constexpr u64 MSTATUS_TSR = 1ull << 22;
constexpr unsigned MISA = 0x301;
constexpr unsigned MEDELEG = 0x302;
constexpr unsigned MIDELEG = 0x303;
constexpr unsigned MIE = 0x304;
constexpr unsigned MTVEC = 0x305;
constexpr unsigned MCOUNTEREN = 0x306;
// mcounteren.TM gates the time CSR below M and, with Sstc, stimecmp in S-mode.
constexpr u64 MCOUNTEREN_TM = 1ull << 1;
// Machine Trap Handling
constexpr unsigned MSCRATCH = 0x340;
constexpr unsigned MEPC = 0x341;
constexpr unsigned MCAUSE = 0x342;
constexpr unsigned MTVAL = 0x343;
constexpr unsigned MIP = 0x344;
// The mip bits a CLINT drives. Both are read-only to a CSR write (they are
// outside MIP's write mask): software raises MSIP by storing to the CLINT's
// msip register and clears MTIP by moving mtimecmp, never through the CSR.
constexpr u64 MIP_MSIP = 1ull << 3;
constexpr u64 MIP_MTIP = 1ull << 7;
// The external interrupt bits a PLIC drives. MEIP is read-only, like the two
// above. SEIP is not: see Csrs::seipLine.
constexpr u64 MIP_SSIP = 1ull << 1;
// STIP has two lives. With menvcfg.STCE clear it is a plain bit M-mode
// software writes (how an SBI forwards its own timer to S-mode); with STCE
// set it is Sstc's comparison time >= stimecmp, and writes cannot reach it.
// See Csrs::mip.
constexpr u64 MIP_STIP = 1ull << 5;
constexpr u64 MIP_SEIP = 1ull << 9;
constexpr u64 MIP_MEIP = 1ull << 11;
// Sscofpmf's local counter-overflow interrupt. Software-writable in mip (and
// in sip once delegated), so a handler clears it there itself.
constexpr u64 MIP_LCOFIP = 1ull << 13;
// H's interrupts. VSSIP, VSTIP and VSEIP are VS-mode's software, timer and
// external interrupts, which hideleg can hand on to VS-mode, where they read
// one bit lower (as SSIP, STIP, SEIP). SGEIP is the guest external interrupt
// summary, always zero here with no guest interrupt files (GEILEN 0). All
// four are delegated to HS-mode for good: mideleg holds them at one.
constexpr u64 MIP_VSSIP = 1ull << 2;
constexpr u64 MIP_VSTIP = 1ull << 6;
constexpr u64 MIP_VSEIP = 1ull << 10;
constexpr u64 MIP_SGEIP = 1ull << 12;
constexpr u64 MIP_VS_MASK = MIP_VSSIP | MIP_VSTIP | MIP_VSEIP;
constexpr u64 MIP_HS_MASK = MIP_VS_MASK | MIP_SGEIP;
// Machine Configuration
constexpr unsigned MENVCFG = 0x30a;
constexpr unsigned MSECCFG = 0x747;
// STimecmp Enable: lets S-mode reach stimecmp and makes it drive mip.STIP.
// henvcfg's, at the same place, does the same for VS-mode and vstimecmp.
constexpr u64 MENVCFG_STCE = 1ull << 63;
// Svpbmt's enable. While it is clear, a leaf PTE's PBMT field is reserved and
// faults like the bits around it. menvcfg's governs the HS-level walk and
// the G-stage, henvcfg's the VS-stage.
constexpr u64 MENVCFG_PBMTE = 1ull << 62;
constexpr u64 ENVCFG_FIOM = 1ull << 0;
// Cache-block enables, in both menvcfg and senvcfg, gating each CBO.* below
// the mode that owns the register. Zicbom's CBIE says what CBO.INVAL does:
// trap (0b00), flush (0b01) or invalidate (0b11); 0b10 is reserved and is
// written as 0b00, as sail's xenvcfg_cbie ClearPermissions setting does.
// CBCFE enables CBO.CLEAN and CBO.FLUSH, and Zicboz's CBZE CBO.ZERO.
constexpr unsigned ENVCFG_CBIE_SHIFT = 4;
constexpr u64 ENVCFG_CBIE_MASK = 3ull << ENVCFG_CBIE_SHIFT;
constexpr u64 ENVCFG_CBIE_ILLEGAL = 0b00;
constexpr u64 ENVCFG_CBIE_RESERVED = 0b10;
constexpr u64 ENVCFG_CBCFE = 1ull << 6;
constexpr u64 ENVCFG_CBZE = 1ull << 7;
// Pointer masking. PMM (bits 33:32) sets how many upper bits of a data
// address the next mode down ignores -- none (0b00), 7 (0b10) or 16 (0b11):
// senvcfg's for U (Ssnpm), henvcfg's for VS, menvcfg's for S/HS (Smnpm),
// and mseccfg's, at the same bits, for M itself (Smmpm). 0b01 is reserved,
// and a write of it keeps the field's old value, as sail's legalizer does.
constexpr unsigned ENVCFG_PMM_SHIFT = 32;
constexpr u64 ENVCFG_PMM_MASK = 3ull << ENVCFG_PMM_SHIFT;
constexpr u64 ENVCFG_PMM_RESERVED = 0b01;
constexpr u64 ENVCFG_PMM_PMLEN7 = 0b10;
constexpr u64 ENVCFG_PMM_PMLEN16 = 0b11;
// Zimt (the RISC-V memory-tagging draft, optional: Hart::enableZimt).
// MT_MODE (bits 35:34) enables tagging for the next mode down: 0b10 with
// 4-bit tags; 0b11 (7-bit tags) is not implemented and 0b01 is reserved,
// so a write of either keeps the old field. Only senvcfg's is implemented
// (U-mode), and only while pointer masking is on (senvcfg.PMM).
constexpr unsigned ENVCFG_MT_SHIFT = 34;
constexpr u64 ENVCFG_MT_MASK = 3ull << ENVCFG_MT_SHIFT;
constexpr u64 ENVCFG_MT_TAG4 = 0b10;
constexpr u64 ENVCFG_CBO_WRITABLE =
    ENVCFG_FIOM | ENVCFG_CBIE_MASK | ENVCFG_CBCFE | ENVCFG_CBZE;
constexpr u64 ENVCFG_SENVCFG_WRITABLE = ENVCFG_CBO_WRITABLE | ENVCFG_PMM_MASK;
constexpr u64 MENVCFG_WRITABLE =
    MENVCFG_STCE | MENVCFG_PBMTE | ENVCFG_CBO_WRITABLE | ENVCFG_PMM_MASK;
// mseccfg holds only Smmpm's PMM: Smepmp, Zkr and Zicfilp are absent.
constexpr u64 MSECCFG_WRITABLE = ENVCFG_PMM_MASK;
// henvcfg is VS-mode's menvcfg: the same cache-block enables, STCE and PBMTE
// (each writable only while menvcfg's is set, as Spike has it), and PMM,
// which with Ssnpm masks VS-mode's data addresses.
constexpr u64 HENVCFG_WRITABLE = MENVCFG_WRITABLE;
// Smstateen. mstateenN's SE bit lets the modes below M reach sstateenN, and
// mstateen0's ENVCFG lets them reach senvcfg. Every other bit gates state
// this hart lacks (Zcmt's jvt, the AIA, Sdtrig's scontext, Ssqosid, Ssctr;
// FCSR only matters under Zfinx) or custom state (C), so is read-only zero,
// as sail.json's C_readonly_zero has it. That leaves SE1-3 nothing to
// enable -- sstateen1-3 hold no bits -- so they are read-only zero as well
// (sail's legalize_mstateen1-3), and sstateen1-3 trap below M for good.
constexpr unsigned MSTATEEN0 = 0x30c;
constexpr unsigned MSTATEEN3 = 0x30f;
constexpr u64 STATEEN_SE = 1ull << 63;
constexpr u64 MSTATEEN0_ENVCFG = 1ull << 62;
constexpr u64 MSTATEEN0_WRITABLE = STATEEN_SE | MSTATEEN0_ENVCFG;
// mstateen0.C, the custom-state gate. The draft leaves its own MT bit
// unplaced and its CSRs unnumbered, so Zimt's CSRs take custom S-mode
// addresses and this gate, writable only with Zimt enabled.
constexpr u64 STATEEN0_C = 1ull << 0;
// Zimt's and Svatag's U-mode CSRs: svittu, the base of U-mode's virtually
// indexed tag table (4 KiB aligned), and the gentag exclusion mask, of
// which only bits 15:0 exist with 4-bit tags (the high half is zero).
constexpr unsigned SVITTU = 0x5c0;
constexpr unsigned SENVMTAGEXCLUDE0 = 0x5c1;
constexpr unsigned SENVMTAGEXCLUDE1 = 0x5c2;
// S-mode's (menvcfg.MT_MODE): svitts, the base of S-mode's tag table (same
// gate), and M's exclusion mask for S-mode's gentag, at custom M-mode
// addresses.
constexpr unsigned SVITTS = 0x5c3;
constexpr unsigned MENVMTAGEXCLUDE0 = 0x7c0;
constexpr unsigned MENVMTAGEXCLUDE1 = 0x7c1;
// Not the draft's: mtagcfg, riscvalhalla's own M-mode control. Its bit 0,
// STCMA, makes an untagged pointer -- tag bits equal to what masking
// extends the address with: 0xF for a kernel address under Sv39, 0 under
// Bare -- match any memory tag on S-mode's checked accesses: Arm MTE's
// TCR_EL1.TCMA1 and TCMA0, which Linux's hardware-tag KASAN relies on for
// its native kernel pointers. Reset clears it.
constexpr unsigned MTAGCFG = 0x7c2;
constexpr u64 MTAGCFG_STCMA = 1;
// Bit 1, STCD: S-mode's tag checks off, its tag instructions still working
// (Arm's SCTLR_EL1.TCF = None), so the firmware can let a kernel turn its
// checks off after a report and on again, as arm64's KASAN does.
constexpr u64 MTAGCFG_STCD = 2;
// Debug/Trace Registers
constexpr unsigned TSELECT = 0x7a0;
constexpr unsigned TDATA1 = 0x7a1;
constexpr unsigned TDATA2 = 0x7a2;
// Machine Counter/Timers
constexpr unsigned MCYCLE = 0xb00;
constexpr unsigned MINSTRET = 0xb02;
// Machine Counter Setup
constexpr unsigned MCOUNTINHIBIT = 0x320;
// mhpmevent3..31 are contiguous from 0x323, and the privileged spec makes
// all 29 mandatory; the arch-test boot code writes every one of them.
constexpr unsigned MHPMEVENT3 = 0x323;
constexpr unsigned MHPMEVENT31 = 0x33f;
// Zihpm's counters. All 29 are 64-bit and writable; what they count is up to
// their event register.
constexpr unsigned MHPMCOUNTER3 = 0xb03;
constexpr unsigned MHPMCOUNTER31 = 0xb1f;
constexpr unsigned HPMCOUNTER3 = 0xc03;
constexpr unsigned HPMCOUNTER31 = 0xc1f;
// Sscofpmf's fields of mhpmeventN. OF is set when the counter wraps and
// raises LCOFI only on its 0 -> 1 edge; the xINH bits stop the counter while
// the hart is in that mode. VSINH and VUINH (59, 58) are read-only zero
// without H.
constexpr u64 MHPMEVENT_OF = 1ull << 63;
constexpr u64 MHPMEVENT_MINH = 1ull << 62;
constexpr u64 MHPMEVENT_SINH = 1ull << 61;
constexpr u64 MHPMEVENT_UINH = 1ull << 60;
constexpr u64 MHPMEVENT_VSINH = 1ull << 59;
constexpr u64 MHPMEVENT_VUINH = 1ull << 58;
// The event selector is bits 31:0, as sail keeps it: any value is held, and
// those below that name an event count it; the rest count nothing.
constexpr u64 MHPMEVENT_EVENT = 0xffffffff;
constexpr u64 MHPMEVENT_WRITABLE = MHPMEVENT_OF | MHPMEVENT_MINH | MHPMEVENT_SINH
                                   | MHPMEVENT_UINH | MHPMEVENT_VSINH | MHPMEVENT_VUINH
                                   | MHPMEVENT_EVENT;
// The events: the same numbers as the SBI PMU's hardware events, so the
// device tree's riscv,event-to-mhpmevent map is the identity. Zero is "no
// event", as the spec reserves it.
constexpr u64 HPM_EVENT_CYCLES = 1;
constexpr u64 HPM_EVENT_INSTRET = 2;
// Sscofpmf: S-mode's read-only view of the OF bits, bit N for mhpmeventN,
// each masked by mcounteren below M.
constexpr unsigned SCOUNTOVF = 0xda0;
// Every counter is implemented, so every bit of mcounteren and scounteren is
// writable (Sscounterenw needs scounteren's for each counter that exists),
// and every bit of mcountinhibit but TM's: time is not a counter the hart
// can stop.
constexpr u64 COUNTEREN_IMPLEMENTED = 0xffffffff;
constexpr u64 COUNTINHIBIT_IMPLEMENTED = 0xfffffffd;
// Exceptions M-mode may hand to S-mode, as sail.json's medeleg
// delegatable_bits has them: not ECALL from M (11), nor reserved causes.
// With H, M-mode may also hand HS-mode the ECALL from VS-mode, the guest-page
// faults and the virtual-instruction exception.
constexpr u64 MEDELEG_DELEGATABLE = 0xcb3ff | (1ull << EXCEPTION_VS_ECALL)
                                    | (0xfull << EXCEPTION_INSTR_GUEST_PAGE);
// What HS-mode may hand on to VS-mode: all of that but the ECALLs from HS
// and VS (and M) and H's own causes, which only a hypervisor can handle.
constexpr u64 HEDELEG_DELEGATABLE = MEDELEG_DELEGATABLE
    & ~((1ull << EXCEPTION_S_ECALL) | (1ull << EXCEPTION_VS_ECALL) | (1ull << EXCEPTION_M_ECALL)
        | (0xfull << EXCEPTION_INSTR_GUEST_PAGE));

constexpr unsigned LEVELS = 3;
constexpr unsigned PTESIZE = 8;
constexpr unsigned PGSIZE = 4096;

// A PTE's PPN occupies bits 53:10 -- the same 44-bit width as satp.PPN,
// since both name a 56-bit physical address in 4 KiB units.
constexpr unsigned PTE_PPN_SHIFT = 10;
constexpr u64 PTE_PPN_MASK = 0xfffffffffffull;  // 44 bits, post-shift

// A page holds PGSIZE/PTESIZE = 512 entries, so each level indexes 9 bits.
constexpr unsigned VPN_BITS = 9;
constexpr unsigned PAGE_SHIFT = 12;
constexpr u64 VPN_MASK = (1ull << VPN_BITS) - 1;

// Sv39 PTE flags.
constexpr u64 PTE_V = 1ull << 0;
constexpr u64 PTE_R = 1ull << 1;
constexpr u64 PTE_W = 1ull << 2;
constexpr u64 PTE_X = 1ull << 3;
constexpr u64 PTE_U = 1ull << 4;
constexpr u64 PTE_G = 1ull << 5;
constexpr u64 PTE_A = 1ull << 6;
constexpr u64 PTE_D = 1ull << 7;

// Bits 60:54 are reserved for future standard use, so a PTE setting any of
// them faults.
constexpr u64 PTE_RESERVED_MASK = 0x1fc0000000000000ull;
// Svnapot's N, bit 63: the leaf is one of 16 contiguous 4 KiB PTEs mapping a
// naturally aligned 64 KiB range, and PPN[3:0] holds the size encoding (0b1000
// for 64 KiB, the only one defined) in place of the address bits, which come
// from the virtual address instead. N is reserved on a non-leaf PTE and on a
// leaf above level 0, and every other PPN[3:0] encoding is reserved; each
// faults rather than being a hint this hart may ignore.
constexpr u64 PTE_N = 1ull << 63;
// Zimt's MTAG: a leaf with it (and not X) is a tagged-data page, one with it
// and X a tag-check-exempt code page. The draft leaves the bit unplaced; it
// is RSW's bit 9 here, which every other implementation (Spike, sail)
// ignores rather than faulting on, and which matters only with Zimt on.
constexpr u64 PTE_MTAG = 1ull << 9;
constexpr u64 PTE_NAPOT_PPN_MASK = 0xf;   // the PPN bits that hold the size
constexpr u64 PTE_NAPOT_64K = 0x8;        // ...and their value for 64 KiB
// Svpbmt's page-based memory type, bits 62:61: PMA (0), NC (1) or IO (2), with
// 3 reserved. It is reserved outright on a non-leaf PTE and on any PTE while
// menvcfg.PBMTE is clear. With one hart and no caches, NC and IO behave just
// as PMA does -- the spec lets a hart without those attributes do that, since
// their only promise is ordering and non-caching this hart already gives.
constexpr unsigned PTE_PBMT_SHIFT = 61;
constexpr u64 PTE_PBMT_MASK = 3ull << PTE_PBMT_SHIFT;
constexpr u64 PTE_PBMT_RESERVED = 3ull << PTE_PBMT_SHIFT;

// MISA includes 1 at bit 63 and bits set for A, B, C, D, F, H, I, M, S, U and V
constexpr u64 MISA_64 = 2ull << 62;
constexpr u64 MISA_A = 1;
constexpr u64 MISA_B = 1ull << 1;
constexpr u64 MISA_C = 1ull << 2;
constexpr u64 MISA_D = 1ull << 3;
constexpr u64 MISA_F = 1ull << 5;
constexpr u64 MISA_H = 1ull << 7;
constexpr u64 MISA_I = 1ull << 8;
constexpr u64 MISA_M = 1ull << 12;
constexpr u64 MISA_S = 1ull << 18;
constexpr u64 MISA_U = 1ull << 20;
constexpr u64 MISA_V = 1ull << 21;
constexpr u64 MISA_VAL = MISA_64 | MISA_A | MISA_B | MISA_C | MISA_D | MISA_F | MISA_H | MISA_I | MISA_M
                         | MISA_S | MISA_U | MISA_V;

template <unsigned bits>
i64 sext(u64 value) {
    assert(bits < 64);
    i64 shift = 64 - bits;
    return (static_cast<i64>(value) << shift) >> shift;
}

enum class Access { Fetch, Load, Store };

struct Exception {
    u64 code;
    u64 val;
    bool interrupt;
    // What a trap into HS or M writes to htval/mtval2 and htinst/mtinst:
    // the guest physical address >> 2 of a guest-page fault, and the
    // pseudoinstruction for one raised by a VS-stage page-table read. Zero
    // for everything else.
    u64 tval2 = 0;
    u64 tinst = 0;

    Exception(u64 code, u64 val, bool interrupt = false);
    // The same fault, naming another address: what a fault caught below an
    // access becomes once it is the access's.
    Exception at(u64 newVal) const {
        Exception e = *this;
        e.val = newVal;
        return e;
    }
};

// Whether this build can make commit records (src/commit.h): the debug and
// cosim builds define RVH_COMMIT_LOG, the release and PGO builds do not,
// and in them every recording hook below compiles away. The hooks cost the
// release boot about 2% even when nothing records.
#ifdef RVH_COMMIT_LOG
constexpr bool COMMIT_RECORDING = true;
#else
constexpr bool COMMIT_RECORDING = false;
#endif

// What a commit record (src/commit.h) keeps of an access, when something is
// recording: the hart's explicit data accesses at their (masked) virtual
// address, and the device accesses beneath them by physical address -- the
// latter being exactly what a reference model cannot work out for itself.
struct MemAccess {
    u64 vaddr;
    u64 len;
    u64 data;   // the value loaded or stored
    bool store;
};
struct DeviceAccess {
    u64 paddr;
    u64 len;
    u64 data;
    bool store;
    bool ok;    // false when the device refused it (an access fault)
};

struct MemRegion {
    u64 base;
    u64 size;
    std::vector<u8> data;

    MemRegion(u64 base, u64 size);

    bool contains(u64 addr) const;
    bool contains(u64 addr, u64 len) const;
    u32 fetch(u64 pc) const;
    u64 read(u64 addr, u64 len, Access type) const;
    void write(u64 addr, u64 len, u64 value, Access type);
};

struct Hart;

// A CSR's name as gdb and the commit log know it ("csr<N>" for one without).
std::string csrNameOf(unsigned addr);

// A memory-mapped device. Unlike a MemRegion, which is plain storage, a device
// sees each access as it happens, which is what lets a read have side effects
// or a write raise an interrupt. Accesses arrive as offsets from wherever the
// device was mapped, so one device type can sit at any base a platform picks.
struct Device {
    virtual ~Device() = default;

    // Returning false refuses the access, and Memory raises the access fault
    // the Access names -- the device need not know which kind that is.
    virtual bool read(u64 offset, u64 len, u64 &value) = 0;
    virtual bool write(u64 offset, u64 len, u64 value) = 0;

    // Brings the device's outputs up to date -- the interrupt levels it
    // drives in mip -- and returns how many steps from now it next needs to
    // be ticked: 1 for the next step, NEVER for not until something changes.
    // Ticks run at the top of Hart::step, before the hart samples mip, but
    // only when due: on the step a device asked for, after any access to its
    // registers, and when it calls requestTick(). A device that keeps time
    // works it out from the hart's step counter rather than counting ticks.
    static constexpr u64 NEVER = UINT64_MAX;
    virtual u64 tick(Hart &) { return NEVER; }

    // For a device whose state changes other than through its registers (an
    // interrupt line driven by another device): asks for a tick on the next
    // step. Memory wires it up when the device is added.
    void requestTick() {
        if (scheduleTick) scheduleTick();
    }
    std::function<void()> scheduleTick;
};

struct DeviceMapping {
    u64 base;
    u64 size;
    // Shared so a platform can keep its own handle on a device it wants to
    // poke from outside the hart.
    std::shared_ptr<Device> device;
    // The step count at which this device is next ticked. Mutable because a
    // read through a const Memory still makes the device due.
    mutable u64 due = 0;

    bool contains(u64 addr, u64 len) const;
};

struct Memory {
    // Regions are added, never removed: the access cache below points into
    // this map, whose nodes stay put as others are inserted.
    std::map<u64, MemRegion> regions;
    std::vector<DeviceMapping> devices;

    Memory();
    // Not copyable or movable: each device's scheduleTick captures the
    // Memory that added it, and lastRegion points into this map, so a copy
    // would leave its devices ticking the original -- a use-after-free once
    // that is gone.
    Memory(const Memory &) = delete;
    Memory &operator=(const Memory &) = delete;

    // The region holding [addr, addr + len), or null. Nearly every access
    // lands in the region the previous one did -- a platform's RAM is one
    // region -- so that one is checked first.
    const MemRegion *findRegion(u64 addr, u64 len) const;
    // Whether every byte of [addr, addr + len) is RAM, though perhaps spread
    // over regions that abut: an ELF's segments and the RAM around them.
    bool inRam(u64 addr, u64 len) const;
    // Whether [addr, addr + len) is all RAM or lies inside one device
    // window: the PMA check a cache-block operation makes without touching
    // what is there.
    bool mapped(u64 addr, u64 len) const;

    u32 fetch(u64 pc) const;
    u64 read(u64 addr, u64 len, Access type) const;
    void write(u64 addr, u64 len, u64 value, Access type);
    void addRegion(u64 base, u64 size);
    void addRegion(MemRegion region);
    void addDevice(u64 base, u64 size, std::shared_ptr<Device> device);
    // Ticks the devices that are due at step `now`. Nearly every step none
    // is, and this is a single comparison.
    void tickDevices(Hart &hart, u64 now);
    // Makes every device due on the next step, as after a reset that cleared
    // the mip bits they drive.
    void scheduleAllDevices();
    void loadElf(const Elf &elf);

    // Set while a commit record is being built: every device access is
    // appended. RAM accesses never look at it.
    std::vector<DeviceAccess> *ioLog = nullptr;

private:
    mutable const MemRegion *lastRegion = nullptr;
    // The earliest `due` of any device.
    mutable u64 nextDue = 0;
};

constexpr usize NUM_REGS = 32;

struct Instr {
    u32 raw;

    u16 rawC() const;
    
    bool isCompressed() const;

    u32 opcode() const;

    u32 rd() const;
    u32 rs1() const;
    u32 rs2() const;
    // R4-type (the fused multiply-adds): a third source at bits 31:27, and
    // the format at 26:25.
    u32 rs3() const;
    u32 fmt() const;

    // The compressed 3-bit fields name x8-x15 only, so the +8 belongs in the
    // decode. rs2C reads the same bits as rdC: CIW/CL call bits 4:2 rd', while
    // CS/CA/Zcb call them rs2', and a store should not have to say rdC to name
    // the register it reads.
    u16 rdC() const;
    u16 rs1C() const;
    u16 rs2C() const;
    // CR and CSS keep a full 5-bit rs2 in bits 6:2, which is what lets
    // C.MV/C.ADD/C.JR and the SP-relative stores reach every register.
    u16 rs2CR() const;

    u32 shamt() const;

    u32 funct3() const;
    u32 funct5() const;
    u32 funct6() const;
    u32 funct7() const;
    u32 func12() const;

    i64 immI() const;
    i64 immS() const;
    i64 immB() const;
    i64 immU() const;
    i64 immJ() const;

    // A compressed immediate is scattered across the halfword and already
    // scaled by the access width, so each decoder belongs to one instruction's
    // layout and yields a byte offset that needs no further shifting. Several
    // of these share the CI or CSS shape while numbering their bits
    // differently, which is why they cannot be folded together.

    // CJ: C.J. CB: C.BEQZ, C.BNEZ.
    i64 immJC() const;
    i64 immBC() const;

    // CL/CS: C.LW/C.SW, and C.LD/C.SD (C.FLD/C.FSD share the latter layout).
    u64 immWC() const;
    u64 immDC() const;
    // Zcb's narrower CL/CS accesses. C.LBU/C.SB number the two offset bits
    // backwards, and a halfword access encodes only offset[1].
    u64 immByteC() const;
    u64 immHalfC() const;

    // CI and CSS, stack-pointer relative: C.LWSP, C.LDSP (C.FLDSP), C.SWSP,
    // C.SDSP (C.FSDSP).
    u64 immLwspC() const;
    u64 immLdspC() const;
    u64 immSwspC() const;
    u64 immSdspC() const;

    // CIW: C.ADDI4SPN, where a zero immediate is the reserved encoding rather
    // than an offset of 0.
    u64 nzuimm() const;
    // CI: C.ADDI and C.ADDIW, where zero makes the instruction a HINT, and
    // C.LI and C.ANDI, where zero is an ordinary operand.
    i64 nzimm() const;
    // CI: C.ADDI16SP and C.LUI, which both reserve a zero immediate. immLuiC
    // is pre-shifted into bits 17:12 the way LUI's own immediate is.
    i64 immAddi16spC() const;
    i64 immLuiC() const;
    // CI: C.SLLI, C.SRLI, C.SRAI. All six bits are legal shift amounts on
    // RV64, so nothing here is reserved.
    u32 shamtC() const;

    u16 quadrant() const;
    u16 funct3C() const;
    // CR (C.MV/C.ADD/C.JR/C.JALR/C.EBREAK) selects on bits 15:12, the CA ops
    // and Zcb's unary ops on bits 15:10 plus bits 6:5, and the CB-format
    // C.SRLI/C.SRAI/C.ANDI on bits 11:10 -- whose fourth value, 0b11, is what
    // hands that funct3 over to the CA ops.
    u16 funct4C() const;
    u16 funct6C() const;
    u16 funct2C() const;
    u16 funct2CB() const;
};

struct Registers {
private:
    u64 regs[NUM_REGS];
    u64 trashReg;

public:
    void clear();

    u64& operator[](size_t index) {
        if (index >= NUM_REGS) {
            throw std::out_of_range("Register index out of bounds");
        }
        if (index == 0) {
            // This trashes anything that would set the x0 register
            trashReg = 0;
            return trashReg;
        }
        return regs[index];
    }

    const u64& operator[](size_t index) const {
        if (index >= NUM_REGS) {
            throw std::out_of_range("Register index out of bounds");
        }
        return regs[index];
    }
};

// FLEN is 64. A double fills a register; a single sits in the low half with
// the upper half all ones -- NaN-boxed, so that read as a double it is a NaN --
// and an S-format instruction reads anything not properly boxed as the
// canonical single NaN.
struct FloatRegisters {
private:
    u64 regs[NUM_REGS];

public:
    void clear();

    u64& operator[](size_t index) {
        if (index >= NUM_REGS) {
            throw std::out_of_range("Register index out of bounds");
        }
        return regs[index];
    }

    const u64& operator[](size_t index) const {
        if (index >= NUM_REGS) {
            throw std::out_of_range("Register index out of bounds");
        }
        return regs[index];
    }
};

struct CsrEntry {
    u64 resetValue;
    u64 writeMask;
    u64 readMask;
    u16 addr;
    std::optional<u16> alias = std::nullopt;
    std::optional<unsigned> shift = std::nullopt;
    u64 (*legalize)(u64 old, u64 written) = nullptr;
};

// Where the time CSR reads from when something keeps time on the hart's
// behalf: a CLINT, whose mtime time shadows.
struct TimeSource {
    virtual ~TimeSource() = default;
    virtual u64 time() const = 0;
};

struct Csrs {
private:
    std::bitset<CSR_REGS> implemented;
    std::map<u16, CsrEntry> table;

    void implement(const CsrEntry &entry);
    u64 readImpl(unsigned addr, bool withSeipLine);
    u64 sViewMask(unsigned addr) const;
    // Every check an access to `addr` must pass, from the mode the hart is
    // in, returning the CSR it lands on: the VS copy of a supervisor CSR
    // when V = 1, otherwise `addr` itself. Throws the illegal- or
    // virtual-instruction exception the access takes instead.
    unsigned checkAccess(unsigned addr, bool write) const;
    // The checks particular to one CSR (counter enables, TVM, stateen,
    // Sstc, FS and VS), made as a `priv`-mode access with V = `v`.
    unsigned checkGates(unsigned addr, u64 priv, bool v) const;

public:
    u64 regs[CSR_REGS];
    u64 privilege = PRIV_M;
    // H's virtualization mode. With it set, privilege S is VS-mode and U is
    // VU-mode; it is never set in M-mode.
    bool virt = false;
    // The mode as the counters' inhibit bits tell it apart: the privilege,
    // with MODE_VIRT for VS and VU.
    u64 mode() const { return privilege | (virt ? MODE_VIRT : 0); }
    // VS-mode's copy of a supervisor CSR (sstatus -> vsstatus and so on),
    // or 0 for a CSR VS-mode reaches as it is.
    static unsigned virtualAlias(unsigned addr);

    // Set when the instruction just executed wrote minstret directly, so
    // tickCounters can skip the automatic increment: the write's value, not
    // write-plus-one, must be what a subsequent read sees.
    bool instretWritten = false;

    Csrs();

    void reset();

    // mip.SEIP has two sources. M-mode software can write it, and that bit
    // lives in regs[MIP]; an interrupt controller drives it too, through this
    // line. A read sees their OR and so does interrupt selection (mip()), but
    // the line never feeds what is written back: a CSRRS or CSRRC computes
    // its new value from the software bit alone, so clearing SEIP while the
    // controller holds it high clears what software set and nothing more.
    bool seipLine = false;

    // Set by a device that keeps mtime (the CLINT, at its first tick): time
    // then reads mtime through it. Without one, time counts steps on its own
    // in tickCounters.
    const TimeSource *timeSource = nullptr;

    // The time CSR's value: the time source's when there is one, otherwise
    // the count tickCounters keeps.
    u64 time() const { return timeSource ? timeSource->time() : regs[TIME]; }

    // mip as interrupt selection sees it. While menvcfg.STCE is set, STIP is
    // Sstc's comparison, worked out live rather than stored: time moves on
    // every step without anyone telling the CSR file, and the spec only asks
    // that a change reach STIP eventually, which live is the strongest form
    // of. The stored bit is left alone meanwhile; see write() for what it
    // becomes when STCE clears.
    //
    // hvip's VSTIP and VSEIP are ORed in as they are (its VSSIP is mip's own
    // bit), and while henvcfg.STCE is set so is Sstc's VS-mode comparison,
    // against the guest's time: time + htimedelta >= vstimecmp. Unlike STIP
    // that one is never stored, since hvip.VSTIP, not mip, is how software
    // raises VSTIP itself (Spike's sync clears it with STCE).
    u64 mip() const {
        u64 value = regs[MIP] | regs[HVIP] | (seipLine ? MIP_SEIP : 0);
        if (regs[MENVCFG] & MENVCFG_STCE) {
            value = (value & ~MIP_STIP) | (time() >= regs[STIMECMP] ? MIP_STIP : 0);
        }
        if (regs[HENVCFG] & MENVCFG_STCE) [[unlikely]] {
            if (time() + regs[HTIMEDELTA] >= regs[VSTIMECMP]) value |= MIP_VSTIP;
        }
        return value;
    }

    // scountovf as the current mode reads it.
    u64 scountovf() const;

    // PMP, decoded from pmpcfg/pmpaddr on every write to them: the active
    // entries in priority order as byte ranges [lo, hi), an entry that can
    // match nothing (OFF, or a TOR whose top is not above its base) left out.
    struct PmpRule {
        u64 lo;
        u64 hi;
        u8 perm;  // PMP_R | PMP_W | PMP_X
        bool locked;
    };
    std::array<PmpRule, PMP_ENTRIES> pmpRules{};
    unsigned pmpRuleCount = 0;
    // Whether any active entry is locked. Only a locked entry binds M-mode,
    // so without one M's accesses need no check at all.
    bool pmpBindsM = false;
    // Set by every PMP write (and reset); the hart's TLB caches PMP's verdict
    // on each page, and drops it all when this is set.
    bool pmpChanged = true;
    // Whether PMP lets a `priv`-mode access needing `need` (PMP_R/W/X) touch
    // [addr, addr + len). The first entry that matches any byte decides, and
    // it must match every byte; matching none allows M alone.
    bool pmpGrants(u64 addr, u64 len, u8 need, u64 priv) const;
    // What S and U may do anywhere in the 4 KiB page at `page`, as PMP_R/W/X:
    // the permissions of the entry covering all of it, or 0 when none does
    // (the page is split between entries, or touched by none) and each access
    // has to be checked on its own.
    u8 pmpPagePerms(u64 page) const;
    u8 pmpCfg(unsigned entry) const {
        return static_cast<u8>(regs[PMPCFG0 + 2 * (entry / 8)] >> (8 * (entry % 8)));
    }

    u64 read(unsigned addr);
    void write(unsigned addr, u64 value);
    bool isImplemented(unsigned addr) const { return implemented.test(addr); }
    // Every implemented CSR that has storage of its own (not an alias).
    std::vector<u16> storedCsrs() const;
    // A debugger's access: read() and write() as M-mode makes them, and with
    // fflags, frm and fcsr reachable while mstatus.FS is Off (which it is left
    // at). Nothing is thrown; a CSR the hart lacks, or one M cannot write,
    // gives nullopt or false.
    std::optional<u64> debugRead(unsigned addr);
    bool debugWrite(unsigned addr, u64 value);
    // Zimt and Svatag: senvcfg.MT_MODE, mstateen0.C and the U-mode CSRs
    // (svittu, senvmtagexclude0/1). Off by default, since the arch tests
    // check senvcfg's and mstateen0's writable bits against sail.
    void enableZimt();
    void bitset(unsigned addr, u64 mask);
    void bitclear(unsigned addr, u64 mask);
    // Marks the FP (MSTATUS_FS_SHIFT) or vector (MSTATUS_VS_SHIFT) state
    // Dirty: in mstatus, and with V = 1 in vsstatus too, as H requires.
    void markDirty(unsigned shift);

    // Advances mcycle every step and minstret on a retired instruction,
    // honoring mcountinhibit's CY and IR inhibit bits, and the hpm counters
    // counting those events. `priv` is the mode the step ran in, which is
    // what Sscofpmf's xINH bits filter on, not the mode a trap left behind.
    void tickCounters(bool instructionRetired, u64 priv);

    // n cycles pass with nothing retiring, in mode `priv`: idle()'s share.
    void idleCounters(u64 n, u64 priv);

    // How many cycles until a cycle-counting hpm counter overflows in mode
    // `priv`, or UINT64_MAX if none counts there. The platform's WFI skip
    // stops short of it, so the overflow interrupt wakes the hart on time.
    u64 cyclesUntilOverflow(u64 priv) const;

private:
    // Which hpm counters (bit N for counter N) count cycles, and which count
    // instructions retired: those whose event selects it and whose
    // mcountinhibit bit is clear. Recomputed on a write to either, so a step
    // with no counter programmed -- every step of a Linux boot -- pays
    // nothing for them.
    u32 hpmCycles = 0;
    u32 hpmInstret = 0;
    // Counters written by the instruction just executed: like minstret, the
    // written value is what the next read sees, not written-plus-one.
    u32 hpmWritten = 0;
    void updateHpmCounting();
    void updatePmp();
    // The WARL rules of a pmpcfg write, entry by entry, and whether a
    // pmpaddr write is locked out.
    u64 legalizePmpcfg(u64 old, u64 written) const;
    bool pmpaddrLocked(unsigned entry) const;
    // Adds n to every counter in `mask` not inhibited in mode `priv`, setting
    // OF and LCOFIP on a wrap.
    void countHpm(u32 mask, u64 priv, u64 n);
    static u64 inhibitBit(u64 priv);

public:
};

// A debugger's data watchpoint: [addr, addr + len) in virtual addresses,
// caught on reads, writes or both.
struct Watchpoint {
    u64 addr;
    u64 len;
    bool onRead;
    bool onWrite;
};

// Thrown out of step() by an access a watchpoint covers, before the access
// is made and so before the instruction has changed anything: the PC still
// names it. Not an Exception, so the hart's own trap handling never sees it.
struct WatchpointHit {
    u64 addr;    // the address the access began at
    bool write;
    Watchpoint watch;
};

struct Hart {
    Memory memory;
    u64 pc;
    Registers regs;
    FloatRegisters fregs;
    Csrs csrs;
    // The 32 vector registers, VLEN bits each and contiguous, so that a
    // register group is one run of bytes and element i of a group starting
    // at vN sits at vregs + N * VLEN_BYTES + i * SEW/8 whatever the LMUL.
    // Elements are little-endian, as the host is (see Memory).
    alignas(16) u8 vregs[NUM_REGS * VLEN_BYTES];
    bool halted = false;

    bool reserveValid = false;
    u64 reserveAddr = 0;
    unsigned reserveSize = 0;

    // What the last step() did with the instruction it ran: `trapped` is true
    // when the instruction faulted instead of retiring, and `lastTrap` then
    // describes the fault that was taken.
    bool trapped = false;
    Exception lastTrap{0, 0};

    // Set for the length of a hypervisor load or store (HLV, HLVX, HSV): its
    // access is a guest's, at hstatus.SPVP's privilege.
    bool forcedVirt = false;
    // And for an HLVX, whose read needs execute permission in place of read.
    bool hlvx = false;
    bool dataAccessVirt() const;

    // Steps begun since the hart was made, idle steps included: the clock
    // devices schedule their ticks against and keep time by. Never reset.
    u64 stepCount = 0;

    // Set by a WFI that found no locally enabled interrupt pending: until one
    // is (mip & mie, whatever the global enables), step() ticks the devices
    // and executes nothing.
    bool waiting = false;
    // Set by a debugger: a step that ends a wait does only that, leaving the
    // interrupt or the instruction that follows to the next step, so that a
    // breakpoint on it is seen first. Costs a wait one step.
    bool wakeAlone = false;

    Hart();
    // Pinned in place: its Memory cannot move (see there), and a CLINT holds
    // &stepCount and is the csrs.timeSource.
    Hart(const Hart &) = delete;
    Hart &operator=(const Hart &) = delete;

    void loadElf(const Elf &elf);

    Instr decode();
    u64 execute();

    // Virtual to physical for the `len` bytes of one access, through the TLB
    // below when it can and the Sv39 walk when it cannot, and PMP-checked:
    // every fault an access can take short of the PMAs is raised here, named
    // by virtual address.
    u64 translate(u64 vaddr, Access type, u64 len = 1);

    // A direct-mapped software TLB per access kind, so code and data pages
    // do not evict each other. An entry caches a leaf's translation (at 4 KiB
    // granularity, superpages included) and the PTE's permission bits, and a
    // hit re-checks those bits against the access every time -- privilege,
    // SUM, MXR and MPRV are read live, so changing them needs no flush. Only
    // a walk that succeeded fills an entry, so A is always set; a hit whose
    // check fails goes back to the walk, which raises the fault (or finds the
    // PTE changed in memory and refills). The spec lets translations go stale
    // until SFENCE.VMA. Entries are tagged with the whole satp they were
    // filled under (MODE, ASID and root), so switching satp needs no flush
    // and switching back finds them again, unless another address space's
    // page took the slot meanwhile; a global one (G anywhere on its
    // walk) matches under any satp. Each also carries PMP's verdict on its
    // page for S and U, so a hit needs no PMP check either; any PMP write
    // drops them all.
    struct TlbEntry {
        u64 vpn = ~0ull;  // vaddr >> 12, or ~0 when empty (no vaddr shifts to it)
        u64 ppn = 0;      // physical address >> 12
        u64 pte = 0;      // the leaf PTE, and in its reserved bits the below
        u64 satp = 0;     // the satp it was filled under
    };
    // A cached PTE's bits 60:54 are reserved, so zero in any leaf that got
    // this far, and hold the rest of what an entry needs, keeping it 32
    // bytes: Csrs::pmpPagePerms of the page at TLB_PMP_SHIFT, and the leaf's
    // level at TLB_LEVEL_SHIFT (with N, how much a fence must take). G is
    // set if any PTE on the walk had it.
    static constexpr unsigned TLB_PMP_SHIFT = 54;
    static constexpr unsigned TLB_LEVEL_SHIFT = 57;
    // A guest's entry (see translateGuest) keeps the G-stage leaf's low
    // eight bits and PBMT (as bits 9:8) in the VS-stage leaf's PPN field.
    static constexpr unsigned TLB_GSTAGE_SHIFT = 10;
    static constexpr usize TLB_ENTRIES = 256;
    std::array<TlbEntry, TLB_ENTRIES> itlb{};
    std::array<TlbEntry, TLB_ENTRIES> dtlb{};
    // A guest entry's satp field: GUEST_TAG (a MODE no satp holds) and its
    // context's index in guestContexts.
    static constexpr u64 GUEST_TAG = 0xfull << SATP_MODE_SHIFT;
    struct GuestContext {
        u64 vsatp, hgatp;
    };
    std::array<GuestContext, 16> guestContexts{};
    unsigned guestContextCount = 0;
    u64 lastGuestVsatp = ~0ull, lastGuestHgatp = ~0ull, lastGuestTag = 0;
    u64 guestTag(u64 vsatp, u64 hgatp);
    u64 translateGuest(u64 vaddr, Access type, u64 len, u64 priv);
    u64 walkSv39(u64 vaddr, Access type, u64 priv, u64 status, bool pbmte, u64 satp, bool guest,
                 u64 &leaf, unsigned &level);
    u64 gstage(u64 gpa, Access check, Access trap, u64 gva, bool implicit, u64 &gflags);
    void flushTlb();
    // SFENCE.VMA (and SINVAL.VMA): the entries for one virtual address, or
    // all of them, and for one ASID, or all. Naming an ASID spares global
    // entries; naming an address drops every entry its leaf covers.
    void fenceTlb(std::optional<u64> vaddr, std::optional<u64> asid);
    // HFENCE.VVMA and HFENCE.GVMA (and the HINVALs): every guest entry.
    void fenceGuestTlb();
    // Throws `type`'s access fault unless PMP lets a `priv`-mode access touch
    // [paddr, paddr + len), naming `vaddr` -- or, for a misaligned access, the
    // first piece of it that fails, as an access split into aligned pieces
    // reports it.
    void pmpCheck(u64 paddr, u64 vaddr, u64 len, Access type, u64 priv) const;

    // Ssnpm's pointer masking of an explicit data access's effective address
    // (never a fetch or a page-table read). load, store and the CBO.* apply
    // it themselves; it is idempotent, so an address masked early (the AMOs',
    // for their reservation and misaligned tval) can be passed on as it is.
    u64 maskAddress(u64 vaddr) const;
    // maskAddress, plus Zimt's tag check of the access [vaddr, vaddr + len)
    // when tagging is on for it. Both hide behind maskAddress's one test.
    u64 checkAddress(u64 vaddr, u64 len, Access type);
    u64 checkAddressSlow(u64 vaddr, u64 len, Access type);
    bool pmmActive() const;
    u64 loadChecked(u64 vaddr, u64 len, Access type);
    void storeChecked(u64 vaddr, u64 len, u64 value);
    u64 maskAmoAddress(u64 vaddr);
    u64 maskCboZeroAddress(u64 vaddr);
    // Whether Zimt is on for an explicit access at the effective privilege
    // (MPRV's included): U-mode, not a guest, senvcfg.MT_MODE set and
    // pointer masking applied (so MXR, which turns masking off, turns
    // tagging off too). `current` asks about the mode the hart is in
    // instead, as the tag instructions do.
    bool tagging(bool current) const { return tagPriv(current) >= 0; }
    // Which mode's tagging applies: PRIV_U (senvcfg.MT_MODE, svittu) or
    // PRIV_S (menvcfg.MT_MODE, svitts), or -1 for none.
    int tagPriv(bool current) const;
    // Zimt's instructions (MOP.RR.0/1 when enabled). Returns rd's value.
    u64 executeZimt(const Instr &instr, u64 rs1);
    // Svatag's table: the address of the byte holding the tag of the chunk
    // at `vaddr`, and loading or storing that tag. A fault on the table is
    // a load's (store's for settag) naming the tag's address.
    // The table is the tagging mode's (tagPriv): tagS picks S-mode's.
    u64 tagAddress(u64 vaddr) const;
    bool tagS = false;
    u8 loadTag(u64 vaddr);
    void storeTag(u64 vaddr, u8 tag);
    // Svatag's protection of the table: an access overlapping it faults.
    void checkTagTableOverlap(u64 vaddr, u64 len, Access type) const;
    // The checks themselves, chunk by chunk over [vaddr, vaddr + len) for
    // the pointer tag `tag`: a mismatch is a software-check exception.
    void compareTags(u64 vaddr, u64 len, u64 tag);

    // The AMOs read through their store's access type: an AMO reports a
    // store/AMO fault for both halves of its read-modify-write.
    u64 load(u64 vaddr, u64 len, Access type = Access::Load);

    // Debugger watchpoints over load, store and CBO.ZERO (see WatchpointHit).
    // Empty in normal running, which costs each access one test.
    // `watchSuppressed` lets the instruction a debugger resumes at make the
    // access it stopped on.
    std::vector<Watchpoint> watchpoints;
    bool watchSuppressed = false;

    // Set while a commit record is being built (src/commit.h): load and store
    // append each access that completes. Null in normal running, which costs
    // each access one test.
    std::vector<MemAccess> *memLog = nullptr;
    // mip as the last step's interrupt selection saw it, after the devices
    // ticked -- what a lockstep reference has to be handed.
    u64 lastMip = 0;
    void checkWatch(u64 vaddr, u64 len, bool write) const;

    // A debugger's view of memory, at virtual addresses translated as the
    // current privilege would (Sv39 below M with satp set, otherwise the
    // identity) but without permission checks, faults or TLB fills. Only RAM
    // is reachable: a device register can have side effects on a read. Each
    // returns false, having copied nothing more, at the first byte it cannot
    // reach.
    std::optional<u64> debugTranslate(u64 vaddr) const;
    bool debugRead(u64 vaddr, u8 *out, u64 len) const;
    bool debugWrite(u64 vaddr, const u8 *in, u64 len);
    void store(u64 vaddr, u64 len, u64 value);
    // load and store once the address is masked, unrecorded.
    u64 loadMasked(u64 vaddr, u64 len, Access type);
    void storeMasked(u64 vaddr, u64 len, u64 value);
    // Zicbom's CBO.CLEAN, CBO.FLUSH and CBO.INVAL, once the envcfg gates
    // have let them through: the checks a block at rs1 must pass, and
    // nothing else, since there is no cache to act on.
    void cacheBlockManage(u64 vaddr);
    void requireCbo(u64 field, const Instr &instr) const;
    void hypervisorAccess(const Instr &instr);
    // Zicboz's CBO.ZERO: a store of zeros to the whole block at rs1.
    void cacheBlockZero(u64 vaddr);
    u32 fetchInstr(u64 vaddr);

    // The F extension's view of its state. Every F instruction first checks
    // mstatus.FS, then resolves its rounding mode; one that writes an f
    // register or raises a new fflags bit marks the state Dirty.
    void requireFpu(const Instr &instr) const;
    unsigned roundingMode(const Instr &instr) const;
    void markFpDirty();
    void accrueFflags(unsigned flags);
    // An f register as an operand of the given format: unboxed for S and H.
    // A write boxes an S or H result and marks the state Dirty.
    u64 readFp(softfp::Fmt fmt, unsigned reg) const;
    void writeFp(softfp::Fmt fmt, unsigned reg, u64 value);
    // OP-FP, LOAD-FP, STORE-FP and the four fused ops, out of execute()'s
    // switch since they share all of the above.
    void executeFp(const Instr &instr);
    // OP-FP with fmt = H: the part of it Zfhmin has.
    void executeZfhmin(const Instr &instr);

    // V: everything is in vector.cpp. Every vector instruction and vector
    // CSR access first checks mstatus.VS, as the FP ones check FS; an
    // instruction that completes marks the state Dirty, since each leaves
    // vstart written (zero), which sail and Spike both count as a change.
    void requireVector(const Instr &instr) const;
    void markVsDirty();
    // OP-V, and LOAD-FP/STORE-FP at a vector width.
    void executeVector(const Instr &instr);
    void executeVectorMemory(const Instr &instr);
    void executeVset(const Instr &instr);
    void executeVectorInt(const Instr &instr);
    void executeVectorFp(const Instr &instr);
    // Element `index` of the register group at `reg`, `bytes` wide.
    u64 velt(unsigned reg, u64 index, unsigned bytes) const;
    void setVelt(unsigned reg, u64 index, unsigned bytes, u64 value);
    bool vmaskBit(unsigned reg, u64 index) const {
        return (vregs[reg * VLEN_BYTES + index / 8] >> (index % 8)) & 1;
    }
    void setVmaskBit(unsigned reg, u64 index, bool value) {
        u8 &b = vregs[reg * VLEN_BYTES + index / 8];
        b = static_cast<u8>((b & ~(1u << (index % 8))) | (value ? 1u << (index % 8) : 0));
    }

    std::optional<u64> pendingInterrupt();
    void trapEntry(const Exception &e);
    void trapExit(u64 from);

    // Puts the hart back into its post-reset state with the PC at `entry`.
    void reset(u64 entry);

    // Executes a single instruction, throwing an Exception on a fault.
    void step();

    // Lets `steps` steps pass while waiting, without running them one at a
    // time: the step counter and the cycle counters move on as they would
    // have, and devices that keep time see it pass through stepCount. Only
    // meaningful while `waiting`.
    void idle(u64 steps);

    // Zimt, the draft memory-tagging extension (and Svatag's tag table for
    // U-mode), off unless enableZimt is called before the hart runs. Off,
    // its MOPs are plain Zimop and nothing else changes.
    bool zimt = false;
    void enableZimt() {
        zimt = true;
        csrs.enableZimt();
    }
    // gentag's pseudorandom source: xorshift64, seeded the same every run
    // so that runs repeat.
    u64 tagSeed = 0x9e3779b97f4a7c15ull;
    // What tagging cost, for a benchmark to report (tagStatsReport). Every
    // count is kept on Zimt's own paths, so a hart without --zimt pays
    // nothing for them.
    struct TagStats {
        // Accesses checked, the tag-table bytes read and written for them
        // and for settag, and the checks that failed.
        u64 checkedAccesses = 0, tagLoads = 0, tagStores = 0, mismatches = 0;
        // Regular accesses made with tagging on for their mode, and those of
        // them left unchecked: based on sp, or (Sv39) not to a tagged-data
        // page or made by tag-check-exempt code.
        u64 taggedModeAccesses = 0, spExempt = 0, pageExempt = 0;
        // Checked accesses that spanned two chunks (two tag loads).
        u64 multiChunk = 0;
        // Zimt's instructions as they ran, tagging on or off: settag (and
        // the chunks it tagged), checktag, gentag and addtag.
        u64 settags = 0, settagChunks = 0, checktags = 0, gentags = 0, addtags = 0;
        // S-mode's share (the kernel's own memory, svitts).
        u64 sCheckedAccesses = 0, sTagLoads = 0, sTagStores = 0;
        // The tag table's pages that a tag was ever stored in, by physical
        // page number: the storage tagging actually used.
        std::unordered_set<u64> tagPagesWritten;
    } tagStats;
    // tagStats as lines of text, each starting with indent.
    std::string tagStatsReport(const std::string &indent) const;
    // An AMO masks its address up front (maskAmoAddress), so its tag check,
    // made at its first access, takes the tag from amoPointer, and its
    // second access is not checked again. Good for the step it was set in.
    u64 amoPointer = 0;
    u64 amoStep = ~0ull;
    bool amoTagDone = false;
};

