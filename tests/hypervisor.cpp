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
        hart.memory.addRegion(RAM, 0x10000);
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
        r.hart.csrs.regs[HSTATUS] |= HSTATUS_VTVM;
        CHECK(r.run(VS, csrr(SATP)) == VIRTUAL);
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

int main() {
    csrAccess();
    trapRouting();
    returns();
    guestInstructions();
    counters();
    interrupts();
    if (failures) {
        std::fprintf(stderr, "hypervisor: %d check(s) failed\n", failures);
        return 1;
    }
    std::printf("hypervisor: all checks passed\n");
    return 0;
}
