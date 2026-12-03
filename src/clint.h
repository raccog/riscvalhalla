#pragma once

#include "rv64gc.h"

#include <type_traits>

// The SiFive CLINT register layout, which is what OpenSBI's ACLINT drivers,
// QEMU's virt board and the arch-test model header all assume: one msip word
// per hart from 0x0, one mtimecmp per hart from 0x4000, and a single mtime at
// 0xbff8. This hart is the only one, so each array has one entry.
constexpr u64 CLINT_SIZE = 0x10000;
constexpr u64 CLINT_MSIP = 0x0000;
constexpr u64 CLINT_MTIMECMP = 0x4000;
constexpr u64 CLINT_MTIME = 0xbff8;

// mtime counts at a fixed rate of one tick every stepsPerTick hart steps,
// advancing at the top of a step, before the instruction it runs. It is not
// incremented step by step but worked out from the hart's step counter when
// read, so the CLINT is only ticked when MTIP or MSIP may change: after a
// register access, and on the step mtime reaches mtimecmp.
struct Clint : Device, TimeSource {
    // Only bit 0 of msip exists; the rest of the word is hardwired to zero.
    u32 msip = 0;
    // mtimecmp has no defined reset value. Zero matches what the testbench's
    // plain-memory CLINT used to hold, which leaves MTIP raised out of reset
    // -- harmless, since mie.MTIE also resets to zero and firmware arms
    // mtimecmp before it enables the timer. Write it through the registers
    // (or call requestTick()), so MTIP is re-evaluated.
    u64 mtimecmp = 0;

    u64 mtime() const;
    void setMtime(u64 value);

    // The rate is whatever the platform says it is -- a device tree's
    // timebase-frequency has to agree with it, nothing else does -- but the
    // arch tests bound it: RVMODEL_MAX_CYCLES_PER_TIMER_TICK is 100. Changing
    // it keeps mtime where it is and only changes how fast it moves on.
    u64 stepsPerTick() const { return rate; }
    void setStepsPerTick(u64 steps);

    // How many steps from now the step falls whose tick brings mtime up to
    // mtimecmp and raises MTIP: 1 means the next one. Zero when MTIP is
    // already due, and UINT64_MAX when mtimecmp is out of reach.
    u64 stepsUntilTimer() const { return stepsUntil(mtimecmp); }
    // The same for any compare value, such as Sstc's stimecmp.
    u64 stepsUntil(u64 target) const;

    bool read(u64 offset, u64 len, u64 &value) override;
    bool write(u64 offset, u64 len, u64 value) override;
    u64 tick(Hart &hart) override;
    u64 time() const override { return mtime(); }

private:
    // The hart's step counter, learned at the first tick; until then no step
    // has run and mtime has not moved.
    const u64 *clock = nullptr;
    u64 rate = 1;
    // mtime was `base` at step `baseStep`, with `phase` steps already counted
    // toward the next tick.
    u64 base = 0;
    u64 baseStep = 0;
    u64 phase = 0;

    u64 now() const { return clock ? *clock : baseStep; }
    void rebase();

    u8 readByte(u64 offset) const;
    void writeByte(u64 offset, u8 byte);
};
