// Directed tests for Zfhmin: the half-precision conversions' rounding, flags
// and subnormals (none of which a host's float can check for us), single
// rounding from D, NaN-boxing of halves in both directions, the moves'
// sign-extension and boxing, FLH/FSH, the FS gate, and the fmt = H encodings
// that belong to Zfh (and to Zfa's .H forms) and so stay reserved.

#include "rv64gc.h"
#include "softfp.h"

#include <bit>
#include <cmath>
#include <cstdio>
#include <cstring>

using namespace softfp;

constexpr Fmt H = Fmt::H;
constexpr Fmt S = Fmt::S;
constexpr Fmt D = Fmt::D;

constexpr u64 RAM_BASE = 0x80000000;
constexpr u64 RAM_SIZE = 0x1000;
constexpr u64 DATA = RAM_BASE + 0x400;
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

constexpr u16 H_ONE = 0x3c00;
constexpr u16 H_NEG_ONE = 0xbc00;
constexpr u16 H_MAX = 0x7bff;
constexpr u16 H_INF = 0x7c00;
constexpr u16 H_NEG_INF = 0xfc00;
constexpr u16 H_MIN_NORMAL = 0x0400;
constexpr u16 H_SNAN = 0x7c01;
constexpr u64 H_BOX = 0xffffffffffff0000ull;
constexpr u64 S_BOX = 0xffffffff00000000ull;

static void roundingModes() {
    unsigned flags = 0;
    // 1 + 2^-11 is halfway between 1 and the next half up; 1 + 3*2^-11 is
    // halfway between two odd and even neighbours the other way round.
    const u32 tieDown = bits(1.0f + std::ldexp(1.0f, -11));
    const u32 tieUp = bits(1.0f + 3 * std::ldexp(1.0f, -11));
    CHECK(convert(H, S, tieDown, RM_RNE, flags) == H_ONE && flags == FLAG_NX);
    CHECK(convert(H, S, tieUp, RM_RNE, flags) == H_ONE + 2);
    CHECK(convert(H, S, tieDown, RM_RMM, flags) == H_ONE + 1);
    CHECK(convert(H, S, tieDown, RM_RUP, flags) == H_ONE + 1);
    CHECK(convert(H, S, tieDown, RM_RDN, flags) == H_ONE);
    CHECK(convert(H, S, tieDown, RM_RTZ, flags) == H_ONE);
    const u32 negTie = tieDown | 0x80000000;
    CHECK(convert(H, S, negTie, RM_RDN, flags) == H_NEG_ONE + 1);
    CHECK(convert(H, S, negTie, RM_RUP, flags) == H_NEG_ONE);
    CHECK(convert(H, S, negTie, RM_RMM, flags) == H_NEG_ONE + 1);
    // Exact values raise nothing.
    flags = 0;
    CHECK(convert(H, S, bits(-2.0f), RM_RNE, flags) == 0xc000 && flags == 0);
    CHECK(convert(H, S, bits(65504.0f), RM_RNE, flags) == H_MAX && flags == 0);
    CHECK(convert(H, D, dbits(0.5), RM_RUP, flags) == 0x3800 && flags == 0);
}

static void overflow() {
    unsigned flags = 0;
    // 65520 is halfway between the largest half and 2^16, so RNE goes to inf.
    CHECK(convert(H, S, bits(65520.0f), RM_RNE, flags) == H_INF && flags == (FLAG_OF | FLAG_NX));
    flags = 0;
    CHECK(convert(H, S, bits(65519.0f), RM_RNE, flags) == H_MAX && flags == FLAG_NX);
    // Overflow stops at the largest finite unless rm rounds away from zero in
    // the value's direction.
    flags = 0;
    CHECK(convert(H, S, bits(70000.0f), RM_RTZ, flags) == H_MAX && flags == (FLAG_OF | FLAG_NX));
    CHECK(convert(H, S, bits(70000.0f), RM_RUP, flags) == H_INF);
    CHECK(convert(H, S, bits(70000.0f), RM_RDN, flags) == H_MAX);
    CHECK(convert(H, S, bits(70000.0f), RM_RMM, flags) == H_INF);
    CHECK(convert(H, D, dbits(-1e10), RM_RDN, flags) == H_NEG_INF);
    CHECK(convert(H, D, dbits(-1e10), RM_RUP, flags) == (0x8000 | H_MAX));
    CHECK(convert(H, D, dbits(-1e10), RM_RTZ, flags) == (0x8000 | H_MAX));
    // Infinities convert without overflowing.
    flags = 0;
    CHECK(convert(H, S, 0x7f800000, RM_RTZ, flags) == H_INF && flags == 0);
    CHECK(convert(H, D, 0xfff0000000000000ull, RM_RNE, flags) == H_NEG_INF && flags == 0);
}

static void subnormals() {
    unsigned flags = 0;
    // The smallest subnormal half is exact, and exact means no UF.
    CHECK(convert(H, S, bits(std::ldexp(1.0f, -24)), RM_RNE, flags) == 0x0001 && flags == 0);
    CHECK(convert(H, D, dbits(std::ldexp(5.0, -24)), RM_RNE, flags) == 0x0005 && flags == 0);
    // Half of it ties to zero under RNE, and up under RUP; both are tiny.
    CHECK(convert(H, S, bits(std::ldexp(1.0f, -25)), RM_RNE, flags) == 0
          && flags == (FLAG_UF | FLAG_NX));
    flags = 0;
    CHECK(convert(H, S, bits(std::ldexp(1.0f, -25)), RM_RUP, flags) == 0x0001
          && flags == (FLAG_UF | FLAG_NX));
    CHECK(convert(H, S, bits(std::ldexp(3.0f, -26)), RM_RNE, flags) == 0x0001);
    CHECK(convert(H, S, bits(-std::ldexp(1.0f, -30)), RM_RDN, flags) == 0x8001);
    CHECK(convert(H, D, dbits(1e-10), RM_RNE, flags) == 0);
    CHECK(convert(H, D, dbits(-1e-10), RM_RNE, flags) == 0x8000);
    // Tininess is detected after rounding: just under 2^-14, a value that
    // rounds up to the smallest normal at full precision is not tiny.
    flags = 0;
    CHECK(convert(H, S, bits(std::ldexp(1.0f, -14) - std::ldexp(1.0f, -26)), RM_RNE, flags)
          == H_MIN_NORMAL && flags == FLAG_NX);
    // ... but under RTZ it stays subnormal, and is.
    flags = 0;
    CHECK(convert(H, S, bits(std::ldexp(1.0f, -14) - std::ldexp(1.0f, -26)), RM_RTZ, flags)
          == 0x03ff && flags == (FLAG_UF | FLAG_NX));
    // Widening a subnormal half is exact.
    flags = 0;
    CHECK(convert(S, H, 0x0001, RM_RNE, flags) == bits(std::ldexp(1.0f, -24)) && flags == 0);
    CHECK(convert(D, H, 0x83ff, RM_RNE, flags) == dbits(-std::ldexp(1023.0, -24)) && flags == 0);
}

static void widening() {
    unsigned flags = 0;
    CHECK(convert(S, H, H_ONE, RM_RNE, flags) == bits(1.0f) && flags == 0);
    CHECK(convert(S, H, H_MAX, RM_RTZ, flags) == bits(65504.0f) && flags == 0);
    CHECK(convert(D, H, H_MIN_NORMAL, RM_RNE, flags) == dbits(std::ldexp(1.0, -14)));
    CHECK(convert(S, H, H_NEG_INF, RM_RNE, flags) == 0xff800000);
    CHECK(convert(D, H, 0x8000, RM_RNE, flags) == 0x8000000000000000ull && flags == 0);
}

static void nans() {
    unsigned flags = 0;
    // NaNs come out canonical, and NV only for a signaling one -- even
    // through an exact widening.
    CHECK(convert(S, H, 0x7e01, RM_RNE, flags) == F32_CANONICAL_NAN && flags == 0);
    CHECK(convert(S, H, H_SNAN, RM_RNE, flags) == F32_CANONICAL_NAN && flags == FLAG_NV);
    flags = 0;
    CHECK(convert(D, H, 0xfd00, RM_RNE, flags) == F64_CANONICAL_NAN && flags == FLAG_NV);
    flags = 0;
    CHECK(convert(H, S, 0xffc12345, RM_RNE, flags) == F16_CANONICAL_NAN && flags == 0);
    CHECK(convert(H, S, 0x7f800001, RM_RNE, flags) == F16_CANONICAL_NAN && flags == FLAG_NV);
    flags = 0;
    CHECK(convert(H, D, 0x7ff0000000000001ull, RM_RNE, flags) == F16_CANONICAL_NAN
          && flags == FLAG_NV);
}

static void singleRounding() {
    unsigned flags = 0;
    // 1 + 2^-11 + 2^-30 lies just above a half-precision tie. Rounding to a
    // single first would drop the 2^-30 and leave an exact tie, which RNE
    // sends down; FCVT.H.D rounds once and goes up.
    const u64 x = dbits(1.0 + std::ldexp(1.0, -11) + std::ldexp(1.0, -30));
    CHECK(convert(H, D, x, RM_RNE, flags) == H_ONE + 1 && flags == FLAG_NX);
    CHECK(convert(H, S, static_cast<u32>(convert(S, D, x, RM_RNE, flags)), RM_RNE, flags)
          == H_ONE);
}

// --- The hart side.

constexpr u32 opFp(u32 funct5, u32 fmt, u32 rs2, u32 rs1, u32 rm, u32 rd) {
    return (funct5 << 27) | (fmt << 25) | (rs2 << 20) | (rs1 << 15) | (rm << 12) | (rd << 7)
         | OPCODE_OP_FP;
}

constexpr u32 flh(u32 rd, u32 rs1, i32 imm) {
    return (static_cast<u32>(imm & 0xfff) << 20) | (rs1 << 15) | (FUNCT3_FLH << 12) | (rd << 7)
         | OPCODE_LOAD_FP;
}

constexpr u32 fsh(u32 rs2, u32 rs1, i32 imm) {
    const u32 u = static_cast<u32>(imm & 0xfff);
    return ((u >> 5) << 25) | (rs2 << 20) | (rs1 << 15) | (FUNCT3_FSH << 12) | ((u & 0x1f) << 7)
         | OPCODE_STORE_FP;
}

constexpr u32 fmadd(u32 fmt, u32 rs3, u32 rs2, u32 rs1, u32 rm, u32 rd) {
    return (rs3 << 27) | (fmt << 25) | (rs2 << 20) | (rs1 << 15) | (rm << 12) | (rd << 7)
         | OPCODE_MADD;
}

constexpr u32 FCVT_S_H = opFp(FUNCT5_FCVT_FP, FMT_S, FMT_H, 1, 0b111, 2);
constexpr u32 FCVT_D_H = opFp(FUNCT5_FCVT_FP, FMT_D, FMT_H, 1, 0b111, 2);
constexpr u32 FMV_X_H = opFp(FUNCT5_FMV_X_FCLASS, FMT_H, 0, 1, FUNCT3_FMV_X, 5);
constexpr u32 FMV_H_X = opFp(FUNCT5_FMV_FP_X, FMT_H, 0, 5, FUNCT3_FMV_FP_X, 2);

static u64 fsOf(const Hart &hart) {
    return (hart.csrs.regs[MSTATUS] >> MSTATUS_FS_SHIFT) & MSTATUS_FS_MASK;
}

static void runOne(Hart &hart, u32 raw, u64 fs = MSTATUS_FS_INITIAL) {
    MemRegion ram(RAM_BASE, RAM_SIZE);
    std::memcpy(&ram.data[0], &raw, 4);
    hart.memory.addRegion(ram);
    hart.reset(RAM_BASE);
    hart.csrs.regs[MTVEC] = TRAP_VECTOR;
    hart.csrs.regs[MSTATUS] &= ~(MSTATUS_FS_MASK << MSTATUS_FS_SHIFT);
    hart.csrs.regs[MSTATUS] |= fs << MSTATUS_FS_SHIFT;
}

static bool illegal(u32 raw, u64 fs = MSTATUS_FS_INITIAL) {
    Hart hart;
    runOne(hart, raw, fs);
    hart.step();
    return hart.trapped && hart.lastTrap.code == EXCEPTION_ILLEGAL_INSTR
        && hart.lastTrap.val == raw;
}

static void conversionsOnHart() {
    // fcvt.s.h f2, f1, dyn: a boxed half widens to a boxed single and marks
    // FS Dirty.
    {
        Hart hart;
        runOne(hart, FCVT_S_H);
        hart.fregs[1] = H_BOX | 0xc200;   // -3.0
        hart.step();
        CHECK(!hart.trapped && hart.fregs[2] == (S_BOX | bits(-3.0f)));
        CHECK(hart.csrs.regs[FCSR] == 0 && fsOf(hart) == MSTATUS_FS_DIRTY);
    }
    // A half not properly boxed -- only 32 ones above it -- is the canonical
    // NaN, quietly.
    {
        Hart hart;
        runOne(hart, FCVT_S_H);
        hart.fregs[1] = S_BOX | H_ONE;
        hart.step();
        CHECK(!hart.trapped && hart.fregs[2] == (S_BOX | F32_CANONICAL_NAN)
              && hart.csrs.regs[FCSR] == 0);
    }
    {
        Hart hart;
        runOne(hart, FCVT_D_H);
        hart.fregs[1] = H_BOX | H_SNAN;
        hart.step();
        CHECK(!hart.trapped && hart.fregs[2] == F64_CANONICAL_NAN
              && hart.csrs.regs[FCSR] == FLAG_NV);
    }
    // fcvt.h.s f2, f1, dyn with frm = RUP: rounds up and boxes in 48 ones.
    {
        Hart hart;
        runOne(hart, opFp(FUNCT5_FCVT_FP, FMT_H, FMT_S, 1, 0b111, 2));
        hart.csrs.regs[FCSR] = RM_RUP << FCSR_FRM_SHIFT;
        hart.fregs[1] = S_BOX | bits(1.0f + std::ldexp(1.0f, -20));
        hart.step();
        CHECK(!hart.trapped && hart.fregs[2] == (H_BOX | (H_ONE + 1))
              && (hart.csrs.regs[FCSR] & FCSR_FFLAGS_MASK) == FLAG_NX);
    }
    // An improperly boxed single converts as the canonical NaN.
    {
        Hart hart;
        runOne(hart, opFp(FUNCT5_FCVT_FP, FMT_H, FMT_S, 1, RM_RNE, 2));
        hart.fregs[1] = bits(1.0f);
        hart.step();
        CHECK(!hart.trapped && hart.fregs[2] == (H_BOX | F16_CANONICAL_NAN)
              && hart.csrs.regs[FCSR] == 0);
    }
    // fcvt.h.d f2, f1, rtz overflows to the largest finite.
    {
        Hart hart;
        runOne(hart, opFp(FUNCT5_FCVT_FP, FMT_H, FMT_D, 1, RM_RTZ, 2));
        hart.fregs[1] = dbits(1e6);
        hart.step();
        CHECK(!hart.trapped && hart.fregs[2] == (H_BOX | H_MAX)
              && hart.csrs.regs[FCSR] == (FLAG_OF | FLAG_NX));
    }
    // A reserved rm is illegal even for the exact widenings, and so is DYN
    // while frm holds a reserved mode.
    CHECK(illegal(opFp(FUNCT5_FCVT_FP, FMT_S, FMT_H, 1, 0b101, 2)));
    CHECK(illegal(opFp(FUNCT5_FCVT_FP, FMT_D, FMT_H, 1, 0b110, 2)));
    CHECK(illegal(opFp(FUNCT5_FCVT_FP, FMT_H, FMT_D, 1, 0b101, 2)));
    {
        Hart hart;
        runOne(hart, FCVT_S_H);
        hart.csrs.regs[FCSR] = 0b101 << FCSR_FRM_SHIFT;
        hart.step();
        CHECK(hart.trapped && hart.lastTrap.code == EXCEPTION_ILLEGAL_INSTR);
    }
}

static void moves() {
    // fmv.x.h sign-extends the raw low 16 bits, boxed or not.
    {
        Hart hart;
        runOne(hart, FMV_X_H);
        hart.fregs[1] = 0x123456789abc8001ull;
        hart.step();
        CHECK(!hart.trapped && hart.regs[5] == 0xffffffffffff8001ull);
    }
    {
        Hart hart;
        runOne(hart, FMV_X_H);
        hart.fregs[1] = H_BOX | 0x7001;
        hart.step();
        CHECK(!hart.trapped && hart.regs[5] == 0x7001);
    }
    // fmv.h.x keeps the low 16 bits and boxes them, and marks FS Dirty.
    {
        Hart hart;
        runOne(hart, FMV_H_X);
        hart.regs[5] = 0x1234567890abcdefull;
        hart.step();
        CHECK(!hart.trapped && hart.fregs[2] == (H_BOX | 0xcdef));
        CHECK(fsOf(hart) == MSTATUS_FS_DIRTY);
    }
    // rs2 and funct3 are fixed.
    CHECK(illegal(opFp(FUNCT5_FMV_X_FCLASS, FMT_H, 1, 1, FUNCT3_FMV_X, 5)));
    CHECK(illegal(opFp(FUNCT5_FMV_FP_X, FMT_H, 0, 5, 0b010, 2)));
}

static void loadsAndStores() {
    // flh boxes; fsh writes the low 16 bits whatever the boxing, so a round
    // trip of an unboxed register keeps only those.
    {
        Hart hart;
        runOne(hart, flh(2, 10, 6));
        hart.regs[10] = DATA;
        hart.store(DATA + 6, 2, 0xbeef);
        hart.step();
        CHECK(!hart.trapped && hart.fregs[2] == (H_BOX | 0xbeef));
        CHECK(fsOf(hart) == MSTATUS_FS_DIRTY);
    }
    {
        Hart hart;
        runOne(hart, fsh(3, 10, -2));
        hart.regs[10] = DATA + 2;
        hart.store(DATA, 4, 0x11111111);
        hart.fregs[3] = 0x00000000deadcafeull;
        hart.step();
        CHECK(!hart.trapped && hart.load(DATA, 4) == 0x1111cafe);
        // A store changes no f register, so FS stays as it was.
        CHECK(fsOf(hart) == MSTATUS_FS_INITIAL);
    }
    // Misaligned halfwords are handled like LH/SH's: no trap.
    {
        Hart hart;
        runOne(hart, flh(2, 10, 1));
        hart.regs[10] = DATA;
        hart.store(DATA, 4, 0x00abcd00);
        hart.step();
        CHECK(!hart.trapped && hart.fregs[2] == (H_BOX | 0xabcd));
    }
    // Outside memory they fault with the address, as FLW/FSW do.
    {
        Hart hart;
        runOne(hart, flh(2, 10, 0));
        hart.regs[10] = 0x10;
        hart.fregs[2] = 7;
        hart.step();
        CHECK(hart.trapped && hart.lastTrap.code == EXCEPTION_LOAD_ACCESS
              && hart.lastTrap.val == 0x10 && hart.fregs[2] == 7);
    }
    {
        Hart hart;
        runOne(hart, fsh(2, 10, 0));
        hart.regs[10] = 0x20;
        hart.step();
        CHECK(hart.trapped && hart.lastTrap.code == EXCEPTION_STORE_ACCESS
              && hart.lastTrap.val == 0x20);
    }
}

static void fsGate() {
    // FS Off makes every Zfhmin instruction illegal, ahead of a bad address.
    CHECK(illegal(flh(2, 0, 0x10), MSTATUS_FS_OFF));
    CHECK(illegal(fsh(2, 0, 0x10), MSTATUS_FS_OFF));
    CHECK(illegal(FMV_X_H, MSTATUS_FS_OFF));
    CHECK(illegal(FMV_H_X, MSTATUS_FS_OFF));
    CHECK(illegal(FCVT_S_H, MSTATUS_FS_OFF));
    CHECK(illegal(opFp(FUNCT5_FCVT_FP, FMT_H, FMT_D, 1, RM_RNE, 2), MSTATUS_FS_OFF));
}

static void zfhOnly() {
    // Arithmetic, sign injection, compares, FCLASS and the integer
    // conversions in H are Zfh's.
    CHECK(illegal(opFp(FUNCT5_FADD, FMT_H, 2, 1, RM_RNE, 3)));
    CHECK(illegal(opFp(FUNCT5_FSQRT, FMT_H, 0, 1, RM_RNE, 3)));
    CHECK(illegal(opFp(FUNCT5_FSGNJ, FMT_H, 2, 1, FUNCT3_FSGNJ, 3)));
    CHECK(illegal(opFp(FUNCT5_FMINMAX, FMT_H, 2, 1, FUNCT3_FMIN, 3)));
    CHECK(illegal(opFp(FUNCT5_FCMP, FMT_H, 2, 1, FUNCT3_FEQ, 5)));
    CHECK(illegal(opFp(FUNCT5_FMV_X_FCLASS, FMT_H, 0, 1, FUNCT3_FCLASS, 5)));
    CHECK(illegal(opFp(FUNCT5_FCVT_INT_FP, FMT_H, RS2_FCVT_W, 1, RM_RNE, 5)));
    CHECK(illegal(opFp(FUNCT5_FCVT_FP_INT, FMT_H, RS2_FCVT_L, 5, RM_RNE, 2)));
    CHECK(illegal(fmadd(FMT_H, 3, 2, 1, RM_RNE, 4)));
    // Converting H to itself is no instruction, and Q is absent.
    CHECK(illegal(opFp(FUNCT5_FCVT_FP, FMT_H, FMT_H, 1, RM_RNE, 2)));
    CHECK(illegal(opFp(FUNCT5_FCVT_FP, FMT_H, 0b11, 1, RM_RNE, 2)));
    CHECK(illegal(opFp(FUNCT5_FCVT_FP, FMT_S, 0b11, 1, RM_RNE, 2)));
    // Zfa's .H forms need Zfh (FLI.H: Zfh or Zvfh).
    CHECK(illegal(opFp(FUNCT5_FMV_FP_X, FMT_H, RS2_FLI, 16, FUNCT3_FLI, 2)));
    CHECK(illegal(opFp(FUNCT5_FMINMAX, FMT_H, 2, 1, FUNCT3_FMINM, 3)));
    CHECK(illegal(opFp(FUNCT5_FMINMAX, FMT_H, 2, 1, FUNCT3_FMAXM, 3)));
    CHECK(illegal(opFp(FUNCT5_FCVT_FP, FMT_H, RS2_FROUND, 1, RM_RNE, 2)));
    CHECK(illegal(opFp(FUNCT5_FCVT_FP, FMT_H, RS2_FROUNDNX, 1, RM_RNE, 2)));
    CHECK(illegal(opFp(FUNCT5_FCMP, FMT_H, 2, 1, FUNCT3_FLEQ, 5)));
    CHECK(illegal(opFp(FUNCT5_FCMP, FMT_H, 2, 1, FUNCT3_FLTQ, 5)));
}

int main() {
    roundingModes();
    overflow();
    subnormals();
    widening();
    nans();
    singleRounding();
    conversionsOnHart();
    moves();
    loadsAndStores();
    fsGate();
    zfhOnly();
    if (failures) {
        std::fprintf(stderr, "zfhmin: %d check(s) failed\n", failures);
        return 1;
    }
    std::puts("zfhmin: all checks passed");
    return 0;
}
