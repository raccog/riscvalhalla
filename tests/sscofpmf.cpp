// Directed tests for Sscofpmf and the Zihpm counters under it: what the
// events count and in which modes, OF and the LCOFI it raises (once per
// overflow, not once per wrap while OF stays set), scountovf's views, and the
// interrupt's priority and delegation. The riscv-arch-test checkout has no
// Sscofpmf tests yet, and sail counts no events, so nothing else covers this.

#include "rv64gc.h"
#include "pmp_open.h"

#include <cstdio>
#include <cstring>

constexpr u64 RAM_BASE = 0x80000000;
constexpr u64 RAM_SIZE = 0x1000;
constexpr u64 TRAP_VECTOR = RAM_BASE + 0x800;
constexpr u32 NOP = 0x00000013;    // addi x0, x0, 0
constexpr u32 ECALL = 0x00000073;
constexpr u64 MCAUSE_INTERRUPT = 1ull << 63;
constexpr u64 LCOFI = 13;

static int failures = 0;

#define CHECK(cond)                                                          \
    do {                                                                     \
        if (!(cond)) {                                                       \
            std::fprintf(stderr, "%s:%d: CHECK(%s) failed\n", __FILE__,      \
                         __LINE__, #cond);                                   \
            ++failures;                                                      \
        }                                                                    \
    } while (0)

static bool readTraps(Csrs &csrs, unsigned addr) {
    try {
        csrs.read(addr);
    } catch (const Exception &e) {
        return e.code == EXCEPTION_ILLEGAL_INSTR;
    }
    return false;
}

static bool writeTraps(Csrs &csrs, unsigned addr) {
    try {
        csrs.write(addr, 0);
    } catch (const Exception &e) {
        return e.code == EXCEPTION_ILLEGAL_INSTR;
    }
    return false;
}

static unsigned event(unsigned n) { return MHPMEVENT3 + n - 3; }
static unsigned counter(unsigned n) { return MHPMCOUNTER3 + n - 3; }

// A hart in a page of NOPs with the counters left as reset has them: every
// event zero, nothing inhibited. Interrupts go to a vector inside the page.
static void makeHart(Hart &hart) {
    MemRegion ram(RAM_BASE, RAM_SIZE);
    for (u64 i = 0; i < RAM_SIZE; i += 4) std::memcpy(&ram.data[i], &NOP, 4);
    hart.memory.addRegion(ram);
    hart.reset(RAM_BASE);
    openPmp(hart);
    hart.csrs.regs[MTVEC] = TRAP_VECTOR;
    hart.csrs.regs[STVEC] = TRAP_VECTOR;
}

static void putWord(Hart &hart, u64 addr, u32 word) {
    hart.memory.write(addr, 4, word, Access::Store);
}

static void eventFields() {
    Csrs csrs;
    csrs.reset();
    // OF, MINH, SINH, UINH, H's VSINH and VUINH, and a 32-bit selector.
    csrs.write(event(3), ~0ull);
    CHECK(csrs.read(event(3)) == 0xfc000000ffffffffull);
    CHECK(csrs.read(event(31)) == 0);
}

static void eventsCount() {
    Hart hart;
    makeHart(hart);
    Csrs &csrs = hart.csrs;
    csrs.write(event(3), HPM_EVENT_CYCLES);
    csrs.write(event(4), HPM_EVENT_INSTRET);
    csrs.write(event(5), 0x1234);  // held, but counts nothing
    for (int i = 0; i < 5; ++i) hart.step();
    CHECK(csrs.read(counter(3)) == 5);
    CHECK(csrs.read(counter(4)) == 5);
    CHECK(csrs.read(counter(5)) == 0);
    CHECK(csrs.read(event(5)) == 0x1234);

    // A trap retires nothing but still takes a cycle.
    putWord(hart, hart.pc, ECALL);
    hart.step();
    CHECK(csrs.read(counter(3)) == 6);
    CHECK(csrs.read(counter(4)) == 5);

    // mcountinhibit stops each on its own bit.
    csrs.write(MCOUNTINHIBIT, 1u << 3);
    hart.step();
    CHECK(csrs.read(counter(3)) == 6);
    CHECK(csrs.read(counter(4)) == 6);
    csrs.write(MCOUNTINHIBIT, 0);

    // Idle cycles count as cycles.
    hart.idle(100);
    CHECK(csrs.read(counter(3)) == 106);
    CHECK(csrs.read(counter(4)) == 6);
}

// A csrw to a counter sets what the next read sees: the write's own step
// does not add one on top, as with minstret.
static void writeIsNotIncremented() {
    Hart hart;
    makeHart(hart);
    Csrs &csrs = hart.csrs;
    csrs.write(event(3), HPM_EVENT_CYCLES);
    csrs.write(event(4), HPM_EVENT_INSTRET);
    // csrrw x0, mhpmcounter3, x0 ; csrrw x0, mhpmcounter4, x0
    putWord(hart, RAM_BASE, 0xb0301073);
    putWord(hart, RAM_BASE + 4, 0xb0401073);
    hart.step();
    CHECK(csrs.read(counter(3)) == 0);
    CHECK(csrs.read(counter(4)) == 1);
    hart.step();
    CHECK(csrs.read(counter(3)) == 1);
    CHECK(csrs.read(counter(4)) == 0);
}

// Each xINH stops the count in its mode alone, judged by the mode the step
// ran in.
static void modeFiltering() {
    for (u64 priv : {PRIV_M, PRIV_S, PRIV_U}) {
        Hart hart;
        makeHart(hart);
        Csrs &csrs = hart.csrs;
        csrs.write(event(3), HPM_EVENT_INSTRET | MHPMEVENT_MINH);
        csrs.write(event(4), HPM_EVENT_INSTRET | MHPMEVENT_SINH);
        csrs.write(event(5), HPM_EVENT_INSTRET | MHPMEVENT_UINH);
        csrs.write(event(6), HPM_EVENT_CYCLES | MHPMEVENT_MINH | MHPMEVENT_SINH
                                 | MHPMEVENT_UINH);
        csrs.privilege = priv;
        for (int i = 0; i < 3; ++i) hart.step();
        hart.idle(10);
        CHECK(csrs.regs[counter(3)] == (priv == PRIV_M ? 0 : 3));
        CHECK(csrs.regs[counter(4)] == (priv == PRIV_S ? 0 : 3));
        CHECK(csrs.regs[counter(5)] == (priv == PRIV_U ? 0 : 3));
        CHECK(csrs.regs[counter(6)] == 0);
    }

    // An ECALL from U counts as U's, though the step ends in M.
    Hart hart;
    makeHart(hart);
    Csrs &csrs = hart.csrs;
    csrs.write(event(3), HPM_EVENT_CYCLES | MHPMEVENT_MINH);
    putWord(hart, RAM_BASE, ECALL);
    csrs.privilege = PRIV_U;
    hart.step();
    CHECK(csrs.privilege == PRIV_M);
    CHECK(csrs.regs[counter(3)] == 1);
}

// The counters below are set through regs, not write(): a CSR write marks
// the counter as written by the current instruction, and from outside any
// instruction that would hold back the next step's count.
static void overflowSetsOfOnce() {
    Hart hart;
    makeHart(hart);
    Csrs &csrs = hart.csrs;
    csrs.write(event(3), HPM_EVENT_CYCLES);
    csrs.regs[counter(3)] = ~0ull - 1;
    hart.step();
    CHECK(!(csrs.read(event(3)) & MHPMEVENT_OF));
    CHECK(!(csrs.read(MIP) & MIP_LCOFIP));
    hart.step();
    CHECK(csrs.read(counter(3)) == 0);
    CHECK(csrs.read(event(3)) & MHPMEVENT_OF);
    CHECK(csrs.read(MIP) & MIP_LCOFIP);

    // With OF still set, another wrap raises no new request.
    csrs.write(MIP, 0);
    csrs.regs[counter(3)] = ~0ull;
    hart.step();
    CHECK(csrs.read(counter(3)) == 0);
    CHECK(!(csrs.read(MIP) & MIP_LCOFIP));

    // Clearing OF rearms it, and a wrap inside an idle skip counts too.
    csrs.write(event(3), HPM_EVENT_CYCLES);
    csrs.regs[counter(3)] = ~0ull - 9;
    CHECK(csrs.cyclesUntilOverflow(PRIV_M) == 10);
    CHECK(csrs.cyclesUntilOverflow(PRIV_S) == 10);
    hart.idle(20);
    CHECK(csrs.read(counter(3)) == 10);
    CHECK(csrs.read(event(3)) & MHPMEVENT_OF);
    CHECK(csrs.read(MIP) & MIP_LCOFIP);

    // Nothing counting cycles in a mode, nothing to wait for there.
    csrs.write(event(3), HPM_EVENT_CYCLES | MHPMEVENT_SINH);
    CHECK(csrs.cyclesUntilOverflow(PRIV_S) == UINT64_MAX);
    csrs.write(event(3), HPM_EVENT_INSTRET);
    CHECK(csrs.cyclesUntilOverflow(PRIV_M) == UINT64_MAX);
}

static void scountovfViews() {
    Csrs csrs;
    csrs.reset();
    csrs.write(event(3), MHPMEVENT_OF);
    csrs.write(event(6), MHPMEVENT_OF);
    csrs.write(event(31), MHPMEVENT_OF);
    const u64 all = (1ull << 3) | (1ull << 6) | (1ull << 31);
    CHECK(csrs.read(SCOUNTOVF) == all);
    // A read-only S-level CSR: no write from anywhere, no read from U.
    CHECK(writeTraps(csrs, SCOUNTOVF));
    csrs.privilege = PRIV_S;
    CHECK(csrs.read(SCOUNTOVF) == 0);
    csrs.privilege = PRIV_M;
    csrs.write(MCOUNTEREN, (1u << 6) | (1u << 4));
    csrs.privilege = PRIV_S;
    CHECK(csrs.read(SCOUNTOVF) == (1ull << 6));
    CHECK(writeTraps(csrs, SCOUNTOVF));
    csrs.privilege = PRIV_U;
    CHECK(readTraps(csrs, SCOUNTOVF));
}

// LCOFIP is software-writable in mip, and in sip once delegated, while sie
// and sip show it only then.
static void interruptBits() {
    Csrs csrs;
    csrs.reset();
    csrs.write(MIE, ~0ull);
    // H's VSSIE, VSTIE, VSEIE and SGEIE sit beside the rest; mideleg holds
    // their bits read-only one.
    CHECK(csrs.read(MIE) == (0x2aaa | MIP_HS_MASK));
    csrs.write(MIDELEG, ~0ull);
    CHECK(csrs.read(MIDELEG) == (0x2222 | MIP_HS_MASK));
    csrs.write(MIP, MIP_LCOFIP);
    CHECK(csrs.read(MIP) == MIP_LCOFIP);
    CHECK(csrs.read(SIP) == MIP_LCOFIP);
    CHECK(csrs.read(SIE) == 0x2222);
    csrs.write(SIP, 0);
    CHECK(csrs.read(MIP) == 0);
    csrs.write(SIP, MIP_LCOFIP);
    CHECK(csrs.read(MIP) == MIP_LCOFIP);
    csrs.write(MIDELEG, 0);
    CHECK(csrs.read(SIP) == 0);
    CHECK(csrs.read(SIE) == 0);
    csrs.write(SIP, 0);
    CHECK(csrs.read(MIP) == MIP_LCOFIP);
}

// An overflow taken as an interrupt, in M and delegated to S, and LCOFI's
// place below STI.
static void interruptTaken() {
    {
        Hart hart;
        makeHart(hart);
        Csrs &csrs = hart.csrs;
        csrs.write(MIE, MIP_LCOFIP);
        csrs.regs[MSTATUS] |= MSTATUS_MIE;
        csrs.write(event(3), HPM_EVENT_INSTRET);
        csrs.regs[counter(3)] = ~0ull;
        hart.step();
        CHECK(!hart.trapped);
        hart.step();
        CHECK(hart.trapped);
        CHECK(csrs.read(MCAUSE) == (MCAUSE_INTERRUPT | LCOFI));
        CHECK(hart.pc == TRAP_VECTOR);
    }
    {
        Hart hart;
        makeHart(hart);
        Csrs &csrs = hart.csrs;
        csrs.write(MIDELEG, MIP_LCOFIP);
        csrs.write(MIE, MIP_LCOFIP);
        csrs.regs[MSTATUS] |= MSTATUS_SIE;
        csrs.privilege = PRIV_S;
        csrs.write(SIP, MIP_LCOFIP);
        hart.step();
        CHECK(hart.trapped);
        CHECK(csrs.privilege == PRIV_S);
        CHECK(csrs.read(SCAUSE) == (MCAUSE_INTERRUPT | LCOFI));
    }
    {
        Hart hart;
        makeHart(hart);
        Csrs &csrs = hart.csrs;
        csrs.write(MIE, MIP_LCOFIP | MIP_STIP);
        csrs.write(MIP, MIP_LCOFIP | MIP_STIP);
        csrs.privilege = PRIV_U;
        hart.step();
        CHECK(csrs.read(MCAUSE) == (MCAUSE_INTERRUPT | 5));
    }
}

int main() {
    eventFields();
    eventsCount();
    writeIsNotIncremented();
    modeFiltering();
    overflowSetsOfOnce();
    scountovfViews();
    interruptBits();
    interruptTaken();
    if (failures) {
        std::fprintf(stderr, "sscofpmf: %d check(s) failed\n", failures);
        return 1;
    }
    std::printf("sscofpmf: all checks passed\n");
    return 0;
}
