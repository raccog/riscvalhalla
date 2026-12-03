#include "clint.h"

u64 Clint::mtime() const {
    return base + (now() - baseStep + phase) / rate;
}

// Folds the time that has passed into the base, so the base, the rate or
// mtime itself can change without moving what has already elapsed.
void Clint::rebase() {
    const u64 elapsed = now() - baseStep + phase;
    base += elapsed / rate;
    phase = elapsed % rate;
    baseStep = now();
}

void Clint::setMtime(u64 value) {
    rebase();
    base = value;
    requestTick();
}

void Clint::setStepsPerTick(u64 steps) {
    rebase();
    rate = steps ? steps : 1;
    phase %= rate;
    requestTick();
}

u64 Clint::stepsUntil(u64 target) const {
    const u64 current = mtime();
    if (current >= target) return 0;
    // The next tick lands after rate - (steps counted toward it) steps, and
    // each after it `rate` later; mtime reaches target on the
    // (target - mtime)th.
    const u64 ticks = target - current;
    const u64 first = rate - (now() - baseStep + phase) % rate;
    if (ticks - 1 > (UINT64_MAX - first) / rate) return UINT64_MAX;
    return first + (ticks - 1) * rate;
}

// Registers are served a byte at a time, which lets any access width through:
// RV64 firmware writes mtimecmp in one sd, while RV32-style code (and the
// arch-test macros) splits it into two sw, and both have to land.
static bool within(u64 offset, u64 base, u64 width) {
    return offset >= base && offset < base + width;
}

u8 Clint::readByte(u64 offset) const {
    if (within(offset, CLINT_MSIP, 4)) {
        return static_cast<u8>(msip >> (8 * (offset - CLINT_MSIP)));
    }
    if (within(offset, CLINT_MTIMECMP, 8)) {
        return static_cast<u8>(mtimecmp >> (8 * (offset - CLINT_MTIMECMP)));
    }
    if (within(offset, CLINT_MTIME, 8)) {
        return static_cast<u8>(mtime() >> (8 * (offset - CLINT_MTIME)));
    }
    // The rest of the window is reserved: it reads as zero and ignores
    // writes, as SiFive's CLINT does, rather than faulting. That includes
    // the msip and mtimecmp slots of harts that do not exist.
    return 0;
}

void Clint::writeByte(u64 offset, u8 byte) {
    const auto merge = [](auto &reg, u64 shift, u8 b) {
        using T = std::remove_reference_t<decltype(reg)>;
        reg = static_cast<T>((reg & ~(static_cast<T>(0xff) << shift)) |
                             (static_cast<T>(b) << shift));
    };
    if (within(offset, CLINT_MSIP, 4)) {
        merge(msip, 8 * (offset - CLINT_MSIP), byte);
        msip &= 1;
    } else if (within(offset, CLINT_MTIMECMP, 8)) {
        merge(mtimecmp, 8 * (offset - CLINT_MTIMECMP), byte);
    } else if (within(offset, CLINT_MTIME, 8)) {
        u64 value = mtime();
        merge(value, 8 * (offset - CLINT_MTIME), byte);
        setMtime(value);
    }
}

bool Clint::read(u64 offset, u64 len, u64 &value) {
    value = 0;
    for (u64 i = 0; i < len; ++i) {
        value |= static_cast<u64>(readByte(offset + i)) << (8 * i);
    }
    return true;
}

bool Clint::write(u64 offset, u64 len, u64 value) {
    for (u64 i = 0; i < len; ++i) {
        writeByte(offset + i, static_cast<u8>(value >> (8 * i)));
    }
    return true;
}

// The levels follow mtime, mtimecmp and msip, so this only has to run when
// one of those may have changed it: after a register access (Memory makes
// the device due), and on the step mtime reaches mtimecmp, which is the next
// tick it asks for. The time CSR reads mtime through the TimeSource, so it is
// exact on every step without a tick.
u64 Clint::tick(Hart &hart) {
    // The first tick runs at the top of the first step since the CLINT was
    // added, and mtime moves at the top of a step, so that step counts.
    if (!clock) {
        clock = &hart.stepCount;
        baseStep = hart.stepCount ? hart.stepCount - 1 : 0;
    }
    hart.csrs.timeSource = this;

    u64 &mip = hart.csrs.regs[MIP];
    const bool timer = mtime() >= mtimecmp;
    mip = timer ? (mip | MIP_MTIP) : (mip & ~MIP_MTIP);
    mip = (msip & 1) ? (mip | MIP_MSIP) : (mip & ~MIP_MSIP);
    return timer ? NEVER : stepsUntilTimer();
}
