// Directed tests for Sstc: who may reach stimecmp, what drives mip.STIP with
// menvcfg.STCE set and what STIP becomes when it clears, and the supervisor
// timer interrupt it raises. The InterruptsSstc arch tests cover the access
// rules and the delegation cross; the STCE hand-over and the no-CLINT time
// source are pinned down here.

#include "clint.h"
#include "rv64gc.h"
#include "pmp_open.h"

#include <cstdio>
#include <cstring>
#include <memory>

constexpr u64 RAM_BASE = 0x80000000;
constexpr u64 RAM_SIZE = 0x1000;
constexpr u64 TRAP_VECTOR = RAM_BASE + 0x800;
constexpr u64 CLINT_BASE = 0x02000000;
constexpr u32 NOP = 0x00000013;  // addi x0, x0, 0
constexpr u64 MSTATUS_SIE = 1ull << 1;
constexpr u64 MCAUSE_INTERRUPT = 1ull << 63;
constexpr u64 STI = 5;

static int failures = 0;

#define CHECK(cond)                                                          \
    do {                                                                     \
        if (!(cond)) {                                                       \
            std::fprintf(stderr, "%s:%d: CHECK(%s) failed\n", __FILE__,      \
                         __LINE__, #cond);                                   \
            ++failures;                                                      \
        }                                                                    \
    } while (0)

static bool traps(Csrs &csrs, auto access) {
    try {
        access(csrs);
    } catch (const Exception &e) {
        return e.code == EXCEPTION_ILLEGAL_INSTR;
    }
    return false;
}

static bool readTraps(Csrs &csrs, unsigned addr) {
    return traps(csrs, [addr](Csrs &c) { c.read(addr); });
}

static bool writeTraps(Csrs &csrs, unsigned addr) {
    return traps(csrs, [addr](Csrs &c) { c.write(addr, 0); });
}

// A hart in a page of NOPs with a CLINT, so time is mtime and moves one tick
// a step. Interrupts are taken, if enabled, to a vector inside the page.
static std::shared_ptr<Clint> makeHart(Hart &hart) {
    MemRegion ram(RAM_BASE, RAM_SIZE);
    for (u64 i = 0; i < RAM_SIZE; i += 4) std::memcpy(&ram.data[i], &NOP, 4);
    hart.memory.addRegion(ram);
    auto clint = std::make_shared<Clint>();
    hart.memory.addDevice(CLINT_BASE, CLINT_SIZE, clint);
    hart.reset(RAM_BASE);
    openPmp(hart);
    hart.csrs.regs[MTVEC] = TRAP_VECTOR;
    hart.csrs.regs[STVEC] = TRAP_VECTOR;
    // mtimecmp resets to 0, which would leave MTIP up; nothing here wants it.
    hart.store(CLINT_BASE + CLINT_MTIMECMP, 8, ~0ull);
    hart.step();
    return clint;
}

static void access() {
    Csrs csrs;
    // M-mode reaches stimecmp whatever TM and STCE say.
    CHECK(!readTraps(csrs, STIMECMP));
    CHECK(!writeTraps(csrs, STIMECMP));
    CHECK(csrs.read(STIMECMP) == 0);

    // CY, TM and IR are writable; the hpm bits, with no counters, are not.
    csrs.write(MCOUNTEREN, ~0ull);
    CHECK(csrs.read(MCOUNTEREN) == COUNTEREN_IMPLEMENTED);
    csrs.write(MENVCFG, ~0ull);
    CHECK(csrs.read(MENVCFG) & MENVCFG_STCE);

    // S-mode needs both.
    for (u64 tm : {0ull, MCOUNTEREN_TM}) {
        for (u64 stce : {0ull, MENVCFG_STCE}) {
            csrs.privilege = PRIV_M;
            csrs.write(MCOUNTEREN, tm);
            csrs.write(MENVCFG, stce);
            csrs.privilege = PRIV_S;
            const bool allowed = tm && stce;
            CHECK(readTraps(csrs, STIMECMP) == !allowed);
            CHECK(writeTraps(csrs, STIMECMP) == !allowed);
            // time below M follows TM alone.
            CHECK(readTraps(csrs, TIME) == !tm);
        }
    }

    // U-mode never: stimecmp is a supervisor CSR.
    csrs.privilege = PRIV_U;
    CHECK(readTraps(csrs, STIMECMP));
}

static void stipFollowsTheComparison() {
    Hart hart;
    auto clint = makeHart(hart);
    Csrs &csrs = hart.csrs;

    // With STCE clear, stimecmp does nothing and STIP is M-mode's to write.
    csrs.write(STIMECMP, 0);
    CHECK(!(csrs.read(MIP) & MIP_STIP));
    csrs.write(MIP, MIP_STIP);
    CHECK(csrs.read(MIP) & MIP_STIP);
    csrs.write(MIP, 0);

    // With it set, STIP is time >= stimecmp, through mip and sip alike
    // (sip once the timer is delegated, as it is under an SBI).
    csrs.write(MIDELEG, MIP_STIP);
    csrs.write(MENVCFG, MENVCFG_STCE);
    CHECK(csrs.read(MIP) & MIP_STIP);
    CHECK(csrs.read(SIP) & MIP_STIP);
    csrs.write(STIMECMP, clint->mtime() + 3);
    CHECK(!(csrs.read(MIP) & MIP_STIP));
    // ...and a write cannot raise it.
    csrs.write(MIP, MIP_STIP);
    CHECK(!(csrs.read(MIP) & MIP_STIP));
    csrs.bitset(MIP, MIP_STIP);
    CHECK(!(csrs.read(MIP) & MIP_STIP));
    hart.step();
    hart.step();
    CHECK(!(csrs.read(MIP) & MIP_STIP));
    hart.step();
    CHECK(csrs.read(MIP) & MIP_STIP);
    // ...nor clear it: only moving stimecmp past time does.
    csrs.write(MIP, 0);
    CHECK(csrs.read(MIP) & MIP_STIP);
    csrs.write(STIMECMP, ~0ull);
    CHECK(!(csrs.read(MIP) & MIP_STIP));

    // The comparison is unsigned.
    csrs.write(STIMECMP, 1ull << 63);
    CHECK(!(csrs.read(MIP) & MIP_STIP));
}

// Clearing STCE gives STIP back to software holding what Sstc last gave it,
// as sail leaves it; software then clears it itself.
static void clearingStceHandsStipBack() {
    Hart hart;
    makeHart(hart);
    Csrs &csrs = hart.csrs;

    csrs.write(MENVCFG, MENVCFG_STCE);
    csrs.write(STIMECMP, 0);
    csrs.bitclear(MENVCFG, MENVCFG_STCE);
    CHECK(csrs.read(MIP) & MIP_STIP);
    csrs.bitclear(MIP, MIP_STIP);
    CHECK(!(csrs.read(MIP) & MIP_STIP));

    // A STIP software set before STCE went on is neither seen while it is on
    // nor brought back when it goes off: the comparison said low.
    csrs.write(MIP, MIP_STIP);
    csrs.write(STIMECMP, ~0ull);
    csrs.write(MENVCFG, MENVCFG_STCE);
    CHECK(!(csrs.read(MIP) & MIP_STIP));
    csrs.write(MENVCFG, 0);
    CHECK(!(csrs.read(MIP) & MIP_STIP));

    // Writing menvcfg with STCE left on latches nothing.
    csrs.write(MIP, MIP_STIP);
    csrs.write(MENVCFG, MENVCFG_STCE);
    csrs.write(MENVCFG, MENVCFG_STCE | 1);
    csrs.write(STIMECMP, 0);
    CHECK(csrs.read(MIP) & MIP_STIP);
}

// stimecmp written from S-mode raises a supervisor timer interrupt, taken in
// S-mode when delegated and in M-mode when not.
static void interrupt() {
    for (bool delegated : {true, false}) {
        Hart hart;
        auto clint = makeHart(hart);
        Csrs &csrs = hart.csrs;
        csrs.write(MCOUNTEREN, MCOUNTEREN_TM);
        csrs.write(MENVCFG, MENVCFG_STCE);
        csrs.write(MIDELEG, delegated ? MIP_STIP : 0);
        csrs.write(MIE, MIP_STIP);
        csrs.regs[MSTATUS] |= MSTATUS_SIE;
        csrs.privilege = PRIV_S;

        csrs.write(STIMECMP, clint->mtime() + 2);
        hart.step();
        CHECK(!hart.trapped);
        hart.step();
        CHECK(hart.trapped);
        CHECK(hart.lastTrap.interrupt && hart.lastTrap.code == STI);
        CHECK(csrs.regs[delegated ? SCAUSE : MCAUSE] == (MCAUSE_INTERRUPT | STI));
        CHECK(csrs.privilege == (delegated ? PRIV_S : PRIV_M));
    }

    // Disabled, it stays pending and untaken; WFI still completes on it.
    Hart hart;
    makeHart(hart);
    hart.csrs.write(MENVCFG, MENVCFG_STCE);
    hart.csrs.write(STIMECMP, 0);
    hart.step();
    CHECK(!hart.trapped);
    CHECK(hart.csrs.mip() & MIP_STIP);
}

// Without a CLINT, time is the hart's own step count, and STIP follows it.
static void noTimeSource() {
    Hart hart;
    MemRegion ram(RAM_BASE, RAM_SIZE);
    for (u64 i = 0; i < RAM_SIZE; i += 4) std::memcpy(&ram.data[i], &NOP, 4);
    hart.memory.addRegion(ram);
    hart.reset(RAM_BASE);
    openPmp(hart);
    Csrs &csrs = hart.csrs;
    csrs.write(MENVCFG, MENVCFG_STCE);
    csrs.write(STIMECMP, csrs.read(TIME) + 2);
    CHECK(!(csrs.mip() & MIP_STIP));
    hart.step();
    CHECK(!(csrs.mip() & MIP_STIP));
    hart.step();
    CHECK(csrs.mip() & MIP_STIP);
}

int main() {
    access();
    stipFollowsTheComparison();
    clearingStceHandsStipBack();
    interrupt();
    noTimeSource();
    if (failures) {
        std::fprintf(stderr, "sstc: %d check(s) failed\n", failures);
        return 1;
    }
    std::printf("sstc: all checks passed\n");
    return 0;
}
