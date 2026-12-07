// Tests for Zicbom. The arch suite's Zicbom group runs each CBO in M-mode on
// good addresses, and ExceptionsZicbo* and SvZicbo cover the envcfg gates
// and the page-table checks; these pin down the rest: that the gate goes by
// the real privilege and not MPRV's, that faults are a store's and name rs1
// rather than the block, that W-less and D-clear pages pass while X-only
// ones need MXR, and that a block in a device window is checked without the
// device being touched.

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
constexpr u64 NOWHERE = 0x40000000;  // neither RAM nor a device

constexpr u64 VDATA = 0x40001000;    // L0 entry 1
constexpr u64 VNOWHERE = 0x40002000; // L0 entry 2, a leaf onto NOWHERE
constexpr u64 VBADROOT = 0x40003000; // L0 entry 3, invalid

constexpr u32 A0 = 10;

constexpr u32 cbo(u32 op) {
    return (op << 20) | (A0 << 15) | (FUNCT3_CBO << 12) | OPCODE_MISC_MEM;
}

static void poke(Hart &hart, u64 addr, u64 value) {
    hart.memory.write(addr, 8, value, Access::Store);
}

static u64 leaf(u64 phys, u64 flags) { return ((phys >> 12) << 10) | flags | PTE_V; }
static u64 table(u64 next) { return ((next >> 12) << 10) | PTE_V; }

// A device that counts the accesses it sees.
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

// The exception code a call raises, with its tval in `val`, or ~0.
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

// Runs CBO `op` once on a0 = DATA + 0x13 at `priv`, under the given envcfg
// values, with satp Bare. Returns the trap's cause, or ~0 if it retired.
static u64 run(u32 op, u64 priv, u64 menvcfg, u64 senvcfg, u64 mstatus = 0) {
    Hart hart;
    hart.memory.addRegion(RAM, 0x10000);
    hart.reset(RAM);
    openPmp(hart);
    hart.memory.write(RAM, 4, cbo(op), Access::Store);
    hart.regs[A0] = DATA + 0x13;
    hart.csrs.regs[MTVEC] = TRAP_VECTOR;
    hart.csrs.regs[MENVCFG] = menvcfg;
    hart.csrs.regs[SENVCFG] = senvcfg;
    hart.csrs.regs[MSTATUS] |= mstatus;
    hart.csrs.privilege = priv;
    hart.step();
    if (!hart.trapped) {
        CHECK(hart.pc == RAM + 4);
        return ~0ull;
    }
    return hart.lastTrap.code;
}

static void cleanAndFlushFollowCbcfe() {
    for (u32 op : {FUNCT12_CBO_CLEAN, FUNCT12_CBO_FLUSH}) {
        for (u64 priv : {PRIV_M, PRIV_S, PRIV_U}) {
            for (u64 m : {u64{0}, ENVCFG_CBCFE}) {
                for (u64 s : {u64{0}, ENVCFG_CBCFE}) {
                    const bool enabled = priv == PRIV_M || (m && (priv == PRIV_S || s));
                    CHECK(run(op, priv, m, s) == (enabled ? ~0ull : EXCEPTION_ILLEGAL_INSTR));
                }
            }
        }
        // CBIE has no say over them.
        CHECK(run(op, PRIV_U, ENVCFG_CBIE_MASK, ENVCFG_CBIE_MASK) == EXCEPTION_ILLEGAL_INSTR);
    }
}

static void invalFollowsCbie() {
    for (u64 priv : {PRIV_M, PRIV_S, PRIV_U}) {
        for (u64 m : {0b00ull, 0b01ull, 0b11ull}) {
            for (u64 s : {0b00ull, 0b01ull, 0b11ull}) {
                const bool enabled = priv == PRIV_M || (m && (priv == PRIV_S || s));
                CHECK(run(FUNCT12_CBO_INVAL, priv, m << ENVCFG_CBIE_SHIFT, s << ENVCFG_CBIE_SHIFT)
                      == (enabled ? ~0ull : EXCEPTION_ILLEGAL_INSTR));
            }
        }
    }
    // CBCFE has no say over it.
    CHECK(run(FUNCT12_CBO_INVAL, PRIV_S, ENVCFG_CBCFE, 0) == EXCEPTION_ILLEGAL_INSTR);
}

// MPRV changes whose translation a CBO's access goes through, not who is
// executing it: M-mode stays enabled with every envcfg bit clear.
static void gateIgnoresMprv() {
    const u64 mstatus = MSTATUS_MPRV | (PRIV_U << MSTATUS_MPP_SHIFT);
    for (u32 op : {FUNCT12_CBO_CLEAN, FUNCT12_CBO_FLUSH, FUNCT12_CBO_INVAL})
        CHECK(run(op, PRIV_M, 0, 0, mstatus) == ~0ull);
}

// An S-mode hart with VDATA mapped onto DATA with the given PTE flags (V is
// added), VNOWHERE onto NOWHERE, and a device window at DEVICE.
static std::shared_ptr<Counter> setUp(Hart &hart, u64 flags) {
    hart.memory.addRegion(RAM, 0x10000);
    auto device = std::make_shared<Counter>();
    hart.memory.addDevice(DEVICE, 0x1000, device);
    hart.reset(RAM);
    openPmp(hart);
    poke(hart, ROOT + 1 * 8, table(L1));
    poke(hart, L1 + 0 * 8, table(L0));
    poke(hart, L0 + 1 * 8, leaf(DATA, flags));
    poke(hart, L0 + 2 * 8, leaf(NOWHERE, PTE_R | PTE_W | PTE_A | PTE_D));
    poke(hart, DATA + 0x40, 0x1234);
    hart.csrs.regs[SATP] = (SATP_MODE_SV39 << SATP_MODE_SHIFT) | (ROOT >> 12);
    hart.csrs.privilege = PRIV_S;
    return device;
}

static u64 manage(Hart &hart, u64 vaddr, u64 *val = nullptr) {
    return fault([&] { hart.cacheBlockManage(vaddr); }, val);
}

static void pagePermissions() {
    const u64 R = PTE_R, W = PTE_W, X = PTE_X, A = PTE_A, D = PTE_D;
    struct Case {
        u64 flags;
        bool ok;
    } cases[] = {
        {R | W | A | D, true},
        {R | A, true},          // no W: a load could go there
        {R | W | A, true},      // D clear: never looked at
        {R | W | D, false},     // A clear: Svade faults
        {X | A, false},         // X-only: neither a load nor a store could
    };
    for (const Case &c : cases) {
        Hart hart;
        setUp(hart, c.flags);
        u64 val = 0;
        CHECK(manage(hart, VDATA + 0x47, &val) == (c.ok ? ~0ull : EXCEPTION_STORE_PAGE));
        if (!c.ok) CHECK(val == VDATA + 0x47);  // rs1, not the block's base
        // Nothing changed: no A or D was set, no data was touched.
        CHECK(hart.memory.read(L0 + 8, 8, Access::Load) == leaf(DATA, c.flags));
        CHECK(hart.memory.read(DATA + 0x40, 8, Access::Load) == 0x1234);
    }
    // MXR makes the X-only page readable, and so manageable.
    Hart hart;
    setUp(hart, X | A);
    hart.csrs.regs[MSTATUS] |= MSTATUS_MXR;
    CHECK(manage(hart, VDATA) == ~0ull);
}

static void userPages() {
    Hart hart;
    setUp(hart, PTE_R | PTE_W | PTE_A | PTE_D | PTE_U);
    CHECK(manage(hart, VDATA) == EXCEPTION_STORE_PAGE);
    hart.csrs.regs[MSTATUS] |= MSTATUS_SUM;
    CHECK(manage(hart, VDATA) == ~0ull);
    hart.csrs.privilege = PRIV_U;
    CHECK(manage(hart, VDATA) == ~0ull);

    Hart super;
    setUp(super, PTE_R | PTE_W | PTE_A | PTE_D);
    super.csrs.privilege = PRIV_U;
    CHECK(manage(super, VDATA) == EXCEPTION_STORE_PAGE);
    // MPRV with MPP = U puts M-mode under the same rule.
    super.csrs.privilege = PRIV_M;
    super.csrs.regs[MSTATUS] |= MSTATUS_MPRV | (PRIV_U << MSTATUS_MPP_SHIFT);
    CHECK(manage(super, VDATA) == EXCEPTION_STORE_PAGE);
}

static void storeFaultsAtRs1() {
    Hart hart;
    setUp(hart, PTE_R | PTE_W | PTE_A | PTE_D);
    u64 val = 0;
    // An invalid PTE, and an address that is not canonical.
    CHECK(manage(hart, VBADROOT + 0x3f, &val) == EXCEPTION_STORE_PAGE);
    CHECK(val == VBADROOT + 0x3f);
    CHECK(manage(hart, 0x8000000000ull + 5, &val) == EXCEPTION_STORE_PAGE);
    CHECK(val == 0x8000000000ull + 5);
    // A good translation onto nothing is an access fault, not a page fault.
    CHECK(manage(hart, VNOWHERE + 9, &val) == EXCEPTION_STORE_ACCESS);
    CHECK(val == VNOWHERE + 9);
    // So is a walk whose PTE read misses memory; a load would see a
    // load access fault there.
    hart.csrs.regs[SATP] = (SATP_MODE_SV39 << SATP_MODE_SHIFT) | (NOWHERE >> 12);
    CHECK(manage(hart, VDATA + 1, &val) == EXCEPTION_STORE_ACCESS);
    CHECK(val == VDATA + 1);
    CHECK(fault([&] { hart.load(VDATA + 1, 1); }) == EXCEPTION_LOAD_ACCESS);
}

static void physicalChecks() {
    Hart hart;
    auto device = setUp(hart, 0);
    hart.csrs.privilege = PRIV_M;
    CHECK(manage(hart, DATA + 0x3f) == ~0ull);
    // A device window is somewhere a load could go, but checking that must
    // not reach the device: a read can have side effects.
    CHECK(manage(hart, DEVICE + 0x40) == ~0ull);
    CHECK(device->accesses == 0);
    u64 val = 0;
    CHECK(manage(hart, NOWHERE + 0x41, &val) == EXCEPTION_STORE_ACCESS);
    CHECK(val == NOWHERE + 0x41);
}

int main() {
    cleanAndFlushFollowCbcfe();
    invalFollowsCbie();
    gateIgnoresMprv();
    pagePermissions();
    userPages();
    storeFaultsAtRs1();
    physicalChecks();
    if (failures) {
        std::fprintf(stderr, "zicbom: %d check(s) failed\n", failures);
        return 1;
    }
    std::puts("zicbom: all checks passed");
    return 0;
}
