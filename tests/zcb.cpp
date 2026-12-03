// Directed tests for Zcb, covering what its arch tests do not: the reserved
// encodings beside it, the sign/zero split that bit 6 makes between C.LH and
// C.LHU, the reversed offset bits of C.LBU/C.SB, and the 16-bit tval a
// faulting Zcb instruction reports. C.EBREAK is checked here too: it is Zca's,
// but it is the one compressed trap that reports a pc rather than the
// instruction, and nothing else here sets up a bare hart to step.

#include "rv64gc.h"

#include <cstdio>
#include <cstring>

constexpr u64 RAM_BASE = 0x80000000;
constexpr u64 RAM_SIZE = 0x1000;
constexpr u64 TRAP_VECTOR = RAM_BASE + 0x800;
constexpr u64 DATA = RAM_BASE + 0x400;

static int failures = 0;

#define CHECK(cond)                                                          \
    do {                                                                     \
        if (!(cond)) {                                                       \
            std::fprintf(stderr, "%s:%d: CHECK(%s) failed\n", __FILE__,      \
                         __LINE__, #cond);                                   \
            ++failures;                                                      \
        }                                                                    \
    } while (0)

// Registers in the 3-bit fields are x8-x15; these take the x number.
constexpr u16 cr(u32 x) { return static_cast<u16>(x - 8); }

// Quadrant 0, funct3 0b100: bits 15:10 select, bits 6:5 hold the offset (or,
// in the halfword forms, bit 6 is part of the opcode).
constexpr u16 zcbMem(u16 funct6, u32 rs1, u16 bit6, u16 bit5, u32 rdOrRs2) {
    return static_cast<u16>((funct6 << 10) | (cr(rs1) << 7) | (bit6 << 6)
                            | (bit5 << 5) | (cr(rdOrRs2) << 2) | QUADRANT0);
}

// Quadrant 1, bits 15:10 = 0b100111.
constexpr u16 zcbAlu(u32 rd, u16 funct2, u16 field) {
    return static_cast<u16>((0b100111 << 10) | (cr(rd) << 7) | (funct2 << 5)
                            | (field << 2) | QUADRANT1);
}
constexpr u16 unary(u32 rd, u16 op) { return zcbAlu(rd, FUNCT2C_UNARY, op); }

// A fresh M-mode hart about to run `half` at RAM_BASE.
static void setUp(Hart &hart, u16 half) {
    MemRegion ram(RAM_BASE, RAM_SIZE);
    std::memcpy(&ram.data[0], &half, 2);
    hart.memory.addRegion(ram);
    hart.reset(RAM_BASE);
    hart.csrs.regs[MTVEC] = TRAP_VECTOR;
}

static u64 run(u16 half, u32 reg, u64 value) {
    Hart hart;
    setUp(hart, half);
    hart.regs[reg] = value;
    hart.step();
    CHECK(!hart.trapped && hart.pc == RAM_BASE + 2);
    return hart.regs[reg];
}

static void illegal(u16 half) {
    Hart hart;
    setUp(hart, half);
    hart.step();
    CHECK(hart.trapped && hart.lastTrap.code == EXCEPTION_ILLEGAL_INSTR
          && hart.lastTrap.val == half && hart.pc == TRAP_VECTOR);
}

static void unaries() {
    constexpr u64 V = 0x8000'0000'8000'8080ull;
    CHECK(run(unary(8, UNARYC_ZEXT_B), 8, V) == 0x80);
    CHECK(run(unary(9, UNARYC_SEXT_B), 9, V) == 0xffff'ffff'ffff'ff80ull);
    CHECK(run(unary(9, UNARYC_SEXT_B), 9, 0x17f) == 0x7f);
    CHECK(run(unary(10, UNARYC_ZEXT_H), 10, V) == 0x8080);
    CHECK(run(unary(11, UNARYC_SEXT_H), 11, V) == 0xffff'ffff'ffff'8080ull);
    CHECK(run(unary(11, UNARYC_SEXT_H), 11, 0x1'7fff) == 0x7fff);
    CHECK(run(unary(12, UNARYC_ZEXT_W), 12, V) == 0x8000'8080ull);
    CHECK(run(unary(15, UNARYC_NOT), 15, V) == ~V);
    // The two unary slots Zcb leaves reserved.
    illegal(unary(8, 0b110));
    illegal(unary(8, 0b111));
}

static void mul() {
    // C.MUL keeps the low 64 bits of the product, rd' = rd' * rs2'.
    Hart hart;
    setUp(hart, zcbAlu(8, FUNCT2C_MUL, cr(9)));
    hart.regs[8] = 0x1'0000'0003ull;
    hart.regs[9] = 0xffff'ffff'ffff'fffeull;   // -2
    hart.step();
    CHECK(!hart.trapped && hart.regs[8] == static_cast<u64>(-0x2'0000'0006ll));
    CHECK(hart.regs[9] == 0xffff'ffff'ffff'fffeull);
    // Squaring through one register.
    CHECK(run(zcbAlu(10, FUNCT2C_MUL, cr(10)), 10, 7) == 49);
}

static void loads() {
    // Bytes 0x81 0x82 0x83 0x84 at DATA: each offset reads a different one,
    // which pins down C.LBU's reversed offset bits (bit 6 is offset[0]).
    for (u16 off = 0; off < 4; ++off) {
        Hart hart;
        setUp(hart, zcbMem(FUNCT6C_LBU, 9, off & 1, off >> 1, 8));
        hart.memory.write(DATA, 4, 0x84838281, Access::Store);
        hart.regs[9] = DATA;
        hart.step();
        CHECK(!hart.trapped && hart.regs[8] == 0x81u + off);
    }
    // C.LHU and C.LH differ only in bit 6; bit 5 is offset[1].
    for (u16 sign = 0; sign < 2; ++sign) {
        for (u16 off = 0; off < 2; ++off) {
            Hart hart;
            setUp(hart, zcbMem(FUNCT6C_LH, 9, sign, off, 8));
            hart.memory.write(DATA, 4, 0x8483'7281, Access::Store);
            hart.regs[9] = DATA;
            hart.step();
            u64 expect = off ? 0x8483 : 0x7281;
            if (sign && off) {
                expect |= 0xffff'ffff'ffff'0000ull;
            }
            CHECK(!hart.trapped && hart.regs[8] == expect);
        }
    }
}

static void stores() {
    for (u16 off = 0; off < 4; ++off) {
        Hart hart;
        setUp(hart, zcbMem(FUNCT6C_SB, 9, off & 1, off >> 1, 10));
        hart.regs[9] = DATA;
        hart.regs[10] = 0x1234'5678'9abc'deffull;
        hart.step();
        CHECK(!hart.trapped
              && hart.memory.read(DATA, 4, Access::Load) == (0xffull << (8 * off)));
    }
    for (u16 off = 0; off < 2; ++off) {
        Hart hart;
        setUp(hart, zcbMem(FUNCT6C_SH, 9, 0, off, 10));
        hart.regs[9] = DATA;
        hart.regs[10] = 0x1234'5678'9abc'beefull;
        hart.step();
        CHECK(!hart.trapped
              && hart.memory.read(DATA, 4, Access::Load) == (0xbeefull << (16 * off)));
    }
    // C.SH with bit 6 set is reserved, and must not store anything.
    {
        Hart hart;
        u16 half = zcbMem(FUNCT6C_SH, 9, 1, 0, 10);
        setUp(hart, half);
        hart.regs[9] = DATA;
        hart.regs[10] = 0xbeef;
        hart.step();
        CHECK(hart.trapped && hart.lastTrap.code == EXCEPTION_ILLEGAL_INSTR
              && hart.lastTrap.val == half);
        CHECK(hart.memory.read(DATA, 4, Access::Load) == 0);
    }
    // The rest of quadrant 0's funct3 0b100 is reserved.
    illegal(zcbMem(0b100100, 9, 0, 0, 8));
    illegal(zcbMem(0b100111, 9, 0, 0, 8));
    illegal(zcbMem(0b101000, 9, 0, 0, 8));
}

static void faults() {
    // A Zcb load or store outside memory faults with the address it made,
    // having written nothing.
    {
        Hart hart;
        setUp(hart, zcbMem(FUNCT6C_LBU, 9, 1, 0, 8));
        hart.regs[8] = 0x55;
        hart.regs[9] = 0x10;
        hart.step();
        CHECK(hart.trapped && hart.lastTrap.code == EXCEPTION_LOAD_ACCESS
              && hart.lastTrap.val == 0x11 && hart.regs[8] == 0x55);
    }
    {
        Hart hart;
        setUp(hart, zcbMem(FUNCT6C_SH, 9, 0, 1, 8));
        hart.regs[9] = 0x10;
        hart.step();
        CHECK(hart.trapped && hart.lastTrap.code == EXCEPTION_STORE_ACCESS
              && hart.lastTrap.val == 0x12);
    }
    // The word-wide CA group's remaining funct2 values are all Zcb's now, so
    // the full-width group beside it still decodes as before.
    CHECK(run(static_cast<u16>((0b100011 << 10) | (cr(8) << 7) | (FUNCT2C_AND << 5)
                               | (cr(8) << 2) | QUADRANT1), 8, 0xf0) == 0xf0);
}

static void breakpoint() {
    // C.EBREAK traps exactly as EBREAK does, tval and epc both naming the
    // 16-bit instruction's own pc.
    Hart hart;
    setUp(hart, 0x9002);
    hart.step();
    CHECK(hart.trapped && hart.lastTrap.code == EXCEPTION_BREAKPOINT
          && hart.lastTrap.val == RAM_BASE && hart.csrs.regs[MEPC] == RAM_BASE
          && hart.pc == TRAP_VECTOR);
}

int main() {
    unaries();
    mul();
    loads();
    stores();
    faults();
    breakpoint();
    if (failures) {
        std::fprintf(stderr, "zcb: %d check(s) failed\n", failures);
        return 1;
    }
    std::puts("zcb: all checks passed");
    return 0;
}
