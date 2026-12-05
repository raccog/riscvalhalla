// Tests for Zimt, the draft memory-tagging extension, with Svatag's tag
// table, in U-mode (senvcfg.MT_MODE) and S-mode (menvcfg.MT_MODE). No suite has tests for it. These pin
// down the CSRs and their gates, the four instructions with tagging on,
// off and absent, which accesses are checked (U's regular loads, stores,
// AMOs and CBO.ZERO, not sp-based ones, not those from an exempt code
// page, under Sv39 only on tagged-data pages) and how a mismatch, a fault
// on the table and an access to the table itself are reported.

#include "rv64gc.h"
#include "pmp_open.h"

#include <cstdio>
#include <set>

static int failures = 0;

#define CHECK(cond)                                                          \
    do {                                                                     \
        if (!(cond)) {                                                       \
            std::fprintf(stderr, "%s:%d: CHECK(%s) failed\n", __FILE__,      \
                         __LINE__, #cond);                                   \
            ++failures;                                                      \
        }                                                                    \
    } while (0)

constexpr u64 RAM = 0x80000000;
constexpr u64 RAM_SIZE = 0x100000;
constexpr u64 CODE = RAM;
constexpr u64 TRAP_VECTOR = RAM + 0x800;
constexpr u64 ROOT = RAM + 0x1000;
constexpr u64 DATA = RAM + 0x8000;
// The table's bytes for RAM sit at its top: svittu + (RAM >> 5) is TABLE.
constexpr u64 TABLE = RAM + RAM_SIZE - (RAM_SIZE >> 5);
constexpr u64 SVITTU_BARE = TABLE - (RAM >> 5);

constexpr u64 PMLEN7 = ENVCFG_PMM_PMLEN7 << ENVCFG_PMM_SHIFT;
constexpr u64 MT4 = ENVCFG_MT_TAG4 << ENVCFG_MT_SHIFT;

constexpr u32 SP = 2;
constexpr u32 T0 = 5;
constexpr u32 A0 = 10;
constexpr u32 A1 = 11;

static u64 tagged(u64 addr, u64 tag) { return (addr & ((1ull << 60) - 1)) | (tag << 60); }

static u32 mop(u32 funct7, u32 rd, u32 rs1, u32 imm) {
    return (funct7 << 25) | (imm << 20) | (rs1 << 15) | (FUNCT3_MOP << 12) | (rd << 7)
           | OPCODE_SYSTEM;
}
static u32 gentag(u32 rd) { return mop(FUNCT7_MOP_RR1, rd, 0, 0); }
static u32 addtag(u32 rd, u32 rs1, u32 imm) { return mop(FUNCT7_MOP_RR1, rd, rs1, imm); }
static u32 checktag(u32 rs1, u32 n) { return mop(FUNCT7_MOP_RR1, 0, rs1, n); }
static u32 settag(u32 rs1, u32 n) { return mop(FUNCT7_MOP_RR0, 0, rs1, n); }
static u32 ld(u32 rd, u32 rs1, i32 imm) {
    return (static_cast<u32>(imm & 0xfff) << 20) | (rs1 << 15) | (3 << 12) | (rd << 7) | OPCODE_LOAD;
}
static u32 sd(u32 rs2, u32 rs1) { return (rs2 << 20) | (rs1 << 15) | (3 << 12) | OPCODE_STORE; }
static u32 amoadd(u32 rd, u32 rs1, u32 rs2) {
    return (FUNCT5_ADD << 27) | (rs2 << 20) | (rs1 << 15) | (FUNCT3_AMO_64 << 12) | (rd << 7)
           | OPCODE_AMO;
}
// C.LDSP rd, 0(sp).
static u32 cldsp(u32 rd) { return 0x6002 | (rd << 7); }

static void poke(Hart &hart, u64 addr, u64 value) {
    hart.memory.write(addr, 8, value, Access::Store);
}
static u64 peek(Hart &hart, u64 addr) { return hart.memory.read(addr, 8, Access::Load); }
static u8 peekByte(Hart &hart, u64 addr) {
    return static_cast<u8>(hart.memory.read(addr, 1, Access::Load));
}

// A U-mode hart with Zimt on (unless `mt` is clear), 4-bit tags and PMLEN 7,
// satp Bare, the tag table at the top of RAM, and DATA holding a marker.
static void setUp(Hart &hart, bool zimt = true, u64 senvcfg = PMLEN7 | MT4) {
    hart.memory.addRegion(RAM, RAM_SIZE);
    if (zimt) hart.enableZimt();
    hart.reset(CODE);
    openPmp(hart);
    poke(hart, DATA, 0x5eed);
    hart.csrs.regs[SENVCFG] = senvcfg;
    hart.csrs.regs[SVITTU] = SVITTU_BARE;
    hart.csrs.regs[MTVEC] = TRAP_VECTOR;
    hart.csrs.privilege = PRIV_U;
}

// Runs `instrs` from pc, a step each, stopping at the first trap.
static void run(Hart &hart, std::initializer_list<u32> instrs) {
    u64 at = hart.pc;
    for (u32 instr : instrs) {
        hart.memory.write(at, 4, instr, Access::Store);
        at += 4;
    }
    for (size_t i = 0; i < instrs.size(); ++i) {
        hart.step();
        if (hart.trapped) break;
    }
}
static void runFrom(Hart &hart, u64 pc, std::initializer_list<u32> instrs) {
    hart.pc = pc;
    run(hart, instrs);
}

static bool tagMismatch(const Hart &hart) {
    return hart.trapped && hart.lastTrap.code == EXCEPTION_SOFTWARE_CHECK
           && hart.lastTrap.val == SWCHECK_TAG_MISMATCH;
}

static void csrs() {
    {
        // Absent: MT_MODE and mstateen0.C stay zero, the CSRs do not exist.
        Csrs c;
        c.write(SENVCFG, ENVCFG_MT_MASK | PMLEN7);
        CHECK(c.read(SENVCFG) == PMLEN7);
        c.write(MSTATEEN0, STATEEN0_C);
        CHECK(c.read(MSTATEEN0) == 0);
        CHECK(!c.isImplemented(SVITTU));
    }
    Csrs c;
    c.enableZimt();
    c.write(SENVCFG, MT4);
    CHECK(c.read(SENVCFG) == MT4);
    // 7-bit tags (0b11) and the reserved 0b01 keep the field.
    c.write(SENVCFG, ENVCFG_MT_MASK | ENVCFG_CBZE);
    CHECK(c.read(SENVCFG) == (MT4 | ENVCFG_CBZE));
    c.write(SENVCFG, 1ull << ENVCFG_MT_SHIFT);
    CHECK(c.read(SENVCFG) == MT4);
    c.write(SENVCFG, 0);
    CHECK(c.read(SENVCFG) == 0);
    c.write(SVITTU, ~0ull);
    CHECK(c.read(SVITTU) == ~0xfffull);
    // The exclusion mask: 16 bits, at least one clear, the high half zero.
    c.write(SENVMTAGEXCLUDE0, ~0ull);
    CHECK(c.read(SENVMTAGEXCLUDE0) == 0);
    c.write(SENVMTAGEXCLUDE0, 0x7fff);
    CHECK(c.read(SENVMTAGEXCLUDE0) == 0x7fff);
    c.write(SENVMTAGEXCLUDE1, ~0ull);
    CHECK(c.read(SENVMTAGEXCLUDE1) == 0);
    // Below M they need mstateen0.C.
    c.privilege = PRIV_S;
    bool illegal = false;
    try {
        c.read(SVITTU);
    } catch (const Exception &e) {
        illegal = e.code == EXCEPTION_ILLEGAL_INSTR;
    }
    CHECK(illegal);
    c.privilege = PRIV_M;
    c.write(MSTATEEN0, STATEEN0_C);
    CHECK(c.read(MSTATEEN0) == STATEEN0_C);
    c.privilege = PRIV_S;
    CHECK(c.read(SVITTU) == ~0xfffull);
}

// With Zimt absent the four are MOPs (rd = 0); present but off, addtag is a
// move and the rest are MOPs, and settag stores nothing.
static void offAndAbsent() {
    {
        Hart hart;
        setUp(hart, false);
        hart.regs[A0] = tagged(DATA, 3);
        run(hart, {addtag(A1, A0, 1), gentag(T0)});
        CHECK(!hart.trapped && hart.regs[A1] == 0 && hart.regs[T0] == 0);
    }
    for (u64 senvcfg : {PMLEN7, MT4}) {
        // MT_MODE off, or on without pointer masking.
        Hart hart;
        setUp(hart, true, senvcfg);
        hart.regs[A0] = tagged(DATA, 3);
        hart.regs[T0] = 99;
        run(hart, {addtag(A1, A0, 1), gentag(T0), settag(A0, 0), checktag(A0, 0)});
        CHECK(!hart.trapped && hart.regs[A1] == tagged(DATA, 3) && hart.regs[T0] == 0);
        CHECK(peekByte(hart, TABLE + ((DATA - RAM) >> 5)) == 0);
    }
    {
        // In S-mode senvcfg's MT_MODE does not apply: settag is a no-op.
        Hart hart;
        setUp(hart);
        hart.csrs.privilege = PRIV_S;
        hart.regs[A0] = tagged(DATA, 3);
        run(hart, {settag(A0, 0), addtag(A1, A0, 2)});
        CHECK(!hart.trapped && hart.regs[A1] == tagged(DATA, 3));
        CHECK(peekByte(hart, TABLE + ((DATA - RAM) >> 5)) == 0);
    }
}

static void gentagAndAddtag() {
    Hart hart;
    setUp(hart);
    std::set<u64> seen;
    for (int i = 0; i < 200; ++i) {
        hart.pc = CODE;
        run(hart, {gentag(T0)});
        CHECK(!hart.trapped && (hart.regs[T0] & ((1ull << 60) - 1)) == 0);
        seen.insert(hart.regs[T0] >> 60);
    }
    CHECK(seen.size() == 16);
    // Exclude all but tag 5.
    hart.csrs.regs[SENVMTAGEXCLUDE0] = 0xffff & ~(1u << 5);
    for (int i = 0; i < 20; ++i) {
        hart.pc = CODE;
        run(hart, {gentag(T0)});
        CHECK(hart.regs[T0] == 5ull << 60);
    }
    // addtag wraps in the tag bits and leaves the address alone.
    hart.regs[A0] = tagged(DATA + 0x30, 14);
    runFrom(hart, CODE, {addtag(A1, A0, 3)});
    CHECK(hart.regs[A1] == tagged(DATA + 0x30, 1));
}

static void settagAndChecks() {
    Hart hart;
    setUp(hart);
    // Tag chunks 1 and 2 of DATA (DATA + 0x10 .. + 0x2f) with 3.
    hart.regs[A0] = tagged(DATA + 0x18, 3);
    run(hart, {settag(A0, 1)});
    CHECK(!hart.trapped);
    const u64 byte0 = TABLE + ((DATA - RAM) >> 5);
    CHECK(peekByte(hart, byte0) == 0x30);      // chunk 1: high nibble
    CHECK(peekByte(hart, byte0 + 1) == 0x03);  // chunk 2: low nibble
    poke(hart, DATA + 0x10, 0x1111);
    poke(hart, DATA + 0x28, 0x2828);

    hart.regs[A0] = tagged(DATA + 0x10, 3);
    runFrom(hart, CODE, {ld(A1, A0, 0), ld(T0, A0, 0x18)});
    CHECK(!hart.trapped && hart.regs[A1] == 0x1111 && hart.regs[T0] == 0x2828);
    // Chunk 3 (tag 0), a wrong tag, and a load straddling chunks 2 and 3.
    hart.regs[A1] = 7;
    runFrom(hart, CODE, {ld(A1, A0, 0x20)});
    CHECK(tagMismatch(hart) && hart.regs[A1] == 7);
    CHECK(hart.csrs.regs[MCAUSE] == EXCEPTION_SOFTWARE_CHECK && hart.csrs.regs[MTVAL] == 4);
    hart.csrs.privilege = PRIV_U;
    hart.regs[A0] = tagged(DATA + 0x10, 4);
    runFrom(hart, CODE, {ld(A1, A0, 0)});
    CHECK(tagMismatch(hart) && hart.regs[A1] == 7);
    hart.csrs.privilege = PRIV_U;
    hart.regs[A0] = tagged(DATA + 0x2c, 3);
    runFrom(hart, CODE, {ld(A1, A0, 0)});
    CHECK(tagMismatch(hart));
    hart.csrs.privilege = PRIV_U;
    // Untagged memory takes tag 0.
    hart.regs[A0] = DATA;
    runFrom(hart, CODE, {ld(A1, A0, 0)});
    CHECK(!hart.trapped && hart.regs[A1] == 0x5eed);

    // Stores: a mismatch writes nothing.
    hart.regs[A0] = tagged(DATA + 0x10, 2);
    hart.regs[A1] = 0xdead;
    runFrom(hart, CODE, {sd(A1, A0)});
    CHECK(tagMismatch(hart) && peek(hart, DATA + 0x10) == 0x1111);
    hart.csrs.privilege = PRIV_U;
    hart.regs[A0] = tagged(DATA + 0x10, 3);
    runFrom(hart, CODE, {sd(A1, A0)});
    CHECK(!hart.trapped && peek(hart, DATA + 0x10) == 0xdead);

    // AMOs: checked once, at their first access, with the pointer's tag.
    hart.regs[A1] = 1;
    runFrom(hart, CODE, {amoadd(T0, A0, A1)});
    CHECK(!hart.trapped && hart.regs[T0] == 0xdead && peek(hart, DATA + 0x10) == 0xdeae);
    hart.regs[A0] = tagged(DATA + 0x10, 9);
    runFrom(hart, CODE, {amoadd(T0, A0, A1)});
    CHECK(tagMismatch(hart) && peek(hart, DATA + 0x10) == 0xdeae);
    hart.csrs.privilege = PRIV_U;

    // checktag: chunks 1 and 2 hold 3, chunk 3 does not.
    hart.regs[A0] = tagged(DATA + 0x10, 3);
    runFrom(hart, CODE, {checktag(A0, 1)});
    CHECK(!hart.trapped);
    runFrom(hart, CODE, {checktag(A0, 2)});
    CHECK(tagMismatch(hart));
    hart.csrs.privilege = PRIV_U;

    // sp-based accesses are not checked, whichever form names sp.
    hart.regs[SP] = tagged(DATA + 0x10, 12);
    runFrom(hart, CODE, {ld(A1, SP, 0)});
    CHECK(!hart.trapped && hart.regs[A1] == 0xdeae);
    hart.regs[A1] = 0;
    hart.memory.write(CODE, 2, cldsp(A1), Access::Store);
    hart.pc = CODE;
    hart.step();
    CHECK(!hart.trapped && hart.regs[A1] == 0xdeae);

    // CBO.ZERO checks all four chunks of its block.
    hart.csrs.regs[MENVCFG] |= ENVCFG_CBZE;
    hart.csrs.regs[SENVCFG] |= ENVCFG_CBZE;
    hart.regs[A0] = tagged(DATA + 0x10, 3);
    runFrom(hart, CODE, {0x0040200f | (A0 << 15)});  // cbo.zero (a0)
    CHECK(tagMismatch(hart) && peek(hart, DATA + 0x10) == 0xdeae);
    hart.csrs.privilege = PRIV_U;
    hart.regs[A0] = tagged(DATA + 0x30, 3);
    runFrom(hart, CODE, {settag(A0, 0)});
    hart.regs[A0] = tagged(DATA, 3);
    runFrom(hart, CODE, {settag(A0, 0)});
    runFrom(hart, CODE, {0x0040200f | (A0 << 15)});
    CHECK(!hart.trapped && peek(hart, DATA + 0x10) == 0);
}

// tagStats, which tools/zimt-overhead.py reads: what was checked and what
// was not, the tag traffic, the instructions and the table pages written.
static void stats() {
    Hart hart;
    setUp(hart);
    hart.regs[A0] = tagged(DATA + 0x10, 3);
    run(hart, {settag(A0, 1)});
    hart.regs[SP] = DATA;
    runFrom(hart, CODE, {ld(A1, A0, 0), ld(A1, A0, 0x8), ld(A1, A0, 0x18), ld(A1, SP, 0),
                         checktag(A0, 1)});
    const auto &t = hart.tagStats;
    CHECK(!hart.trapped);
    CHECK(t.settags == 1 && t.settagChunks == 2 && t.checktags == 1);
    CHECK(t.taggedModeAccesses == 4 && t.spExempt == 1 && t.pageExempt == 0);
    // Each load sits in one chunk (ld 0x18 reads 0x28..0x2f, chunk 2).
    CHECK(t.checkedAccesses == 3 && t.multiChunk == 0);
    CHECK(t.tagLoads == 3 + 2 && t.tagStores == 2 && t.mismatches == 0);
    CHECK(t.tagPagesWritten.size() == 1 && t.sCheckedAccesses == 0);
    hart.regs[A0] = tagged(DATA + 0x14, 3);
    runFrom(hart, CODE, {ld(A1, A0, 0x8)});  // 0x1c..0x23: chunks 1 and 2
    CHECK(!hart.trapped && t.multiChunk == 1 && t.tagLoads == 7);
    CHECK(hart.tagStatsReport("").find("4 checked accesses, 7 tag loads") == 0);
}

// The table is out of bounds to regular accesses and to settag; a fault
// reading it names the tag's address.
static void tableProtection() {
    Hart hart;
    setUp(hart);
    hart.regs[A0] = TABLE + 8;
    run(hart, {ld(A1, A0, 0)});
    CHECK(hart.trapped && hart.lastTrap.code == EXCEPTION_LOAD_ACCESS
          && hart.lastTrap.val == TABLE + 8);
    hart.csrs.privilege = PRIV_U;
    runFrom(hart, CODE, {settag(A0, 0)});
    CHECK(hart.trapped && hart.lastTrap.code == EXCEPTION_STORE_ACCESS);
    hart.csrs.privilege = PRIV_U;
    // A table with nothing behind it: the tag load's access fault.
    hart.csrs.regs[SVITTU] = 0x10000000;
    hart.regs[A0] = DATA;
    runFrom(hart, CODE, {ld(A1, A0, 0)});
    CHECK(hart.trapped && hart.lastTrap.code == EXCEPTION_LOAD_ACCESS
          && hart.lastTrap.val == 0x10000000 + (DATA >> 5));
}

// Under Sv39 only a tagged-data page (MTAG, not X) is checked, and code on
// an exempt page (MTAG and X) is never checked.
static void sv39Pages() {
    Hart hart;
    setUp(hart);
    constexpr u64 VPLAIN = 0x40000000;   // RAM, untagged
    constexpr u64 VTAGGED = 0xc0000000;  // RAM, tagged data
    constexpr u64 VEXEMPT = 0x100000000; // RAM, exempt code
    constexpr u64 VTABLE = 0x200000000;  // the table's first GiB
    const auto giga = [](u64 phys, u64 bits) {
        return ((phys >> 12) << 10) | PTE_V | PTE_A | PTE_D | PTE_U | bits;
    };
    poke(hart, ROOT + ((RAM >> 30) & 0x1ff) * 8, giga(RAM, PTE_R | PTE_W | PTE_X));
    poke(hart, ROOT + (VPLAIN >> 30) * 8, giga(RAM, PTE_R | PTE_W));
    poke(hart, ROOT + (VTAGGED >> 30) * 8, giga(RAM, PTE_R | PTE_W | PTE_MTAG));
    poke(hart, ROOT + (VEXEMPT >> 30) * 8, giga(RAM, PTE_R | PTE_X | PTE_MTAG));
    // VTABLE's GiB maps onto RAM, and svittu is placed so that the tags of
    // VTAGGED's GiB land at TABLE.
    const u64 svittu = VTABLE + (TABLE - RAM) - (VTAGGED >> 5);
    poke(hart, ROOT + (VTABLE >> 30) * 8, giga(RAM, PTE_R | PTE_W));
    hart.csrs.regs[SVITTU] = svittu;
    hart.csrs.regs[SATP] = (SATP_MODE_SV39 << SATP_MODE_SHIFT) | (ROOT >> 12);

    const u64 off = DATA - RAM;
    hart.regs[A0] = tagged(VTAGGED + off, 6);
    run(hart, {settag(A0, 0)});
    CHECK(!hart.trapped && peekByte(hart, TABLE + (off >> 5)) == 0x06);
    runFrom(hart, CODE, {ld(A1, A0, 0)});
    CHECK(!hart.trapped && hart.regs[A1] == 0x5eed);
    hart.regs[A0] = tagged(VTAGGED + off, 7);
    runFrom(hart, CODE, {ld(A1, A0, 0)});
    CHECK(tagMismatch(hart));
    hart.csrs.privilege = PRIV_U;
    // The same bytes through an untagged page are not checked.
    hart.regs[A0] = tagged(VPLAIN + off, 7);
    runFrom(hart, CODE, {ld(A1, A0, 0)});
    CHECK(!hart.trapped && hart.regs[A1] == 0x5eed);
    // From an exempt code page, the tagged page is not checked either.
    hart.regs[A0] = tagged(VTAGGED + off, 7);
    hart.regs[A1] = 0;
    hart.memory.write(CODE + 0x100, 4, ld(A1, A0, 0), Access::Store);
    hart.pc = VEXEMPT + 0x100;
    hart.step();
    CHECK(!hart.trapped && hart.regs[A1] == 0x5eed);
    // Unless it is checktag, which always checks.
    hart.pc = VEXEMPT + 0x100;
    hart.memory.write(CODE + 0x100, 4, checktag(A0, 0), Access::Store);
    hart.step();
    CHECK(tagMismatch(hart));
    hart.csrs.privilege = PRIV_U;
    // With the table unmapped, a checked access takes a load page fault
    // naming the tag's address; an unchecked one does not look.
    poke(hart, ROOT + (VTABLE >> 30) * 8, 0);
    hart.flushTlb();
    hart.regs[A0] = tagged(VTAGGED + off, 6);
    runFrom(hart, CODE, {sd(A1, A0)});
    CHECK(hart.trapped && hart.lastTrap.code == EXCEPTION_LOAD_PAGE
          && hart.lastTrap.val == svittu + ((VTAGGED + off) >> 5));
    hart.csrs.privilege = PRIV_U;
    hart.regs[A0] = tagged(VPLAIN + off, 6);
    runFrom(hart, CODE, {ld(A1, A0, 0)});
    CHECK(!hart.trapped);
}

// S-mode's tagging: menvcfg.MT_MODE with menvcfg.PMM, its own table at
// svitts, its own exclusion mask, unchecked accesses to user pages, MPRV's
// accesses at S, and riscvalhalla's mtagcfg.STCMA, under which S-mode's
// untagged pointers match everything. (A kernel pointer's tag replaces its
// top bits, all ones, so an untagged one carries 0xF.)
static void sMode() {
    {
        Csrs c;
        c.enableZimt();
        c.write(MENVCFG, MT4 | PMLEN7);
        CHECK(c.read(MENVCFG) == (MT4 | PMLEN7));
        c.write(SVITTS, ~0ull);
        CHECK(c.read(SVITTS) == ~0xfffull);
        c.write(MENVMTAGEXCLUDE0, ~0ull);
        CHECK(c.read(MENVMTAGEXCLUDE0) == 0);
        c.write(MTAGCFG, ~0ull);
        CHECK(c.read(MTAGCFG) == (MTAGCFG_STCMA | MTAGCFG_STCD));
        c.privilege = PRIV_S;
        bool illegal = false;
        try {
            c.read(SVITTS);
        } catch (const Exception &e) {
            illegal = e.code == EXCEPTION_ILLEGAL_INSTR;
        }
        CHECK(illegal);
    }
    Hart hart;
    setUp(hart, true, 0);
    constexpr u64 VKERN = 0xffffffc000000000;  // RAM, tagged, S's
    constexpr u64 VUSER = 0xc0000000;          // RAM, tagged, U's
    constexpr u64 VTABLE = 0xffffffe000000000; // the table's first GiB
    const auto giga = [](u64 phys, u64 bits) {
        return ((phys >> 12) << 10) | PTE_V | PTE_A | PTE_D | bits;
    };
    const auto slot = [](u64 va) { return ROOT + ((va >> 30) & 0x1ff) * 8; };
    poke(hart, slot(RAM), giga(RAM, PTE_R | PTE_W | PTE_X));
    poke(hart, slot(VKERN), giga(RAM, PTE_R | PTE_W | PTE_MTAG));
    poke(hart, slot(VUSER), giga(RAM, PTE_R | PTE_W | PTE_MTAG | PTE_U));
    poke(hart, slot(VTABLE), giga(RAM, PTE_R | PTE_W));
    const u64 svitts = VTABLE + (TABLE - RAM) - (VKERN >> 5);
    hart.csrs.regs[SVITTS] = svitts;
    hart.csrs.regs[SATP] = (SATP_MODE_SV39 << SATP_MODE_SHIFT) | (ROOT >> 12);
    hart.csrs.regs[MENVCFG] = MT4 | PMLEN7;
    hart.csrs.regs[MSTATUS] |= MSTATUS_SUM;
    hart.csrs.privilege = PRIV_S;

    const u64 off = DATA - RAM;
    const u64 tagByte = TABLE + (off >> 5);
    hart.regs[A0] = tagged(VKERN + off, 6);
    run(hart, {settag(A0, 0), ld(A1, A0, 0)});
    CHECK(!hart.trapped && peekByte(hart, tagByte) == 0x06 && hart.regs[A1] == 0x5eed);
    hart.regs[A0] = tagged(VKERN + off, 7);
    runFrom(hart, CODE, {ld(A1, A0, 0)});
    CHECK(tagMismatch(hart));
    hart.csrs.privilege = PRIV_S;
    // U's tagged pages are not checked for S, even under SUM.
    hart.regs[A0] = tagged(VUSER + off, 7);
    runFrom(hart, CODE, {ld(A1, A0, 0)});
    CHECK(!hart.trapped && hart.regs[A1] == 0x5eed);
    // S's table is out of bounds to S.
    hart.regs[A0] = VTABLE + (TABLE - RAM);
    runFrom(hart, CODE, {ld(A1, A0, 0)});
    CHECK(hart.trapped && hart.lastTrap.code == EXCEPTION_LOAD_ACCESS);
    hart.csrs.privilege = PRIV_S;

    // Tag 0xF: a mismatch, until mtagcfg.STCMA makes it (untagged) match all.
    hart.regs[A0] = tagged(VKERN + off, 0xf);
    runFrom(hart, CODE, {ld(A1, A0, 0)});
    CHECK(tagMismatch(hart));
    hart.csrs.privilege = PRIV_S;
    hart.csrs.regs[MTAGCFG] = MTAGCFG_STCMA;
    hart.regs[A1] = 0;
    runFrom(hart, CODE, {ld(A1, A0, 0), checktag(A0, 3)});
    CHECK(!hart.trapped && hart.regs[A1] == 0x5eed);
    // ... in S only: U's 0xF still mismatches.
    hart.csrs.regs[SENVCFG] = MT4 | PMLEN7;
    hart.csrs.regs[SVITTU] = svitts;
    poke(hart, slot(VKERN), giga(RAM, PTE_R | PTE_W | PTE_MTAG | PTE_U));
    poke(hart, slot(RAM), giga(RAM, PTE_R | PTE_W | PTE_X | PTE_U));
    poke(hart, slot(VTABLE), giga(RAM, PTE_R | PTE_W | PTE_U));
    hart.flushTlb();
    hart.csrs.privilege = PRIV_U;
    runFrom(hart, CODE, {ld(A1, A0, 0)});
    CHECK(tagMismatch(hart));
    poke(hart, slot(VKERN), giga(RAM, PTE_R | PTE_W | PTE_MTAG));
    poke(hart, slot(RAM), giga(RAM, PTE_R | PTE_W | PTE_X));
    poke(hart, slot(VTABLE), giga(RAM, PTE_R | PTE_W));
    hart.flushTlb();
    hart.csrs.regs[MTAGCFG] = 0;
    hart.csrs.regs[SENVCFG] = 0;
    // mtagcfg.STCD: S's checks off, settag still working; U's still on.
    hart.csrs.privilege = PRIV_S;
    hart.csrs.regs[MTAGCFG] = MTAGCFG_STCD;
    hart.regs[A0] = tagged(VKERN + off + 0x40, 9);
    hart.regs[A1] = 0;
    runFrom(hart, CODE, {settag(A0, 0), ld(A1, A0, 0x10), checktag(A0, 3)});
    CHECK(!hart.trapped && peekByte(hart, tagByte + 2) == 0x09);
    hart.csrs.regs[MTAGCFG] = 0;
    runFrom(hart, CODE, {ld(A1, A0, 0x10)});
    CHECK(tagMismatch(hart));
    hart.csrs.privilege = PRIV_S;
    // Under Bare an untagged pointer's tag bits are 0, and STCMA matches
    // those instead (Linux boots with satp Bare).
    {
        Hart bare;
        setUp(bare, true, 0);
        bare.csrs.regs[MENVCFG] = MT4 | PMLEN7;
        bare.csrs.regs[SVITTS] = SVITTU_BARE;
        bare.csrs.privilege = PRIV_S;
        bare.regs[A0] = tagged(DATA, 5);
        run(bare, {settag(A0, 0)});
        bare.regs[A0] = DATA;
        runFrom(bare, CODE, {ld(A1, A0, 0)});
        CHECK(tagMismatch(bare));
        bare.csrs.privilege = PRIV_S;
        bare.csrs.regs[MTAGCFG] = MTAGCFG_STCMA;
        runFrom(bare, CODE, {ld(A1, A0, 0)});
        CHECK(!bare.trapped && bare.regs[A1] == 0x5eed);
        bare.regs[A0] = tagged(DATA, 0xf);
        runFrom(bare, CODE, {ld(A1, A0, 0)});
        CHECK(tagMismatch(bare));
    }

    // gentag in S draws from menvmtagexclude0.
    hart.csrs.regs[MENVMTAGEXCLUDE0] = 0xffff & ~(1u << 9);
    hart.csrs.privilege = PRIV_S;
    runFrom(hart, CODE, {gentag(T0)});
    CHECK(!hart.trapped && hart.regs[T0] == 9ull << 60);

    // M's accesses under MPRV with MPP = S are S's, and checked.
    hart.csrs.privilege = PRIV_M;
    hart.csrs.regs[MSTATUS] = (hart.csrs.regs[MSTATUS] & ~(MSTATUS_MPP_MASK << MSTATUS_MPP_SHIFT))
                              | MSTATUS_MPRV | (PRIV_S << MSTATUS_MPP_SHIFT) | MSTATUS_SUM;
    hart.regs[A0] = tagged(VKERN + off, 7);
    runFrom(hart, CODE, {ld(A1, A0, 0)});
    CHECK(tagMismatch(hart));
    // With MXR set, masking and tagging are off: the tagged pointer is not
    // canonical, a page fault.
    hart.csrs.privilege = PRIV_S;
    hart.csrs.regs[MSTATUS] &= ~MSTATUS_MPRV;
    hart.csrs.regs[MSTATUS] |= MSTATUS_MXR;
    runFrom(hart, CODE, {ld(A1, A0, 0)});
    CHECK(hart.trapped && hart.lastTrap.code == EXCEPTION_LOAD_PAGE);
    hart.csrs.regs[MSTATUS] &= ~MSTATUS_MXR;
    // menvcfg's MT_MODE off: nothing is checked.
    hart.csrs.privilege = PRIV_S;
    hart.csrs.regs[MENVCFG] = PMLEN7;
    runFrom(hart, CODE, {ld(A1, A0, 0)});
    CHECK(!hart.trapped && hart.regs[A1] == 0x5eed);
}

int main() {
    csrs();
    offAndAbsent();
    gentagAndAddtag();
    settagAndChecks();
    stats();
    tableProtection();
    sv39Pages();
    sMode();
    if (failures) {
        std::fprintf(stderr, "%d failure(s)\n", failures);
        return 1;
    }
    std::printf("zimt: all passed\n");
    return 0;
}
