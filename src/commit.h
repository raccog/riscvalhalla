#pragma once

// One record per step of the hart -- an instruction retired, an exception
// taken in its place, or an interrupt taken before it -- in the shape RVFI
// gives a core's retirement port, plus what a lockstep reference needs and
// cannot work out for itself: the interrupt lines as the step sampled them,
// the time, and what the devices answered. The interpreter fills it with a
// CommitBuilder; an RTL testbench fills the same struct from its RVFI
// signals, and both feed the same Cosim (src/cosim.h) and the same commit
// log, so neither has to know which kind of hart is on the other side.

#include "rv64gc.h"

#include <array>
#include <cstring>
#include <ostream>
#include <utility>
#include <vector>

struct CsrWrite {
    u16 addr;
    u64 value;
};

struct Commit {
    u64 order = 0;          // steps recorded before this one
    u64 pc = 0;             // where the step began
    u64 nextPc = 0;
    u32 insn = 0;           // 16 or 32 bits; 0 when nothing was fetched
    u8 insnLen = 0;         // 2 or 4, or 0 with insn
    u8 priv = 0;            // the mode the step ran in
    u8 nextPriv = 0;
    bool virt = false;      // and H's V bit with it
    bool nextVirt = false;
    bool trap = false;      // an exception or interrupt instead of a retire
    bool interrupt = false;
    u64 cause = 0;
    u64 tval = 0;
    // Registers whose value the step changed. A write of the value already
    // there is invisible to the interpreter's diff, which is why a checker
    // compares whole register files rather than these lists.
    std::vector<std::pair<u8, u64>> xWrites;
    std::vector<std::pair<u8, u64>> fWrites;
    std::vector<std::pair<u8, std::array<u8, VLEN_BYTES>>> vWrites;
    // CSRs the step changed, counters excepted (they move every step), at
    // the value an M-mode read returns.
    std::vector<CsrWrite> csrWrites;
    std::vector<MemAccess> mem;

    // Inputs from outside the instruction stream, as the step saw them.
    // `irq` holds the lines devices drive, in mip's bit positions: MEIP, MSIP,
    // MTIP, the interrupt controller's SEIP (not the software bit) and
    // LCOFIP, which a counter overflow raises.
    u64 irq = 0;
    u64 time = 0;
    std::vector<DeviceAccess> io;
};

// The mip bits a Commit's irq carries.
constexpr u64 COMMIT_IRQ_MASK = MIP_MEIP | MIP_MSIP | MIP_MTIP | MIP_SEIP | MIP_LCOFIP;

// Builds a Commit around each Hart::step: begin() before it, end() after.
// While it is between the two the hart records its accesses, and that is
// the only cost it adds; with no builder the hart records nothing.
class CommitBuilder {
public:
    explicit CommitBuilder(Hart &hart);
    void begin();
    // Fills `out` and returns true, or returns false for a step that only
    // waited in WFI and so has nothing to record.
    bool end(Commit &out);

private:
    Hart &hart;
    std::vector<u16> csrs;      // stored CSRs worth diffing
    std::vector<u64> csrBefore;
    u64 xBefore[NUM_REGS];
    u64 fBefore[NUM_REGS];
    u8 vBefore[NUM_REGS * VLEN_BYTES];
    u64 pc = 0;
    u64 priv = 0;
    bool virt = false;
    u64 timeBefore = 0;
    bool waitingBefore = false;
    u32 insn = 0;
    u8 insnLen = 0;
    u64 order = 0;
    Commit pending;
};

// Spike's --log-commits format, so a log from here diffs against one from
// spike, or from an RTL testbench that writes the same format:
//
//   core   0: 3 0x0000000080000000 (0x00000297) x5  0x0000000080000000
//
// with " c<addr>_<name> 0x..." for a CSR and " mem 0x<addr>[ 0x<data>]" for
// a load [store]. Spike logs nothing for a step that traps; this writes the
// trap on a line of its own, "core   0: exception|interrupt <cause>, epc
// 0x..., tval 0x...", which spike's -l log writes in a similar form.
void writeCommitLog(std::ostream &out, const Commit &commit);

// What a lockstep checker may read of the hart under test beyond its
// commits: whole register files and CSRs, which catch a write a commit's
// diff cannot show. An RTL testbench implements it over its own state.
struct ArchState {
    virtual ~ArchState() = default;
    virtual u64 pc() = 0;
    virtual u64 priv() = 0;
    // H's V bit; a hart without H leaves it false.
    virtual bool virt() { return false; }
    virtual u64 x(unsigned reg) = 0;
    virtual u64 f(unsigned reg) = 0;
    // A vector register's VLEN bits, element 0's byte first.
    virtual void v(unsigned reg, u8 *out) = 0;
    // As an M-mode read returns it, or nullopt for a CSR the hart lacks.
    virtual std::optional<u64> csr(unsigned addr) = 0;
    virtual std::vector<u16> csrs() = 0;    // every CSR the hart has
    // RAM at a virtual address as the current mode translates it, with no
    // side effects; false where that is not RAM. Returns the physical
    // address in `paddr`.
    virtual bool readMemory(u64 vaddr, u8 *out, u64 len, u64 &paddr) = 0;
    // The same, translated as `mode` (and V) would, whatever the current
    // mode: what a step that has since trapped addressed. A hart that cannot
    // say reads as its current mode.
    virtual bool readMemoryIn(u64 vaddr, unsigned mode, bool v, u8 *out, u64 len, u64 &paddr) {
        (void)mode;
        (void)v;
        return readMemory(vaddr, out, len, paddr);
    }
};

struct HartState : ArchState {
    Hart &hart;
    explicit HartState(Hart &hart) : hart(hart) {}
    u64 pc() override { return hart.pc; }
    u64 priv() override { return hart.csrs.privilege; }
    bool virt() override { return hart.csrs.virt; }
    u64 x(unsigned reg) override { return hart.regs[reg]; }
    u64 f(unsigned reg) override { return hart.fregs[reg]; }
    void v(unsigned reg, u8 *out) override {
        std::memcpy(out, hart.vregs + reg * VLEN_BYTES, VLEN_BYTES);
    }
    std::optional<u64> csr(unsigned addr) override { return hart.csrs.debugRead(addr); }
    bool readMemory(u64 vaddr, u8 *out, u64 len, u64 &paddr) override {
        const auto p = hart.debugTranslate(vaddr);
        if (!p) return false;
        paddr = *p;
        return hart.debugRead(vaddr, out, len);
    }
    std::vector<u16> csrs() override {
        std::vector<u16> out;
        for (unsigned a = 0; a < CSR_REGS; ++a)
            if (hart.csrs.isImplemented(a)) out.push_back(static_cast<u16>(a));
        return out;
    }
};
