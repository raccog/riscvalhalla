// Tests for pointer masking: Ssnpm (senvcfg.PMM, U), Smnpm (menvcfg.PMM, S)
// and Smmpm (mseccfg.PMM, M). riscv-arch-test has no pointer-masking tests
// yet; its S group's CSR walk only checks that senvcfg.PMM never reads back
// the reserved 0b01. These pin down the fields' legalization and the masking
// itself: which field covers which access (by the access's privilege, so
// MPRV's MPP counts), MXR turning it off below M but not in M,
// sign- against zero-extension (M's addresses are physical), that faults
// name the masked address, and that LR/SC and the AMOs, CBOs and
// page-crossing accesses all go through it.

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
constexpr u64 ROOT = RAM + 0x1000;
constexpr u64 DATA = RAM + 0x8000;
// Both halves of Sv39's space, each a 1 GiB user leaf onto RAM: VLOW is
// identity, VHIGH the bottom of the upper half (bit 38 set).
constexpr u64 VLOW = RAM;
constexpr u64 VHIGH = 0xffffffc000000000;

constexpr u64 PMLEN7 = ENVCFG_PMM_PMLEN7 << ENVCFG_PMM_SHIFT;
constexpr u64 PMLEN16 = ENVCFG_PMM_PMLEN16 << ENVCFG_PMM_SHIFT;

constexpr u32 A0 = 10;
constexpr u32 A1 = 11;
constexpr u32 A2 = 12;

static void poke(Hart &hart, u64 addr, u64 value) {
    hart.memory.write(addr, 8, value, Access::Store);
}
static u64 peek(Hart &hart, u64 addr) { return hart.memory.read(addr, 8, Access::Load); }

static u64 gigaLeaf(u64 phys) {
    return ((phys >> 12) << 10) | PTE_V | PTE_A | PTE_D | PTE_R | PTE_W | PTE_U;
}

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

// A hart at `priv` under the given senvcfg, with both gigapages mapped and
// satp Sv39 if `sv39`, else Bare. DATA holds a marker.
static void setUp(Hart &hart, u64 priv, u64 senvcfg, bool sv39) {
    hart.memory.addRegion(RAM, 0x10000);
    hart.reset(RAM);
    openPmp(hart);
    poke(hart, ROOT + ((VLOW >> 30) & 0x1ff) * 8, gigaLeaf(RAM));
    poke(hart, ROOT + ((VHIGH >> 30) & 0x1ff) * 8, gigaLeaf(RAM));
    poke(hart, DATA, 0x5eed);
    if (sv39) hart.csrs.regs[SATP] = (SATP_MODE_SV39 << SATP_MODE_SHIFT) | (ROOT >> 12);
    hart.csrs.regs[SENVCFG] = senvcfg;
    hart.csrs.regs[MTVEC] = TRAP_VECTOR;
    hart.csrs.privilege = priv;
}

static void pmmLegalization() {
    Csrs csrs;
    for (u64 pmm : {ENVCFG_PMM_PMLEN7, ENVCFG_PMM_PMLEN16, 0ull}) {
        csrs.write(SENVCFG, pmm << ENVCFG_PMM_SHIFT);
        CHECK(csrs.read(SENVCFG) == pmm << ENVCFG_PMM_SHIFT);
    }
    // The reserved 0b01 keeps what was there, while the rest of the write
    // still lands.
    csrs.write(SENVCFG, PMLEN7);
    csrs.write(SENVCFG, (ENVCFG_PMM_RESERVED << ENVCFG_PMM_SHIFT) | ENVCFG_CBZE);
    CHECK(csrs.read(SENVCFG) == (PMLEN7 | ENVCFG_CBZE));
    // Setting bit 32 over 0b10 makes 0b11, which is legal.
    csrs.write(SENVCFG, (csrs.read(SENVCFG) | (1ull << 32)));
    CHECK((csrs.read(SENVCFG) & ENVCFG_PMM_MASK) == PMLEN16);
    // menvcfg (Smnpm) and mseccfg (Smmpm) legalize theirs the same way;
    // mseccfg has nothing else.
    for (unsigned addr : {MENVCFG, MSECCFG}) {
        csrs.write(addr, PMLEN7);
        CHECK((csrs.read(addr) & ENVCFG_PMM_MASK) == PMLEN7);
        csrs.write(addr, ENVCFG_PMM_RESERVED << ENVCFG_PMM_SHIFT);
        CHECK((csrs.read(addr) & ENVCFG_PMM_MASK) == PMLEN7);
        csrs.write(addr, PMLEN16);
        CHECK((csrs.read(addr) & ENVCFG_PMM_MASK) == PMLEN16);
    }
    csrs.write(MSECCFG, ~0ull);
    CHECK(csrs.read(MSECCFG) == PMLEN16);
    csrs.write(MSECCFG, 0);
    CHECK(csrs.read(MSECCFG) == 0);
    // Below M, mseccfg does not exist.
    csrs.privilege = PRIV_S;
    CHECK(fault([&] { csrs.read(MSECCFG); }) == EXCEPTION_ILLEGAL_INSTR);
}

// With satp Bare a U-mode address is physical: the kept bits are
// zero-extended, so tags in the masked bits vanish and anything below them
// stays.
static void bareZeroExtends() {
    Hart hart;
    setUp(hart, PRIV_U, PMLEN16, false);
    CHECK(hart.load(DATA | (0xabcdull << 48), 8) == 0x5eed);
    hart.store(DATA | (0xffffull << 48), 8, 0x1234);
    CHECK(peek(hart, DATA) == 0x1234);
    // A bit below the masked ones is part of the address, and faults with
    // the masked address as tval.
    u64 tval = 0;
    CHECK(fault([&] { hart.load(DATA | (0x81ull << 47), 8); }, &tval) == EXCEPTION_LOAD_ACCESS);
    CHECK(tval == (DATA | (1ull << 47)));

    hart.csrs.regs[SENVCFG] = PMLEN7;
    CHECK(hart.load(DATA | (0x7full << 57), 8) == 0x1234);
    CHECK(fault([&] { hart.store(DATA | (0x7full << 56), 8, 0); }, &tval) == EXCEPTION_STORE_ACCESS);
    CHECK(tval == (DATA | (1ull << 56)));
}

// Under Sv39 the kept bits are sign-extended, so a tagged pointer into the
// upper half of the address space is canonical once masked.
static void sv39SignExtends() {
    Hart hart;
    setUp(hart, PRIV_U, PMLEN16, true);
    CHECK(hart.load((VLOW + 0x8000) | (0x1234ull << 48), 8) == 0x5eed);
    CHECK(hart.load(((VHIGH + 0x8000) & ((1ull << 48) - 1)) | (0x5a5aull << 48), 8) == 0x5eed);
    // PMLEN 16 leaves bits 47:39 to Sv39's canonical check.
    u64 tval = 0;
    CHECK(fault([&] { hart.load((VLOW + 0x8000) | (0xffull << 48) | (1ull << 40), 8); }, &tval)
          == EXCEPTION_LOAD_PAGE);
    CHECK(tval == ((VLOW + 0x8000) | (1ull << 40)));

    hart.csrs.regs[SENVCFG] = PMLEN7;
    CHECK(hart.load((VLOW + 0x8000) | (0x55ull << 57), 8) == 0x5eed);
    CHECK(fault([&] { hart.load((VLOW + 0x8000) | (1ull << 56), 8); }, &tval) == EXCEPTION_LOAD_PAGE);
    CHECK(tval == ((VLOW + 0x8000) | (0xffull << 56)));
}

// senvcfg.PMM is U's alone: S and M are never masked, MPRV with MPP=U is,
// and MXR switches it off.
static void whoIsMasked() {
    const u64 tagged = DATA | (0xabcdull << 48);
    {
        Hart hart;
        setUp(hart, PRIV_S, PMLEN16, false);
        CHECK(fault([&] { hart.load(tagged, 8); }) == EXCEPTION_LOAD_ACCESS);
    }
    {
        Hart hart;
        setUp(hart, PRIV_M, PMLEN16, false);
        CHECK(fault([&] { hart.load(tagged, 8); }) == EXCEPTION_LOAD_ACCESS);
        hart.csrs.regs[MSTATUS] |= MSTATUS_MPRV | (PRIV_U << MSTATUS_MPP_SHIFT);
        CHECK(hart.load(tagged, 8) == 0x5eed);
        hart.csrs.regs[MSTATUS] &= ~(MSTATUS_MPP_MASK << MSTATUS_MPP_SHIFT);
        hart.csrs.regs[MSTATUS] |= PRIV_S << MSTATUS_MPP_SHIFT;
        CHECK(fault([&] { hart.load(tagged, 8); }) == EXCEPTION_LOAD_ACCESS);
    }
    {
        Hart hart;
        setUp(hart, PRIV_U, PMLEN16, false);
        hart.csrs.regs[MSTATUS] |= MSTATUS_MXR;
        CHECK(fault([&] { hart.load(tagged, 8); }) == EXCEPTION_LOAD_ACCESS);
        CHECK(fault([&] { hart.store(tagged, 8, 0); }) == EXCEPTION_STORE_ACCESS);
    }
    {
        Hart hart;
        setUp(hart, PRIV_U, 0, false);
        CHECK(fault([&] { hart.load(tagged, 8); }) == EXCEPTION_LOAD_ACCESS);
    }
}

// Smnpm: menvcfg.PMM masks S's accesses (and MPRV's with MPP=S), not U's;
// senvcfg.PMM does not reach S. Under Sv39 S's addresses sign-extend like
// U's, and MXR turns masking off.
static void smnpm() {
    const u64 tagged = DATA | (0xabcdull << 48);
    {
        Hart hart;
        setUp(hart, PRIV_S, 0, false);
        hart.csrs.regs[MENVCFG] = PMLEN16;
        CHECK(hart.load(tagged, 8) == 0x5eed);
        hart.store(DATA | (0x7full << 57), 8, 0x77);
        CHECK(peek(hart, DATA) == 0x77);
        hart.csrs.regs[MSTATUS] |= MSTATUS_MXR;
        CHECK(fault([&] { hart.load(tagged, 8); }) == EXCEPTION_LOAD_ACCESS);
        hart.csrs.regs[MSTATUS] &= ~MSTATUS_MXR;
        hart.csrs.privilege = PRIV_U;
        CHECK(fault([&] { hart.load(tagged, 8); }) == EXCEPTION_LOAD_ACCESS);
        hart.csrs.privilege = PRIV_M;
        CHECK(fault([&] { hart.load(tagged, 8); }) == EXCEPTION_LOAD_ACCESS);
        hart.csrs.regs[MSTATUS] |= MSTATUS_MPRV | (PRIV_S << MSTATUS_MPP_SHIFT);
        CHECK(hart.load(tagged, 8) == 0x77);
    }
    {
        Hart hart;
        setUp(hart, PRIV_S, PMLEN16, false);
        hart.csrs.regs[MENVCFG] = PMLEN7;
        u64 tval = 0;
        CHECK(fault([&] { hart.load(DATA | (1ull << 56), 8); }, &tval) == EXCEPTION_LOAD_ACCESS);
        CHECK(tval == (DATA | (1ull << 56)));
    }
    {
        Hart hart;
        setUp(hart, PRIV_S, 0, true);
        hart.csrs.regs[MSTATUS] |= MSTATUS_SUM;
        hart.csrs.regs[MENVCFG] = PMLEN16;
        CHECK(hart.load(((VHIGH + 0x8000) & ((1ull << 48) - 1)) | (0x5a5aull << 48), 8) == 0x5eed);
        u64 tval = 0;
        CHECK(fault([&] { hart.load((VLOW + 0x8000) | (1ull << 40), 8); }, &tval)
              == EXCEPTION_LOAD_PAGE);
        CHECK(tval == ((VLOW + 0x8000) | (1ull << 40)));
    }
    // A guest's VS-mode is henvcfg's, never menvcfg's.
    {
        Hart hart;
        setUp(hart, PRIV_S, 0, false);
        hart.csrs.virt = true;
        hart.csrs.regs[MENVCFG] = PMLEN16;
        CHECK(hart.maskAddress(tagged) == tagged);
        hart.csrs.regs[HENVCFG] = PMLEN16;
        CHECK(hart.maskAddress(tagged) == DATA);
    }
}

// Smmpm: mseccfg.PMM masks M's own accesses, and MPRV's with MPP=M. M's
// addresses are physical, so the kept bits zero-extend even under satp
// Sv39, and MXR does not turn it off. MPRV with MPP=U goes by senvcfg.
static void smmpm() {
    const u64 tagged = DATA | (0xabcdull << 48);
    Hart hart;
    setUp(hart, PRIV_M, 0, true);
    hart.csrs.regs[MSECCFG] = PMLEN16;
    CHECK(hart.load(tagged, 8) == 0x5eed);
    CHECK(hart.maskAddress(DATA | (0xffffull << 48)) == DATA);
    CHECK(hart.maskAddress(DATA | (1ull << 47)) == (DATA | (1ull << 47)));
    hart.csrs.regs[MSTATUS] |= MSTATUS_MXR;
    CHECK(hart.load(tagged, 8) == 0x5eed);
    hart.csrs.regs[MSTATUS] |= MSTATUS_MPRV | (PRIV_M << MSTATUS_MPP_SHIFT);
    CHECK(hart.load(tagged, 8) == 0x5eed);
    hart.csrs.regs[MSTATUS] &= ~(MSTATUS_MXR | (MSTATUS_MPP_MASK << MSTATUS_MPP_SHIFT));
    CHECK(hart.maskAddress(tagged) == tagged);
    hart.csrs.regs[SENVCFG] = PMLEN16;
    CHECK(hart.maskAddress(tagged) == DATA);
    hart.csrs.regs[MSTATUS] &= ~MSTATUS_MPRV;
    hart.csrs.regs[MSECCFG] = PMLEN7;
    u64 tval = 0;
    CHECK(fault([&] { hart.store(DATA | (1ull << 56), 8, 0); }, &tval) == EXCEPTION_STORE_ACCESS);
    CHECK(tval == (DATA | (1ull << 56)));
    // An HLVX is never masked, in M as anywhere.
    hart.hlvx = true;
    CHECK(hart.maskAddress(tagged) == tagged);
    hart.hlvx = false;
    // Nor is a fetch.
    CHECK(fault([&] { hart.fetchInstr(RAM | (1ull << 48)); }) == EXCEPTION_INSTR_ACCESS);
}

// Fetches are never masked: a U-mode jump to a tagged PC faults.
static void fetchesAreNot() {
    Hart hart;
    setUp(hart, PRIV_U, PMLEN16, false);
    CHECK(fault([&] { hart.fetchInstr(RAM | (1ull << 48)); }) == EXCEPTION_INSTR_ACCESS);
}

static u32 amo(u32 funct5, u32 rd, u32 rs1, u32 rs2) {
    return (funct5 << 27) | (rs2 << 20) | (rs1 << 15) | (FUNCT3_AMO_64 << 12) | (rd << 7)
           | OPCODE_AMO;
}

// Runs `instrs` from RAM in U-mode, a step each, with satp Bare.
static void runU(Hart &hart, std::initializer_list<u32> instrs) {
    u64 at = RAM;
    for (u32 instr : instrs) {
        hart.memory.write(at, 4, instr, Access::Store);
        at += 4;
    }
    for (size_t i = 0; i < instrs.size(); ++i) {
        hart.step();
        if (hart.trapped) break;
    }
}

// LR and SC compare the masked address: differently tagged pointers to one
// doubleword pair up. An AMO's misaligned trap names the masked address.
static void atomics() {
    {
        Hart hart;
        setUp(hart, PRIV_U, PMLEN16, false);
        hart.regs[A0] = DATA | (0x1111ull << 48);
        hart.regs[A1] = DATA | (0x2222ull << 48);
        hart.regs[A2] = 0x77;
        runU(hart, {amo(FUNCT5_LR, 5, A0, 0), amo(FUNCT5_SC, 6, A1, A2)});
        CHECK(!hart.trapped);
        CHECK(hart.regs[5] == 0x5eed);
        CHECK(hart.regs[6] == 0);
        CHECK(peek(hart, DATA) == 0x77);
    }
    {
        Hart hart;
        setUp(hart, PRIV_U, PMLEN16, false);
        hart.regs[A0] = DATA | (0x3333ull << 48);
        hart.regs[A2] = 5;
        runU(hart, {amo(FUNCT5_ADD, 5, A0, A2)});
        CHECK(!hart.trapped);
        CHECK(hart.regs[5] == 0x5eed);
        CHECK(peek(hart, DATA) == 0x5eed + 5);
    }
    {
        Hart hart;
        setUp(hart, PRIV_U, PMLEN16, false);
        hart.regs[A0] = (DATA + 4) | (0x3333ull << 48);
        runU(hart, {amo(FUNCT5_SWAP, 5, A0, A2)});
        CHECK(hart.trapped && hart.lastTrap.code == EXCEPTION_STORE_MISALIGN);
        CHECK(hart.lastTrap.val == DATA + 4);
    }
}

// CBO.ZERO goes through the mask too, and a fault names the masked rs1.
static void cbos() {
    Hart hart;
    setUp(hart, PRIV_U, PMLEN16, false);
    hart.csrs.regs[MENVCFG] = ENVCFG_CBZE | ENVCFG_CBCFE;
    hart.csrs.regs[SENVCFG] |= ENVCFG_CBZE | ENVCFG_CBCFE;
    hart.cacheBlockZero((DATA + 8) | (0x4444ull << 48));
    CHECK(peek(hart, DATA) == 0);
    hart.cacheBlockManage((DATA + 8) | (0x4444ull << 48));
    u64 tval = 0;
    CHECK(fault([&] { hart.cacheBlockZero(DATA | (0xffull << 48) | (1ull << 44)); }, &tval)
          == EXCEPTION_STORE_ACCESS);
    CHECK(tval == (DATA | (1ull << 44)));
}

// A page-crossing load masks both halves.
static void pageCrossing() {
    Hart hart;
    setUp(hart, PRIV_U, PMLEN16, true);
    poke(hart, DATA - 8, 0x1122334455667788);
    CHECK(hart.load((VLOW + 0x8000 - 4) | (0x9999ull << 48), 8) == 0x00005eed11223344);
}

int main() {
    pmmLegalization();
    bareZeroExtends();
    sv39SignExtends();
    whoIsMasked();
    fetchesAreNot();
    smnpm();
    smmpm();
    atomics();
    cbos();
    pageCrossing();
    if (failures) {
        std::fprintf(stderr, "%d failure(s)\n", failures);
        return 1;
    }
    std::printf("ssnpm: all passed (with Smnpm and Smmpm)\n");
    return 0;
}
