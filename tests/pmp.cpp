// Tests for physical memory protection: the CSRs' WARL and lock rules, the
// three matching modes, priority and partial matches, the L bit's hold over
// M-mode, and the checks on every kind of access -- fetch (half by half),
// load, store, misaligned pieces, the page-table walk's reads, and the TLB's
// cached verdict, which a PMP write must drop. The arch tests' PMP groups
// cover much of this against sail; these pin the corners the hart's own
// shortcuts (the M-mode skip, the per-page cache, the fetch fast path) could
// get wrong.

#include "rv64gc.h"

#include <cstdio>
#include <cstring>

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
constexpr u64 ROOT = RAM + 0x1000;
constexpr u64 L1 = RAM + 0x2000;
constexpr u64 L0 = RAM + 0x3000;
constexpr u64 CODE = RAM + 0x4000;
constexpr u64 DATA = RAM + 0x5000;
constexpr u64 VCODE = 0x40000000;
constexpr u64 VDATA = 0x40001000;

constexpr u8 OFF = PMP_A_OFF << PMP_A_SHIFT;
constexpr u8 TOR = PMP_A_TOR << PMP_A_SHIFT;
constexpr u8 NA4 = PMP_A_NA4 << PMP_A_SHIFT;
constexpr u8 NAPOT = PMP_A_NAPOT << PMP_A_SHIFT;
constexpr u8 RWX = PMP_R | PMP_W | PMP_X;

static u64 leaf(u64 phys, u64 flags) {
    return ((phys >> 12) << 10) | flags | PTE_V | PTE_A | PTE_D;
}
static u64 table(u64 next) { return ((next >> 12) << 10) | PTE_V; }
static u64 napot(u64 base, u64 size) { return (base | (size / 2 - 1)) >> PMP_SHIFT; }

// Sets entry i's address and configuration byte, as M-mode would.
static void entry(Hart &hart, unsigned i, u64 addr, u8 cfg) {
    const u64 saved = hart.csrs.privilege;
    hart.csrs.privilege = PRIV_M;
    hart.csrs.write(PMPADDR0 + i, addr);
    const unsigned reg = PMPCFG0 + 2 * (i / 8);
    const unsigned shift = 8 * (i % 8);
    const u64 cfgs = hart.csrs.read(reg);
    hart.csrs.write(reg, (cfgs & ~(0xffull << shift)) | (static_cast<u64>(cfg) << shift));
    hart.csrs.privilege = saved;
}

template <typename F>
static u64 fault(F f, u64 *val = nullptr) {
    try {
        f();
    } catch (const Exception &e) {
        if (val) *val = e.val;
        return e.code;
    }
    return ~0ull;
}

static void setUp(Hart &hart) {
    hart.memory.addRegion(RAM, 0x10000);
    hart.reset(RAM);
}

static void csrRules() {
    Csrs csrs;
    csrs.reset();
    // Reset leaves every entry OFF and unlocked.
    CHECK(csrs.read(PMPCFG0) == 0 && csrs.read(PMPCFG2) == 0);
    // Reserved bits 6:5 read zero; R=0 W=1 is written as no permission, X
    // included; every other combination stands.
    csrs.write(PMPCFG0, 0x60 | NAPOT | PMP_W | PMP_X | (static_cast<u64>(TOR | RWX) << 8));
    CHECK(csrs.read(PMPCFG0) == (NAPOT | (static_cast<u64>(TOR | RWX) << 8)));
    // pmpaddr holds bits 55:2 of the address, 54 bits.
    csrs.write(PMPADDR0 + 3, ~0ull);
    CHECK(csrs.read(PMPADDR0 + 3) == PMPADDR_MASK);
    // A locked entry keeps its configuration and its address.
    csrs.write(PMPADDR0 + 1, 0x100);
    csrs.write(PMPCFG0, static_cast<u64>(PMP_L | NA4 | PMP_R) << 8);
    csrs.write(PMPCFG0, 0);
    CHECK(csrs.read(PMPCFG0) == static_cast<u64>(PMP_L | NA4 | PMP_R) << 8);
    csrs.write(PMPADDR0 + 1, 0x200);
    CHECK(csrs.read(PMPADDR0 + 1) == 0x100);
    // Its neighbors are not: entry 0 below a locked NA4 entry stays writable.
    csrs.write(PMPADDR0, 0x80);
    CHECK(csrs.read(PMPADDR0) == 0x80);
    // A locked TOR entry locks the address below it, which is its base.
    csrs.write(PMPADDR0 + 8, 0x40);
    csrs.write(PMPCFG2, static_cast<u64>(PMP_L | TOR | PMP_R) << 8);
    csrs.write(PMPADDR0 + 8, 0x50);
    CHECK(csrs.read(PMPADDR0 + 8) == 0x40);
    // Only a reset unlocks.
    csrs.reset();
    CHECK(csrs.read(PMPCFG0) == 0 && csrs.read(PMPADDR0 + 1) == 0);
}

static void matching() {
    Csrs csrs;
    csrs.reset();
    auto grants = [&](u64 addr, u64 len, u8 need, u64 priv) {
        return csrs.pmpGrants(addr, len, need, priv);
    };
    // No active entry: M has everything, S and U nothing.
    CHECK(grants(RAM, 8, PMP_R, PRIV_M));
    CHECK(!grants(RAM, 8, PMP_R, PRIV_S) && !grants(RAM, 8, PMP_R, PRIV_U));

    // Entry 0 TOR [0, RAM): its base is 0. Entry 1 NA4 at RAM + 0x10. Entry
    // 2 NAPOT, 4 KiB at RAM + 0x1000. Entry 3 TOR from entry 2's address,
    // which as a base is pmpaddr2 itself (NAPOT bits and all) << 2.
    csrs.write(PMPADDR0, RAM >> 2);
    csrs.write(PMPADDR0 + 1, (RAM + 0x10) >> 2);
    csrs.write(PMPADDR0 + 2, napot(RAM + 0x1000, 0x1000));
    csrs.write(PMPADDR0 + 3, (RAM + 0x3000) >> 2);
    csrs.write(PMPCFG0, (TOR | PMP_R) | ((NA4 | PMP_R | PMP_W) << 8) | ((NAPOT | PMP_X) << 16)
                            | ((TOR | RWX) << 24));
    CHECK(grants(0x1000, 8, PMP_R, PRIV_S) && !grants(0x1000, 8, PMP_W, PRIV_S));
    CHECK(grants(RAM - 4, 4, PMP_R, PRIV_U));
    CHECK(!grants(RAM, 4, PMP_R, PRIV_S));  // [RAM, RAM + 0x10) is no one's
    CHECK(grants(RAM + 0x10, 4, PMP_W, PRIV_S));
    CHECK(!grants(RAM + 0x14, 4, PMP_W, PRIV_S));
    CHECK(grants(RAM + 0x1ffc, 4, PMP_X, PRIV_S) && !grants(RAM + 0x1000, 4, PMP_R, PRIV_S));
    // Entry 3's base: (RAM + 0x1000 | 0x7ff) & ~3, inside entry 2, which
    // wins there; past entry 2 entry 3 has it.
    CHECK(grants(RAM + 0x2000, 8, PMP_W, PRIV_S));
    CHECK(!grants(RAM + 0x3000, 4, PMP_R, PRIV_S));
    // Partly inside the first entry it touches: refused, even though the
    // entry would allow it and so would the entry the rest falls in.
    CHECK(!grants(RAM - 4, 8, PMP_R, PRIV_S));
    CHECK(!grants(RAM + 0x1ffc, 8, PMP_X, PRIV_S));
    // Unlocked entries do not bind M, matched or not.
    CHECK(grants(RAM + 0x10, 4, PMP_X, PRIV_M) && !csrs.pmpBindsM);

    // Priority: the lowest-numbered match decides, even against a higher
    // one granting more.
    csrs.reset();
    csrs.write(PMPADDR0, napot(RAM, 0x100));
    csrs.write(PMPADDR0 + 1, napot(RAM, 0x10000));
    csrs.write(PMPCFG0, NAPOT | ((NAPOT | RWX) << 8));
    CHECK(!grants(RAM + 0x80, 4, PMP_R, PRIV_S) && grants(RAM + 0x100, 4, PMP_R, PRIV_S));

    // A TOR entry whose top is not above its base matches nothing.
    csrs.reset();
    csrs.write(PMPADDR0, (RAM + 0x100) >> 2);
    csrs.write(PMPADDR0 + 1, RAM >> 2);
    csrs.write(PMPADDR0 + 2, ~0ull);
    csrs.write(PMPCFG0, OFF | (TOR << 8) | ((NAPOT | PMP_R) << 16));
    CHECK(grants(RAM + 0x80, 4, PMP_R, PRIV_S));

    // All ones under NAPOT covers the whole physical address space.
    CHECK(grants(0, 8, PMP_R, PRIV_U) && grants((1ull << 56) - 8, 8, PMP_R, PRIV_U));

    // A locked entry binds M too, and then M's misses are still allowed.
    csrs.reset();
    csrs.write(PMPADDR0, napot(RAM, 0x1000));
    csrs.write(PMPCFG0, PMP_L | NAPOT | PMP_R);
    CHECK(csrs.pmpBindsM);
    CHECK(grants(RAM, 8, PMP_R, PRIV_M) && !grants(RAM, 8, PMP_W, PRIV_M));
    CHECK(grants(RAM + 0x1000, 8, PMP_W, PRIV_M));
}

// Loads, stores and fetches below M, untranslated: faults are access faults
// of the access's own kind, naming its address.
static void bareAccesses() {
    Hart hart;
    setUp(hart);
    entry(hart, 0, napot(DATA, 0x1000), NAPOT | PMP_R);
    entry(hart, 1, napot(CODE, 0x1000), NAPOT | PMP_X);
    hart.memory.write(DATA, 8, 0x1111, Access::Store);
    hart.csrs.privilege = PRIV_S;
    u64 val = 0;
    CHECK(hart.load(DATA, 8) == 0x1111);
    CHECK(fault([&] { hart.store(DATA, 8, 1); }, &val) == EXCEPTION_STORE_ACCESS && val == DATA);
    CHECK(fault([&] { hart.load(CODE, 4); }, &val) == EXCEPTION_LOAD_ACCESS && val == CODE);
    CHECK(fault([&] { hart.fetchInstr(DATA); }, &val) == EXCEPTION_INSTR_ACCESS && val == DATA);
    CHECK(fault([&] { hart.load(RAM, 8); }) == EXCEPTION_LOAD_ACCESS);

    // MPRV puts an M-mode load under MPP's rules, PMP's included.
    hart.csrs.privilege = PRIV_M;
    CHECK(hart.load(RAM, 8) == 0);
    hart.csrs.regs[MSTATUS] |= MSTATUS_MPRV | (PRIV_U << MSTATUS_MPP_SHIFT);
    CHECK(fault([&] { hart.load(RAM, 8); }) == EXCEPTION_LOAD_ACCESS);
    CHECK(hart.load(DATA, 8) == 0x1111);
    hart.csrs.regs[MSTATUS] = 0;

    // A misaligned access is checked piece by piece, and the piece that
    // fails names the fault: the 4 bytes past DATA's page here.
    hart.csrs.privilege = PRIV_S;
    CHECK(fault([&] { hart.load(DATA + 0xffc - 2, 8); }, &val) == EXCEPTION_LOAD_ACCESS);
    CHECK(val == DATA + 0x1000);
    CHECK(fault([&] { hart.load(DATA + 0xffe, 4); }, &val) == EXCEPTION_LOAD_ACCESS);
    CHECK(val == DATA + 0x1000);
    // A store that would fail in its second piece writes nothing at all.
    entry(hart, 2, napot(DATA + 0x1000, 0x1000), NAPOT | PMP_R | PMP_W);
    entry(hart, 0, napot(DATA, 0x1000), NAPOT | PMP_R | PMP_W);
    entry(hart, 2, 0, OFF);
    hart.memory.write(DATA + 0xff8, 8, 0, Access::Store);
    CHECK(fault([&] { hart.store(DATA + 0xffe, 4, ~0ull); }, &val) == EXCEPTION_STORE_ACCESS);
    CHECK(val == DATA + 0x1000 && hart.memory.read(DATA + 0xff8, 8, Access::Load) == 0);
}

// The fetch fast path checks a compressed instruction's own halfword only,
// and the second half of a 32-bit one on its own.
static void fetchHalves() {
    constexpr u16 C_NOP = 0x0001;
    constexpr u32 ADDI = 0x00000013;
    // [CODE, CODE + 8) executable as NA4 pairs: CODE+8 onwards is not.
    {
        Hart hart;
        setUp(hart);
        entry(hart, 0, CODE >> 2, NA4 | PMP_X);
        entry(hart, 1, (CODE + 4) >> 2, NA4 | PMP_X);
        hart.memory.write(CODE + 6, 2, C_NOP, Access::Store);
        hart.memory.write(CODE + 8, 4, ADDI, Access::Store);
        hart.csrs.privilege = PRIV_S;
        hart.pc = CODE + 6;
        hart.step();
        CHECK(!hart.trapped && hart.pc == CODE + 8);
    }
    {
        Hart hart;
        setUp(hart);
        entry(hart, 0, napot(CODE, 8), NAPOT | PMP_X);
        hart.memory.write(CODE + 6, 4, ADDI, Access::Store);
        hart.csrs.regs[MEDELEG] = 0;
        hart.csrs.privilege = PRIV_S;
        hart.pc = CODE + 6;
        hart.step();
        CHECK(hart.trapped && hart.lastTrap.code == EXCEPTION_INSTR_ACCESS);
        CHECK(hart.lastTrap.val == CODE + 8);
    }
}

// Sv39: the walk's reads are S-mode loads to PMP, and a refusal is the
// access's own access fault; a page's cached verdict goes with any PMP
// write; a page PMP splits is checked access by access.
static void translated() {
    Hart hart;
    setUp(hart);
    hart.memory.write(ROOT + 1 * 8, 8, table(L1), Access::Store);
    hart.memory.write(L1, 8, table(L0), Access::Store);
    hart.memory.write(L0, 8, leaf(CODE, PTE_R | PTE_X), Access::Store);
    hart.memory.write(L0 + 8, 8, leaf(DATA, PTE_R | PTE_W), Access::Store);
    hart.memory.write(DATA + 0x10, 8, 0x5555, Access::Store);
    hart.csrs.regs[SATP] = (SATP_MODE_SV39 << SATP_MODE_SHIFT) | (ROOT >> 12);
    // Everything but the page tables, then the tables read-only.
    entry(hart, 0, napot(ROOT, 0x4000), NAPOT);
    entry(hart, 1, ~0ull, NAPOT | RWX);
    hart.csrs.privilege = PRIV_S;
    u64 val = 0;
    CHECK(fault([&] { hart.load(VDATA + 0x10, 8); }, &val) == EXCEPTION_LOAD_ACCESS);
    CHECK(val == VDATA + 0x10);
    CHECK(fault([&] { hart.store(VDATA, 8, 0); }) == EXCEPTION_STORE_ACCESS);
    CHECK(fault([&] { hart.fetchInstr(VCODE); }) == EXCEPTION_INSTR_ACCESS);
    entry(hart, 0, napot(ROOT, 0x4000), NAPOT | PMP_R);
    CHECK(hart.load(VDATA + 0x10, 8) == 0x5555);

    // The entry is now cached with PMP's leave. Taking it away needs no fence.
    entry(hart, 2, napot(DATA, 0x1000), NAPOT | PMP_R);
    entry(hart, 1, napot(DATA, 0x1000), NAPOT);
    CHECK(fault([&] { hart.load(VDATA + 0x10, 8); }) == EXCEPTION_LOAD_ACCESS);
    // Nor does giving it back.
    entry(hart, 1, ~0ull, NAPOT | RWX);
    CHECK(hart.load(VDATA + 0x10, 8) == 0x5555);
    hart.store(VDATA + 0x10, 8, 0x6666);

    // A page split between entries: the cached entry cannot vouch for the
    // whole page, so each access is checked where it falls.
    entry(hart, 2, ~0ull, NAPOT | RWX);
    entry(hart, 1, (DATA + 0x800) >> 2, NA4 | PMP_R);
    CHECK(hart.load(VDATA + 0x10, 8) == 0x6666);
    CHECK(fault([&] { hart.store(VDATA + 0x800, 4, 0); }) == EXCEPTION_STORE_ACCESS);
    CHECK(hart.load(VDATA + 0x800, 4) == 0);
    hart.store(VDATA + 0x804, 4, 7);
    CHECK(hart.load(VDATA + 0x804, 4) == 7);

    // CBO.ZERO is a store to the whole block, and CBO.CLEAN a load's check
    // reported as a store's.
    CHECK(fault([&] { hart.cacheBlockZero(VDATA + 0x810); }, &val) == EXCEPTION_STORE_ACCESS);
    CHECK(val == VDATA + 0x810);
    entry(hart, 1, (DATA + 0x800) >> 2, NA4);
    CHECK(fault([&] { hart.cacheBlockManage(VDATA + 0x804); }) == EXCEPTION_STORE_ACCESS);
    hart.cacheBlockManage(VDATA + 0x844);
}

int main() {
    csrRules();
    matching();
    bareAccesses();
    fetchHalves();
    translated();
    if (failures) {
        std::fprintf(stderr, "pmp: %d check(s) failed\n", failures);
        return 1;
    }
    std::printf("pmp: all checks passed\n");
    return 0;
}
