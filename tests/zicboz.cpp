// Tests for Zicboz. The arch suite's Zicboz group zeroes blocks in M-mode,
// and ExceptionsZicbo* and SvZicbo cover CBZE and the page-table checks;
// these pin down the rest: exactly the 64 bytes around rs1 change, a fault
// leaves all of them alone and names rs1, the access is a store's (W and D
// needed), and a device window is refused without the device being written.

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
constexpr u64 TRAP_VECTOR = RAM + 0x800;
constexpr u64 ROOT = RAM + 0x1000;  // level 2
constexpr u64 L1 = RAM + 0x2000;
constexpr u64 L0 = RAM + 0x3000;
constexpr u64 DATA = RAM + 0x5000;
constexpr u64 DEVICE = 0x10000000;
constexpr u64 NOWHERE = 0x40000000;

constexpr u64 VDATA = 0x40001000;  // L0 entry 1, onto DATA
constexpr u64 VBAD = 0x40003000;   // L0 entry 3, invalid

constexpr u32 A0 = 10;
constexpr u32 CBO_ZERO =
    (FUNCT12_CBO_ZERO << 20) | (A0 << 15) | (FUNCT3_CBO << 12) | OPCODE_MISC_MEM;
constexpr u64 FILL = 0x5a5a5a5a5a5a5a5aull;

static u64 leaf(u64 phys, u64 flags) { return ((phys >> 12) << 10) | flags | PTE_V; }
static u64 table(u64 next) { return ((next >> 12) << 10) | PTE_V; }

struct Counter : Device {
    int accesses = 0;
    bool read(u64, u64, u64 &value) override {
        ++accesses;
        value = 0;
        return true;
    }
    bool write(u64, u64, u64) override {
        ++accesses;
        return true;
    }
};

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

// Fills the page at DATA with FILL.
static void fill(Hart &hart) {
    for (u64 i = 0; i < 0x1000; i += 8) hart.memory.write(DATA + i, 8, FILL, Access::Store);
}

// How many of the page's doublewords at DATA are zero, and whether they are
// exactly those of the block at `block`.
static bool zeroedExactly(Hart &hart, u64 block) {
    for (u64 i = 0; i < 0x1000; i += 8) {
        const bool inBlock = DATA + i >= block && DATA + i < block + CACHE_BLOCK_SIZE;
        if (hart.memory.read(DATA + i, 8, Access::Load) != (inBlock ? 0 : FILL)) return false;
    }
    return true;
}

static bool untouched(Hart &hart) { return zeroedExactly(hart, 0); }

static u64 run(u64 priv, u64 menvcfg, u64 senvcfg, u64 mstatus = 0) {
    Hart hart;
    hart.memory.addRegion(RAM, 0x10000);
    hart.reset(RAM);
    openPmp(hart);
    fill(hart);
    hart.memory.write(RAM, 4, CBO_ZERO, Access::Store);
    hart.regs[A0] = DATA + 0x80 + 0x13;
    hart.csrs.regs[MTVEC] = TRAP_VECTOR;
    hart.csrs.regs[MENVCFG] = menvcfg;
    hart.csrs.regs[SENVCFG] = senvcfg;
    hart.csrs.regs[MSTATUS] |= mstatus;
    hart.csrs.privilege = priv;
    hart.step();
    if (hart.trapped) {
        CHECK(untouched(hart));
        return hart.lastTrap.code;
    }
    CHECK(hart.pc == RAM + 4);
    CHECK(zeroedExactly(hart, DATA + 0x80));
    return ~0ull;
}

static void followsCbze() {
    for (u64 priv : {PRIV_M, PRIV_S, PRIV_U}) {
        for (u64 m : {u64{0}, ENVCFG_CBZE}) {
            for (u64 s : {u64{0}, ENVCFG_CBZE}) {
                const bool enabled = priv == PRIV_M || (m && (priv == PRIV_S || s));
                CHECK(run(priv, m, s) == (enabled ? ~0ull : EXCEPTION_ILLEGAL_INSTR));
            }
        }
    }
    // Zicbom's enables have no say over it, and MPRV does not change who runs it.
    const u64 others = ENVCFG_CBCFE | ENVCFG_CBIE_MASK;
    CHECK(run(PRIV_S, others, others) == EXCEPTION_ILLEGAL_INSTR);
    CHECK(run(PRIV_M, 0, 0, MSTATUS_MPRV | (PRIV_U << MSTATUS_MPP_SHIFT)) == ~0ull);
}

static std::shared_ptr<Counter> setUp(Hart &hart, u64 flags) {
    hart.memory.addRegion(RAM, 0x10000);
    auto device = std::make_shared<Counter>();
    hart.memory.addDevice(DEVICE, 0x1000, device);
    hart.reset(RAM);
    openPmp(hart);
    hart.memory.write(ROOT + 1 * 8, 8, table(L1), Access::Store);
    hart.memory.write(L1 + 0 * 8, 8, table(L0), Access::Store);
    hart.memory.write(L0 + 1 * 8, 8, leaf(DATA, flags), Access::Store);
    fill(hart);
    hart.csrs.regs[SATP] = (SATP_MODE_SV39 << SATP_MODE_SHIFT) | (ROOT >> 12);
    hart.csrs.privilege = PRIV_S;
    return device;
}

static u64 zero(Hart &hart, u64 vaddr, u64 *val = nullptr) {
    return fault([&] { hart.cacheBlockZero(vaddr); }, val);
}

static void pagePermissions() {
    const u64 R = PTE_R, W = PTE_W, X = PTE_X, A = PTE_A, D = PTE_D;
    struct Case {
        u64 flags;
        bool ok;
    } cases[] = {
        {R | W | A | D, true},
        {R | W | X | A | D, true},
        {R | A | D, false},      // a store could not go there
        {R | W | A, false},      // D clear: Svade faults
        {R | W | D, false},      // A clear: so does this
        {X | A | D, false},
    };
    for (const Case &c : cases) {
        Hart hart;
        setUp(hart, c.flags);
        u64 val = 0;
        CHECK(zero(hart, VDATA + 0x7c1, &val) == (c.ok ? ~0ull : EXCEPTION_STORE_PAGE));
        if (c.ok) {
            CHECK(zeroedExactly(hart, DATA + 0x7c0));
        } else {
            CHECK(val == VDATA + 0x7c1);
            CHECK(untouched(hart));
        }
    }
    // MXR makes pages readable, never writable.
    Hart hart;
    setUp(hart, PTE_R | PTE_X | PTE_A | PTE_D);
    hart.csrs.regs[MSTATUS] |= MSTATUS_MXR;
    CHECK(zero(hart, VDATA) == EXCEPTION_STORE_PAGE);
}

static void userPages() {
    Hart hart;
    setUp(hart, PTE_R | PTE_W | PTE_A | PTE_D | PTE_U);
    CHECK(zero(hart, VDATA) == EXCEPTION_STORE_PAGE);
    hart.csrs.regs[MSTATUS] |= MSTATUS_SUM;
    CHECK(zero(hart, VDATA) == ~0ull);
    Hart super;
    setUp(super, PTE_R | PTE_W | PTE_A | PTE_D);
    super.csrs.privilege = PRIV_U;
    CHECK(zero(super, VDATA) == EXCEPTION_STORE_PAGE);
}

static void faultsNameRs1() {
    Hart hart;
    setUp(hart, PTE_R | PTE_W | PTE_A | PTE_D);
    u64 val = 0;
    CHECK(zero(hart, VBAD + 0x21, &val) == EXCEPTION_STORE_PAGE);
    CHECK(val == VBAD + 0x21);
    CHECK(zero(hart, 0x8000000000ull + 3, &val) == EXCEPTION_STORE_PAGE);
    CHECK(val == 0x8000000000ull + 3);
    CHECK(untouched(hart));
}

static void onlyMainMemory() {
    Hart hart;
    auto device = setUp(hart, 0);
    hart.csrs.privilege = PRIV_M;
    u64 val = 0;
    CHECK(zero(hart, DEVICE + 0x48, &val) == EXCEPTION_STORE_ACCESS);
    CHECK(val == DEVICE + 0x48);
    CHECK(device->accesses == 0);
    CHECK(zero(hart, NOWHERE + 1, &val) == EXCEPTION_STORE_ACCESS);
    CHECK(val == NOWHERE + 1);
    CHECK(zero(hart, DATA + 0xfff) == ~0ull);
    CHECK(zeroedExactly(hart, DATA + 0xfc0));
}

// A block may span RAM regions that abut, even mid-doubleword, as a test
// ELF's data segment and the RAM backing the rest of the window do.
static void spansRegions() {
    constexpr u64 BASE = 0x90000000;
    Hart hart;
    hart.memory.addRegion(BASE, 0x23);
    hart.memory.addRegion(BASE + 0x23, 0x1000 - 0x23);
    hart.reset(BASE);
    openPmp(hart);
    for (u64 i = 0; i < 0x80; ++i) hart.memory.write(BASE + i, 1, 0xff, Access::Store);
    CHECK(zero(hart, BASE + 0x3f) == ~0ull);
    for (u64 i = 0; i < 0x80; ++i)
        CHECK(hart.memory.read(BASE + i, 1, Access::Load) == (i < 0x40 ? 0 : 0xff));
    // RAM with a gap in it is not.
    Hart gap;
    gap.memory.addRegion(BASE, 0x20);
    gap.memory.addRegion(BASE + 0x28, 0x1000);
    gap.reset(BASE);
    gap.memory.write(BASE, 8, FILL, Access::Store);
    CHECK(zero(gap, BASE) == EXCEPTION_STORE_ACCESS);
    CHECK(gap.memory.read(BASE, 8, Access::Load) == FILL);
}

int main() {
    followsCbze();
    pagePermissions();
    userPages();
    faultsNameRs1();
    onlyMainMemory();
    spansRegions();
    if (failures) {
        std::fprintf(stderr, "zicboz: %d check(s) failed\n", failures);
        return 1;
    }
    std::puts("zicboz: all checks passed");
    return 0;
}
