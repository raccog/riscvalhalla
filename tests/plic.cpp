// Directed tests for the PLIC and the mip.MEIP/SEIP plumbing it drives. No
// ISA suite reaches an external interrupt controller, so its behavior and the
// SEIP read/write rules are pinned down here.

#include "plic.h"
#include "rv64gc.h"
#include "pmp_open.h"

#include <cstdio>
#include <cstring>
#include <memory>

constexpr u64 PLIC_BASE = 0x0c000000;
constexpr u64 RAM_BASE = 0x80000000;
constexpr u64 RAM_SIZE = 0x1000;
constexpr u64 TRAP_VECTOR = RAM_BASE + 0x800;
constexpr u32 NOP = 0x00000013;
constexpr u64 MSTATUS_SIE = 1ull << 1;

static int failures = 0;

#define CHECK(cond)                                                          \
    do {                                                                     \
        if (!(cond)) {                                                       \
            std::fprintf(stderr, "%s:%d: CHECK(%s) failed\n", __FILE__,      \
                         __LINE__, #cond);                                   \
            ++failures;                                                      \
        }                                                                    \
    } while (0)

static u32 rd(Plic &plic, u64 offset) {
    u64 value = 0;
    CHECK(plic.read(offset, 4, value));
    return static_cast<u32>(value);
}

static void wr(Plic &plic, u64 offset, u32 value) {
    CHECK(plic.write(offset, 4, value));
}

static u64 priorityReg(u32 id) { return PLIC_PRIORITY + 4 * id; }
static u64 enableReg(u32 ctx) { return PLIC_ENABLE + PLIC_ENABLE_STRIDE * ctx; }
static u64 thresholdReg(u32 ctx) {
    return PLIC_CONTEXT + PLIC_CONTEXT_STRIDE * ctx + PLIC_THRESHOLD;
}
static u64 claimReg(u32 ctx) { return PLIC_CONTEXT + PLIC_CONTEXT_STRIDE * ctx + PLIC_CLAIM; }

static void registers() {
    Plic plic;
    wr(plic, priorityReg(3), 0xff);
    CHECK(rd(plic, priorityReg(3)) == PLIC_PRIORITY_MASK);
    wr(plic, priorityReg(0), 5);
    CHECK(rd(plic, priorityReg(0)) == 0);  // source 0 does not exist

    wr(plic, enableReg(PLIC_CONTEXT_S), 0xffffffff);
    CHECK(rd(plic, enableReg(PLIC_CONTEXT_S)) == 0xfffffffe);
    CHECK(rd(plic, enableReg(PLIC_CONTEXT_M)) == 0);

    wr(plic, thresholdReg(PLIC_CONTEXT_M), 0x1f);
    CHECK(rd(plic, thresholdReg(PLIC_CONTEXT_M)) == PLIC_PRIORITY_MASK);

    // The pending word is read-only.
    wr(plic, PLIC_PENDING, 0xffffffff);
    CHECK(rd(plic, PLIC_PENDING) == 0);

    // Registers are 32-bit words: other widths and misaligned offsets fault.
    u64 value = 0;
    CHECK(!plic.read(claimReg(0), 1, value));
    CHECK(!plic.read(claimReg(0), 8, value));
    CHECK(!plic.write(priorityReg(1) + 2, 4, 1));

    // A context that does not exist, and reserved space, are inert.
    CHECK(rd(plic, thresholdReg(5)) == 0);
    CHECK(rd(plic, claimReg(5)) == 0);
    CHECK(rd(plic, 0x1fff000) == 0);
}

static void claimAndComplete() {
    Plic plic;
    plic.setLevel(3, true);
    plic.setLevel(5, true);
    wr(plic, priorityReg(3), 1);
    wr(plic, priorityReg(5), 2);
    wr(plic, enableReg(PLIC_CONTEXT_M), (1u << 3) | (1u << 5));

    CHECK(rd(plic, PLIC_PENDING) == ((1u << 3) | (1u << 5)));
    CHECK(plic.interruptPending(PLIC_CONTEXT_M));
    CHECK(!plic.interruptPending(PLIC_CONTEXT_S));

    // Highest priority first; each claim clears its pending bit.
    CHECK(rd(plic, claimReg(PLIC_CONTEXT_M)) == 5);
    CHECK(rd(plic, PLIC_PENDING) == (1u << 3));
    CHECK(rd(plic, claimReg(PLIC_CONTEXT_M)) == 3);
    CHECK(rd(plic, claimReg(PLIC_CONTEXT_M)) == 0);
    CHECK(!plic.interruptPending(PLIC_CONTEXT_M));

    // While claimed, a still-high line forwards nothing new.
    CHECK(rd(plic, PLIC_PENDING) == 0);

    // Completing from a context that does not enable the source is ignored.
    wr(plic, claimReg(PLIC_CONTEXT_S), 5);
    CHECK(rd(plic, PLIC_PENDING) == 0);

    // Completion re-arms the gateway, and the still-high line pends again.
    wr(plic, claimReg(PLIC_CONTEXT_M), 5);
    CHECK(rd(plic, PLIC_PENDING) == (1u << 5));

    // A line that drops before its claim takes its pending bit with it.
    plic.setLevel(5, false);
    CHECK(rd(plic, PLIC_PENDING) == 0);
    CHECK(rd(plic, claimReg(PLIC_CONTEXT_M)) == 0);
    wr(plic, claimReg(PLIC_CONTEXT_M), 3);
    plic.setLevel(3, false);
    CHECK(rd(plic, PLIC_PENDING) == 0);

    // Raising a line while its source is claimed pends nothing until the
    // completion.
    plic.setLevel(3, true);
    CHECK(rd(plic, claimReg(PLIC_CONTEXT_M)) == 3);
    plic.setLevel(3, false);
    plic.setLevel(3, true);
    CHECK(rd(plic, PLIC_PENDING) == 0);
    wr(plic, claimReg(PLIC_CONTEXT_M), 3);
    CHECK(rd(plic, PLIC_PENDING) == (1u << 3));

    bool threw = false;
    try {
        plic.setLevel(0, true);
    } catch (const std::out_of_range &) {
        threw = true;
    }
    CHECK(threw);
}

static void priorityAndThreshold() {
    Plic plic;
    plic.setLevel(2, true);
    plic.setLevel(7, true);
    plic.setLevel(9, true);
    wr(plic, enableReg(PLIC_CONTEXT_S), (1u << 2) | (1u << 7) | (1u << 9));

    // Priority 0 never interrupts.
    CHECK(!plic.interruptPending(PLIC_CONTEXT_S));
    CHECK(rd(plic, claimReg(PLIC_CONTEXT_S)) == 0);

    // Equal priorities go to the lowest ID.
    wr(plic, priorityReg(7), 3);
    wr(plic, priorityReg(9), 3);
    wr(plic, priorityReg(2), 1);
    CHECK(rd(plic, claimReg(PLIC_CONTEXT_S)) == 7);

    // The threshold masks priorities at or below it.
    wr(plic, thresholdReg(PLIC_CONTEXT_S), 3);
    CHECK(!plic.interruptPending(PLIC_CONTEXT_S));
    CHECK(rd(plic, claimReg(PLIC_CONTEXT_S)) == 0);
    wr(plic, thresholdReg(PLIC_CONTEXT_S), 2);
    CHECK(rd(plic, claimReg(PLIC_CONTEXT_S)) == 9);
    CHECK(rd(plic, claimReg(PLIC_CONTEXT_S)) == 0);  // source 2 is below it
}

// A hart in a page of NOPs, with the PLIC mapped and source 4 at priority 1.
static std::shared_ptr<Plic> makeHart(Hart &hart) {
    MemRegion ram(RAM_BASE, RAM_SIZE);
    for (u64 i = 0; i < RAM_SIZE; i += 4) std::memcpy(&ram.data[i], &NOP, 4);
    hart.memory.addRegion(ram);
    auto plic = std::make_shared<Plic>();
    hart.memory.addDevice(PLIC_BASE, PLIC_SIZE, plic);
    hart.reset(RAM_BASE);
    openPmp(hart);
    hart.store(PLIC_BASE + priorityReg(4), 4, 1);
    return plic;
}

static void contextOutputs() {
    Hart hart;
    auto plic = makeHart(hart);
    plic->setLevel(4, true);

    // Each context drives its own bit and nothing else.
    hart.store(PLIC_BASE + enableReg(PLIC_CONTEXT_M), 4, 1u << 4);
    hart.step();
    CHECK(hart.csrs.regs[MIP] & MIP_MEIP);
    CHECK(!hart.csrs.seipLine);

    hart.store(PLIC_BASE + enableReg(PLIC_CONTEXT_M), 4, 0);
    hart.store(PLIC_BASE + enableReg(PLIC_CONTEXT_S), 4, 1u << 4);
    hart.step();
    CHECK(!(hart.csrs.regs[MIP] & MIP_MEIP));
    CHECK(hart.csrs.seipLine);
    CHECK(hart.csrs.read(MIP) & MIP_SEIP);

    // Claiming drops the line to the hart from the next step on.
    CHECK(hart.load(PLIC_BASE + claimReg(PLIC_CONTEXT_S), 4) == 4);
    hart.step();
    CHECK(!hart.csrs.seipLine);

    // MEIP is read-only to a CSR write.
    hart.csrs.write(MIP, MIP_MEIP);
    CHECK(!(hart.csrs.regs[MIP] & MIP_MEIP));
}

static void seipReadWrite() {
    Csrs csrs;
    csrs.reset();
    // sip shows only delegated interrupts; hand S-mode all three, as OpenSBI
    // does.
    csrs.write(MIDELEG, MIP_SSIP | MIP_STIP | MIP_SEIP);

    // Software's bit alone.
    csrs.write(MIP, MIP_SEIP);
    CHECK(csrs.read(MIP) & MIP_SEIP);
    csrs.write(MIP, 0);

    // The line alone: visible to reads, absent from the software bit.
    csrs.seipLine = true;
    CHECK(csrs.read(MIP) & MIP_SEIP);
    CHECK(csrs.read(SIP) & MIP_SEIP);
    CHECK(!(csrs.regs[MIP] & MIP_SEIP));

    // A CSRRS of another bit must not latch the line into the software bit.
    csrs.bitset(MIP, MIP_SSIP);
    CHECK(csrs.regs[MIP] & MIP_SSIP);
    CHECK(!(csrs.regs[MIP] & MIP_SEIP));

    // A CSRRC of SEIP clears software's bit while the line keeps it visible.
    csrs.write(MIP, MIP_SEIP);
    csrs.bitclear(MIP, MIP_SEIP);
    CHECK(!(csrs.regs[MIP] & MIP_SEIP));
    CHECK(csrs.read(MIP) & MIP_SEIP);
    csrs.seipLine = false;
    CHECK(!(csrs.read(MIP) & MIP_SEIP));

    // Through sip only SSIP is writable.
    csrs.write(MIP, 0);
    csrs.write(SIP, MIP_SEIP | MIP_SSIP | (1ull << 5));
    CHECK(csrs.regs[MIP] == MIP_SSIP);
}

static void supervisorExternalInterrupt() {
    Hart hart;
    auto plic = makeHart(hart);
    hart.store(PLIC_BASE + enableReg(PLIC_CONTEXT_S), 4, 1u << 4);
    hart.csrs.regs[MIDELEG] = MIP_SEIP;
    hart.csrs.regs[MIE] = MIP_SEIP;
    hart.csrs.regs[STVEC] = TRAP_VECTOR;
    hart.csrs.regs[MSTATUS] |= MSTATUS_SIE;
    hart.csrs.privilege = PRIV_S;

    hart.step();
    CHECK(!hart.trapped);

    plic->setLevel(4, true);
    hart.step();
    CHECK(hart.trapped && hart.lastTrap.interrupt && hart.lastTrap.code == 9);
    CHECK(hart.pc == TRAP_VECTOR);
    CHECK(hart.csrs.privilege == PRIV_S);
    CHECK(hart.csrs.regs[SCAUSE] == ((1ull << 63) | 9));
}

int main() {
    registers();
    claimAndComplete();
    priorityAndThreshold();
    contextOutputs();
    seipReadWrite();
    supervisorExternalInterrupt();
    if (failures) {
        std::fprintf(stderr, "plic: %d check(s) failed\n", failures);
        return 1;
    }
    std::puts("plic: all checks passed");
    return 0;
}
