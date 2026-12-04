// Tests for Svnapot. The arch suite's Svnapot group maps one well-formed
// 64 KiB region and tries N on 1 GiB and 2 MiB leaves and four of the
// reserved PPN[3:0] encodings. What it does not reach: the other eleven
// reserved encodings, N on a non-leaf PTE, the physical address taking
// VPN[3:0] even where the PTE's own PPN bits say otherwise (a PTE that is not
// the one software meant to put there), each of the 16 pages filling its own
// TLB entry, and N combined with Svpbmt.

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
constexpr u64 REGION = RAM + 0x10000;  // 64 KiB-aligned physical region

constexpr u64 VREGION = 0x40000000;  // L0 entries 0-15: the NAPOT region
constexpr u64 VPLAIN = 0x40010000;   // L0 entry 16: an ordinary 4 KiB page
constexpr u64 VMEGA = 0x40200000;    // a 2 MiB leaf in L1
constexpr u64 VGIGA = 0x80000000;    // a 1 GiB leaf in ROOT, identity

constexpr u64 RWX = PTE_V | PTE_A | PTE_D | PTE_R | PTE_W | PTE_X;

static u64 ppnBits(u64 ppn) { return ppn << PTE_PPN_SHIFT; }
static u64 table(u64 next, u64 flags = 0) { return ppnBits(next >> 12) | flags | PTE_V; }
// A NAPOT leaf for a 64 KiB region at `phys`, with `encoding` in PPN[3:0].
static u64 napot(u64 phys, u64 encoding = PTE_NAPOT_64K, u64 flags = 0) {
    return ppnBits((phys >> 12) | encoding) | PTE_N | RWX | flags;
}

static void poke(Hart &hart, u64 addr, u64 value) {
    hart.memory.write(addr, 8, value, Access::Store);
}

// A hart in S-mode with VREGION mapped as a 64 KiB NAPOT region at REGION,
// all 16 PTEs alike, and each 4 KiB page of REGION tagged with its index.
static void setUp(Hart &hart) {
    hart.memory.addRegion(RAM, 0x400000);
    hart.reset(RAM);
    openPmp(hart);
    poke(hart, ROOT + 1 * 8, table(L1));
    poke(hart, ROOT + 2 * 8, ppnBits(RAM >> 12) | RWX);
    poke(hart, L1 + 0 * 8, table(L0));
    poke(hart, L1 + 1 * 8, ppnBits(RAM >> 12) | RWX);
    for (u64 i = 0; i < 16; ++i) {
        poke(hart, L0 + i * 8, napot(REGION));
        poke(hart, REGION + i * 0x1000 + 0x20, 0x100 + i);
    }
    poke(hart, L0 + 16 * 8, ppnBits(REGION >> 12) | RWX);
    hart.csrs.regs[SATP] = (SATP_MODE_SV39 << SATP_MODE_SHIFT) | (ROOT >> 12);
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

// Every access type at va, against whether each should page-fault.
static void expectAll(Hart &hart, u64 va, bool faults) {
    CHECK(fault([&] { hart.load(va, 8); }) == (faults ? EXCEPTION_LOAD_PAGE : ~0ull));
    CHECK(fault([&] { hart.store(va + 8, 8, 0); }) == (faults ? EXCEPTION_STORE_PAGE : ~0ull));
    CHECK(fault([&] { hart.translate(va, Access::Fetch); })
          == (faults ? EXCEPTION_INSTR_PAGE : ~0ull));
}

static void translatesAll16Pages() {
    Hart hart;
    setUp(hart);
    for (u64 i = 0; i < 16; ++i) {
        const u64 va = VREGION + i * 0x1000;
        CHECK(hart.translate(va + 0x20, Access::Load) == REGION + i * 0x1000 + 0x20);
        CHECK(hart.translate(va + 0xffc, Access::Fetch) == REGION + i * 0x1000 + 0xffc);
        CHECK(hart.load(va + 0x20, 8) == 0x100 + i);
    }
    // A store lands where the load sees it, through the TLB entry it filled.
    hart.store(VREGION + 0xa020, 8, 0xabcd);
    CHECK(hart.memory.read(REGION + 0xa020, 8, Access::Load) == 0xabcd);
    // The plain 4 KiB page beside the region still maps PPN as written.
    CHECK(hart.load(VPLAIN + 0x20, 8) == 0x100);
}

// Each page is walked on its own: with only entry 5 valid, page 5 maps and
// its neighbors fault, rather than one valid PTE standing for all 16.
static void eachPageWalksItsOwnPte() {
    Hart hart;
    setUp(hart);
    for (u64 i = 0; i < 16; ++i) poke(hart, L0 + i * 8, 0);
    poke(hart, L0 + 5 * 8, napot(REGION));
    CHECK(hart.load(VREGION + 0x5020, 8) == 0x105);
    CHECK(fault([&] { hart.load(VREGION + 0x4020, 8); }) == EXCEPTION_LOAD_PAGE);
    CHECK(fault([&] { hart.load(VREGION + 0x6020, 8); }) == EXCEPTION_LOAD_PAGE);
}

static void reservedEncodings() {
    for (u64 encoding = 0; encoding < 16; ++encoding) {
        if (encoding == PTE_NAPOT_64K) continue;
        Hart hart;
        setUp(hart);
        poke(hart, L0 + 3 * 8, napot(REGION, encoding));
        expectAll(hart, VREGION + 0x3000, true);
        expectAll(hart, VREGION + 0x2000, false);  // its neighbor is untouched
    }
}

static void superpagesAreReserved() {
    Hart hart;
    setUp(hart);
    // A 2 MiB and a 1 GiB leaf with N set, PPN otherwise well aligned. Both
    // would be fine without N.
    poke(hart, L1 + 1 * 8, ppnBits(RAM >> 12) | RWX | PTE_N);
    poke(hart, ROOT + 2 * 8, ppnBits(RAM >> 12) | RWX | PTE_N);
    expectAll(hart, VMEGA, true);
    expectAll(hart, VGIGA, true);
    // Even with PPN[3:0] holding the 64 KiB encoding (misaligned for a
    // superpage anyway, but N is checked on its own).
    poke(hart, L1 + 1 * 8, napot(RAM));
    expectAll(hart, VMEGA, true);
}

static void nonLeafIsReserved() {
    Hart hart;
    setUp(hart);
    poke(hart, L1 + 0 * 8, table(L0, PTE_N));
    expectAll(hart, VREGION, true);
    expectAll(hart, VPLAIN, true);
    expectAll(hart, VMEGA, false);  // a leaf beside it
}

// N and PBMT are independent fields: an NC NAPOT leaf is fine under PBMTE
// and reserved without it.
static void withSvpbmt() {
    Hart hart;
    setUp(hart);
    for (u64 i = 0; i < 16; ++i)
        poke(hart, L0 + i * 8, napot(REGION, PTE_NAPOT_64K, 1ull << PTE_PBMT_SHIFT));
    hart.csrs.regs[MENVCFG] = MENVCFG_PBMTE;
    CHECK(hart.load(VREGION + 0x7020, 8) == 0x107);
    hart.csrs.regs[MENVCFG] = 0;
    expectAll(hart, VREGION + 0x7000, true);
}

int main() {
    translatesAll16Pages();
    eachPageWalksItsOwnPte();
    reservedEncodings();
    superpagesAreReserved();
    nonLeafIsReserved();
    withSvpbmt();
    if (failures) {
        std::fprintf(stderr, "svnapot: %d check(s) failed\n", failures);
        return 1;
    }
    std::puts("svnapot: all checks passed");
    return 0;
}
