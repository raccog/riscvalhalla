#pragma once

#include "rv64gc.h"

#include <array>

// The SiFive PLIC register layout ("riscv,plic0"), as OpenSBI's and Linux's
// drivers expect it: a priority word per source from 0x0, the pending bits at
// 0x1000, an enable bit array per context from 0x2000 (0x80 apart), and a
// threshold and claim/complete word per context from 0x200000 (0x1000
// apart). Every register is a 32-bit word.
constexpr u64 PLIC_SIZE = 0x4000000;
constexpr u64 PLIC_PRIORITY = 0x000000;
constexpr u64 PLIC_PENDING = 0x001000;
constexpr u64 PLIC_ENABLE = 0x002000;
constexpr u64 PLIC_ENABLE_STRIDE = 0x80;
constexpr u64 PLIC_CONTEXT = 0x200000;
constexpr u64 PLIC_CONTEXT_STRIDE = 0x1000;
constexpr u64 PLIC_THRESHOLD = 0x0;
constexpr u64 PLIC_CLAIM = 0x4;

// Source 0 means "no interrupt", so 32 IDs give 31 usable sources -- the
// device tree's riscv,ndev -- and fit one 32-bit pending and enable word.
constexpr u32 PLIC_SOURCES = 32;
// Priorities and thresholds are 3 bits wide (0-7), as on QEMU's virt board.
constexpr u32 PLIC_PRIORITY_MASK = 0x7;

// One hart, two contexts, in the order QEMU's virt board numbers them and the
// device tree's interrupts-extended lists them: context 0 is M-mode and
// drives mip.MEIP, context 1 is S-mode and drives the SEIP line.
constexpr u32 PLIC_CONTEXTS = 2;
constexpr u32 PLIC_CONTEXT_M = 0;
constexpr u32 PLIC_CONTEXT_S = 1;

struct Plic : Device {
    // Drives source `id`'s level-triggered line (1..31). Devices call this on
    // each edge of their interrupt output (Uart16550::onInterruptChange), so
    // the PLIC never has to poll them.
    void setLevel(u32 id, bool high);

    bool read(u64 offset, u64 len, u64 &value) override;
    bool write(u64 offset, u64 len, u64 value) override;
    void tick(Hart &hart) override;

    // Whether context `ctx` has an interrupt to take: a pending, enabled
    // source whose priority is above the context's threshold.
    bool interruptPending(u32 ctx) const;

private:
    // Bit n stands for source n throughout; bit 0 is hardwired to zero.
    u32 levels = 0;
    u32 pending = 0;
    // A claimed source is in flight until its handler completes it, and its
    // gateway forwards nothing new until then, however its line behaves.
    u32 claimed = 0;
    std::array<u32, PLIC_SOURCES> priority{};
    std::array<u32, PLIC_CONTEXTS> enable{};
    std::array<u32, PLIC_CONTEXTS> threshold{};
    // What each context's output last evaluated to. Only the events that can
    // change it re-evaluate it, so a tick -- every step -- only copies it out.
    std::array<bool, PLIC_CONTEXTS> output{};

    void update();
    u32 claim(u32 ctx);
    void complete(u32 ctx, u32 id);
};
