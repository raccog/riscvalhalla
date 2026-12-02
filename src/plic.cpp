#include "plic.h"

#include <bit>

void Plic::setLevel(u32 id, bool high) {
    if (id == 0 || id >= PLIC_SOURCES) {
        throw std::out_of_range("PLIC source " + std::to_string(id) + " out of range");
    }
    levels = high ? (levels | (1u << id)) : (levels & ~(1u << id));
    update();
}

// Every source here is level-triggered, so its pending bit follows its line
// rather than latching: an interrupt whose cause software has already dealt
// with (a UART drained by polling) drops out instead of arriving spuriously.
// QEMU's PLIC does the same. A claimed source is the exception: its gateway
// holds off until completion.
void Plic::update() {
    pending = levels & ~claimed;
    for (u32 ctx = 0; ctx < PLIC_CONTEXTS; ++ctx) {
        output[ctx] = interruptPending(ctx);
    }
    // A line driven by another device changes things without touching our
    // registers, so Memory would not otherwise know to tick us.
    requestTick();
}

bool Plic::interruptPending(u32 ctx) const {
    for (u32 left = pending & enable[ctx]; left; left &= left - 1) {
        if (priority[std::countr_zero(left)] > threshold[ctx]) return true;
    }
    return false;
}

// The highest-priority pending source enabled for the context and above its
// threshold, ties going to the lowest ID; zero when there is none.
u32 Plic::claim(u32 ctx) {
    u32 best = 0;
    for (u32 left = pending & enable[ctx]; left; left &= left - 1) {
        const u32 id = static_cast<u32>(std::countr_zero(left));
        if (priority[id] > threshold[ctx] && (best == 0 || priority[id] > priority[best])) {
            best = id;
        }
    }
    if (best) {
        claimed |= 1u << best;
        update();
    }
    return best;
}

// A completion naming a source the context does not have enabled is ignored,
// as the PLIC spec requires, rather than releasing another context's claim.
void Plic::complete(u32 ctx, u32 id) {
    if (id == 0 || id >= PLIC_SOURCES || !((enable[ctx] >> id) & 1)) return;
    claimed &= ~(1u << id);
    update();
}

// Only aligned 32-bit accesses reach a register; anything else is an access
// fault, since a narrower read of claim/complete would claim as a side effect
// of touching a byte. Offsets that name no register (reserved space, sources
// or contexts that do not exist) read as zero and ignore writes.
bool Plic::read(u64 offset, u64 len, u64 &value) {
    if (len != 4 || (offset & 3)) return false;
    value = 0;
    if (offset < PLIC_PENDING) {
        const u64 id = (offset - PLIC_PRIORITY) / 4;
        if (id < PLIC_SOURCES) value = priority[id];
    } else if (offset == PLIC_PENDING) {
        value = pending;
    } else if (offset >= PLIC_ENABLE && offset < PLIC_CONTEXT) {
        const u64 ctx = (offset - PLIC_ENABLE) / PLIC_ENABLE_STRIDE;
        const u64 word = (offset - PLIC_ENABLE) % PLIC_ENABLE_STRIDE;
        if (ctx < PLIC_CONTEXTS && word == 0) value = enable[ctx];
    } else if (offset >= PLIC_CONTEXT) {
        const u64 ctx = (offset - PLIC_CONTEXT) / PLIC_CONTEXT_STRIDE;
        const u64 reg = (offset - PLIC_CONTEXT) % PLIC_CONTEXT_STRIDE;
        if (ctx < PLIC_CONTEXTS) {
            if (reg == PLIC_THRESHOLD) value = threshold[ctx];
            else if (reg == PLIC_CLAIM) value = claim(static_cast<u32>(ctx));
        }
    }
    return true;
}

bool Plic::write(u64 offset, u64 len, u64 value) {
    if (len != 4 || (offset & 3)) return false;
    const u32 word = static_cast<u32>(value);
    if (offset < PLIC_PENDING) {
        const u64 id = (offset - PLIC_PRIORITY) / 4;
        // Source 0 does not exist; its priority is hardwired to zero.
        if (id > 0 && id < PLIC_SOURCES) priority[id] = word & PLIC_PRIORITY_MASK;
    } else if (offset >= PLIC_ENABLE && offset < PLIC_CONTEXT) {
        const u64 ctx = (offset - PLIC_ENABLE) / PLIC_ENABLE_STRIDE;
        const u64 reg = (offset - PLIC_ENABLE) % PLIC_ENABLE_STRIDE;
        if (ctx < PLIC_CONTEXTS && reg == 0) enable[ctx] = word & ~1u;
    } else if (offset >= PLIC_CONTEXT) {
        const u64 ctx = (offset - PLIC_CONTEXT) / PLIC_CONTEXT_STRIDE;
        const u64 reg = (offset - PLIC_CONTEXT) % PLIC_CONTEXT_STRIDE;
        if (ctx < PLIC_CONTEXTS) {
            if (reg == PLIC_THRESHOLD) threshold[ctx] = word & PLIC_PRIORITY_MASK;
            else if (reg == PLIC_CLAIM) complete(static_cast<u32>(ctx), word);
        }
    }
    // The pending bits are read-only: the PLIC sets them, software claims
    // them. Any of the writes above can change an output.
    update();
    return true;
}

u64 Plic::tick(Hart &hart) {
    u64 &mip = hart.csrs.regs[MIP];
    mip = output[PLIC_CONTEXT_M] ? (mip | MIP_MEIP) : (mip & ~MIP_MEIP);
    hart.csrs.seipLine = output[PLIC_CONTEXT_S];
    return NEVER;
}
