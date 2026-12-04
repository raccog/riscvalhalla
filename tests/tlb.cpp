// Tests for the software TLB in front of the Sv39 walk. The ISA suites always
// fence before relying on a change, so they cannot tell a TLB that caches too
// much from one that caches nothing; these check what must take effect with
// no SFENCE.VMA (permission bits read live), what must take effect after one,
// and that the fetch fast path faults and decodes exactly as the halfword
// path did.

#include "rv64gc.h"
#include "pmp_open.h"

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
constexpr u64 ROOT = RAM + 0x1000;  // level 2
constexpr u64 L1 = RAM + 0x2000;
constexpr u64 L0 = RAM + 0x3000;
constexpr u64 CODE = RAM + 0x4000;  // physical pages
constexpr u64 DATA = RAM + 0x5000;
constexpr u64 OTHER = RAM + 0x6000;
constexpr u64 ROOT2 = RAM + 0x7000;  // a second page table
constexpr u64 L1B = RAM + 0x8000;
constexpr u64 L0B = RAM + 0x9000;

// Virtual pages, all under VPN2 = 1.
constexpr u64 VCODE = 0x40000000;
constexpr u64 VDATA = 0x40001000;  // a U page, D clear
constexpr u64 VNONE = 0x40002000;  // unmapped

constexpr u64 MSTATUS_MXR_BIT = 1ull << 19;

static u64 leaf(u64 phys, u64 flags) { return ((phys >> 12) << 10) | flags | PTE_V | PTE_A; }
static u64 table(u64 next) { return ((next >> 12) << 10) | PTE_V; }
static u64 satpFor(u64 root) { return (SATP_MODE_SV39 << SATP_MODE_SHIFT) | (root >> 12); }

static void poke(Hart &hart, u64 addr, u64 value) {
    hart.memory.write(addr, 8, value, Access::Store);
}

static void pteAt(Hart &hart, u64 l0, u64 vaddr, u64 pte) {
    poke(hart, l0 + ((vaddr >> 12) & 0x1ff) * 8, pte);
}

// A hart in S-mode with VCODE executable, VDATA a clean user data page, and
// a second table (ROOT2) that maps VDATA to OTHER instead.
static void setUp(Hart &hart) {
    hart.memory.addRegion(RAM, 0x10000);
    hart.reset(VCODE);
    openPmp(hart);
    poke(hart, ROOT + 1 * 8, table(L1));
    poke(hart, L1 + 0 * 8, table(L0));
    pteAt(hart, L0, VCODE, leaf(CODE, PTE_R | PTE_X));
    pteAt(hart, L0, VDATA, leaf(DATA, PTE_R | PTE_W | PTE_U));
    poke(hart, ROOT2 + 1 * 8, table(L1B));
    poke(hart, L1B + 0 * 8, table(L0B));
    pteAt(hart, L0B, VDATA, leaf(OTHER, PTE_R | PTE_W | PTE_U | PTE_D));
    poke(hart, DATA, 0x1111);
    poke(hart, OTHER, 0x2222);
    hart.csrs.regs[SATP] = satpFor(ROOT);
    hart.csrs.privilege = PRIV_S;
}

// The exception code a load or store raises, or ~0 when it succeeds.
template <typename F>
static u64 fault(F f) {
    try {
        f();
    } catch (const Exception &e) {
        return e.code;
    }
    return ~0ull;
}

static void permissionsAreLive() {
    Hart hart;
    setUp(hart);

    // SUM: an S-mode load from a U page needs it, cached entry or not.
    hart.csrs.regs[MSTATUS] |= MSTATUS_SUM;
    CHECK(hart.load(VDATA, 8) == 0x1111);  // fills the entry
    hart.csrs.regs[MSTATUS] &= ~MSTATUS_SUM;
    CHECK(fault([&] { hart.load(VDATA, 8); }) == EXCEPTION_LOAD_PAGE);
    hart.csrs.regs[MSTATUS] |= MSTATUS_SUM;
    CHECK(hart.load(VDATA, 8) == 0x1111);

    // Privilege: the same cached entry serves U-mode, and S-mode may never
    // fetch from a U page.
    hart.csrs.privilege = PRIV_U;
    CHECK(hart.load(VDATA, 8) == 0x1111);
    hart.csrs.privilege = PRIV_S;
    CHECK(fault([&] { hart.translate(VDATA, Access::Fetch); }) == EXCEPTION_INSTR_PAGE);

    // D clear: a load filled the entry, and a store through it still faults.
    CHECK(fault([&] { hart.store(VDATA, 8, 5); }) == EXCEPTION_STORE_PAGE);

    // MXR: an execute-only page is readable only while MXR is set.
    pteAt(hart, L0, VNONE, leaf(OTHER, PTE_X));
    hart.flushTlb();
    hart.csrs.regs[MSTATUS] |= MSTATUS_MXR_BIT;
    CHECK(hart.load(VNONE, 8) == 0x2222);
    hart.csrs.regs[MSTATUS] &= ~MSTATUS_MXR_BIT;
    CHECK(fault([&] { hart.load(VNONE, 8); }) == EXCEPTION_LOAD_PAGE);

    // MPRV: an M-mode load with MPP = S is translated, as S.
    hart.csrs.privilege = PRIV_M;
    hart.csrs.regs[MSTATUS] = MSTATUS_MPRV | (PRIV_S << MSTATUS_MPP_SHIFT);
    CHECK(fault([&] { hart.load(VDATA, 8); }) == EXCEPTION_LOAD_PAGE);  // no SUM
    hart.csrs.regs[MSTATUS] |= MSTATUS_SUM;
    CHECK(hart.load(VDATA, 8) == 0x1111);
    // Without MPRV, M-mode is untranslated: VDATA is a physical address with
    // no RAM behind it.
    hart.csrs.regs[MSTATUS] = 0;
    CHECK(fault([&] { hart.load(VDATA, 8); }) == EXCEPTION_LOAD_ACCESS);
}

static void flushes() {
    Hart hart;
    setUp(hart);
    hart.csrs.regs[MSTATUS] |= MSTATUS_SUM;
    CHECK(hart.load(VDATA, 8) == 0x1111);

    // A new satp takes effect at once: entries filled under the old one are
    // tagged with it, so they no longer match (and match again once it is
    // back).
    hart.csrs.regs[SATP] = satpFor(ROOT2);
    CHECK(hart.load(VDATA, 8) == 0x2222);
    hart.csrs.regs[SATP] = satpFor(ROOT);
    CHECK(hart.load(VDATA, 8) == 0x1111);

    // A PTE rewritten in memory takes effect after SFENCE.VMA (executed for
    // real, as an instruction).
    pteAt(hart, L0, VDATA, leaf(OTHER, PTE_R | PTE_W | PTE_U | PTE_D));
    constexpr u32 SFENCE_VMA = 0x12000073;
    hart.memory.write(CODE, 4, SFENCE_VMA, Access::Store);
    hart.pc = VCODE;
    hart.step();
    CHECK(!hart.trapped);
    CHECK(hart.load(VDATA, 8) == 0x2222);
    // Now dirty and writable, so a store goes through.
    hart.store(VDATA, 8, 0x3333);
    CHECK(hart.memory.read(OTHER, 8, Access::Load) == 0x3333);

    // An unmapped page faults however often it is tried.
    CHECK(fault([&] { hart.load(VNONE, 8); }) == EXCEPTION_LOAD_PAGE);
    CHECK(fault([&] { hart.load(VNONE, 8); }) == EXCEPTION_LOAD_PAGE);
}

static u64 satpAsid(u64 root, u64 asid) { return satpFor(root) | (asid << SATP_ASID_SHIFT); }

static u32 sfenceVma(u32 rs1, u32 rs2) {
    return (FUNCT7_SFENCE_VMA << 25) | (rs2 << 20) | (rs1 << 15) | 0x73;
}

// ASIDs: satp holds all 16 bits, entries are kept per address space across
// satp switches, and SFENCE.VMA drops only what its rs1 and rs2 name. The
// stale reads below are what the spec allows until a fence, pinned so a
// fence that drops too little shows up.
static void asids() {
    {
        Csrs csrs;
        csrs.reset();
        csrs.write(SATP, satpAsid(ROOT, 0xffff));
        CHECK(csrs.read(SATP) == satpAsid(ROOT, 0xffff));
    }
    Hart hart;
    setUp(hart);
    hart.csrs.regs[MSTATUS] |= MSTATUS_SUM;
    hart.csrs.regs[SATP] = satpAsid(ROOT, 1);
    CHECK(hart.load(VDATA, 8) == 0x1111);
    // Rewrite ASID 1's PTE: its entry outlives a switch away and back. (The
    // TLB is direct-mapped, so ASID 2 touching VDATA would take the slot.)
    pteAt(hart, L0, VDATA, leaf(OTHER, PTE_R | PTE_W | PTE_U | PTE_D));
    hart.csrs.regs[SATP] = satpAsid(ROOT2, 2);
    CHECK(fault([&] { hart.load(VNONE, 8); }) == EXCEPTION_LOAD_PAGE);
    hart.csrs.regs[SATP] = satpAsid(ROOT, 1);
    CHECK(hart.load(VDATA, 8) == 0x1111);
    // A fence for ASID 2 leaves it; one for ASID 1 (as an instruction:
    // rs1 = x0, rs2 = a0) drops it.
    hart.fenceTlb(std::nullopt, 2);
    CHECK(hart.load(VDATA, 8) == 0x1111);
    hart.memory.write(CODE, 4, sfenceVma(0, 10), Access::Store);
    hart.regs[10] = 0x10001;  // bits above ASIDLEN are ignored
    hart.pc = VCODE;
    hart.step();
    CHECK(!hart.trapped);
    CHECK(hart.load(VDATA, 8) == 0x2222);

    // A global page survives an ASID's fence and is seen under every ASID,
    // but an address fence takes it.
    pteAt(hart, L0, VDATA, leaf(DATA, PTE_R | PTE_W | PTE_U | PTE_D | PTE_G));
    hart.flushTlb();
    CHECK(hart.load(VDATA, 8) == 0x1111);
    pteAt(hart, L0, VDATA, leaf(OTHER, PTE_R | PTE_W | PTE_U | PTE_D | PTE_G));
    hart.fenceTlb(std::nullopt, 1);
    hart.csrs.regs[SATP] = satpAsid(ROOT2, 3);  // whose own map says OTHER
    CHECK(hart.load(VDATA, 8) == 0x1111);
    hart.fenceTlb(VDATA + 0x123, std::nullopt);
    CHECK(hart.load(VDATA, 8) == 0x2222);
}

// An address fence drops every 4 KiB entry cached from the superpage (or
// NAPOT) leaf that maps the address, not just the one for that page.
static void fenceCoversSuperpages() {
    Hart hart;
    setUp(hart);
    // VPN2 = 2: a megapage at 0x80200000 onto RAM's first 2 MiB.
    constexpr u64 VMEGA = 0x80000000;
    poke(hart, ROOT + 2 * 8, table(L1B));
    poke(hart, L1B, leaf(RAM, PTE_R | PTE_W | PTE_D));
    CHECK(hart.load(VMEGA + DATA - RAM, 8) == 0x1111);
    CHECK(hart.load(VMEGA + OTHER - RAM, 8) == 0x2222);
    poke(hart, L1B, leaf(RAM + 0x200000, PTE_R | PTE_W | PTE_D));
    hart.fenceTlb(VMEGA + DATA - RAM, std::nullopt);
    // Both pages walk again, and find the leaf's new (unbacked) frame.
    CHECK(fault([&] { hart.load(VMEGA + OTHER - RAM, 8); }) == EXCEPTION_LOAD_ACCESS);
    CHECK(fault([&] { hart.load(VMEGA + DATA - RAM, 8); }) == EXCEPTION_LOAD_ACCESS);
}

static void fetchFastPath() {
    // A 32-bit instruction straddling into an unmapped page faults on its
    // second half, and the fault names that half's address.
    {
        Hart hart;
        setUp(hart);
        constexpr u32 ADDI = 0x00000013;
        hart.memory.write(CODE + 0xffe, 2, ADDI & 0xffff, Access::Store);
        hart.pc = VCODE + 0xffe;
        hart.csrs.regs[STVEC] = VCODE;
        hart.step();
        CHECK(hart.trapped && hart.lastTrap.code == EXCEPTION_INSTR_PAGE);
        CHECK(hart.lastTrap.val == VCODE + 0x1000);
    }
    // A compressed instruction in a page's last halfword runs without
    // touching the (unmapped) page after it.
    {
        Hart hart;
        setUp(hart);
        constexpr u16 C_NOP = 0x0001;
        hart.memory.write(CODE + 0xffe, 2, C_NOP, Access::Store);
        hart.pc = VCODE + 0xffe;
        hart.step();
        CHECK(!hart.trapped && hart.pc == VCODE + 0x1000);
    }
    // An illegal compressed instruction reports its own 16 bits in the trap
    // value, not the next instruction's bits the 4-byte read picked up. The
    // compressed decoder reports rawC() itself, so this pins the behavior
    // rather than the fast path's mask, which guards anything that might one
    // day read a compressed instruction's raw word.
    {
        Hart hart;
        setUp(hart);
        constexpr u32 RESERVED_C_THEN_ONES = 0xffff0004;  // c.addi4spn, imm 0
        hart.memory.write(CODE, 4, RESERVED_C_THEN_ONES, Access::Store);
        hart.pc = VCODE;
        hart.step();
        CHECK(hart.trapped && hart.lastTrap.code == EXCEPTION_ILLEGAL_INSTR);
        CHECK(hart.lastTrap.val == 0x0004);
    }
}

// Zicbop prefetches are ORIs to x0, and must never fault, whatever their
// address: unmapped, a U page S-mode may not touch, or not even canonical. A
// prefetch must not fill the TLB either, or a later access could skip a walk
// it needs: the unmapped page must still fault when it is actually loaded.
static void prefetchesNeverFault() {
    constexpr u32 OP_IMM = 0x13;
    constexpr u32 FUNCT3_ORI_BITS = 0b110 << 12;
    constexpr u32 A0 = 10;
    constexpr u32 PREFETCH_I = 0, PREFETCH_R = 1, PREFETCH_W = 3;
    const u64 targets[] = {VNONE, VDATA, 0x0000800000000000ull, VNONE + 0x7e0};
    for (u32 kind : {PREFETCH_I, PREFETCH_R, PREFETCH_W}) {
        for (u64 target : targets) {
            Hart hart;
            setUp(hart);
            hart.csrs.regs[STVEC] = VCODE + 0x800;
            // offset -32 (imm[11:5] = 0x7f) exercises the sign-extended
            // offset bits a prefetch carries in place of imm[11:5].
            const u32 prefetch = (0x7fu << 25) | (kind << 20) | (A0 << 15) |
                                 FUNCT3_ORI_BITS | OP_IMM;
            hart.memory.write(CODE, 4, prefetch, Access::Store);
            hart.regs[A0] = target + 32;
            hart.pc = VCODE;
            hart.step();
            CHECK(!hart.trapped && hart.pc == VCODE + 4);
            CHECK(hart.regs[A0] == target + 32);
            if ((target & ~0xfffull) == VNONE)
                CHECK(fault([&] { hart.load(target, 8); }) == EXCEPTION_LOAD_PAGE);
        }
    }
}

// A store straddling into an unmapped page faults on the second page and
// names it, and leaves the first page untouched: both are translated before
// either is written.
static void splitStoreIsAllOrNothing() {
    Hart hart;
    setUp(hart);
    pteAt(hart, L0, VDATA, leaf(DATA, PTE_R | PTE_W | PTE_U | PTE_D));
    hart.csrs.regs[MSTATUS] |= MSTATUS_SUM;
    poke(hart, DATA + 0xff8, 0x1111'2222'3333'4444ull);
    try {
        hart.store(VNONE - 4, 8, ~0ull);
        CHECK(false);
    } catch (const Exception &e) {
        CHECK(e.code == EXCEPTION_STORE_PAGE && e.val == VNONE);
    }
    CHECK(hart.memory.read(DATA + 0xff8, 8, Access::Load) == 0x1111'2222'3333'4444ull);
}

int main() {
    splitStoreIsAllOrNothing();
    permissionsAreLive();
    flushes();
    asids();
    fenceCoversSuperpages();
    fetchFastPath();
    prefetchesNeverFault();
    if (failures) {
        std::fprintf(stderr, "tlb: %d check(s) failed\n", failures);
        return 1;
    }
    std::puts("tlb: all checks passed");
    return 0;
}
