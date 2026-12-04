// Directed tests for what software must not be able to do: write an illegal
// value into a WARL field and have it stick, reach a CSR for an extension the
// hart lacks, or run a reserved encoding as its neighbor. The ISA suites
// mostly probe the legal side of each, so these pin down the other.

#include "rv64gc.h"

#include <cstdio>
#include <cstring>

constexpr u64 RAM_BASE = 0x80000000;
constexpr u64 RAM_SIZE = 0x1000;
constexpr u64 TRAP_VECTOR = RAM_BASE + 0x800;
constexpr u64 UNMAPPED = 0x1000;

static int failures = 0;

#define CHECK(cond)                                                          \
    do {                                                                     \
        if (!(cond)) {                                                       \
            std::fprintf(stderr, "%s:%d: CHECK(%s) failed\n", __FILE__,      \
                         __LINE__, #cond);                                   \
            ++failures;                                                      \
        }                                                                    \
    } while (0)

static bool readTraps(Csrs &csrs, unsigned addr) {
    try {
        csrs.read(addr);
    } catch (const Exception &e) {
        return e.code == EXCEPTION_ILLEGAL_INSTR;
    }
    return false;
}

static bool writeTraps(Csrs &csrs, unsigned addr) {
    try {
        csrs.write(addr, 0);
    } catch (const Exception &e) {
        return e.code == EXCEPTION_ILLEGAL_INSTR;
    }
    return false;
}

constexpr u32 rType(u32 funct7, u32 rs2, u32 rs1, u32 funct3, u32 rd, u32 opcode) {
    return (funct7 << 25) | (rs2 << 20) | (rs1 << 15) | (funct3 << 12) | (rd << 7) | opcode;
}
constexpr u32 iType(u32 imm, u32 rs1, u32 funct3, u32 rd, u32 opcode) {
    return (imm << 20) | (rs1 << 15) | (funct3 << 12) | (rd << 7) | opcode;
}

// A fresh M-mode hart about to run the `len`-byte instruction `raw` at
// RAM_BASE, stepped once. Returns whether it trapped as illegal, with the
// encoding in mtval.
static bool illegal(u32 raw, Hart &hart) {
    MemRegion ram(RAM_BASE, RAM_SIZE);
    std::memcpy(&ram.data[0], &raw, 4);
    hart.memory.addRegion(ram);
    hart.reset(RAM_BASE);
    hart.csrs.regs[MTVEC] = TRAP_VECTOR;
    hart.step();
    if (!hart.trapped) return false;
    const u32 expect = (raw & 3) == 3 ? raw : (raw & 0xffff);
    CHECK(hart.lastTrap.code == EXCEPTION_ILLEGAL_INSTR && hart.lastTrap.val == expect);
    return hart.lastTrap.code == EXCEPTION_ILLEGAL_INSTR;
}

static bool illegal(u32 raw) {
    Hart hart;
    return illegal(raw, hart);
}

static bool retires(u32 raw) {
    Hart hart;
    const bool trapped = illegal(raw, hart) || hart.trapped;
    return !trapped && hart.pc == RAM_BASE + ((raw & 3) == 3 ? 4 : 2);
}

static void mppIsWarl() {
    Csrs csrs;
    csrs.reset();
    csrs.write(MSTATUS, 1ull << MSTATUS_MPP_SHIFT);
    CHECK(((csrs.read(MSTATUS) >> MSTATUS_MPP_SHIFT) & MSTATUS_MPP_MASK) == PRIV_S);
    // 0b10 names no mode on this hart: the old MPP stays, the rest lands.
    csrs.write(MSTATUS, (2ull << MSTATUS_MPP_SHIFT) | MSTATUS_SUM);
    CHECK(((csrs.read(MSTATUS) >> MSTATUS_MPP_SHIFT) & MSTATUS_MPP_MASK) == PRIV_S);
    CHECK(csrs.read(MSTATUS) & MSTATUS_SUM);
}

static void tvecModeIsWarl() {
    for (unsigned addr : {MTVEC, STVEC}) {
        Csrs csrs;
        csrs.reset();
        csrs.write(addr, 0x1000 | 1);
        CHECK(csrs.read(addr) == (0x1000 | 1));
        csrs.write(addr, 0x2000 | 2);
        CHECK(csrs.read(addr) == (0x2000 | 1));
        csrs.write(addr, 0x3000);
        csrs.write(addr, 0x4000 | 3);
        CHECK(csrs.read(addr) == 0x4000);
    }
}

static void countersReachUserMode() {
    Csrs csrs;
    csrs.reset();
    csrs.write(MCOUNTEREN, ~0ull);
    csrs.write(SCOUNTEREN, ~0ull);
    CHECK(csrs.read(MCOUNTEREN) == 0xffffffff);
    CHECK(csrs.read(SCOUNTEREN) == 0xffffffff);

    // What Linux's vDSO does: rdtime in U-mode, once S-mode has set TM.
    csrs.privilege = PRIV_U;
    CHECK(!readTraps(csrs, TIME));
    CHECK(!readTraps(csrs, CYCLE));
    CHECK(!readTraps(csrs, INSTRET));
    csrs.privilege = PRIV_M;
    csrs.write(SCOUNTEREN, 0x5);
    csrs.privilege = PRIV_U;
    CHECK(readTraps(csrs, TIME));
    csrs.privilege = PRIV_S;
    CHECK(!readTraps(csrs, TIME));
    csrs.privilege = PRIV_M;
    csrs.write(MCOUNTEREN, 0x5);
    csrs.privilege = PRIV_S;
    CHECK(readTraps(csrs, TIME));
}

static void hpmCountersAreWritable() {
    Csrs csrs;
    csrs.reset();
    for (unsigned n = 3; n <= 31; ++n) {
        const u64 value = 0x0123456789abcdefull + n;
        CHECK(!readTraps(csrs, MHPMCOUNTER3 + n - 3));
        csrs.write(MHPMCOUNTER3 + n - 3, value);
        CHECK(csrs.read(MHPMCOUNTER3 + n - 3) == value);
        CHECK(csrs.read(HPMCOUNTER3 + n - 3) == value);
        CHECK(writeTraps(csrs, HPMCOUNTER3 + n - 3));  // a read-only address
    }
    // Below M, each opens with its own mcounteren bit, and below S with
    // scounteren's too.
    csrs.privilege = PRIV_S;
    CHECK(readTraps(csrs, HPMCOUNTER3));
    csrs.privilege = PRIV_M;
    csrs.write(MCOUNTEREN, 1u << 3);
    csrs.privilege = PRIV_S;
    CHECK(!readTraps(csrs, HPMCOUNTER3));
    CHECK(readTraps(csrs, HPMCOUNTER3 + 1));
    csrs.privilege = PRIV_U;
    CHECK(readTraps(csrs, HPMCOUNTER3));
    csrs.privilege = PRIV_M;
    csrs.write(SCOUNTEREN, 1u << 3);
    csrs.privilege = PRIV_U;
    CHECK(!readTraps(csrs, HPMCOUNTER3));
}

static void absentExtensionsHaveNoCsrs() {
    // seed, scountinhibit, siselect/sireg, scontext, srmcfg,
    // sctrctl, mtinst, mtval2, miselect, mseccfg, mnscratch, mnstatus,
    // hstateen0 (no H), and the PMP CSRs past the 16 entries there are:
    // pmpcfg1 (RV32's alone), pmpcfg4, pmpcfg14 and pmpaddr16 and 63.
    for (unsigned addr : {0x015u, 0x120u, 0x150u, 0x151u, 0x5a8u, 0x181u,
                          0x14eu, 0x34au, 0x34bu, 0x350u, 0x747u, 0x740u,
                          0x744u, 0x60cu, 0x3a1u, 0x3a4u, 0x3aeu, 0x3c0u, 0x3efu}) {
        Csrs csrs;
        csrs.reset();
        CHECK(readTraps(csrs, addr));
        CHECK(writeTraps(csrs, addr));
    }
}

static void maskedFields() {
    Csrs csrs;
    csrs.reset();
    csrs.write(MENVCFG, ~0ull);
    CHECK(csrs.read(MENVCFG) == (MENVCFG_STCE | MENVCFG_PBMTE | ENVCFG_FIOM
                                 | ENVCFG_CBIE_MASK | ENVCFG_CBCFE | ENVCFG_CBZE));
    csrs.write(SENVCFG, ~0ull);
    // Ssnpm's PMM (0b11, PMLEN 16) is senvcfg's alone; menvcfg has no Smnpm.
    CHECK(csrs.read(SENVCFG) == (ENVCFG_FIOM | ENVCFG_CBIE_MASK | ENVCFG_CBCFE | ENVCFG_CBZE
                                 | ENVCFG_PMM_MASK));
    // CBIE's reserved 0b10 is written as 0b00, whatever was there before.
    for (unsigned addr : {MENVCFG, SENVCFG}) {
        csrs.write(addr, 0b10ull << ENVCFG_CBIE_SHIFT);
        CHECK((csrs.read(addr) & ENVCFG_CBIE_MASK) == 0);
    }
    // Neither ECALL from M nor a reserved cause can be delegated.
    csrs.write(MEDELEG, ~0ull);
    CHECK(csrs.read(MEDELEG) == MEDELEG_DELEGATABLE);
    CHECK(!(csrs.read(MEDELEG) & (1ull << EXCEPTION_M_ECALL)));
    // Time is not a counter mcountinhibit can stop.
    csrs.write(MCOUNTINHIBIT, ~0ull);
    CHECK(csrs.read(MCOUNTINHIBIT) == 0xfffffffd);
}

static void sViewsFollowMideleg() {
    Csrs csrs;
    csrs.reset();
    csrs.write(MIE, MIP_SSIP | MIP_STIP | MIP_SEIP);
    csrs.write(MIP, MIP_SSIP | MIP_STIP);
    // Nothing delegated: sie and sip see nothing and change nothing.
    CHECK(csrs.read(SIE) == 0);
    CHECK(csrs.read(SIP) == 0);
    csrs.write(SIE, 0);
    csrs.write(SIP, 0);
    CHECK(csrs.read(MIE) == (MIP_SSIP | MIP_STIP | MIP_SEIP));
    CHECK(csrs.read(MIP) & MIP_SSIP);
    // The timer alone: only its bit shows.
    csrs.write(MIDELEG, MIP_STIP);
    CHECK(csrs.read(SIE) == MIP_STIP);
    CHECK(csrs.read(SIP) == MIP_STIP);
    csrs.write(MIDELEG, MIP_SSIP | MIP_STIP | MIP_SEIP);
    csrs.write(SIP, 0);
    CHECK(!(csrs.read(MIP) & MIP_SSIP));
}

static void miscMem() {
    CHECK(retires(0x0ff0000f));                    // fence iorw, iorw
    CHECK(retires(0x8330000f));                    // fence.tso
    CHECK(retires(0x0100000f));                    // pause
    CHECK(retires(0x0000100f));                    // fence.i
    // The CBO.* need rd = x0, and every other immediate is reserved.
    for (u32 cbo : {0u, 1u, 2u, 4u})
        CHECK(illegal(iType(cbo, 1, 0b010, 1, OPCODE_MISC_MEM)));
    for (u32 cbo : {3u, 5u, 8u, 0x800u})
        CHECK(illegal(iType(cbo, 1, 0b010, 0, OPCODE_MISC_MEM)));
    for (u32 funct3 = 0b011; funct3 <= 0b111; ++funct3)
        CHECK(illegal(iType(0, 0, funct3, 0, OPCODE_MISC_MEM)));
}

static void systemReservedFields() {
    // ECALL, EBREAK, MRET, SRET, WFI and WRS.NTO with rd or rs1 nonzero.
    for (u32 funct12 : {FUNCT12_ECALL, FUNCT12_EBREAK, FUNCT12_MRET, FUNCT12_SRET,
                        FUNCT12_WFI, FUNCT12_WRS_NTO}) {
        CHECK(illegal(iType(funct12, 0, 0, 1, OPCODE_SYSTEM)));
        CHECK(illegal(iType(funct12, 1, 0, 0, OPCODE_SYSTEM)));
    }
    CHECK(retires(rType(FUNCT7_SFENCE_VMA, 2, 1, 0, 0, OPCODE_SYSTEM)));
    CHECK(illegal(rType(FUNCT7_SFENCE_VMA, 0, 0, 0, 1, OPCODE_SYSTEM)));
    CHECK(illegal(rType(FUNCT7_SINVAL_VMA, 0, 0, 0, 1, OPCODE_SYSTEM)));
    CHECK(retires(rType(FUNCT7_SFENCE_W_INVAL_IR, 0, 0, 0, 0, OPCODE_SYSTEM)));
    CHECK(retires(rType(FUNCT7_SFENCE_W_INVAL_IR, 1, 0, 0, 0, OPCODE_SYSTEM)));
    CHECK(illegal(rType(FUNCT7_SFENCE_W_INVAL_IR, 2, 0, 0, 0, OPCODE_SYSTEM)));
    CHECK(illegal(rType(FUNCT7_SFENCE_W_INVAL_IR, 0, 1, 0, 0, OPCODE_SYSTEM)));
    CHECK(illegal(rType(FUNCT7_SFENCE_W_INVAL_IR, 0, 0, 0, 1, OPCODE_SYSTEM)));
}

static void bitOpsCheckFunct3() {
    CHECK(retires(rType(FUNCT7_BSET, 2, 1, FUNCT3_BSET, 3, OPCODE_OP)));
    CHECK(retires(rType(FUNCT7_BINV, 2, 1, FUNCT3_BINV, 3, OPCODE_OP)));
    for (u32 funct3 = 0; funct3 < 8; ++funct3) {
        if (funct3 == FUNCT3_BSET) continue;
        // Zbkx's XPERM4/XPERM8 sit at BSET's funct7 with funct3 010/100.
        CHECK(illegal(rType(FUNCT7_BSET, 2, 1, funct3, 3, OPCODE_OP)));
        CHECK(illegal(rType(FUNCT7_BINV, 2, 1, funct3, 3, OPCODE_OP)));
    }
}

static void reservedCompressed() {
    CHECK(illegal(0x4002));        // c.lwsp x0, 0(sp)
    CHECK(illegal(0x4006 | 0x10)); // c.lwsp x0, with an offset
    CHECK(illegal(0x6002));        // c.ldsp x0, 0(sp)
    CHECK(illegal(0x6101));        // c.addi16sp with a zero immediate
    CHECK(illegal(0x2001));        // c.addiw x0, 0
    CHECK(illegal(0x2005));        // c.addiw x0, 1
    CHECK(retires(0x2085));        // c.addiw x1, 1
    CHECK(retires(0x6141));        // c.addi16sp 16
}

static void faultingLrReservesNothing() {
    Hart hart;
    // lr.d x3, (x1) with x1 unmapped.
    const u32 lr = rType(0b0001000, 0, 1, 0b011, 3, OPCODE_AMO);
    MemRegion ram(RAM_BASE, RAM_SIZE);
    std::memcpy(&ram.data[0], &lr, 4);
    hart.memory.addRegion(ram);
    hart.reset(RAM_BASE);
    hart.csrs.regs[MTVEC] = TRAP_VECTOR;
    hart.regs[1] = UNMAPPED;
    hart.step();
    CHECK(hart.trapped && hart.lastTrap.code == EXCEPTION_LOAD_ACCESS);
    CHECK(!hart.reserveValid);
}

int main() {
    mppIsWarl();
    tvecModeIsWarl();
    countersReachUserMode();
    hpmCountersAreWritable();
    absentExtensionsHaveNoCsrs();
    maskedFields();
    sViewsFollowMideleg();
    miscMem();
    systemReservedFields();
    bitOpsCheckFunct3();
    reservedCompressed();
    faultingLrReservesNothing();
    if (failures) {
        std::fprintf(stderr, "legality: %d check(s) failed\n", failures);
        return 1;
    }
    std::printf("legality: all checks passed\n");
    return 0;
}
