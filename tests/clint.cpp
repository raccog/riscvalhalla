// Directed tests for the CLINT device and the Memory/Hart plumbing it sits on.
// The arch-test suites exercise mtime and mtimecmp (the Zawrs resume tests
// wait on MTIP) but nothing they currently build raises msip, writes mtime or
// fetches from a device window, so those are pinned down here.

#include "clint.h"
#include "rv64gc.h"
#include "pmp_open.h"

#include <cstdio>
#include <memory>

constexpr u64 RAM_BASE = 0x80000000;
constexpr u64 RAM_SIZE = 0x1000;
constexpr u64 TRAP_VECTOR = RAM_BASE + 0x800;
constexpr u64 CLINT_BASE = 0x02000000;
constexpr u32 NOP = 0x00000013;  // addi x0, x0, 0
constexpr u64 MSTATUS_MIE = 1ull << 3;
constexpr u64 MCAUSE_INTERRUPT = 1ull << 63;

static int failures = 0;

#define CHECK(cond)                                                          \
    do {                                                                     \
        if (!(cond)) {                                                       \
            std::fprintf(stderr, "%s:%d: CHECK(%s) failed\n", __FILE__,      \
                         __LINE__, #cond);                                   \
            ++failures;                                                      \
        }                                                                    \
    } while (0)

// A hart sitting in a page of NOPs with M-mode interrupts enabled and the
// trap vector pointing back into that page, so a taken interrupt is
// observable as a trap and execution carries on harmlessly either way.
static std::shared_ptr<Clint> makeHart(Hart &hart, u64 mieBits) {
    MemRegion ram(RAM_BASE, RAM_SIZE);
    for (u64 i = 0; i < RAM_SIZE; i += 4) {
        std::memcpy(&ram.data[i], &NOP, 4);
    }
    hart.memory.addRegion(ram);
    auto clint = std::make_shared<Clint>();
    hart.memory.addDevice(CLINT_BASE, CLINT_SIZE, clint);
    hart.reset(RAM_BASE);
    openPmp(hart);
    hart.csrs.regs[MTVEC] = TRAP_VECTOR;
    hart.csrs.regs[MIE] = mieBits;
    hart.csrs.regs[MSTATUS] |= MSTATUS_MIE;
    return clint;
}

static void softwareInterrupt() {
    Hart hart;
    makeHart(hart, MIP_MSIP);

    // Only bit 0 of msip exists.
    hart.store(CLINT_BASE + CLINT_MSIP, 4, 0xffffffff);
    CHECK(hart.load(CLINT_BASE + CLINT_MSIP, 4) == 1);

    hart.step();
    CHECK(hart.trapped);
    CHECK(hart.lastTrap.interrupt && hart.lastTrap.code == 3);
    CHECK(hart.csrs.regs[MCAUSE] == (MCAUSE_INTERRUPT | 3));
    CHECK(hart.pc == TRAP_VECTOR);

    // Trap entry cleared mstatus.MIE; clearing msip must also drop the level.
    hart.store(CLINT_BASE + CLINT_MSIP, 4, 0);
    hart.step();
    CHECK(!(hart.csrs.regs[MIP] & MIP_MSIP));

    // A CSR write cannot raise or clear the level the CLINT drives.
    hart.csrs.write(MIP, MIP_MSIP | MIP_MTIP);
    hart.step();
    CHECK(!(hart.csrs.regs[MIP] & MIP_MSIP));
}

static void timerInterrupt() {
    Hart hart;
    auto clint = makeHart(hart, MIP_MTIP);

    // mtimecmp as two 32-bit halves, the way the arch-test macros write it.
    hart.store(CLINT_BASE + CLINT_MTIMECMP, 4, 10);
    hart.store(CLINT_BASE + CLINT_MTIMECMP + 4, 4, 0);
    CHECK(clint->mtimecmp == 10);

    // mtime reaches 10 at the top of the tenth step, which takes the trap.
    int step = 0;
    while (step < 20) {
        ++step;
        hart.step();
        if (hart.trapped) break;
        CHECK(hart.csrs.read(TIME) == clint->mtime());  // time reads mtime
    }
    CHECK(step == 10);
    CHECK(hart.trapped && hart.lastTrap.interrupt && hart.lastTrap.code == 7);
    CHECK(hart.load(CLINT_BASE + CLINT_MTIME, 8) == 10);

    // Moving mtimecmp past mtime is how software clears MTIP.
    hart.store(CLINT_BASE + CLINT_MTIMECMP, 8, ~0ull);
    hart.step();
    CHECK(!(hart.csrs.regs[MIP] & MIP_MTIP));
}

static void registers() {
    Hart hart;
    auto clint = makeHart(hart, 0);
    clint->setStepsPerTick(100);

    for (int i = 0; i < 250; ++i) hart.step();
    CHECK(clint->mtime() == 2);

    // A store to mtime sticks and counting carries on from it.
    hart.store(CLINT_BASE + CLINT_MTIME, 8, 0x123456789);
    CHECK(hart.load(CLINT_BASE + CLINT_MTIME, 8) == 0x123456789);
    CHECK(hart.load(CLINT_BASE + CLINT_MTIME + 4, 4) == 0x1);

    // Reserved space, including another hart's slots, reads as zero and
    // swallows writes.
    hart.store(CLINT_BASE + 0x4, 4, 0xdead);
    hart.store(CLINT_BASE + 0x8000, 8, 0xdead);
    CHECK(hart.load(CLINT_BASE + 0x4, 4) == 0);
    CHECK(hart.load(CLINT_BASE + 0x8000, 8) == 0);

    // An access running off the end of the window is an access fault.
    bool faulted = false;
    try {
        hart.load(CLINT_BASE + CLINT_SIZE - 4, 8);
    } catch (const Exception &e) {
        faulted = e.code == EXCEPTION_LOAD_ACCESS;
    }
    CHECK(faulted);

    // A device window is not executable.
    hart.pc = CLINT_BASE;
    hart.step();
    CHECK(hart.trapped && !hart.lastTrap.interrupt &&
          hart.lastTrap.code == EXCEPTION_INSTR_ACCESS);
}

// Skipping steps in bulk lands mtime exactly where ticking would have, and
// stepsUntilTimer names the step whose tick raises MTIP.
static void skipAhead() {
    Hart hart;
    auto clint = makeHart(hart, 0);
    clint->setStepsPerTick(3);
    hart.store(CLINT_BASE + CLINT_MTIMECMP, 8, 10);

    // From the reset state the first tick is 3 steps away, then every 3.
    CHECK(clint->stepsUntilTimer() == 30);
    hart.step();
    CHECK(clint->stepsUntilTimer() == 29);
    // Idle steps are steps: mtime keeps counting through them, and nothing
    // ticks the CLINT until the step it asked for.
    hart.idle(28);
    CHECK(clint->mtime() == 9);
    CHECK(hart.csrs.read(TIME) == 9);
    CHECK(clint->stepsUntilTimer() == 1);
    CHECK(!(hart.csrs.regs[MIP] & MIP_MTIP));
    hart.step();
    CHECK(clint->mtime() == 10);
    CHECK(hart.csrs.regs[MIP] & MIP_MTIP);
    CHECK(clint->stepsUntilTimer() == 0);

    // Changing the rate keeps mtime where it is.
    clint->setStepsPerTick(1);
    CHECK(clint->mtime() == 10);
    hart.step();
    CHECK(clint->mtime() == 11);

    // The farthest mtimecmp is still exactly reachable at one step a tick
    // (2^64 - 1 - 11 ticks away from mtime = 11), but at five steps a tick
    // the count saturates rather than wrapping.
    clint->mtimecmp = ~0ull;
    CHECK(clint->stepsUntilTimer() == UINT64_MAX - 11);
    clint->setMtime(0);
    CHECK(clint->stepsUntilTimer() == UINT64_MAX);
    clint->setStepsPerTick(5);
    CHECK(clint->stepsUntilTimer() == UINT64_MAX);
}

constexpr u32 WFI = 0x10500073;

// WFI waits only when no locally enabled interrupt is pending, wakes on one
// whatever the global enables say, and traps where sail does.
static void waitForInterrupt() {
    // Pending and enabled: WFI completes as a NOP.
    {
        Hart hart;
        makeHart(hart, MIP_MSIP);
        std::memcpy(&hart.memory.regions.at(RAM_BASE).data[0], &WFI, 4);
        hart.csrs.regs[MSTATUS] &= ~MSTATUS_MIE;
        hart.store(CLINT_BASE + CLINT_MSIP, 4, 1);
        hart.step();
        CHECK(!hart.waiting && hart.pc == RAM_BASE + 4);
    }
    // Nothing pending: the hart stops executing until there is, and wakes
    // with global interrupts off by simply carrying on after the WFI.
    {
        Hart hart;
        makeHart(hart, MIP_MSIP);
        std::memcpy(&hart.memory.regions.at(RAM_BASE).data[0], &WFI, 4);
        hart.csrs.regs[MSTATUS] &= ~MSTATUS_MIE;
        hart.step();
        CHECK(hart.waiting && hart.pc == RAM_BASE + 4);
        const u64 retired = hart.csrs.regs[MINSTRET];
        for (int i = 0; i < 5; ++i) hart.step();
        CHECK(hart.waiting && hart.pc == RAM_BASE + 4);
        CHECK(hart.csrs.regs[MINSTRET] == retired);

        // An interrupt pending but not enabled in mie does not wake it.
        hart.csrs.regs[MIE] = 0;
        hart.store(CLINT_BASE + CLINT_MSIP, 4, 1);
        hart.step();
        CHECK(hart.waiting);
        hart.csrs.regs[MIE] = MIP_MSIP;
        hart.step();
        CHECK(!hart.waiting && !hart.trapped && hart.pc == RAM_BASE + 8);
    }
    // Waking with interrupts globally enabled takes the trap, with mepc past
    // the WFI.
    {
        Hart hart;
        makeHart(hart, MIP_MSIP);
        std::memcpy(&hart.memory.regions.at(RAM_BASE).data[0], &WFI, 4);
        hart.step();
        CHECK(hart.waiting);
        hart.store(CLINT_BASE + CLINT_MSIP, 4, 1);
        hart.step();
        CHECK(hart.trapped && hart.lastTrap.interrupt && hart.lastTrap.code == 3);
        CHECK(hart.csrs.regs[MEPC] == RAM_BASE + 4);
    }
    // U-mode WFI always traps; S-mode WFI traps under TW only if it would wait.
    {
        Hart hart;
        makeHart(hart, MIP_MSIP);
        std::memcpy(&hart.memory.regions.at(RAM_BASE).data[0], &WFI, 4);
        // Nothing pending: below M-mode an M interrupt is always globally
        // enabled, so a pending one would be taken before the WFI ran.
        hart.csrs.privilege = PRIV_U;
        hart.step();
        CHECK(hart.trapped && hart.lastTrap.code == EXCEPTION_ILLEGAL_INSTR);
    }
    for (bool pending : {false, true}) {
        Hart hart;
        makeHart(hart, MIP_MSIP);
        std::memcpy(&hart.memory.regions.at(RAM_BASE).data[0], &WFI, 4);
        hart.csrs.regs[MSTATUS] = MSTATUS_TW;
        hart.csrs.privilege = PRIV_S;
        if (pending) hart.store(CLINT_BASE + CLINT_MSIP, 4, 1);
        hart.step();
        // A pending MSIP traps to M-mode as an interrupt instead, so look at
        // what the step did with the WFI, not just whether it trapped.
        if (pending) {
            CHECK(!hart.waiting);
            CHECK(!hart.trapped || hart.lastTrap.interrupt);
        } else {
            CHECK(hart.trapped && !hart.lastTrap.interrupt &&
                  hart.lastTrap.code == EXCEPTION_ILLEGAL_INSTR);
        }
    }
}

int main() {
    softwareInterrupt();
    timerInterrupt();
    registers();
    skipAhead();
    waitForInterrupt();
    if (failures) {
        std::fprintf(stderr, "clint: %d check(s) failed\n", failures);
        return 1;
    }
    std::puts("clint: all checks passed");
    return 0;
}
