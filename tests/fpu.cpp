// Directed tests for the F and D extensions: the soft-float core's corners
// that rv64uf and rv64ud never reach (RMM, tininess after rounding, the fixed results of
// invalid conversions) and the hart's FP state plumbing (mstatus.FS, rounding
// mode resolution, NaN-boxing).

#include "rv64gc.h"
#include "softfp.h"

#include <bit>
#include <cmath>
#include <cstdio>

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

// Host floats only build operands, and only exactly representable ones.
static u32 bits(float f) { return std::bit_cast<u32>(f); }
static u64 dbits(double d) { return std::bit_cast<u64>(d); }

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
    CHECK(add(S, ONE, halfUlp, RM_RNE, flags) == ONE && flags == FLAG_NX);
    flags = 0;
    CHECK(add(S, ONE, halfUlp, RM_RMM, flags) == ONE + 1 && flags == FLAG_NX);

    // An exact cancellation is +0, except rounding down, where it is -0.
    flags = 0;
    CHECK(sub(S, ONE, ONE, RM_RNE, flags) == POS_ZERO && flags == 0);
    CHECK(sub(S, ONE, ONE, RM_RDN, flags) == NEG_ZERO && flags == 0);

    // Overflow stops at the largest finite value unless rounding goes away
    // from zero in the result's direction.
    flags = 0;
    CHECK(mul(S, MAX_FINITE, bits(2.0f), RM_RTZ, flags) == MAX_FINITE
          && flags == (FLAG_OF | FLAG_NX));
    CHECK(mul(S, MAX_FINITE | NEG_ZERO, bits(2.0f), RM_RUP, flags) == (MAX_FINITE | NEG_ZERO));
    CHECK(mul(S, MAX_FINITE | NEG_ZERO, bits(2.0f), RM_RDN, flags) == NEG_INF);
}

static void tininess() {
    // (2^25 - 1) * 2^-151 = (31 * 601) * 2^-75 * 1801 * 2^-76 lies just
    // under 2^-126. Rounded to 24 bits with an unbounded exponent it carries
    // up to 2^-126, so it is not tiny after rounding -- RISC-V's rule -- and
    // raises NX without UF, though a before-rounding host would raise both.
    const u32 a = bits(std::ldexp(18631.0f, -75));
    const u32 b = bits(std::ldexp(1801.0f, -76));
    unsigned flags = 0;
    CHECK(mul(S, a, b, RM_RNE, flags) == MIN_NORMAL && flags == FLAG_NX);
    // Rounded toward zero it stays below 2^-126, tiny and inexact.
    flags = 0;
    CHECK(mul(S, a, b, RM_RTZ, flags) == MIN_NORMAL - 1 && flags == (FLAG_NX | FLAG_UF));
    // An exact subnormal result raises nothing at all.
    flags = 0;
    CHECK(mul(S, 0x00000002, bits(0.5f), RM_RNE, flags) == 0x00000001 && flags == 0);
}

static void conversions() {
    unsigned flags = 0;
    // FCVT.WU.S sign-extends its 32-bit result like every other W result.
    CHECK(toInt(S, bits(3e9f), 32, false, RM_RTZ, flags) == 0xffffffffb2d05e00ull
          && flags == 0);
    // A negative value that rounds to zero is a valid unsigned zero...
    CHECK(toInt(S, bits(-0.25f), 32, false, RM_RNE, flags) == 0 && flags == FLAG_NX);
    // ...but one that rounds to -1 is out of range: zero, and NV without NX.
    flags = 0;
    CHECK(toInt(S, bits(-0.75f), 32, false, RM_RNE, flags) == 0 && flags == FLAG_NV);
    flags = 0;
    CHECK(toInt(S, QUIET_NAN, 32, true, RM_RNE, flags) == 0x7fffffff && flags == FLAG_NV);
    flags = 0;
    CHECK(toInt(S, NEG_INF, 64, true, RM_RNE, flags) == 0x8000000000000000ull
          && flags == FLAG_NV);
    flags = 0;
    CHECK(toInt(S, bits(-2147483648.0f), 32, true, RM_RNE, flags) == 0xffffffff80000000ull
          && flags == 0);
    flags = 0;
    CHECK(toInt(S, bits(2147483648.0f), 32, true, RM_RNE, flags) == 0x7fffffff
          && flags == FLAG_NV);
    flags = 0;
    CHECK(fromInt(S, 0x80000000, 32, true, RM_RNE, flags) == bits(-2147483648.0f)
          && flags == 0);
    CHECK(fromInt(S, 0xffffffff, 32, false, RM_RTZ, flags) == bits(4294967040.0f)
          && flags == FLAG_NX);
}

static void nans() {
    unsigned flags = 0;
    // inf * 0 is invalid even with a quiet NaN addend.
    CHECK(mulAdd(S, POS_INF, POS_ZERO, QUIET_NAN, false, false, RM_RNE, flags) == QUIET_NAN
          && flags == FLAG_NV);
    // A quiet NaN operand is not invalid, and its payload does not survive.
    flags = 0;
    CHECK(add(S, 0x7fc12345, ONE, RM_RNE, flags) == QUIET_NAN && flags == 0);
    CHECK(sqrt(S, bits(-1.0f), RM_RNE, flags) == QUIET_NAN && flags == FLAG_NV);
    flags = 0;
    CHECK(sqrt(S, NEG_ZERO, RM_RNE, flags) == NEG_ZERO && flags == 0);

    CHECK(min(S, NEG_ZERO, POS_ZERO, flags) == NEG_ZERO);
    CHECK(max(S, NEG_ZERO, POS_ZERO, flags) == POS_ZERO);
    CHECK(min(S, QUIET_NAN, ONE, flags) == ONE && flags == 0);
    CHECK(max(S, QUIET_NAN, QUIET_NAN, flags) == QUIET_NAN && flags == 0);
    CHECK(min(S, SIGNALING_NAN, ONE, flags) == ONE && flags == FLAG_NV);

    flags = 0;
    CHECK(!eq(S, QUIET_NAN, ONE, flags) && flags == 0);
    CHECK(eq(S, NEG_ZERO, POS_ZERO, flags) && flags == 0);
    CHECK(!lt(S, NEG_ZERO, POS_ZERO, flags) && flags == 0);
    CHECK(!lt(S, QUIET_NAN, ONE, flags) && flags == FLAG_NV);

    CHECK(classify(S, SIGNALING_NAN) == 1u << 8);
    CHECK(classify(S, 0x80000001) == 1u << 2);
}

static void doubles() {
    // binary64's own after-rounding tininess case: (2^54 - 1) * 2^-1076,
    // built from (2^18 - 1) * (2^36 + 2^18 + 1), carries up to 2^-1022.
    const u64 a = dbits(std::ldexp(262143.0, -538));
    const u64 b = dbits(std::ldexp(68719738881.0, -538));
    unsigned flags = 0;
    CHECK(mul(D, a, b, RM_RNE, flags) == 0x0010000000000000ull && flags == FLAG_NX);

    // A NaN's payload does not survive, in either format.
    flags = 0;
    CHECK(add(D, 0x7ff8000000012345ull, dbits(1.0), RM_RNE, flags) == F64_CANONICAL_NAN
          && flags == 0);

    flags = 0;
    CHECK(fromInt(D, (1ull << 53) + 1, 64, false, RM_RNE, flags) == dbits(9007199254740992.0)
          && flags == FLAG_NX);
    flags = 0;
    CHECK(toInt(D, dbits(9223372036854775808.0), 64, true, RM_RNE, flags)
          == 0x7fffffffffffffffull && flags == FLAG_NV);
    flags = 0;
    CHECK(toInt(D, dbits(9223372036854775808.0), 64, false, RM_RNE, flags)
          == 0x8000000000000000ull && flags == 0);
    CHECK(toInt(D, dbits(-9223372036854775808.0), 64, true, RM_RNE, flags)
          == 0x8000000000000000ull && flags == 0);
}

static void formatConversions() {
    unsigned flags = 0;
    // Narrowing rounds once, ties and all...
    const u64 halfway = dbits(1.0 + std::ldexp(1.0, -24));
    CHECK(convert(S, D, halfway, RM_RNE, flags) == ONE && flags == FLAG_NX);
    CHECK(convert(S, D, halfway, RM_RMM, flags) == ONE + 1);
    // ...overflowing as a single would...
    flags = 0;
    CHECK(convert(S, D, 0x7fefffffffffffffull, RM_RNE, flags) == POS_INF
          && flags == (FLAG_OF | FLAG_NX));
    CHECK(convert(S, D, 0x7fefffffffffffffull, RM_RTZ, flags) == MAX_FINITE);
    // ...and underflowing past the smallest subnormal to zero.
    flags = 0;
    CHECK(convert(S, D, dbits(1e-50), RM_RNE, flags) == POS_ZERO
          && flags == (FLAG_UF | FLAG_NX));

    // Widening is exact, a single's subnormals becoming normal doubles, but a
    // signaling NaN is still invalid and still comes out canonical.
    flags = 0;
    CHECK(convert(D, S, 0x00000001, RM_RNE, flags) == dbits(std::ldexp(1.0, -149))
          && flags == 0);
    CHECK(convert(D, S, SIGNALING_NAN, RM_RNE, flags) == F64_CANONICAL_NAN
          && flags == FLAG_NV);
}

// --- The hart side.

constexpr u32 opFp(u32 funct5, u32 fmt, u32 rs2, u32 rs1, u32 rm, u32 rd) {
    return (funct5 << 27) | (fmt << 25) | (rs2 << 20) | (rs1 << 15) | (rm << 12) | (rd << 7)
         | OPCODE_OP_FP;
}

constexpr u32 csrrs(u32 rd, u32 csr) {
    return (csr << 20) | (FUNCT3_CSRRS << 12) | (rd << 7) | OPCODE_SYSTEM;
}

constexpr u32 FADD_F3_F1_F2_RNE = opFp(FUNCT5_FADD, FMT_S, 2, 1, 0b000, 3);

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
        runOne(hart, opFp(FUNCT5_FADD, FMT_S, 2, 1, 0b101, 3), MSTATUS_FS_INITIAL);
        hart.step();
        CHECK(hart.trapped && hart.lastTrap.code == EXCEPTION_ILLEGAL_INSTR);
    }
    {
        Hart hart;
        runOne(hart, opFp(FUNCT5_FADD, FMT_S, 2, 1, RM_DYN, 3), MSTATUS_FS_INITIAL);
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
        runOne(hart, opFp(FUNCT5_FSGNJ, FMT_S, 1, 1, FUNCT3_FSGNJN, 2), MSTATUS_FS_INITIAL);
        hart.fregs[1] = ONE;
        hart.step();
        CHECK(!hart.trapped && hart.fregs[2] == (0xffffffff00000000ull | QUIET_NAN | NEG_ZERO));
    }
    // FMV.X.W moves the raw low half regardless, sign-extended.
    {
        Hart hart;
        runOne(hart, opFp(FUNCT5_FMV_X_FCLASS, FMT_S, 0, 1, FUNCT3_FMV_X, 5), MSTATUS_FS_INITIAL);
        hart.fregs[1] = 0x00000000bf800000ull;
        hart.step();
        CHECK(!hart.trapped && hart.regs[5] == 0xffffffffbf800000ull);
        CHECK(fsOf(hart) == MSTATUS_FS_INITIAL);
    }
}

static void doubleHart() {
    // A D instruction reads the whole register, so a boxed single is a NaN to
    // it -- a quiet one, so the result is canonical and nothing is raised.
    {
        Hart hart;
        runOne(hart, opFp(FUNCT5_FADD, FMT_D, 2, 1, 0b000, 3), MSTATUS_FS_INITIAL);
        hart.fregs[1] = 0xffffffff00000000ull | ONE;
        hart.fregs[2] = dbits(1.0);
        hart.step();
        CHECK(!hart.trapped && hart.fregs[3] == F64_CANONICAL_NAN && hart.csrs.regs[FCSR] == 0);
    }
    // FCVT.S.D boxes its result; FCVT.S.S is not an instruction, and neither
    // is anything in the H format.
    {
        Hart hart;
        runOne(hart, opFp(FUNCT5_FCVT_FP, FMT_S, FMT_D, 1, 0b000, 2), MSTATUS_FS_INITIAL);
        hart.fregs[1] = dbits(2.0);
        hart.step();
        CHECK(!hart.trapped && hart.fregs[2] == (0xffffffff00000000ull | bits(2.0f)));
    }
    {
        Hart hart;
        runOne(hart, opFp(FUNCT5_FCVT_FP, FMT_S, FMT_S, 1, 0b000, 2), MSTATUS_FS_INITIAL);
        hart.step();
        CHECK(hart.trapped && hart.lastTrap.code == EXCEPTION_ILLEGAL_INSTR);
    }
    {
        Hart hart;
        runOne(hart, opFp(FUNCT5_FADD, 0b10, 2, 1, 0b000, 3), MSTATUS_FS_INITIAL);
        hart.step();
        CHECK(hart.trapped && hart.lastTrap.code == EXCEPTION_ILLEGAL_INSTR);
    }
    // FMV.X.D moves all 64 bits, boxed single or not.
    {
        Hart hart;
        runOne(hart, opFp(FUNCT5_FMV_X_FCLASS, FMT_D, 0, 1, FUNCT3_FMV_X, 5), MSTATUS_FS_INITIAL);
        hart.fregs[1] = 0xffffffff3f800000ull;
        hart.step();
        CHECK(!hart.trapped && hart.regs[5] == 0xffffffff3f800000ull);
    }
    // C.FLDSP f1, 8(sp), which may name f0 where C.LDSP may not name x0.
    {
        Hart hart;
        runOne(hart, 0x20a2, MSTATUS_FS_INITIAL);
        hart.regs[2] = RAM_BASE + 0x100;
        hart.memory.write(RAM_BASE + 0x108, 8, dbits(3.5), Access::Store);
        hart.step();
        CHECK(!hart.trapped && hart.pc == RAM_BASE + 2 && hart.fregs[1] == dbits(3.5));
        CHECK(fsOf(hart) == MSTATUS_FS_DIRTY);
    }
    // With FS Off, C.FSD f0, 0(s0) traps, reporting its own 16 bits.
    {
        Hart hart;
        runOne(hart, 0xa000, MSTATUS_FS_OFF);
        hart.step();
        CHECK(hart.trapped && hart.lastTrap.code == EXCEPTION_ILLEGAL_INSTR
              && hart.lastTrap.val == 0xa000);
    }
}

int main() {
    rounding();
    tininess();
    conversions();
    nans();
    doubles();
    formatConversions();
    fpState();
    nanBoxing();
    doubleHart();
    if (failures) {
        std::fprintf(stderr, "fpu: %d check(s) failed\n", failures);
        return 1;
    }
    std::puts("fpu: all checks passed");
    return 0;
}
