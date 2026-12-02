#include "clint.h"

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
        return static_cast<u8>(mtime >> (8 * (offset - CLINT_MTIME)));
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
        merge(mtime, 8 * (offset - CLINT_MTIME), byte);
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

// mtime advances before the step it is ticked for, so the instruction that
// step runs reads the new value, and the interrupt levels are refreshed from
// it before Hart::step samples them. A store to mtimecmp or msip therefore
// shows in mip from the following step on, the same one-step latency a store
// to the old plain-memory CLINT had.
void Clint::tick(Hart &hart) {
    if (++stepsSinceTick >= stepsPerTick) {
        stepsSinceTick = 0;
        ++mtime;
    }
    // time is a read-only shadow of mtime. Csrs::tickCounters advances it too,
    // for a platform with no CLINT; overwriting it here keeps it exact.
    hart.csrs.regs[TIME] = mtime;

    u64 &mip = hart.csrs.regs[MIP];
    mip = (mtime >= mtimecmp) ? (mip | MIP_MTIP) : (mip & ~MIP_MTIP);
    mip = (msip & 1) ? (mip | MIP_MSIP) : (mip & ~MIP_MSIP);
}

void Clint::skip(u64 steps) {
    const u64 total = stepsSinceTick + steps;
    mtime += total / stepsPerTick;
    stepsSinceTick = total % stepsPerTick;
}

u64 Clint::stepsUntilTimer() const {
    if (mtime >= mtimecmp) return 0;
    // The next tick lands after stepsPerTick - stepsSinceTick steps, and each
    // after it stepsPerTick later; MTIP rises on the (mtimecmp - mtime)th.
    const u64 ticks = mtimecmp - mtime;
    const u64 first = stepsPerTick - stepsSinceTick;
    if (ticks - 1 > (UINT64_MAX - first) / stepsPerTick) return UINT64_MAX;
    return first + (ticks - 1) * stepsPerTick;
}
