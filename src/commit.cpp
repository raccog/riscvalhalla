#include "commit.h"

#include <cinttypes>
#include <cstdio>

namespace {

// Counters move on every step whatever the instruction did, so a diff would
// list them on every line; minstret retiring is implied by the line itself.
bool isCounter(unsigned addr) {
    return addr == MCYCLE || addr == MINSTRET || addr == TIME
        || (addr >= MHPMCOUNTER3 && addr <= MHPMCOUNTER31);
}

// The mip bits devices drive change between steps, not because of one.
constexpr u64 DEVICE_MIP = MIP_MEIP | MIP_MSIP | MIP_MTIP;

}  // namespace

CommitBuilder::CommitBuilder(Hart &hart) : hart(hart) {
    for (u16 addr : hart.csrs.storedCsrs())
        if (!isCounter(addr)) csrs.push_back(addr);
    csrBefore.resize(csrs.size());
}

void CommitBuilder::begin() {
    waitingBefore = hart.waiting;
    pc = hart.pc;
    priv = hart.csrs.privilege;
    virt = hart.csrs.virt;
    timeBefore = hart.csrs.regs[TIME];
    for (usize i = 0; i < NUM_REGS; ++i) {
        xBefore[i] = hart.regs[i];
        fBefore[i] = hart.fregs[i];
    }
    std::memcpy(vBefore, hart.vregs, sizeof vBefore);
    for (usize i = 0; i < csrs.size(); ++i) csrBefore[i] = hart.csrs.regs[csrs[i]];

    // Read the instruction the step is about to run the way a debugger
    // would, with no side effects: the step's own fetch is not observable.
    insn = 0;
    insnLen = 0;
    u8 bytes[4];
    if (hart.debugRead(pc, bytes, 2)) {
        const u32 low = bytes[0] | (bytes[1] << 8);
        if ((low & 3) != 3) {
            insn = low;
            insnLen = 2;
        } else if (hart.debugRead(pc + 2, bytes + 2, 2)) {
            insn = low | (static_cast<u32>(bytes[2]) << 16) | (static_cast<u32>(bytes[3]) << 24);
            insnLen = 4;
        }
    }

    pending.mem.clear();
    pending.io.clear();
    hart.memLog = &pending.mem;
    hart.memory.ioLog = &pending.io;
}

bool CommitBuilder::end(Commit &out) {
    hart.memLog = nullptr;
    hart.memory.ioLog = nullptr;
    if (waitingBefore && hart.waiting) return false;

    out.order = order++;
    out.pc = pc;
    out.nextPc = hart.pc;
    out.priv = static_cast<u8>(priv);
    out.nextPriv = static_cast<u8>(hart.csrs.privilege);
    out.virt = virt;
    out.nextVirt = hart.csrs.virt;
    out.trap = hart.trapped;
    out.interrupt = hart.trapped && hart.lastTrap.interrupt;
    out.cause = hart.trapped ? hart.lastTrap.code : 0;
    out.tval = hart.trapped ? hart.lastTrap.val : 0;
    // An interrupt is taken before the instruction, which never runs.
    out.insn = out.interrupt ? 0 : insn;
    out.insnLen = out.interrupt ? 0 : insnLen;

    out.xWrites.clear();
    out.fWrites.clear();
    for (usize i = 1; i < NUM_REGS; ++i)
        if (hart.regs[i] != xBefore[i]) out.xWrites.push_back({static_cast<u8>(i), hart.regs[i]});
    for (usize i = 0; i < NUM_REGS; ++i)
        if (hart.fregs[i] != fBefore[i]) out.fWrites.push_back({static_cast<u8>(i), hart.fregs[i]});
    out.vWrites.clear();
    for (usize i = 0; i < NUM_REGS; ++i) {
        const u8 *now = hart.vregs + i * VLEN_BYTES;
        if (std::memcmp(now, vBefore + i * VLEN_BYTES, VLEN_BYTES)) {
            std::array<u8, VLEN_BYTES> value;
            std::memcpy(value.data(), now, VLEN_BYTES);
            out.vWrites.push_back({static_cast<u8>(i), value});
        }
    }

    out.csrWrites.clear();
    for (usize i = 0; i < csrs.size(); ++i) {
        const u16 addr = csrs[i];
        u64 before = csrBefore[i], after = hart.csrs.regs[addr];
        if (addr == MIP) {
            before &= ~DEVICE_MIP;
            after &= ~DEVICE_MIP;
        }
        if (before != after)
            out.csrWrites.push_back({addr, hart.csrs.debugRead(addr).value_or(after)});
    }

    std::swap(out.mem, pending.mem);
    std::swap(out.io, pending.io);
    out.irq = (hart.lastMip & (DEVICE_MIP | MIP_LCOFIP))
            | (hart.csrs.seipLine ? MIP_SEIP : 0);
    // A CLINT's time is worked out from the step count, which does not move
    // during the step; without one, time is a count the step's end bumps.
    out.time = hart.csrs.timeSource ? hart.csrs.time() : timeBefore;
    return true;
}

namespace {

const char *exceptionName(u64 code) {
    switch (code) {
    case EXCEPTION_INSTR_MISALIGN: return "trap_instruction_address_misaligned";
    case EXCEPTION_INSTR_ACCESS: return "trap_instruction_access_fault";
    case EXCEPTION_ILLEGAL_INSTR: return "trap_illegal_instruction";
    case EXCEPTION_BREAKPOINT: return "trap_breakpoint";
    case EXCEPTION_LOAD_MISALIGN: return "trap_load_address_misaligned";
    case EXCEPTION_LOAD_ACCESS: return "trap_load_access_fault";
    case EXCEPTION_STORE_MISALIGN: return "trap_store_address_misaligned";
    case EXCEPTION_STORE_ACCESS: return "trap_store_access_fault";
    case EXCEPTION_U_ECALL: return "trap_user_ecall";
    case EXCEPTION_S_ECALL: return "trap_supervisor_ecall";
    case EXCEPTION_M_ECALL: return "trap_machine_ecall";
    case EXCEPTION_INSTR_PAGE: return "trap_instruction_page_fault";
    case EXCEPTION_LOAD_PAGE: return "trap_load_page_fault";
    case EXCEPTION_STORE_PAGE: return "trap_store_page_fault";
    case EXCEPTION_SOFTWARE_CHECK: return "trap_software_check";
    default: return nullptr;
    }
}

void hex(std::ostream &out, u64 value, unsigned bytes) {
    char buf[24];
    std::snprintf(buf, sizeof buf, "0x%0*" PRIx64, static_cast<int>(bytes * 2), value);
    out << buf;
}

}  // namespace

void writeCommitLog(std::ostream &out, const Commit &c) {
    if (c.trap) {
        out << "core   0: ";
        if (c.interrupt) {
            out << "interrupt " << c.cause;
        } else if (const char *name = exceptionName(c.cause)) {
            out << "exception " << name;
        } else {
            out << "exception " << c.cause;
        }
        out << ", epc ";
        hex(out, c.pc, 8);
        out << "\ncore   0:           tval ";
        hex(out, c.tval, 8);
        out << "\n";
        return;
    }
    out << "core   0: " << static_cast<unsigned>(c.priv) << " ";
    hex(out, c.pc, 8);
    out << " (";
    hex(out, c.insn, c.insnLen ? c.insnLen : 4);
    out << ")";
    char reg[8];
    for (const auto &[r, v] : c.xWrites) {
        std::snprintf(reg, sizeof reg, " x%-2u ", r);
        out << reg;
        hex(out, v, 8);
    }
    for (const auto &[r, v] : c.fWrites) {
        std::snprintf(reg, sizeof reg, " f%-2u ", r);
        out << reg;
        hex(out, v, 8);
    }
    // A vector register as one number, its last byte first, as Spike
    // writes it.
    for (const auto &[r, v] : c.vWrites) {
        std::snprintf(reg, sizeof reg, " v%-2u ", r);
        out << reg << "0x";
        for (usize i = VLEN_BYTES; i-- > 0;) {
            char byte[4];
            std::snprintf(byte, sizeof byte, "%02x", v[i]);
            out << byte;
        }
    }
    for (const CsrWrite &w : c.csrWrites) {
        out << " c" << w.addr << "_" << csrNameOf(w.addr) << " ";
        hex(out, w.value, 8);
    }
    for (const MemAccess &m : c.mem) {
        out << " mem ";
        hex(out, m.vaddr, 8);
        if (m.store) {
            out << " ";
            hex(out, m.data, static_cast<unsigned>(m.len));
        }
    }
    out << "\n";
}
