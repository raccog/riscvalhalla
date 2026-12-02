// Directed tests for the F extension: the soft-float core's corners that
// rv64uf never reaches (RMM, tininess after rounding, the fixed results of
// invalid conversions) and the hart's FP state plumbing (mstatus.FS, rounding
// mode resolution, NaN-boxing).

#include "rv64gc.h"
#include "softfp.h"

#include <bit>
#include <cmath>
#include <cstdio>

using namespace softfp;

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

// Host floats only build operands, and only exactly representable ones.
static u32 bits(float f) { return std::bit_cast<u32>(f); }

constexpr u32 POS_ZERO = 0x00000000;
constexpr u32 NEG_ZERO = 0x80000000;
constexpr u32 ONE = 0x3f800000;
constexpr u32 POS_INF = 0x7f800000;
constexpr u32 NEG_INF = 0xff800000;
constexpr u32 QUIET_NAN = 0x7fc00000;
constexpr u32 SIGNALING_NAN = 0x7f800001;
constexpr u32 MAX_FINITE = 0x7f7fffff;
constexpr u32 MIN_NORMAL = 0x00800000;

static void rounding() {
    // 1 + 2^-24 is exactly halfway between 1 and its successor: ties-to-even
    // stays at 1, ties-away goes up.
    const u32 halfUlp = 0x33800000;
    unsigned flags = 0;
    CHECK(f32Add(ONE, halfUlp, RM_RNE, flags) == ONE && flags == FLAG_NX);
    flags = 0;
    CHECK(f32Add(ONE, halfUlp, RM_RMM, flags) == ONE + 1 && flags == FLAG_NX);

    // An exact cancellation is +0, except rounding down, where it is -0.
    flags = 0;
    CHECK(f32Sub(ONE, ONE, RM_RNE, flags) == POS_ZERO && flags == 0);
    CHECK(f32Sub(ONE, ONE, RM_RDN, flags) == NEG_ZERO && flags == 0);

    // Overflow stops at the largest finite value unless rounding goes away
    // from zero in the result's direction.
    flags = 0;
    CHECK(f32Mul(MAX_FINITE, bits(2.0f), RM_RTZ, flags) == MAX_FINITE
          && flags == (FLAG_OF | FLAG_NX));
    CHECK(f32Mul(MAX_FINITE | NEG_ZERO, bits(2.0f), RM_RUP, flags) == (MAX_FINITE | NEG_ZERO));
    CHECK(f32Mul(MAX_FINITE | NEG_ZERO, bits(2.0f), RM_RDN, flags) == NEG_INF);
}

static void tininess() {
    // (2^25 - 1) * 2^-151 = (31 * 601) * 2^-75 * 1801 * 2^-76 lies just
    // under 2^-126. Rounded to 24 bits with an unbounded exponent it carries
    // up to 2^-126, so it is not tiny after rounding -- RISC-V's rule -- and
    // raises NX without UF, though a before-rounding host would raise both.
    const u32 a = bits(std::ldexp(18631.0f, -75));
    const u32 b = bits(std::ldexp(1801.0f, -76));
    unsigned flags = 0;
    CHECK(f32Mul(a, b, RM_RNE, flags) == MIN_NORMAL && flags == FLAG_NX);
    // Rounded toward zero it stays below 2^-126, tiny and inexact.
    flags = 0;
    CHECK(f32Mul(a, b, RM_RTZ, flags) == MIN_NORMAL - 1 && flags == (FLAG_NX | FLAG_UF));
    // An exact subnormal result raises nothing at all.
    flags = 0;
    CHECK(f32Mul(0x00000002, bits(0.5f), RM_RNE, flags) == 0x00000001 && flags == 0);
}

static void conversions() {
    unsigned flags = 0;
    // FCVT.WU.S sign-extends its 32-bit result like every other W result.
    CHECK(f32ToInt(bits(3e9f), 32, false, RM_RTZ, flags) == 0xffffffffb2d05e00ull
          && flags == 0);
    // A negative value that rounds to zero is a valid unsigned zero...
    CHECK(f32ToInt(bits(-0.25f), 32, false, RM_RNE, flags) == 0 && flags == FLAG_NX);
    // ...but one that rounds to -1 is out of range: zero, and NV without NX.
    flags = 0;
    CHECK(f32ToInt(bits(-0.75f), 32, false, RM_RNE, flags) == 0 && flags == FLAG_NV);
    flags = 0;
    CHECK(f32ToInt(QUIET_NAN, 32, true, RM_RNE, flags) == 0x7fffffff && flags == FLAG_NV);
    flags = 0;
    CHECK(f32ToInt(NEG_INF, 64, true, RM_RNE, flags) == 0x8000000000000000ull
          && flags == FLAG_NV);
    flags = 0;
    CHECK(f32ToInt(bits(-2147483648.0f), 32, true, RM_RNE, flags) == 0xffffffff80000000ull
          && flags == 0);
    flags = 0;
    CHECK(f32ToInt(bits(2147483648.0f), 32, true, RM_RNE, flags) == 0x7fffffff
          && flags == FLAG_NV);
    flags = 0;
    CHECK(f32FromInt(0x80000000, 32, true, RM_RNE, flags) == bits(-2147483648.0f)
          && flags == 0);
    CHECK(f32FromInt(0xffffffff, 32, false, RM_RTZ, flags) == bits(4294967040.0f)
          && flags == FLAG_NX);
}

static void nans() {
    unsigned flags = 0;
    // inf * 0 is invalid even with a quiet NaN addend.
    CHECK(f32MulAdd(POS_INF, POS_ZERO, QUIET_NAN, false, false, RM_RNE, flags) == QUIET_NAN
          && flags == FLAG_NV);
    // A quiet NaN operand is not invalid, and its payload does not survive.
    flags = 0;
    CHECK(f32Add(0x7fc12345, ONE, RM_RNE, flags) == QUIET_NAN && flags == 0);
    CHECK(f32Sqrt(bits(-1.0f), RM_RNE, flags) == QUIET_NAN && flags == FLAG_NV);
    flags = 0;
    CHECK(f32Sqrt(NEG_ZERO, RM_RNE, flags) == NEG_ZERO && flags == 0);

    CHECK(f32Min(NEG_ZERO, POS_ZERO, flags) == NEG_ZERO);
    CHECK(f32Max(NEG_ZERO, POS_ZERO, flags) == POS_ZERO);
    CHECK(f32Min(QUIET_NAN, ONE, flags) == ONE && flags == 0);
    CHECK(f32Max(QUIET_NAN, QUIET_NAN, flags) == QUIET_NAN && flags == 0);
    CHECK(f32Min(SIGNALING_NAN, ONE, flags) == ONE && flags == FLAG_NV);

    flags = 0;
    CHECK(!f32Eq(QUIET_NAN, ONE, flags) && flags == 0);
    CHECK(f32Eq(NEG_ZERO, POS_ZERO, flags) && flags == 0);
    CHECK(!f32Lt(NEG_ZERO, POS_ZERO, flags) && flags == 0);
    CHECK(!f32Lt(QUIET_NAN, ONE, flags) && flags == FLAG_NV);

    CHECK(f32Classify(SIGNALING_NAN) == 1u << 8);
    CHECK(f32Classify(0x80000001) == 1u << 2);
}

// --- The hart side.

constexpr u32 opFp(u32 funct7, u32 rs2, u32 rs1, u32 rm, u32 rd) {
    return (funct7 << 25) | (rs2 << 20) | (rs1 << 15) | (rm << 12) | (rd << 7) | OPCODE_OP_FP;
}

constexpr u32 csrrs(u32 rd, u32 csr) {
    return (csr << 20) | (FUNCT3_CSRRS << 12) | (rd << 7) | OPCODE_SYSTEM;
}

constexpr u32 FADD_F3_F1_F2_RNE = opFp(FUNCT7_FADD_S, 2, 1, 0b000, 3);

// Runs one instruction from a fresh hart in M-mode with mstatus.FS set to `fs`.
static void runOne(Hart &hart, u32 raw, u64 fs) {
    MemRegion ram(RAM_BASE, RAM_SIZE);
    std::memcpy(&ram.data[0], &raw, 4);
    hart.memory.addRegion(ram);
    hart.reset(RAM_BASE);
    hart.csrs.regs[MTVEC] = TRAP_VECTOR;
    hart.csrs.regs[MSTATUS] |= fs << MSTATUS_FS_SHIFT;
}

static u64 fsOf(const Hart &hart) {
    return (hart.csrs.regs[MSTATUS] >> MSTATUS_FS_SHIFT) & MSTATUS_FS_MASK;
}

static void fpState() {
    // FS Off makes an FP instruction and an fcsr access alike illegal.
    {
        Hart hart;
        runOne(hart, FADD_F3_F1_F2_RNE, MSTATUS_FS_OFF);
        hart.step();
        CHECK(hart.trapped && hart.lastTrap.code == EXCEPTION_ILLEGAL_INSTR
              && hart.lastTrap.val == FADD_F3_F1_F2_RNE);
    }
    {
        Hart hart;
        runOne(hart, csrrs(5, FFLAGS), MSTATUS_FS_OFF);
        hart.step();
        CHECK(hart.trapped && hart.lastTrap.code == EXCEPTION_ILLEGAL_INSTR);
    }
    // Reading fcsr leaves the state Clean; writing an f register dirties it.
    {
        Hart hart;
        runOne(hart, csrrs(5, FCSR), MSTATUS_FS_CLEAN);
        hart.step();
        CHECK(!hart.trapped && fsOf(hart) == MSTATUS_FS_CLEAN);
    }
    {
        Hart hart;
        runOne(hart, FADD_F3_F1_F2_RNE, MSTATUS_FS_INITIAL);
        hart.fregs[1] = 0xffffffff00000000ull | ONE;
        hart.fregs[2] = 0xffffffff00000000ull | ONE;
        hart.step();
        CHECK(!hart.trapped && hart.fregs[3] == (0xffffffff00000000ull | bits(2.0f)));
        CHECK(fsOf(hart) == MSTATUS_FS_DIRTY && (hart.csrs.regs[MSTATUS] & MSTATUS_SD));
    }
    // rm 5 is reserved, and so is a dynamic rm while frm holds 5.
    {
        Hart hart;
        runOne(hart, opFp(FUNCT7_FADD_S, 2, 1, 0b101, 3), MSTATUS_FS_INITIAL);
        hart.step();
        CHECK(hart.trapped && hart.lastTrap.code == EXCEPTION_ILLEGAL_INSTR);
    }
    {
        Hart hart;
        runOne(hart, opFp(FUNCT7_FADD_S, 2, 1, RM_DYN, 3), MSTATUS_FS_INITIAL);
        hart.csrs.regs[FCSR] = 5 << FCSR_FRM_SHIFT;
        hart.step();
        CHECK(hart.trapped && hart.lastTrap.code == EXCEPTION_ILLEGAL_INSTR);
    }
}

static void nanBoxing() {
    // An operand whose upper half is not all ones reads as the canonical NaN,
    // even to sign injection, which otherwise passes NaNs through untouched.
    {
        Hart hart;
        runOne(hart, opFp(FUNCT7_FSGNJ_S, 1, 1, FUNCT3_FSGNJN, 2), MSTATUS_FS_INITIAL);
        hart.fregs[1] = ONE;
        hart.step();
        CHECK(!hart.trapped && hart.fregs[2] == (0xffffffff00000000ull | QUIET_NAN | NEG_ZERO));
    }
    // FMV.X.W moves the raw low half regardless, sign-extended.
    {
        Hart hart;
        runOne(hart, opFp(FUNCT7_FMV_X_W_FCLASS, 0, 1, FUNCT3_FMV_X_W, 5), MSTATUS_FS_INITIAL);
        hart.fregs[1] = 0x00000000bf800000ull;
        hart.step();
        CHECK(!hart.trapped && hart.regs[5] == 0xffffffffbf800000ull);
        CHECK(fsOf(hart) == MSTATUS_FS_INITIAL);
    }
}

int main() {
    rounding();
    tininess();
    conversions();
    nans();
    fpState();
    nanBoxing();
    if (failures) {
        std::fprintf(stderr, "fpu: %d check(s) failed\n", failures);
        return 1;
    }
    std::puts("fpu: all checks passed");
    return 0;
}
