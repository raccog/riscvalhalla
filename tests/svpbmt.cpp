// Tests for Svpbmt. The arch suite's Svpbmt group checks PBMT 1-3 on leaves
// at each level with PBMTE set, and nonzero PBMT on a non-leaf; what it does
// not reach is PBMT on a leaf with PBMTE clear, the menvcfg field itself, and
// a TLB entry cached under PBMTE outliving a clear of it: the clear takes
// effect at once, fence or not, as it does in sail, which caches nothing.

#include "rv64gc.h"
#include "pmp_open.h"

#include <cstdio>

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
constexpr u64 ROOT = RAM + 0x1000;  // level 2
constexpr u64 L1 = RAM + 0x2000;
constexpr u64 L0 = RAM + 0x3000;
constexpr u64 DATA = RAM + 0x5000;

constexpr u64 VDATA = 0x40001000;   // a 4 KiB leaf in L0
constexpr u64 VMEGA = 0x40200000;   // a 2 MiB leaf in L1
constexpr u64 VGIGA = 0x80000000;   // a 1 GiB leaf in ROOT, identity

static u64 pbmt(u64 type) { return type << PTE_PBMT_SHIFT; }
static u64 leaf(u64 phys, u64 flags) {
    return ((phys >> 12) << 10) | flags | PTE_V | PTE_A | PTE_D | PTE_R | PTE_W | PTE_X;
}
static u64 table(u64 next, u64 flags = 0) { return ((next >> 12) << 10) | flags | PTE_V; }

static void poke(Hart &hart, u64 addr, u64 value) {
    hart.memory.write(addr, 8, value, Access::Store);
}

// A hart in S-mode with VDATA, VMEGA and VGIGA mapped, each leaf carrying the
// given PBMT, and PBMTE as given.
static void setUp(Hart &hart, u64 type, bool pbmte) {
    hart.memory.addRegion(RAM, 0x400000);
    hart.reset(RAM);
    openPmp(hart);
    poke(hart, ROOT + 1 * 8, table(L1));
    poke(hart, ROOT + 2 * 8, leaf(RAM, pbmt(type)));
    poke(hart, L1 + 0 * 8, table(L0));
    poke(hart, L1 + 1 * 8, leaf(RAM, pbmt(type)));
    poke(hart, L0 + 1 * 8, leaf(DATA, pbmt(type)));
    poke(hart, DATA, 0x1111);
    hart.csrs.regs[SATP] = (SATP_MODE_SV39 << SATP_MODE_SHIFT) | (ROOT >> 12);
    hart.csrs.regs[MENVCFG] = pbmte ? MENVCFG_PBMTE : 0;
    hart.csrs.privilege = PRIV_S;
}

// The exception code an access raises, or ~0 when it succeeds.
template <typename F>
static u64 fault(F f) {
    try {
        f();
    } catch (const Exception &e) {
        return e.code;
    }
    return ~0ull;
}

// Every access type at every level, against the cause each should raise (or
// ~0 for none).
static void expectAll(Hart &hart, bool faults) {
    for (u64 va : {VDATA, VMEGA, VGIGA}) {
        CHECK(fault([&] { hart.load(va, 8); }) == (faults ? EXCEPTION_LOAD_PAGE : ~0ull));
        CHECK(fault([&] { hart.store(va + 8, 8, 0); }) == (faults ? EXCEPTION_STORE_PAGE : ~0ull));
        CHECK(fault([&] { hart.translate(va, Access::Fetch); })
              == (faults ? EXCEPTION_INSTR_PAGE : ~0ull));
    }
}

static void leafEncodings() {
    // PMA is what a PTE without Svpbmt always meant, PBMTE or not.
    for (bool pbmte : {false, true}) {
        Hart hart;
        setUp(hart, 0, pbmte);
        expectAll(hart, false);
    }
    // NC and IO translate under PBMTE and are reserved bits without it.
    for (u64 type : {1, 2}) {
        Hart hart;
        setUp(hart, type, true);
        expectAll(hart, false);
        CHECK(hart.load(VDATA, 8) == 0x1111);
        Hart off;
        setUp(off, type, false);
        expectAll(off, true);
    }
    // 3 is reserved either way.
    for (bool pbmte : {false, true}) {
        Hart hart;
        setUp(hart, 3, pbmte);
        expectAll(hart, true);
    }
}

static void nonLeafIsReserved() {
    for (u64 type : {1, 2, 3}) {
        Hart hart;
        setUp(hart, 0, true);
        poke(hart, ROOT + 1 * 8, table(L1, pbmt(type)));
        CHECK(fault([&] { hart.load(VDATA, 8); }) == EXCEPTION_LOAD_PAGE);
        CHECK(fault([&] { hart.load(VMEGA, 8); }) == EXCEPTION_LOAD_PAGE);
        CHECK(hart.load(VGIGA + DATA - RAM, 8) == 0x1111);  // a leaf beside it
    }
}

static void clearingPbmteNeedsNoFence() {
    Hart hart;
    setUp(hart, 1, true);
    CHECK(hart.load(VDATA, 8) == 0x1111);  // fills the TLB
    CHECK(hart.translate(VDATA, Access::Fetch) == DATA);
    hart.csrs.regs[MENVCFG] = 0;  // as an M-mode write would leave it
    CHECK(fault([&] { hart.load(VDATA, 8); }) == EXCEPTION_LOAD_PAGE);
    CHECK(fault([&] { hart.translate(VDATA, Access::Fetch); }) == EXCEPTION_INSTR_PAGE);
    hart.csrs.regs[MENVCFG] = MENVCFG_PBMTE;
    CHECK(hart.load(VDATA, 8) == 0x1111);
}

static void menvcfgField() {
    Csrs csrs;
    csrs.reset();
    CHECK(!(csrs.read(MENVCFG) & MENVCFG_PBMTE));  // resets clear
    csrs.write(MENVCFG, MENVCFG_PBMTE);
    CHECK(csrs.read(MENVCFG) == MENVCFG_PBMTE);
    // senvcfg has no PBMTE: S-mode may not change its own memory types' meaning.
    csrs.write(SENVCFG, MENVCFG_PBMTE);
    CHECK(csrs.read(SENVCFG) == 0);
}

int main() {
    leafEncodings();
    nonLeafIsReserved();
    clearingPbmteNeedsNoFence();
    menvcfgField();
    if (failures) {
        std::fprintf(stderr, "svpbmt: %d check(s) failed\n", failures);
        return 1;
    }
    std::puts("svpbmt: all checks passed");
    return 0;
}
