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

struct Clint : Device {
    // Only bit 0 of msip exists; the rest of the word is hardwired to zero.
    u32 msip = 0;
    // mtimecmp has no defined reset value. Zero matches what the testbench's
    // plain-memory CLINT used to hold, which leaves MTIP raised out of reset
    // -- harmless, since mie.MTIE also resets to zero and firmware arms
    // mtimecmp before it enables the timer.
    u64 mtimecmp = 0;
    u64 mtime = 0;

    // mtime runs at a fixed rate of one tick every `stepsPerTick` hart steps.
    // The rate is whatever the platform says it is -- a device tree's
    // timebase-frequency has to agree with it, nothing else does -- but the
    // arch tests bound it: RVMODEL_MAX_CYCLES_PER_TIMER_TICK is 100.
    u64 stepsPerTick = 1;

    bool read(u64 offset, u64 len, u64 &value) override;
    bool write(u64 offset, u64 len, u64 value) override;
    void tick(Hart &hart) override;
    void skip(u64 steps) override;

    // How many steps from now the step falls whose tick brings mtime up to
    // mtimecmp and raises MTIP: 1 means the next one. Zero when MTIP is
    // already due, and UINT64_MAX when mtimecmp is out of reach.
    u64 stepsUntilTimer() const;

private:
    u64 stepsSinceTick = 0;

    u8 readByte(u64 offset) const;
    void writeByte(u64 offset, u8 byte);
};
