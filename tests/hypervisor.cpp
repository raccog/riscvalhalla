// Tests for the H extension: which CSRs VS- and VU-mode reach and how they
// trap (illegal or virtual), where traps from a guest go and what they
// record, SRET and MRET into and within a guest, the three levels of
// interrupts, and the instructions a guest may not run. riscv-arch-test and
// riscv-tests have no H tests; cosim against Spike checks the same rules on
// whatever a run reaches, and these make sure a run reaches them.

#include "rv64gc.h"
#include "pmp_open.h"

#include <cstdio>

static int failures = 0;

#define CHECK(cond)                                                          \
    do {                                                                     \
        if (!(cond)) {                                                       \
            std::fprintf(stderr, "%s:%d: CHECK(%s) failed\n", __FILE__,      \
                         __LINE__, #cond);                                   \
            ++failures;                                                      \
        }                                                                    \
    } while (0)

constexpr u64 RAM = 0x80000000;
constexpr u64 MTVEC_AT = RAM + 0x400;
constexpr u64 STVEC_AT = RAM + 0x800;
constexpr u64 VSTVEC_AT = RAM + 0xc00;

constexpr u32 A0 = 10, A1 = 11;
constexpr u64 ILLEGAL = EXCEPTION_ILLEGAL_INSTR;
constexpr u64 VIRTUAL = EXCEPTION_VIRTUAL_INSTR;
constexpr u64 RETIRED = ~0ull;

constexpr u32 ECALL = 0x00000073;
constexpr u32 EBREAK = 0x00100073;
constexpr u32 SRET = 0x10200073;
constexpr u32 MRET = 0x30200073;
constexpr u32 WFI = 0x10500073;
constexpr u32 SFENCE_VMA = 0x12000073;
constexpr u32 HFENCE_VVMA = 0x22000073;
constexpr u32 HFENCE_GVMA = 0x62000073;
constexpr u32 FSGNJ_D = 0x22000053;     // fsgnj.d f0, f0, f0

constexpr u32 csrr(unsigned csr) { return (csr << 20) | (2u << 12) | (A0 << 7) | OPCODE_SYSTEM; }
constexpr u32 csrw(unsigned csr) { return (csr << 20) | (A1 << 15) | (1u << 12) | OPCODE_SYSTEM; }

enum Mode { M, HS, U, VS, VU };

struct Rig {
    Hart hart;
    Rig() {
        hart.memory.addRegion(RAM, 0x20000);
        hart.reset(RAM);
        openPmp(hart);
        hart.csrs.regs[MTVEC] = MTVEC_AT;
        hart.csrs.regs[STVEC] = STVEC_AT;
        hart.csrs.regs[VSTVEC] = VSTVEC_AT;
    }
    void enter(Mode m) {
        hart.csrs.privilege = m == M ? PRIV_M : (m == HS || m == VS) ? PRIV_S : PRIV_U;
        hart.csrs.virt = m == VS || m == VU;
    }
    Mode mode() const {
        if (hart.csrs.privilege == PRIV_M) return M;
        if (hart.csrs.privilege == PRIV_S) return hart.csrs.virt ? VS : HS;
        return hart.csrs.virt ? VU : U;
    }
    // Runs `insn` at RAM in mode `m`; the trap's cause, or RETIRED.
    u64 run(Mode m, u32 insn) {
        hart.memory.write(RAM, 4, insn, Access::Store);
        hart.pc = RAM;
        hart.waiting = false;   // a WFI before may have left it waiting
        enter(m);
        hart.step();
        return hart.trapped ? hart.lastTrap.code : RETIRED;
    }
};

static void csrAccess() {
    // From VS, the supervisor CSRs are their VS stand-ins.
    {
        Rig r;
        r.hart.csrs.regs[VSSCRATCH] = 0x1234;
        r.hart.csrs.regs[SSCRATCH] = 0x5678;
        CHECK(r.run(VS, csrr(SSCRATCH)) == RETIRED);
        CHECK(r.hart.regs[A0] == 0x1234);
        r.hart.regs[A1] = 0xabcd;
        CHECK(r.run(VS, csrw(SSCRATCH)) == RETIRED);
        CHECK(r.hart.csrs.regs[VSSCRATCH] == 0xabcd);
        CHECK(r.hart.csrs.regs[SSCRATCH] == 0x5678);
        // And from HS they are not.
        CHECK(r.run(HS, csrr(SSCRATCH)) == RETIRED);
        CHECK(r.hart.regs[A0] == 0x5678);
    }
    // Hypervisor and VS CSRs: HS and M only; from VS and VU a virtual
    // instruction, from U illegal. M-level ones are illegal from a guest.
    for (unsigned csr : {HSTATUS, HGATP, VSSTATUS, VSATP, HVIP}) {
        Rig r;
        CHECK(r.run(HS, csrr(csr)) == RETIRED);
        CHECK(r.run(M, csrr(csr)) == RETIRED);
        CHECK(r.run(VS, csrr(csr)) == VIRTUAL);
        CHECK(r.run(VU, csrr(csr)) == VIRTUAL);
        CHECK(r.run(U, csrr(csr)) == ILLEGAL);
        CHECK(r.hart.lastTrap.val == csrr(csr));
    }
    {
        Rig r;
        CHECK(r.run(VS, csrr(MSTATUS)) == ILLEGAL);
        CHECK(r.run(VU, csrr(SSTATUS)) == VIRTUAL);
        CHECK(r.run(U, csrr(SSTATUS)) == ILLEGAL);
        // A write to a read-only CSR is illegal wherever it comes from.
        CHECK(r.run(VS, csrw(HGEIP)) == ILLEGAL);
    }
    // satp from VS is vsatp, which hstatus.VTVM traps.
    {
        Rig r;
        r.hart.csrs.regs[VSATP] = 0;
        r.hart.regs[A1] = (SATP_MODE_SV39 << SATP_MODE_SHIFT) | (5ull << SATP_ASID_SHIFT) | 0x80001;
        CHECK(r.run(VS, csrw(SATP)) == RETIRED);
        CHECK(r.hart.csrs.regs[VSATP] == r.hart.regs[A1]);
        CHECK(r.hart.csrs.regs[SATP] == 0);
        r.hart.csrs.regs[VSATP] = 0;    // or the next fetch translates
        r.hart.csrs.regs[HSTATUS] |= HSTATUS_VTVM;
        CHECK(r.run(VS, csrr(SATP)) == VIRTUAL);
    }
    // mstatus.TVM is HS-mode's alone: from VS and VU, hgatp (and from VU
    // satp) is a virtual-instruction exception whatever it says, since the
    // H spec decides that "assuming mstatus.TVM=0".
    {
        Rig r;
        r.hart.csrs.regs[MSTATUS] |= MSTATUS_TVM;
        CHECK(r.run(HS, csrr(HGATP)) == ILLEGAL);
        CHECK(r.run(VS, csrr(HGATP)) == VIRTUAL);
        CHECK(r.run(VU, csrr(HGATP)) == VIRTUAL);
        CHECK(r.run(VU, csrr(SATP)) == VIRTUAL);
        CHECK(r.run(VS, csrr(SATP)) == RETIRED);
    }
    // sstatus from VS reads vsstatus.
    {
        Rig r;
        r.hart.csrs.regs[VSSTATUS] = MSTATUS_SIE | MSTATUS_SPP;
        CHECK(r.run(VS, csrr(SSTATUS)) == RETIRED);
        CHECK((r.hart.regs[A0] & (MSTATUS_SIE | MSTATUS_SPP)) == (MSTATUS_SIE | MSTATUS_SPP));
    }
}

static void trapRouting() {
    // VS's ECALL cannot be delegated to VS: it goes to HS, which learns
    // where the guest was.
    {
        Rig r;
        r.hart.csrs.write(MEDELEG, ~0ull);
        r.hart.csrs.write(HEDELEG, ~0ull);
        CHECK(!((r.hart.csrs.regs[HEDELEG] >> EXCEPTION_VS_ECALL) & 1));
        CHECK(r.run(VS, ECALL) == EXCEPTION_VS_ECALL);
        CHECK(r.mode() == HS);
        CHECK(r.hart.pc == STVEC_AT);
        CHECK(r.hart.csrs.regs[SCAUSE] == EXCEPTION_VS_ECALL);
        CHECK(r.hart.csrs.regs[SEPC] == RAM);
        CHECK(r.hart.csrs.regs[HSTATUS] & HSTATUS_SPV);
        CHECK(r.hart.csrs.regs[HSTATUS] & HSTATUS_SPVP);
        CHECK(r.hart.csrs.regs[MSTATUS] & MSTATUS_SPP);
    }
    // VU's ECALL, delegated twice, stays in the guest.
    {
        Rig r;
        r.hart.csrs.write(MEDELEG, ~0ull);
        r.hart.csrs.write(HEDELEG, ~0ull);
        r.hart.csrs.regs[VSSTATUS] = MSTATUS_SPP | MSTATUS_SIE;
        CHECK(r.run(VU, ECALL) == EXCEPTION_U_ECALL);
        CHECK(r.mode() == VS);
        CHECK(r.hart.pc == VSTVEC_AT);
        CHECK(r.hart.csrs.regs[VSCAUSE] == EXCEPTION_U_ECALL);
        CHECK(r.hart.csrs.regs[VSEPC] == RAM);
        CHECK(!(r.hart.csrs.regs[VSSTATUS] & MSTATUS_SPP));
        CHECK(r.hart.csrs.regs[VSSTATUS] & MSTATUS_SPIE);
        CHECK(!(r.hart.csrs.regs[VSSTATUS] & MSTATUS_SIE));
        CHECK(r.hart.csrs.regs[SCAUSE] == 0);
    }
    // Delegated by medeleg alone, it goes to HS.
    {
        Rig r;
        r.hart.csrs.write(MEDELEG, 1ull << EXCEPTION_U_ECALL);
        CHECK(r.run(VU, ECALL) == EXCEPTION_U_ECALL);
        CHECK(r.mode() == HS);
        CHECK(r.hart.csrs.regs[HSTATUS] & HSTATUS_SPV);
        CHECK(!(r.hart.csrs.regs[HSTATUS] & HSTATUS_SPVP));
    }
    // Not delegated: M, with MPV.
    {
        Rig r;
        CHECK(r.run(VS, ECALL) == EXCEPTION_VS_ECALL);
        CHECK(r.mode() == M);
        CHECK(r.hart.pc == MTVEC_AT);
        CHECK(r.hart.csrs.regs[MSTATUS] & MSTATUS_MPV);
        CHECK(((r.hart.csrs.regs[MSTATUS] >> MSTATUS_MPP_SHIFT) & MSTATUS_MPP_MASK) == PRIV_S);
        CHECK(r.hart.csrs.regs[MCAUSE] == EXCEPTION_VS_ECALL);
    }
    // An EBREAK's tval is a guest virtual address, which GVA says.
    {
        Rig r;
        r.hart.csrs.write(MEDELEG, 1ull << EXCEPTION_BREAKPOINT);
        CHECK(r.run(VS, EBREAK) == EXCEPTION_BREAKPOINT);
        CHECK(r.hart.csrs.regs[STVAL] == RAM);
        CHECK(r.hart.csrs.regs[HSTATUS] & HSTATUS_GVA);
        CHECK(r.run(HS, EBREAK) == EXCEPTION_BREAKPOINT);
        CHECK(!(r.hart.csrs.regs[HSTATUS] & HSTATUS_GVA));
        CHECK(!(r.hart.csrs.regs[HSTATUS] & HSTATUS_SPV));
        // A trap from V = 0 leaves SPVP as it was.
        CHECK(r.hart.csrs.regs[HSTATUS] & HSTATUS_SPVP);
    }
    {
        Rig r;
        CHECK(r.run(VU, EBREAK) == EXCEPTION_BREAKPOINT);
        CHECK(r.hart.csrs.regs[MSTATUS] & MSTATUS_GVA);
        CHECK(r.hart.csrs.regs[MSTATUS] & MSTATUS_MPV);
    }
}

static void returns() {
    // SRET from HS into VS by hstatus.SPV, which it clears.
    {
        Rig r;
        r.hart.csrs.regs[SEPC] = RAM + 0x100;
        r.hart.csrs.regs[MSTATUS] |= MSTATUS_SPP | MSTATUS_MPRV;
        r.hart.csrs.regs[HSTATUS] |= HSTATUS_SPV;
        CHECK(r.run(HS, SRET) == RETIRED);
        CHECK(r.mode() == VS);
        CHECK(r.hart.pc == RAM + 0x100);
        CHECK(!(r.hart.csrs.regs[HSTATUS] & HSTATUS_SPV));
        CHECK(!(r.hart.csrs.regs[MSTATUS] & MSTATUS_MPRV));
    }
    // SRET from VS goes by vsstatus and vsepc, and stays in the guest.
    {
        Rig r;
        r.hart.csrs.regs[VSEPC] = RAM + 0x200;
        r.hart.csrs.regs[SEPC] = RAM + 0x300;
        r.hart.csrs.regs[VSSTATUS] = MSTATUS_SPIE;
        r.hart.csrs.regs[MSTATUS] |= MSTATUS_SPP | MSTATUS_MPRV;
        CHECK(r.run(VS, SRET) == RETIRED);
        CHECK(r.mode() == VU);
        CHECK(r.hart.pc == RAM + 0x200);
        CHECK(r.hart.csrs.regs[VSSTATUS] & MSTATUS_SIE);
        CHECK(r.hart.csrs.regs[MSTATUS] & MSTATUS_SPP);
        CHECK(r.hart.csrs.regs[MSTATUS] & MSTATUS_MPRV);
    }
    // VTSR hands VS's SRET to HS; TSR does not reach it.
    {
        Rig r;
        r.hart.csrs.regs[MSTATUS] |= MSTATUS_TSR;
        r.hart.csrs.regs[VSEPC] = RAM;
        CHECK(r.run(VS, SRET) == RETIRED);
        CHECK(r.run(HS, SRET) == ILLEGAL);
        r.hart.csrs.regs[HSTATUS] |= HSTATUS_VTSR;
        CHECK(r.run(VS, SRET) == VIRTUAL);
        CHECK(r.run(VU, SRET) == VIRTUAL);
        CHECK(r.run(U, SRET) == ILLEGAL);
    }
    // MRET into a guest by MPV, for any MPP but M.
    {
        Rig r;
        r.hart.csrs.regs[MEPC] = RAM + 0x40;
        r.hart.csrs.regs[MSTATUS] |= MSTATUS_MPV;
        r.hart.csrs.regs[MSTATUS] &= ~(MSTATUS_MPP_MASK << MSTATUS_MPP_SHIFT);
        CHECK(r.run(M, MRET) == RETIRED);
        CHECK(r.mode() == VU);
        CHECK(!(r.hart.csrs.regs[MSTATUS] & MSTATUS_MPV));
        r.hart.csrs.regs[MSTATUS] |= MSTATUS_MPV | (MSTATUS_MPP_MASK << MSTATUS_MPP_SHIFT);
        CHECK(r.run(M, MRET) == RETIRED);
        CHECK(r.mode() == M);
        CHECK(r.run(VS, MRET) == ILLEGAL);
    }
}

static void guestInstructions() {
    Rig r;
    // WFI: VU's is virtual while TW is clear, and illegal under it.
    CHECK(r.run(VU, WFI) == VIRTUAL);
    CHECK(r.hart.lastTrap.val == WFI);
    CHECK(r.run(U, WFI) == ILLEGAL);
    CHECK(r.run(VS, WFI) == RETIRED);
    r.hart.csrs.regs[HSTATUS] |= HSTATUS_VTW;
    CHECK(r.run(VS, WFI) == VIRTUAL);
    r.hart.csrs.regs[MSTATUS] |= MSTATUS_TW;
    CHECK(r.run(VU, WFI) == ILLEGAL);
    CHECK(r.run(VS, WFI) == ILLEGAL);
    r.hart.csrs.regs[MSTATUS] &= ~MSTATUS_TW;
    r.hart.csrs.regs[HSTATUS] &= ~HSTATUS_VTW;

    // SFENCE.VMA: VTVM for VS, TVM for HS only.
    CHECK(r.run(VS, SFENCE_VMA) == RETIRED);
    CHECK(r.run(VU, SFENCE_VMA) == VIRTUAL);
    r.hart.csrs.regs[MSTATUS] |= MSTATUS_TVM;
    CHECK(r.run(VS, SFENCE_VMA) == RETIRED);
    CHECK(r.run(HS, SFENCE_VMA) == ILLEGAL);
    r.hart.csrs.regs[HSTATUS] |= HSTATUS_VTVM;
    CHECK(r.run(VS, SFENCE_VMA) == VIRTUAL);

    // The hypervisor fences: never in a guest; TVM keeps HFENCE.GVMA
    // from HS.
    CHECK(r.run(VS, HFENCE_VVMA) == VIRTUAL);
    CHECK(r.run(VU, HFENCE_GVMA) == VIRTUAL);
    CHECK(r.run(U, HFENCE_VVMA) == ILLEGAL);
    CHECK(r.run(HS, HFENCE_VVMA) == RETIRED);
    CHECK(r.run(HS, HFENCE_GVMA) == ILLEGAL);
    CHECK(r.run(M, HFENCE_GVMA) == RETIRED);

    // FP needs FS on in vsstatus too, and marks both Dirty.
    {
        Rig f;
        f.hart.csrs.regs[MSTATUS] |= MSTATUS_FS_INITIAL << MSTATUS_FS_SHIFT;
        f.hart.csrs.regs[VSSTATUS] = 0;
        CHECK(f.run(VS, FSGNJ_D) == ILLEGAL);
        f.hart.csrs.regs[VSSTATUS] = MSTATUS_FS_INITIAL << MSTATUS_FS_SHIFT;
        CHECK(f.run(VS, FSGNJ_D) == RETIRED);
        CHECK(((f.hart.csrs.regs[VSSTATUS] >> MSTATUS_FS_SHIFT) & MSTATUS_FS_MASK) == MSTATUS_FS_DIRTY);
        CHECK(((f.hart.csrs.regs[MSTATUS] >> MSTATUS_FS_SHIFT) & MSTATUS_FS_MASK) == MSTATUS_FS_DIRTY);
        CHECK(f.hart.csrs.regs[VSSTATUS] & MSTATUS_SD);
    }
}

static void counters() {
    Rig r;
    r.hart.csrs.regs[MCOUNTEREN] = 0;
    CHECK(r.run(VS, csrr(CYCLE)) == ILLEGAL);
    r.hart.csrs.regs[MCOUNTEREN] = ~0u;
    CHECK(r.run(VS, csrr(CYCLE)) == VIRTUAL);
    r.hart.csrs.regs[HCOUNTEREN] = 1;
    CHECK(r.run(VS, csrr(CYCLE)) == RETIRED);
    CHECK(r.run(VU, csrr(CYCLE)) == VIRTUAL);
    r.hart.csrs.regs[SCOUNTEREN] = 1;
    CHECK(r.run(VU, csrr(CYCLE)) == RETIRED);
    // A guest's time is offset by htimedelta.
    r.hart.csrs.regs[HCOUNTEREN] = r.hart.csrs.regs[SCOUNTEREN] = 1u << 1;
    r.hart.csrs.regs[HTIMEDELTA] = 1000;
    CHECK(r.run(HS, csrr(TIME)) == RETIRED);
    const u64 host = r.hart.regs[A0];
    CHECK(r.run(VS, csrr(TIME)) == RETIRED);
    CHECK(r.hart.regs[A0] >= host + 1000);
}

static void interrupts() {
    // A VS-level interrupt (hvip.VSSIP, hideleg'd) is taken in a guest
    // under vsstatus.SIE, arriving as an SSI, and never outside one.
    {
        Rig r;
        r.hart.csrs.write(HIDELEG, MIP_VS_MASK);
        r.hart.csrs.write(MIE, MIP_VSSIP);
        r.hart.csrs.write(HVIP, MIP_VSSIP);
        r.hart.memory.write(RAM, 4, 0x00000013, Access::Store);   // nop
        r.hart.pc = RAM;
        r.enter(VS);
        r.hart.step();
        CHECK(r.hart.pc == RAM + 4);      // SIE clear: not taken
        r.hart.csrs.regs[VSSTATUS] |= MSTATUS_SIE;
        r.hart.pc = RAM;
        r.hart.step();
        CHECK(r.mode() == VS);
        CHECK(r.hart.pc == VSTVEC_AT);
        CHECK(r.hart.csrs.regs[VSCAUSE] == ((1ull << 63) | 1));
        // From HS it waits, whatever sstatus.SIE holds.
        r.hart.csrs.regs[MSTATUS] |= MSTATUS_SIE;
        r.hart.pc = RAM;
        r.enter(HS);
        r.hart.step();
        CHECK(r.hart.pc == RAM + 4);
        // And from VU it is taken whatever vsstatus.SIE holds.
        r.hart.csrs.regs[VSSTATUS] &= ~MSTATUS_SIE;
        r.hart.pc = RAM;
        r.enter(VU);
        r.hart.step();
        CHECK(r.mode() == VS);
        CHECK(r.hart.pc == VSTVEC_AT);
    }
    // Not hideleg'd, it is HS's, which a guest cannot mask.
    {
        Rig r;
        r.hart.csrs.write(MIE, MIP_VSSIP);
        r.hart.csrs.write(HVIP, MIP_VSSIP);
        r.hart.memory.write(RAM, 4, 0x00000013, Access::Store);
        r.hart.pc = RAM;
        r.enter(VS);
        r.hart.step();
        CHECK(r.mode() == HS);
        CHECK(r.hart.pc == STVEC_AT);
        CHECK(r.hart.csrs.regs[SCAUSE] == ((1ull << 63) | 2));
        CHECK(r.hart.csrs.regs[HSTATUS] & HSTATUS_SPV);
    }
    // vsip and vsie are the VS bits shifted down by one, and only those
    // hideleg gives the guest.
    {
        Rig r;
        r.hart.csrs.write(MIE, MIP_VS_MASK);
        CHECK(r.hart.csrs.read(VSIE) == 0);
        r.hart.csrs.write(HIDELEG, MIP_VSSIP | MIP_VSTIP);
        CHECK(r.hart.csrs.read(VSIE) == (MIP_SSIP | MIP_STIP));
        r.hart.csrs.write(HVIP, MIP_VSSIP);
        CHECK(r.hart.csrs.read(VSIP) == MIP_SSIP);
        CHECK(r.hart.csrs.read(HIP) & MIP_VSSIP);
        CHECK(r.hart.csrs.read(MIP) & MIP_VSSIP);
        // From VS, sip is vsip.
        CHECK(r.run(VS, csrr(SIP)) == RETIRED);
        CHECK(r.hart.regs[A0] == MIP_SSIP);
    }
}


// Two-stage translation. The G-stage maps guest physical gigapage 0 onto
// RAM (gpa = spa - RAM) and leaves the rest unmapped; the VS-stage, when
// on, maps VA_PAGE to GPA_DATA through tables at guest physical 0x1000,
// 0x2000 and 0x3000.
constexpr u64 G_ROOT = RAM + 0x10000;       // 16 KiB, 16 KiB aligned
constexpr u64 GPA_DATA = 0x5000;
constexpr u64 VA_PAGE = 0x40000000;
constexpr u64 GLEAF = PTE_V | PTE_R | PTE_W | PTE_X | PTE_U | PTE_A | PTE_D;
constexpr u32 LD = 0x0005b503;              // ld a0, 0(a1)
constexpr u32 SD = 0x00c5b023;              // sd a2, 0(a1)

static void poke(Hart &hart, u64 addr, u64 value) { hart.memory.write(addr, 8, value, Access::Store); }
static u64 peek(Hart &hart, u64 addr) { return hart.memory.read(addr, 8, Access::Load); }
static u64 pte(u64 phys, u64 flags) { return ((phys >> 12) << 10) | flags; }

struct GuestRig : Rig {
    GuestRig(bool vsStage) {
        poke(hart, G_ROOT, pte(RAM, GLEAF));
        hart.csrs.regs[HGATP] = (HGATP_MODE_SV39X4 << SATP_MODE_SHIFT) | (1ull << HGATP_VMID_SHIFT)
                              | (G_ROOT >> 12);
        if (vsStage) {
            poke(hart, RAM + 0x1000 + 8 * 1, pte(0x2000, PTE_V));
            poke(hart, RAM + 0x2000, pte(0x3000, PTE_V));
            poke(hart, RAM + 0x3000, pte(GPA_DATA, PTE_V | PTE_R | PTE_W | PTE_A | PTE_D));
            // And the code page, so a fetch at 0 still works.
            poke(hart, RAM + 0x1000, pte(0x4000, PTE_V));
            poke(hart, RAM + 0x4000, pte(0x6000, PTE_V));
            poke(hart, RAM + 0x6000, pte(0, PTE_V | PTE_X | PTE_A));
            hart.csrs.regs[VSATP] = (SATP_MODE_SV39 << SATP_MODE_SHIFT) | 0x1;
        }
        poke(hart, RAM + GPA_DATA, 0x1122334455667788ull);
    }
    // Runs `insn` at guest virtual (and with vsatp Bare guest physical) 0.
    u64 runGuest(Mode m, u32 insn, u64 a1) {
        hart.memory.write(RAM, 4, insn, Access::Store);
        hart.regs[A1] = a1;
        hart.pc = 0;
        hart.waiting = false;
        enter(m);
        hart.step();
        return hart.trapped ? hart.lastTrap.code : RETIRED;
    }
};

static void gstage() {
    {
        GuestRig r(false);
        CHECK(r.runGuest(VS, LD, GPA_DATA) == RETIRED);
        CHECK(r.hart.regs[A0] == 0x1122334455667788ull);
        CHECK(r.hart.pc == 4);
        // Unmapped guest physical memory: a guest-page fault, with the
        // address halves split between stval and htval.
        r.hart.csrs.regs[MEDELEG] = 1ull << EXCEPTION_LOAD_GUEST_PAGE;
        CHECK(r.runGuest(VS, LD, 0x40000008) == EXCEPTION_LOAD_GUEST_PAGE);
        CHECK(r.mode() == HS);
        CHECK(r.hart.csrs.regs[STVAL] == 0x40000008);
        CHECK(r.hart.csrs.regs[HTVAL] == 0x40000008 >> 2);
        CHECK(r.hart.csrs.regs[HTINST] == 0);
        CHECK(r.hart.csrs.regs[HSTATUS] & HSTATUS_GVA);
        // Past the 41 bits Sv39x4 translates.
        CHECK(r.runGuest(VS, LD, 1ull << 41) == EXCEPTION_LOAD_GUEST_PAGE);
        // A store, and a fetch.
        CHECK(r.runGuest(VU, SD, 0x40000000) == EXCEPTION_STORE_GUEST_PAGE);
        CHECK(r.hart.csrs.regs[MCAUSE] == EXCEPTION_STORE_GUEST_PAGE);
        CHECK(r.hart.csrs.regs[MTVAL2] == 0x40000000 >> 2);
        CHECK(r.hart.csrs.regs[MSTATUS] & MSTATUS_GVA);
        r.hart.pc = 0x40000000;
        r.enter(VS);
        r.hart.step();
        CHECK(r.hart.lastTrap.code == EXCEPTION_INSTR_GUEST_PAGE);
        CHECK(r.hart.csrs.regs[MTVAL] == 0x40000000);
    }
    // Every G-stage leaf is a user page; one without U is a fault.
    {
        GuestRig r(false);
        poke(r.hart, G_ROOT, pte(RAM, GLEAF & ~PTE_U));
        CHECK(r.runGuest(VS, LD, GPA_DATA) == EXCEPTION_INSTR_GUEST_PAGE);
    }
    // No hardware A/D update in the G-stage either.
    {
        GuestRig r(false);
        poke(r.hart, G_ROOT, pte(RAM, GLEAF & ~PTE_D));
        CHECK(r.runGuest(VS, LD, GPA_DATA) == RETIRED);
        CHECK(r.runGuest(VS, SD, GPA_DATA) == EXCEPTION_STORE_GUEST_PAGE);
    }
    // MPRV with MPV makes M-mode's loads a guest's.
    {
        GuestRig r(false);
        r.hart.csrs.regs[MSTATUS] |= MSTATUS_MPRV | MSTATUS_MPV;
        r.hart.csrs.regs[MSTATUS] = (r.hart.csrs.regs[MSTATUS] & ~(MSTATUS_MPP_MASK << MSTATUS_MPP_SHIFT))
                                  | (PRIV_S << MSTATUS_MPP_SHIFT);
        r.hart.regs[A1] = GPA_DATA;
        CHECK(r.run(M, LD) == RETIRED);
        CHECK(r.hart.regs[A0] == 0x1122334455667788ull);
    }
}

static void vsStage() {
    {
        GuestRig r(true);
        CHECK(r.runGuest(VS, LD, VA_PAGE + 8) == RETIRED);
        CHECK(r.hart.regs[A0] == peek(r.hart, RAM + GPA_DATA + 8));
        CHECK(r.runGuest(VS, LD, VA_PAGE) == RETIRED);
        CHECK(r.hart.regs[A0] == 0x1122334455667788ull);
        // A VS-stage fault is an ordinary page fault, the guest's to take.
        r.hart.csrs.regs[MEDELEG] = MEDELEG_DELEGATABLE;
        r.hart.csrs.regs[HEDELEG] = HEDELEG_DELEGATABLE;
        CHECK(r.runGuest(VS, LD, VA_PAGE + 0x1000) == EXCEPTION_LOAD_PAGE);
        CHECK(r.mode() == VS);
        CHECK(r.hart.csrs.regs[VSTVAL] == VA_PAGE + 0x1000);
        // VU cannot reach a supervisor page.
        CHECK(r.runGuest(VU, LD, VA_PAGE) == EXCEPTION_INSTR_PAGE);
    }
    // A VS-stage page table in unmapped guest physical memory: a guest-page
    // fault of the access's type, naming the PTE, with htinst saying it was
    // the walk's.
    {
        GuestRig r(true);
        r.hart.csrs.regs[MEDELEG] = MEDELEG_DELEGATABLE;
        poke(r.hart, RAM + 0x1000 + 8 * 1, pte(0x40000000, PTE_V));
        CHECK(r.runGuest(VS, SD, VA_PAGE) == EXCEPTION_STORE_GUEST_PAGE);
        CHECK(r.mode() == HS);
        CHECK(r.hart.csrs.regs[STVAL] == VA_PAGE);
        CHECK(r.hart.csrs.regs[HTVAL] == 0x40000000 >> 2);
        CHECK(r.hart.csrs.regs[HTINST] == TINST_VS_PT_READ);
    }
    // vsstatus.SUM and MXR, not sstatus's, govern the VS-stage.
    {
        GuestRig r(true);
        poke(r.hart, RAM + 0x3000, pte(GPA_DATA, PTE_V | PTE_X | PTE_U | PTE_A));
        r.hart.csrs.regs[MSTATUS] |= MSTATUS_SUM;
        CHECK(r.runGuest(VS, LD, VA_PAGE) == EXCEPTION_LOAD_PAGE);
        r.hart.csrs.regs[VSSTATUS] |= MSTATUS_SUM;
        CHECK(r.runGuest(VS, LD, VA_PAGE) == EXCEPTION_LOAD_PAGE);
        r.hart.csrs.regs[VSSTATUS] |= MSTATUS_MXR;
        CHECK(r.runGuest(VS, LD, VA_PAGE) == RETIRED);
        r.hart.csrs.regs[VSSTATUS] &= ~MSTATUS_MXR;
        CHECK(r.runGuest(VS, LD, VA_PAGE) == EXCEPTION_LOAD_PAGE);
        // mstatus.MXR reaches the VS-stage too.
        r.hart.csrs.regs[MSTATUS] |= MSTATUS_MXR;
        CHECK(r.runGuest(VS, LD, VA_PAGE) == RETIRED);
    }
}

static void guestTlb() {
    // A cached translation goes stale until a fence: here a G-stage leaf
    // loses W, and only HFENCE.GVMA makes stores see it.
    GuestRig r(true);
    CHECK(r.runGuest(VS, SD, VA_PAGE) == RETIRED);
    poke(r.hart, G_ROOT, pte(RAM, GLEAF & ~PTE_W));
    r.hart.regs[12] = 5;
    CHECK(r.runGuest(VS, SD, VA_PAGE) == RETIRED);
    CHECK(peek(r.hart, RAM + GPA_DATA) == 5);
    // SFENCE.VMA in HS is not a guest's fence.
    CHECK(r.run(HS, 0x12058073) == RETIRED);    // sfence.vma a1, x0
    CHECK(r.runGuest(VS, SD, VA_PAGE) == RETIRED);
    CHECK(r.run(HS, HFENCE_GVMA) == RETIRED);
    CHECK(r.runGuest(VS, SD, VA_PAGE) == EXCEPTION_STORE_GUEST_PAGE);
    // A guest entry does not match outside the guest: HS at the same
    // address reaches physical VA_PAGE, which is no memory at all.
    r.hart.regs[A1] = VA_PAGE;
    CHECK(r.run(HS, LD) == EXCEPTION_LOAD_ACCESS);
    // Two address spaces at once: switching vsatp needs no fence.
    GuestRig t(true);
    poke(t.hart, RAM + 0x8000 + 8 * 1, pte(0x2000, PTE_V));     // a second root,
    poke(t.hart, RAM + 0x8000, pte(0x4000, PTE_V));             // same tables
    const u64 first = t.hart.csrs.regs[VSATP];
    const u64 second = (SATP_MODE_SV39 << SATP_MODE_SHIFT) | (1ull << SATP_ASID_SHIFT) | 0x8;
    CHECK(t.runGuest(VS, LD, VA_PAGE) == RETIRED);
    t.hart.csrs.regs[VSATP] = second;
    CHECK(t.runGuest(VS, LD, VA_PAGE) == RETIRED);
    // Unmapped under the second root, its cached entry goes stale until a
    // fence...
    poke(t.hart, RAM + 0x8000 + 8 * 1, 0);
    CHECK(t.runGuest(VS, LD, VA_PAGE) == RETIRED);
    CHECK(t.run(HS, HFENCE_VVMA) == RETIRED);
    CHECK(t.runGuest(VS, LD, VA_PAGE) == EXCEPTION_LOAD_PAGE);
    // ...and an entry the first root filled is never the second's.
    t.hart.csrs.regs[VSATP] = first;
    CHECK(t.runGuest(VS, LD, VA_PAGE) == RETIRED);
    t.hart.csrs.regs[VSATP] = second;
    CHECK(t.runGuest(VS, LD, VA_PAGE) == EXCEPTION_LOAD_PAGE);
}

static void guestPointerMasking() {
    // henvcfg.PMM masks VS's addresses, sign-extending under an Sv39
    // vsatp; senvcfg.PMM is VU's, not VS's.
    GuestRig r(true);
    r.hart.csrs.regs[SENVCFG] = ENVCFG_PMM_PMLEN16 << ENVCFG_PMM_SHIFT;
    CHECK(r.runGuest(VS, LD, VA_PAGE | (0xabcdull << 48)) == EXCEPTION_LOAD_PAGE);
    r.hart.csrs.regs[HENVCFG] = ENVCFG_PMM_PMLEN16 << ENVCFG_PMM_SHIFT;
    CHECK(r.runGuest(VS, LD, VA_PAGE | (0xabcdull << 48)) == RETIRED);
    CHECK(r.hart.regs[A0] == 0x1122334455667788ull);
}

constexpr u32 hlv(u32 f7, u32 rs2) { return (f7 << 25) | (rs2 << 20) | (A1 << 15) | (FUNCT3_MOP << 12) | (A0 << 7) | OPCODE_SYSTEM; }
constexpr u32 hsv(u32 f7) { return (f7 << 25) | (12u << 20) | (A1 << 15) | (FUNCT3_MOP << 12) | OPCODE_SYSTEM; }
constexpr u32 HLV_B = hlv(0b0110000, 0), HLV_BU = hlv(0b0110000, 1);
constexpr u32 HLV_H = hlv(0b0110010, 0), HLVX_HU = hlv(0b0110010, 3);
constexpr u32 HLV_W = hlv(0b0110100, 0), HLV_WU = hlv(0b0110100, 1), HLVX_WU = hlv(0b0110100, 3);
constexpr u32 HLV_D = hlv(0b0110110, 0);
constexpr u32 HSV_W = hsv(0b0110101), HSV_D = hsv(0b0110111);

static void hypervisorLoadsStores() {
    // From HS, through the guest's two stages at SPVP's privilege.
    {
        GuestRig r(true);
        r.hart.csrs.regs[HSTATUS] |= HSTATUS_SPVP;
        r.hart.regs[A1] = VA_PAGE;
        CHECK(r.run(HS, HLV_D) == RETIRED);
        CHECK(r.hart.regs[A0] == 0x1122334455667788ull);
        CHECK(r.run(HS, HLV_W) == RETIRED);
        CHECK(r.hart.regs[A0] == 0x55667788ull);
        poke(r.hart, RAM + GPA_DATA, 0x80);
        CHECK(r.run(HS, HLV_B) == RETIRED);
        CHECK(r.hart.regs[A0] == ~0x7full);
        CHECK(r.run(HS, HLV_BU) == RETIRED);
        CHECK(r.hart.regs[A0] == 0x80);
        r.hart.regs[12] = 0xfeedfacecafebeefull;
        CHECK(r.run(HS, HSV_D) == RETIRED);
        CHECK(peek(r.hart, RAM + GPA_DATA) == 0xfeedfacecafebeefull);
        CHECK(r.run(HS, HLV_WU) == RETIRED);
        CHECK(r.hart.regs[A0] == 0xcafebeefull);
        // HS's own translation is untouched.
        CHECK(r.mode() == HS);
        // SPVP = U cannot reach a supervisor page.
        r.hart.csrs.regs[HSTATUS] &= ~HSTATUS_SPVP;
        CHECK(r.run(HS, HLV_D) == EXCEPTION_LOAD_PAGE);
        CHECK(r.hart.csrs.regs[MTVAL] == VA_PAGE);
        CHECK(r.hart.csrs.regs[MSTATUS] & MSTATUS_GVA);
        CHECK(!(r.hart.csrs.regs[MSTATUS] & MSTATUS_MPV));
        // HLVX needs execute permission, not read: the data page has none.
        r.hart.csrs.regs[HSTATUS] |= HSTATUS_SPVP;
        CHECK(r.run(HS, HLVX_WU) == EXCEPTION_LOAD_PAGE);
        // The guest's code page (VA 0, gpa 0, which is RAM, where run()
        // puts the instruction) is execute-only: HLV cannot read it, HLVX
        // can.
        r.hart.regs[A1] = 0;
        CHECK(r.run(HS, HLV_W) == EXCEPTION_LOAD_PAGE);
        r.hart.regs[A1] = 0;
        CHECK(r.run(HS, HLVX_WU) == RETIRED);
        CHECK(r.hart.regs[A0] == HLVX_WU);
        // With vsatp Bare, through the G-stage alone.
        r.hart.regs[A1] = 0;
        r.hart.csrs.regs[VSATP] = 0;
        CHECK(r.run(HS, HLVX_WU) == RETIRED);
        CHECK(r.hart.regs[A0] == HLVX_WU);
        CHECK(r.run(HS, HLVX_HU) == RETIRED);
        CHECK(r.hart.regs[A0] == (HLVX_WU & 0xffff));
        // G-stage faults are guest-page faults, from HS too.
        r.hart.regs[A1] = 0x40000000;
        CHECK(r.run(HS, HSV_W) == EXCEPTION_STORE_GUEST_PAGE);
        CHECK(r.hart.csrs.regs[MTVAL2] == 0x40000000 >> 2);
    }
    // Where they may run: HS and M, U only with hstatus.HU, never a guest.
    {
        GuestRig r(false);
        r.hart.regs[A1] = GPA_DATA;
        CHECK(r.run(M, HLV_D) == RETIRED);
        CHECK(r.run(U, HLV_D) == ILLEGAL);
        r.hart.csrs.regs[HSTATUS] |= HSTATUS_HU;
        r.hart.regs[A1] = GPA_DATA;
        CHECK(r.run(U, HLV_D) == RETIRED);
        CHECK(r.hart.regs[A0] == 0x1122334455667788ull);
        CHECK(r.runGuest(VS, HLV_D, GPA_DATA) == VIRTUAL);
        CHECK(r.runGuest(VU, HLV_D, GPA_DATA) == VIRTUAL);
        // Reserved encodings are illegal, even in a guest.
        CHECK(r.runGuest(VS, hlv(0b0110110, 1), GPA_DATA) == ILLEGAL);   // HLV.DU
        CHECK(r.runGuest(VS, hlv(0b0110000, 3), GPA_DATA) == ILLEGAL);   // HLVX.BU
        CHECK(r.runGuest(VS, hsv(0b0110101) | (1u << 7), GPA_DATA) == ILLEGAL);
    }
}

int main() {
    csrAccess();
    trapRouting();
    returns();
    guestInstructions();
    counters();
    interrupts();
    gstage();
    vsStage();
    guestTlb();
    guestPointerMasking();
    hypervisorLoadsStores();
    if (failures) {
        std::fprintf(stderr, "hypervisor: %d check(s) failed\n", failures);
        return 1;
    }
    std::printf("hypervisor: all checks passed\n");
    return 0;
}
