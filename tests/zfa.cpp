// Directed tests for Zfa: the corners of each instruction's spec that its
// arch tests probe only through sail's signatures -- the FLI table's one
// format-dependent entry, FMINM/FMAXM's NaN rule, which of FROUND/FROUNDNX
// raises NX, FCVTMOD.W.D's wraparound and flags, the quiet comparisons -- and
// the encodings Zfa leaves reserved on RV64.

#include "rv64gc.h"
#include "softfp.h"

#include <bit>
#include <cmath>
#include <cstdio>
#include <cstring>

using namespace softfp;

constexpr Fmt S = Fmt::S;
constexpr Fmt D = Fmt::D;

constexpr u64 RAM_BASE = 0x80000000;
constexpr u64 RAM_SIZE = 0x1000;
constexpr u64 TRAP_VECTOR = RAM_BASE + 0x800;

static int failures = 0;

#define CHECK(cond)                                                          \
    do {                                                                     \
        if (!(cond)) {                                                       \
            std::fprintf(stderr, "%s:%d: CHECK(%s) failed\n", __FILE__,      \
                         __LINE__, #cond);                                   \
            ++failures;                                                      \
        }                                                                    \
    } while (0)

static u32 bits(float f) { return std::bit_cast<u32>(f); }
static u64 dbits(double d) { return std::bit_cast<u64>(d); }

constexpr u32 NEG_ZERO = 0x80000000;
constexpr u32 QUIET_NAN = 0x7fc00000;
constexpr u32 SIGNALING_NAN = 0x7f800001;
constexpr u64 D_SIGNALING_NAN = 0x7ff0000000000001ull;
constexpr u64 BOX = 0xffffffff00000000ull;

static void fli() {
    CHECK(fliConstant(S, 0) == bits(-1.0f));
    CHECK(fliConstant(D, 0) == dbits(-1.0));
    // Entry 1 is each format's own smallest normal, not a carried-over single.
    CHECK(fliConstant(S, 1) == bits(std::ldexp(1.0f, -126)));
    CHECK(fliConstant(D, 1) == dbits(std::ldexp(1.0, -1022)));
    CHECK(fliConstant(S, 2) == bits(std::ldexp(1.0f, -16)));
    CHECK(fliConstant(D, 9) == dbits(0.3125));
    CHECK(fliConstant(S, 16) == bits(1.0f));
    CHECK(fliConstant(D, 22) == dbits(3.0));
    CHECK(fliConstant(D, 29) == dbits(65536.0));
    CHECK(fliConstant(S, 30) == 0x7f800000);
    CHECK(fliConstant(D, 30) == 0x7ff0000000000000ull);
    CHECK(fliConstant(S, 31) == F32_CANONICAL_NAN);
    CHECK(fliConstant(D, 31) == F64_CANONICAL_NAN);
}

static void minMaxM() {
    unsigned flags = 0;
    // Where FMIN returns the number, FMINM returns the canonical NaN; a quiet
    // NaN raises nothing either way.
    CHECK(minimum(S, QUIET_NAN | 1, bits(1.0f), flags) == F32_CANONICAL_NAN && flags == 0);
    CHECK(maximum(S, bits(1.0f), QUIET_NAN, flags) == F32_CANONICAL_NAN && flags == 0);
    CHECK(min(S, QUIET_NAN, bits(1.0f), flags) == bits(1.0f) && flags == 0);
    CHECK(maximum(D, dbits(2.0), D_SIGNALING_NAN, flags) == F64_CANONICAL_NAN
          && flags == FLAG_NV);
    // -0 orders below +0.
    flags = 0;
    CHECK(minimum(S, 0, NEG_ZERO, flags) == NEG_ZERO && flags == 0);
    CHECK(maximum(S, NEG_ZERO, 0, flags) == 0);
    CHECK(minimum(D, dbits(-3.0), dbits(2.0), flags) == dbits(-3.0) && flags == 0);
}

static void rounding() {
    unsigned flags = 0;
    CHECK(roundToIntegral(S, bits(2.5f), RM_RNE, false, flags) == bits(2.0f) && flags == 0);
    CHECK(roundToIntegral(S, bits(2.5f), RM_RMM, false, flags) == bits(3.0f) && flags == 0);
    CHECK(roundToIntegral(D, dbits(-2.5), RM_RDN, false, flags) == dbits(-3.0) && flags == 0);
    CHECK(roundToIntegral(D, dbits(-2.5), RM_RUP, false, flags) == dbits(-2.0) && flags == 0);
    CHECK(roundToIntegral(D, dbits(2.75), RM_RTZ, false, flags) == dbits(2.0) && flags == 0);
    // FROUNDNX alone raises NX, and only when the value changes.
    CHECK(roundToIntegral(D, dbits(2.75), RM_RTZ, true, flags) == dbits(2.0) && flags == FLAG_NX);
    flags = 0;
    CHECK(roundToIntegral(D, dbits(7.0), RM_RNE, true, flags) == dbits(7.0) && flags == 0);
    // A fraction rounding to zero keeps its sign; rounding up crosses a binade.
    CHECK(roundToIntegral(S, bits(-0.25f), RM_RNE, false, flags) == NEG_ZERO);
    CHECK(roundToIntegral(S, bits(-0.25f), RM_RDN, false, flags) == bits(-1.0f));
    CHECK(roundToIntegral(S, bits(0.75f), RM_RNE, false, flags) == bits(1.0f));
    CHECK(roundToIntegral(S, 0x00000001, RM_RUP, false, flags) == bits(1.0f) && flags == 0);
    // Large values, zeros and infinities pass through.
    CHECK(roundToIntegral(S, bits(16777217.0f * 4), RM_RNE, true, flags)
          == bits(16777217.0f * 4) && flags == 0);
    CHECK(roundToIntegral(D, 0x8000000000000000ull, RM_RUP, true, flags) == 0x8000000000000000ull);
    CHECK(roundToIntegral(S, 0xff800000, RM_RNE, true, flags) == 0xff800000 && flags == 0);
    // A NaN is canonical, NV for a signaling one, even under FROUND.
    CHECK(roundToIntegral(S, QUIET_NAN | 5, RM_RNE, false, flags) == F32_CANONICAL_NAN && flags == 0);
    CHECK(roundToIntegral(S, SIGNALING_NAN, RM_RNE, false, flags) == F32_CANONICAL_NAN
          && flags == FLAG_NV);
}

static void modular() {
    unsigned flags = 0;
    CHECK(toInt32Modular(dbits(-1.5), flags) == ~0ull && flags == FLAG_NX);
    flags = 0;
    CHECK(toInt32Modular(dbits(123.0), flags) == 123 && flags == 0);
    CHECK(toInt32Modular(dbits(0.5), flags) == 0 && flags == FLAG_NX);
    flags = 0;
    // -2^31 is in range; +2^31 wraps to it and is invalid, with no NX.
    CHECK(toInt32Modular(dbits(-2147483648.0), flags) == 0xffffffff80000000ull && flags == 0);
    CHECK(toInt32Modular(dbits(2147483648.5), flags) == 0xffffffff80000000ull
          && flags == FLAG_NV);
    flags = 0;
    // 2^32 + 5 keeps its low 32 bits; so does its negation.
    CHECK(toInt32Modular(dbits(4294967301.0), flags) == 5 && flags == FLAG_NV);
    CHECK(toInt32Modular(dbits(-4294967301.0), flags) == ~4ull);
    flags = 0;
    // 3e9 wraps negative.
    CHECK(toInt32Modular(dbits(3e9), flags) == static_cast<u64>(static_cast<i64>(
                                                    static_cast<i32>(3000000000u)))
          && flags == FLAG_NV);
    flags = 0;
    // Beyond 2^84 every bit of the integer sits above bit 31.
    CHECK(toInt32Modular(dbits(std::ldexp(3.0, 100)), flags) == 0 && flags == FLAG_NV);
    flags = 0;
    CHECK(toInt32Modular(0x7ff8000000000000ull, flags) == 0 && flags == FLAG_NV);
    flags = 0;
    CHECK(toInt32Modular(0xfff0000000000000ull, flags) == 0 && flags == FLAG_NV);
}

static void quietCompares() {
    unsigned flags = 0;
    CHECK(!ltQuiet(S, QUIET_NAN, bits(1.0f), flags) && flags == 0);
    CHECK(!leQuiet(D, dbits(1.0), F64_CANONICAL_NAN, flags) && flags == 0);
    CHECK(!leQuiet(S, SIGNALING_NAN, bits(1.0f), flags) && flags == FLAG_NV);
    flags = 0;
    CHECK(!lt(S, QUIET_NAN, bits(1.0f), flags) && flags == FLAG_NV);
    flags = 0;
    CHECK(leQuiet(S, NEG_ZERO, 0, flags) && !ltQuiet(S, NEG_ZERO, 0, flags) && flags == 0);
    CHECK(ltQuiet(D, dbits(-1.0), dbits(1.0), flags) && leQuiet(D, dbits(1.0), dbits(1.0), flags));
}

// --- The hart side.

constexpr u32 opFp(u32 funct5, u32 fmt, u32 rs2, u32 rs1, u32 rm, u32 rd) {
    return (funct5 << 27) | (fmt << 25) | (rs2 << 20) | (rs1 << 15) | (rm << 12) | (rd << 7)
         | OPCODE_OP_FP;
}

static void runOne(Hart &hart, u32 raw) {
    MemRegion ram(RAM_BASE, RAM_SIZE);
    std::memcpy(&ram.data[0], &raw, 4);
    hart.memory.addRegion(ram);
    hart.reset(RAM_BASE);
    hart.csrs.regs[MTVEC] = TRAP_VECTOR;
    hart.csrs.regs[MSTATUS] |= MSTATUS_FS_INITIAL << MSTATUS_FS_SHIFT;
}

static bool illegal(u32 raw) {
    Hart hart;
    runOne(hart, raw);
    hart.step();
    return hart.trapped && hart.lastTrap.code == EXCEPTION_ILLEGAL_INSTR
        && hart.lastTrap.val == raw;
}

static void decoding() {
    // fli.s f3, 0.5 boxes; fli.d f3, inf does not.
    {
        Hart hart;
        runOne(hart, opFp(FUNCT5_FMV_FP_X, FMT_S, RS2_FLI, 12, FUNCT3_FLI, 3));
        hart.step();
        CHECK(!hart.trapped && hart.fregs[3] == (BOX | bits(0.5f)));
        CHECK(((hart.csrs.regs[MSTATUS] >> MSTATUS_FS_SHIFT) & MSTATUS_FS_MASK)
              == MSTATUS_FS_DIRTY);
    }
    {
        Hart hart;
        runOne(hart, opFp(FUNCT5_FMV_FP_X, FMT_D, RS2_FLI, 30, FUNCT3_FLI, 3));
        hart.step();
        CHECK(!hart.trapped && hart.fregs[3] == 0x7ff0000000000000ull);
    }
    // fround.d f2, f1, rup and froundnx.s f2, f1, rtz.
    {
        Hart hart;
        runOne(hart, opFp(FUNCT5_FCVT_FP, FMT_D, RS2_FROUND, 1, RM_RUP, 2));
        hart.fregs[1] = dbits(1.25);
        hart.step();
        CHECK(!hart.trapped && hart.fregs[2] == dbits(2.0) && hart.csrs.regs[FCSR] == 0);
    }
    {
        Hart hart;
        runOne(hart, opFp(FUNCT5_FCVT_FP, FMT_S, RS2_FROUNDNX, 1, RM_RTZ, 2));
        hart.fregs[1] = BOX | bits(-1.25f);
        hart.step();
        CHECK(!hart.trapped && hart.fregs[2] == (BOX | bits(-1.0f))
              && hart.csrs.regs[FCSR] == FLAG_NX);
    }
    // fcvtmod.w.d x5, f1, rtz.
    {
        Hart hart;
        runOne(hart, opFp(FUNCT5_FCVT_INT_FP, FMT_D, RS2_FCVTMOD_W, 1, FUNCT3_FCVTMOD_RM, 5));
        hart.fregs[1] = dbits(-7.5);
        hart.step();
        CHECK(!hart.trapped && hart.regs[5] == static_cast<u64>(-7)
              && hart.csrs.regs[FCSR] == FLAG_NX);
    }
    // fminm.s, fmaxm.d, fltq.d, fleq.s.
    {
        Hart hart;
        runOne(hart, opFp(FUNCT5_FMINMAX, FMT_S, 2, 1, FUNCT3_FMINM, 3));
        hart.fregs[1] = BOX | bits(1.0f);
        hart.fregs[2] = BOX | QUIET_NAN;
        hart.step();
        CHECK(!hart.trapped && hart.fregs[3] == (BOX | F32_CANONICAL_NAN));
    }
    {
        Hart hart;
        runOne(hart, opFp(FUNCT5_FMINMAX, FMT_D, 2, 1, FUNCT3_FMAXM, 3));
        hart.fregs[1] = dbits(1.0);
        hart.fregs[2] = dbits(4.0);
        hart.step();
        CHECK(!hart.trapped && hart.fregs[3] == dbits(4.0));
    }
    {
        Hart hart;
        runOne(hart, opFp(FUNCT5_FCMP, FMT_D, 2, 1, FUNCT3_FLTQ, 5));
        hart.fregs[1] = F64_CANONICAL_NAN;
        hart.fregs[2] = dbits(4.0);
        hart.regs[5] = 9;
        hart.step();
        CHECK(!hart.trapped && hart.regs[5] == 0 && hart.csrs.regs[FCSR] == 0);
    }
    {
        Hart hart;
        runOne(hart, opFp(FUNCT5_FCMP, FMT_S, 2, 1, FUNCT3_FLEQ, 5));
        hart.fregs[1] = BOX | bits(4.0f);
        hart.fregs[2] = BOX | bits(4.0f);
        hart.step();
        CHECK(!hart.trapped && hart.regs[5] == 1);
    }

    // FCVTMOD exists only as .W.D, and only with rm RTZ -- DYN included.
    CHECK(illegal(opFp(FUNCT5_FCVT_INT_FP, FMT_D, RS2_FCVTMOD_W, 1, RM_RNE, 5)));
    CHECK(illegal(opFp(FUNCT5_FCVT_INT_FP, FMT_D, RS2_FCVTMOD_W, 1, RM_DYN, 5)));
    CHECK(illegal(opFp(FUNCT5_FCVT_INT_FP, FMT_S, RS2_FCVTMOD_W, 1, FUNCT3_FCVTMOD_RM, 5)));
    // FLI's funct3 is fixed, and only rs2 = 1 is FLI.
    CHECK(illegal(opFp(FUNCT5_FMV_FP_X, FMT_S, RS2_FLI, 3, 0b001, 3)));
    CHECK(illegal(opFp(FUNCT5_FMV_FP_X, FMT_D, 0b00010, 3, FUNCT3_FLI, 3)));
    // FROUND takes rm like any rounding instruction: 5 is reserved.
    CHECK(illegal(opFp(FUNCT5_FCVT_FP, FMT_S, RS2_FROUND, 1, 0b101, 2)));
    // funct3 6 and 7 stay free in FMINMAX and FCMP.
    CHECK(illegal(opFp(FUNCT5_FMINMAX, FMT_S, 2, 1, 0b100, 3)));
    CHECK(illegal(opFp(FUNCT5_FCMP, FMT_D, 2, 1, 0b110, 3)));
    // FMVH.X.D (FMV.X.D with rs2 = 1) and FMVP.D.X (funct7 1011001) are RV32's.
    CHECK(illegal(opFp(FUNCT5_FMV_X_FCLASS, FMT_D, 1, 1, FUNCT3_FMV_X, 5)));
    CHECK(illegal(opFp(0b10110, FMT_D, 2, 1, 0b000, 3)));
}

int main() {
    fli();
    minMaxM();
    rounding();
    modular();
    quietCompares();
    decoding();
    if (failures) {
        std::fprintf(stderr, "zfa: %d check(s) failed\n", failures);
        return 1;
    }
    std::puts("zfa: all checks passed");
    return 0;
}
