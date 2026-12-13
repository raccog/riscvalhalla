// Directed tests for Zimt (memory tagging), Svatag/Smvatag (virtually indexed
// tag storage), Smnpm and Smmpm (S/M pointer masking).

#include "rv64gc.h"
#include "pmp_open.h"

#include <cstdio>
#include <cstring>
#include <set>

static int failures = 0;

#define CHECK(cond)                                                          \
    do {                                                                     \
        if (!(cond)) {                                                       \
            std::fprintf(stderr, "%s:%d: CHECK(%s) failed\n", __FILE__,      \
                         __LINE__, #cond);                                   \
            ++failures;                                                      \
        }                                                                    \
    } while (0)

constexpr u64 RAM = 0x80000000ull;
constexpr u64 RAM_SIZE = 0x40000ull;  // 256 KiB
constexpr u64 TRAP_VEC = RAM + 0x0800;

constexpr u64 PMLEN7  = ENVCFG_PMM_PMLEN7  << ENVCFG_PMM_SHIFT;
constexpr u64 PMLEN16 = ENVCFG_PMM_PMLEN16 << ENVCFG_PMM_SHIFT;
constexpr u64 MT_TAG4 = MT_MODE_TAG4 << ENVCFG_MT_MODE_SHIFT;
constexpr u64 MT_TAG7 = MT_MODE_TAG7 << ENVCFG_MT_MODE_SHIFT;

constexpr u32 X0 = 0, SP = 2, A0 = 10, A1 = 11, A2 = 12, A3 = 13, A4 = 14;

static u32 encR(u32 f7, u32 rs2, u32 rs1, u32 f3, u32 rd, u32 op) {
    return (f7 << 25) | (rs2 << 20) | (rs1 << 15) | (f3 << 12) | (rd << 7) | op;
}
static u32 encI(i32 imm, u32 rs1, u32 f3, u32 rd, u32 op) {
    return ((static_cast<u32>(imm) & 0xfff) << 20) | (rs1 << 15) | (f3 << 12) | (rd << 7) | op;
}
static u32 encS(i32 imm, u32 rs2, u32 rs1, u32 f3, u32 op) {
    const u32 u = static_cast<u32>(imm);
    return (((u >> 5) & 0x7f) << 25) | (rs2 << 20) | (rs1 << 15) | (f3 << 12) | ((u & 0x1f) << 7) | op;
}

static u32 insnGentag(u32 rd) {
    return encR(FUNCT7_MOP_RR_1, 0, 0, FUNCT3_MOP, rd, OPCODE_SYSTEM);
}
static u32 insnAddtag(u32 rd, u32 rs1, u32 imm4) {
    return encR(FUNCT7_MOP_RR_1, imm4 & 0xf, rs1, FUNCT3_MOP, rd, OPCODE_SYSTEM);
}
static u32 insnSettag(u32 rs1, u32 countMinus1) {
    return encR(FUNCT7_MOP_RR_0, countMinus1 & 0xf, rs1, FUNCT3_MOP, 0, OPCODE_SYSTEM);
}
static u32 insnChecktag(u32 rs1, u32 countMinus1) {
    return encR(FUNCT7_MOP_RR_1, countMinus1 & 0xf, rs1, FUNCT3_MOP, 0, OPCODE_SYSTEM);
}
static u32 insnLd(u32 rd, u32 rs1, i32 imm = 0) {
    return encI(imm, rs1, FUNCT3_LD, rd, OPCODE_LOAD);
}
static u32 insnSd(u32 rs2, u32 rs1, i32 imm = 0) {
    return encS(imm, rs2, rs1, FUNCT3_SD, OPCODE_STORE);
}
static u32 insnFld(u32 rd, u32 rs1, i32 imm = 0) {
    return encI(imm, rs1, FUNCT3_FLD, rd, OPCODE_LOAD_FP);
}
static u32 insnFsd(u32 rs2, u32 rs1, i32 imm = 0) {
    return encS(imm, rs2, rs1, FUNCT3_FSD, OPCODE_STORE_FP);
}
static u32 insnAmo(u32 f5, u32 rd, u32 rs1, u32 rs2) {
    return (f5 << 27) | (rs2 << 20) | (rs1 << 15) | (FUNCT3_AMO_64 << 12) | (rd << 7) | OPCODE_AMO;
}
static u32 insnHlvD(u32 rd, u32 rs1) {
    return encR(0b0110110, 0, rs1, FUNCT3_MOP, rd, OPCODE_SYSTEM);
}
static u32 insnHlvxWu(u32 rd, u32 rs1) {
    return encR(0b0110100, 3, rs1, FUNCT3_MOP, rd, OPCODE_SYSTEM);
}
static u32 insnHsvD(u32 rs2, u32 rs1) {
    return encR(0b0110111, rs2, rs1, FUNCT3_MOP, 0, OPCODE_SYSTEM);
}
static u32 insnCboZero(u32 rs1) {
    return encI(FUNCT12_CBO_ZERO, rs1, FUNCT3_CBO, 0, OPCODE_MISC_MEM);
}
static u32 insnCbo(u32 funct12, u32 rs1) {
    return encI(static_cast<i32>(funct12), rs1, FUNCT3_CBO, 0, OPCODE_MISC_MEM);
}
static u32 insnVle64(u32 vd, u32 rs1) {
    // unit-stride unmasked e64: nf=0, mew=0, mop=0, vm=1, lumop=0, width=111
    return (1u << 25) | (rs1 << 15) | (VWIDTH_64 << 12) | (vd << 7) | OPCODE_LOAD_FP;
}
static u32 insnVle8Masked(u32 vd, u32 rs1) {
    // unit-stride masked e8: nf=0, mew=0, mop=0, vm=0, lumop=0, width=000
    return (rs1 << 15) | (VWIDTH_8 << 12) | (vd << 7) | OPCODE_LOAD_FP;
}
static u32 insnVlse64(u32 vd, u32 rs1, u32 rs2) {
    // strided unmasked e64: nf=0, mew=0, mop=10, vm=1, width=111
    return (0b10u << 26) | (1u << 25) | (rs2 << 20) | (rs1 << 15) | (VWIDTH_64 << 12) | (vd << 7) | OPCODE_LOAD_FP;
}
static u32 insnVle8ff(u32 vd, u32 rs1) {
    // fault-only-first unmasked e8: vm=1, lumop=0x10, width=000
    return (1u << 25) | (0x10u << 20) | (rs1 << 15) | (VWIDTH_8 << 12) | (vd << 7) | OPCODE_LOAD_FP;
}
static u32 insnVse64(u32 vs3, u32 rs1) {
    return (1u << 25) | (rs1 << 15) | (VWIDTH_64 << 12) | (vs3 << 7) | OPCODE_STORE_FP;
}
static u16 insnCLdsp(u32 rd, u32 offset) {
    // C.LDSP: funct3=011, op=10, offset[5] at bit 12, [4:3] at 6:5, [8:6] at 4:2
    return static_cast<u16>((0b011u << 13) | (((offset >> 5) & 1) << 12) | (rd << 7)
                            | (((offset >> 3) & 3) << 5) | (((offset >> 6) & 7) << 2) | 0b10u);
}

static void poke(Hart &h, u64 addr, u64 val) { h.memory.write(addr, 8, val, Access::Store); }
static void poke32(Hart &h, u64 addr, u32 val) { h.memory.write(addr, 4, val, Access::Store); }
static void poke16(Hart &h, u64 addr, u16 val) { h.memory.write(addr, 2, val, Access::Store); }
static void poke8(Hart &h, u64 addr, u8 val) { h.memory.write(addr, 1, val, Access::Store); }
static u64 peek(Hart &h, u64 addr) { return h.memory.read(addr, 8, Access::Load); }
static u8 peek8(Hart &h, u64 addr) { return static_cast<u8>(h.memory.read(addr, 1, Access::Load)); }

static u64 ptePtr(u64 phys) { return ((phys >> 12) << 10) | PTE_V; }
static u64 pteLeaf(u64 phys, u64 flags) { return ((phys >> 12) << 10) | PTE_V | PTE_A | PTE_D | flags; }

static u64 csrFault(Csrs &csrs, unsigned addr, bool write = false, u64 val = 0) {
    try {
        if (write) csrs.write(addr, val);
        else csrs.read(addr);
    } catch (const Exception &e) {
        return e.code;
    }
    return ~0ull;
}

static u64 tagPtr4(u64 addr, u64 tag) { return (addr & ((1ull << 60) - 1)) | ((tag & 0xf) << 60); }
static u64 tagPtr7(u64 addr, u64 tag) { return (addr & ((1ull << 57) - 1)) | ((tag & 0x7f) << 57); }

// 1. CSR legality, WARL rules, alignment, Smstateen gating and VS aliasing.
static void testCsrs() {
    Csrs csrs;
    csrs.reset();

    // mseccfg: PMM + MT_MODE writable; reserved 0b01 keeps old value.
    CHECK(csrs.read(MSECCFG) == 0);
    csrs.write(MSECCFG, ~0ull);
    CHECK(csrs.read(MSECCFG) == MSECCFG_WRITABLE);
    csrs.write(MSECCFG, PMLEN7 | MT_TAG4);
    CHECK(csrs.read(MSECCFG) == (PMLEN7 | MT_TAG4));
    csrs.write(MSECCFG, (ENVCFG_PMM_RESERVED << ENVCFG_PMM_SHIFT) | (MT_MODE_RESERVED << ENVCFG_MT_MODE_SHIFT));
    CHECK(csrs.read(MSECCFG) == (PMLEN7 | MT_TAG4));

    // menvcfg / senvcfg / henvcfg MT_MODE WARL.
    for (unsigned csr : {MENVCFG, SENVCFG, HENVCFG}) {
        csrs.write(csr, PMLEN7 | MT_TAG4);
        CHECK((csrs.read(csr) & (ENVCFG_PMM_MASK | ENVCFG_MT_MODE_MASK)) == (PMLEN7 | MT_TAG4));
        csrs.write(csr, (MT_MODE_RESERVED << ENVCFG_MT_MODE_SHIFT) | PMLEN16);
        CHECK((csrs.read(csr) & (ENVCFG_PMM_MASK | ENVCFG_MT_MODE_MASK)) == (PMLEN16 | MT_TAG4));
        csrs.write(csr, PMLEN16 | MT_TAG7);
        CHECK((csrs.read(csr) & ENVCFG_MT_MODE_MASK) == MT_TAG7);
    }

    // hstatus.VUMT_MODE WARL and MTAG_I, mstatus.MTAG_I.
    csrs.write(HSTATUS, (MT_MODE_TAG4 << HSTATUS_VUMT_MODE_SHIFT) | HSTATUS_MTAG_I);
    CHECK((csrs.read(HSTATUS) & (HSTATUS_VUMT_MODE_MASK | HSTATUS_MTAG_I))
          == ((MT_MODE_TAG4 << HSTATUS_VUMT_MODE_SHIFT) | HSTATUS_MTAG_I));
    csrs.write(HSTATUS, MT_MODE_RESERVED << HSTATUS_VUMT_MODE_SHIFT);
    CHECK((csrs.read(HSTATUS) & HSTATUS_VUMT_MODE_MASK) == (MT_MODE_TAG4 << HSTATUS_VUMT_MODE_SHIFT));
    CHECK((csrs.read(HSTATUS) & HSTATUS_MTAG_I) == 0);

    csrs.write(MSTATUS, MSTATUS_MTAG_I);
    CHECK((csrs.read(MSTATUS) & MSTATUS_MTAG_I) == MSTATUS_MTAG_I);

    // VITT base CSRs are 4 KiB aligned (bits 11:0 read-only zero).
    for (unsigned csr : {MVITT, SVITTU, SVITTS, VSVITTU, VSVITTS}) {
        csrs.write(csr, 0x123456789abcdeffull);
        CHECK(csrs.read(csr) == 0x123456789abcd000ull);
    }

    // Exclusion mask CSRs: low 16 bits cannot be all-1s; high 64 bits all writable.
    for (unsigned csr0 : {MMTAGEXCLUDE0, MENVMTAGEXCLUDE0, SENVMTAGEXCLUDE0, HENVMTAGEXCLUDE0}) {
        csrs.write(csr0, ~0ull);
        const u64 v = csrs.read(csr0);
        CHECK((v & 0xffffull) != 0xffffull);
        CHECK((v >> 16) == (~0ull >> 16));
        csrs.write(csr0, 0xfffeull);
        CHECK(csrs.read(csr0) == 0xfffeull);
        csrs.write(csr0, 0);
        CHECK(csrs.read(csr0) == 0);
    }
    for (unsigned csr1 : {MMTAGEXCLUDE1, MENVMTAGEXCLUDE1, SENVMTAGEXCLUDE1, HENVMTAGEXCLUDE1}) {
        csrs.write(csr1, ~0ull);
        CHECK(csrs.read(csr1) == ~0ull);
        csrs.write(csr1, 0);
    }

    // medeleg / hedeleg accept EXCEPTION_SOFTWARE_CHECK (18).
    csrs.write(MEDELEG, 1ull << EXCEPTION_SOFTWARE_CHECK);
    CHECK(csrs.read(MEDELEG) == (1ull << EXCEPTION_SOFTWARE_CHECK));
    csrs.write(HEDELEG, 1ull << EXCEPTION_SOFTWARE_CHECK);
    CHECK(csrs.read(HEDELEG) == (1ull << EXCEPTION_SOFTWARE_CHECK));

    // Smstateen / Ssstateen gating via mstateen0.MT & hstateen0.MT.
    csrs.reset();
    csrs.privilege = PRIV_S;
    csrs.virt = false;
    for (unsigned csr : {SVITTU, SVITTS, VSVITTU, VSVITTS,
                         SENVMTAGEXCLUDE0, SENVMTAGEXCLUDE1,
                         HENVMTAGEXCLUDE0, HENVMTAGEXCLUDE1}) {
        CHECK(csrFault(csrs, csr) == EXCEPTION_ILLEGAL_INSTR);
    }
    // Machine-only CSRs trap from HS even with mstateen0.MT=1.
    csrs.privilege = PRIV_M;
    csrs.write(MSTATEEN0, STATEEN_SE | MSTATEEN0_MT);
    csrs.privilege = PRIV_S;
    for (unsigned csr : {MSECCFG, MVITT, MMTAGEXCLUDE0, MENVMTAGEXCLUDE0})
        CHECK(csrFault(csrs, csr) == EXCEPTION_ILLEGAL_INSTR);
    for (unsigned csr : {SVITTU, SVITTS, VSVITTU, VSVITTS,
                         SENVMTAGEXCLUDE0, SENVMTAGEXCLUDE1,
                         HENVMTAGEXCLUDE0, HENVMTAGEXCLUDE1}) {
        CHECK(csrFault(csrs, csr) == ~0ull);
    }

    // From VS-mode: hstateen0.MT=0 causes virtual instruction on svittu/svitts/senvmtagexclude*;
    // hstateen0.MT=1 opens them and aliases svittu/svitts to vsvittu/vsvitts.
    csrs.write(VSVITTU, 0x000010000000ull);
    csrs.write(VSVITTS, 0x000020000000ull);
    csrs.write(SVITTU, 0x000030000000ull);
    csrs.write(SVITTS, 0x000040000000ull);
    csrs.virt = true;
    for (unsigned csr : {SVITTU, SVITTS, SENVMTAGEXCLUDE0, SENVMTAGEXCLUDE1,
                         VSVITTU, VSVITTS, HENVMTAGEXCLUDE0, HENVMTAGEXCLUDE1}) {
        CHECK(csrFault(csrs, csr) == EXCEPTION_VIRTUAL_INSTR);
    }
    csrs.virt = false;
    csrs.write(HSTATEEN0, MSTATEEN0_MT);
    csrs.virt = true;
    CHECK(csrs.read(SVITTU) == 0x000010000000ull);
    CHECK(csrs.read(SVITTS) == 0x000020000000ull);
    csrs.write(SVITTU, 0x000050000000ull);
    CHECK(csrs.regs[VSVITTU] == 0x000050000000ull);
    CHECK(csrs.regs[SVITTU] == 0x000030000000ull);
    CHECK(csrFault(csrs, SENVMTAGEXCLUDE0, true, 0x1234) == ~0ull);
    CHECK(csrs.regs[SENVMTAGEXCLUDE0] == 0x1234);
    // If mstateen0.MT=0, VS sees illegal instruction (not virtual).
    csrs.privilege = PRIV_M;
    csrs.virt = false;
    csrs.write(MSTATEEN0, 0);
    csrs.privilege = PRIV_S;
    csrs.virt = true;
    CHECK(csrFault(csrs, SVITTU) == EXCEPTION_ILLEGAL_INSTR);
    CHECK(csrFault(csrs, HENVMTAGEXCLUDE0) == EXCEPTION_ILLEGAL_INSTR);
}

// 2. Disabled-mode behavior, gentag, exclusion masks, and addtag.
static void testGentagAndAddtag() {
    Hart h;
    h.memory.addRegion(RAM, RAM_SIZE);
    h.reset(RAM);
    openPmp(h);
    h.csrs.regs[MTVEC] = TRAP_VEC;

    // MT disabled: gentag -> 0 (Zimop), addtag -> copy rs1, settag/checktag -> no-op.
    h.regs[A0] = 0xdeadbeefull;
    h.regs[A1] = 0x123456789abcdef0ull;
    poke32(h, RAM + 0, insnGentag(A0));
    poke32(h, RAM + 4, insnAddtag(A2, A1, 5));
    poke32(h, RAM + 8, insnSettag(A1, 3));
    poke32(h, RAM + 12, insnChecktag(A1, 3));
    for (int i = 0; i < 4; ++i) {
        h.step();
        CHECK(!h.trapped);
    }
    CHECK(h.regs[A0] == 0);
    CHECK(h.regs[A2] == 0x123456789abcdef0ull);

    // MT_MODE set WITHOUT PMM enabled: still disabled!
    h.csrs.write(MSECCFG, MT_TAG4);
    h.pc = RAM;
    h.regs[A0] = 0xdeadbeefull;
    h.step();
    CHECK(!h.trapped && h.regs[A0] == 0);
    h.step();
    CHECK(!h.trapped && h.regs[A2] == 0x123456789abcdef0ull);

    // Enable M-mode 4-bit tagging (PMM=PMLEN7, MT_MODE=TAG4).
    h.csrs.write(MSECCFG, PMLEN7 | MT_TAG4);
    // Exclude everything except tag 11 (0xb). High bits [127:16] are ignored in 4-bit mode.
    h.csrs.write(MMTAGEXCLUDE0, ~0ull ^ (1ull << 11));
    h.csrs.write(MMTAGEXCLUDE1, ~0ull);
    for (int i = 0; i < 8; ++i) {
        h.pc = RAM;
        h.step();
        CHECK(!h.trapped);
        CHECK(h.regs[A0] == (11ull << 60));
    }

    // Clear exclusion mask: verify gentag produces multiple distinct 4-bit tags and clears low 60 bits.
    h.csrs.write(MMTAGEXCLUDE0, 0);
    std::set<u64> seen4;
    for (int i = 0; i < 64; ++i) {
        h.pc = RAM;
        h.step();
        CHECK((h.regs[A0] & ((1ull << 60) - 1)) == 0);
        seen4.insert(h.regs[A0] >> 60);
    }
    CHECK(seen4.size() >= 10);

    // addtag in 4-bit mode: wraps modulo 16 in [63:60], preserves [59:0].
    h.pc = RAM + 4;
    h.regs[A1] = tagPtr4(0x0000123456789abcull, 13);
    h.step();  // addtag A2, A1, 5 -> (13 + 5) & 15 = 2
    CHECK(!h.trapped);
    CHECK(h.regs[A2] == tagPtr4(0x0000123456789abcull, 2));

    // Enable M-mode 7-bit tagging (PMM=PMLEN7, MT_MODE=TAG7).
    h.csrs.write(MSECCFG, PMLEN7 | MT_TAG7);
    // Exclude all bits except tag 0 (WARL) and tag 99 (in excl1 bit 35).
    h.csrs.write(MMTAGEXCLUDE0, ~1ull);
    h.csrs.write(MMTAGEXCLUDE1, ~(1ull << (99 - 64)));
    std::set<u64> seen7;
    for (int i = 0; i < 64; ++i) {
        h.pc = RAM;
        h.step();
        CHECK((h.regs[A0] & ((1ull << 57) - 1)) == 0);
        const u64 t = h.regs[A0] >> 57;
        CHECK(t == 0 || t == 99);
        seen7.insert(t);
    }
    CHECK(seen7.count(0) && seen7.count(99));

    // addtag in 7-bit mode: wraps modulo 128 in [63:57], preserves [56:0].
    h.pc = RAM + 4;
    h.regs[A1] = tagPtr7(0x0000123456789abcull, 125);
    h.step();  // addtag A2, A1, 5 -> (125 + 5) & 127 = 2
    CHECK(!h.trapped);
    CHECK(h.regs[A2] == tagPtr7(0x0000123456789abcull, 2));

    // Non-Zimt MOP.RR encodings (e.g. MOP.RR.0 with rd != 0, or rs2[4] == 1) still zero rd.
    poke32(h, RAM + 16, encR(FUNCT7_MOP_RR_0, 0, A1, FUNCT3_MOP, A0, OPCODE_SYSTEM));
    poke32(h, RAM + 20, encR(FUNCT7_MOP_RR_1, 0x10, A1, FUNCT3_MOP, A0, OPCODE_SYSTEM));
    h.pc = RAM + 16;
    h.regs[A0] = 0x9999;
    h.step();
    CHECK(!h.trapped && h.regs[A0] == 0);
    h.regs[A0] = 0x9999;
    h.step();
    CHECK(!h.trapped && h.regs[A0] == 0);
}

// 3. M-mode (Smvatag + Smmpm): 4-bit and 7-bit settag, checktag, loads/stores,
//    sp exemption, cross-chunk, VITT protection, AMO, FP, Vector, CBO.ZERO.
static void testMModeBare() {
    Hart h;
    h.memory.addRegion(RAM, RAM_SIZE);
    h.reset(RAM);
    openPmp(h);
    h.csrs.regs[MTVEC] = TRAP_VEC;

    // Place VITT for 0x8000_0000 at 0x8002_0000:
    // For 4-bit tags (shift 5): mvitt = 0x8002_0000 - (0x8000_0000 >> 5) = 0x7c02_0000.
    constexpr u64 VITT_PHYS = RAM + 0x20000;
    constexpr u64 DATA = RAM + 0x10000;
    h.csrs.write(MVITT, VITT_PHYS - (RAM >> 5));
    h.csrs.write(MSECCFG, PMLEN16 | MT_TAG4);

    // settag 1 chunk (even chunk) with tag 0xa, and 1 chunk (odd chunk +16) with tag 0x5.
    poke32(h, RAM + 0, insnSettag(A0, 0));
    poke32(h, RAM + 4, insnSettag(A1, 0));
    poke32(h, RAM + 8, insnSd(A2, A0, 0));
    poke32(h, RAM + 12, insnLd(A3, A0, 0));
    h.regs[A0] = tagPtr4(DATA, 0xa);
    h.regs[A1] = tagPtr4(DATA + 16, 0x5);
    h.regs[A2] = 0x1122334455667788ull;
    h.step(); CHECK(!h.trapped);
    h.step(); CHECK(!h.trapped);
    // Verify packed nibble layout in VITT: even=low nibble (0xa), odd=high nibble (0x5).
    CHECK(peek8(h, VITT_PHYS + ((DATA - RAM) >> 5)) == 0x5a);

    // Matching store & load succeed.
    h.step(); CHECK(!h.trapped && peek(h, DATA) == 0x1122334455667788ull);
    h.step(); CHECK(!h.trapped && h.regs[A3] == 0x1122334455667788ull);

    // Mismatching store traps with Software Check (18), tval = 4, and leaves memory intact.
    h.pc = RAM + 8;
    h.regs[A0] = tagPtr4(DATA, 0x3);
    h.regs[A2] = 0xdeaddeaddeaddeadull;
    h.step();
    CHECK(h.trapped && h.lastTrap.code == EXCEPTION_SOFTWARE_CHECK && h.lastTrap.val == 4);
    CHECK(peek(h, DATA) == 0x1122334455667788ull);

    // Cross-chunk load spanning DATA+12 (tag 0xa) into DATA+16 (tag 0x5): must fail!
    h.pc = RAM + 12;
    h.regs[A0] = tagPtr4(DATA + 12, 0xa);
    h.step();
    CHECK(h.trapped && h.lastTrap.code == EXCEPTION_SOFTWARE_CHECK && h.lastTrap.val == 4);

    // sp (x2)-relative load/store is unchecked even with wrong tag!
    poke32(h, RAM + 16, insnLd(A3, SP, 0));
    poke16(h, RAM + 20, insnCLdsp(A4, 0));
    h.pc = RAM + 16;
    h.regs[SP] = tagPtr4(DATA, 0xf);  // wrong tag!
    h.regs[A3] = 0; h.regs[A4] = 0;
    h.step(); CHECK(!h.trapped && h.regs[A3] == 0x1122334455667788ull);
    h.step(); CHECK(!h.trapped && h.regs[A4] == 0x1122334455667788ull);

    // Regular load/store AND settag to VITT range raise Access Fault (even sp-relative!).
    poke32(h, RAM + 24, insnLd(A3, SP, 0));
    poke32(h, RAM + 28, insnSettag(A0, 0));
    h.pc = RAM + 24;
    h.regs[SP] = VITT_PHYS;
    h.step();
    CHECK(h.trapped && h.lastTrap.code == EXCEPTION_LOAD_ACCESS && h.lastTrap.val == VITT_PHYS);
    h.pc = RAM + 28;
    h.regs[A0] = tagPtr4(VITT_PHYS, 1);
    h.step();
    CHECK(h.trapped && h.lastTrap.code == EXCEPTION_STORE_ACCESS && h.lastTrap.val == VITT_PHYS);

    // AMOs (LR/SC/AMOADD), FP (FLD/FSD), Vector (VLE64/VSE64/VLE8FF) and CBO.ZERO check tags.
    h.csrs.regs[MSTATUS] |= (MSTATUS_FS_INITIAL << MSTATUS_FS_SHIFT)
                          | (MSTATUS_FS_INITIAL << MSTATUS_VS_SHIFT);
    // FP load with wrong tag traps; with right tag succeeds.
    poke32(h, RAM + 32, insnFld(1, A0, 0));
    poke32(h, RAM + 36, insnFsd(1, A0, 0));
    h.pc = RAM + 32;
    h.regs[A0] = tagPtr4(DATA, 0x1);
    h.step();
    CHECK(h.trapped && h.lastTrap.code == EXCEPTION_SOFTWARE_CHECK && h.lastTrap.val == 4);
    h.pc = RAM + 32;
    h.regs[A0] = tagPtr4(DATA, 0xa);
    h.step(); CHECK(!h.trapped && h.fregs[1] == 0x1122334455667788ull);

    // AMOADD with wrong tag traps and leaves memory untouched; right tag succeeds.
    poke32(h, RAM + 40, insnAmo(FUNCT5_ADD, A3, A0, A2));
    h.pc = RAM + 40;
    h.regs[A0] = tagPtr4(DATA, 0x2);
    h.regs[A2] = 1;
    h.step();
    CHECK(h.trapped && h.lastTrap.code == EXCEPTION_SOFTWARE_CHECK && h.lastTrap.val == 4);
    CHECK(peek(h, DATA) == 0x1122334455667788ull);
    h.pc = RAM + 40;
    h.regs[A0] = tagPtr4(DATA, 0xa);
    h.step();
    CHECK(!h.trapped && peek(h, DATA) == 0x1122334455667789ull);

    // SC with wrong tag traps even without a live reservation.
    poke32(h, RAM + 44, insnAmo(FUNCT5_SC, A3, A0, A2));
    h.pc = RAM + 44;
    h.regs[A0] = tagPtr4(DATA, 0x2);
    h.step();
    CHECK(h.trapped && h.lastTrap.code == EXCEPTION_SOFTWARE_CHECK && h.lastTrap.val == 4);

    // Vector VLE8FF across DATA (tag 0xa, 16 bytes) into DATA+16 (tag 0x5):
    // element 0..15 succeed, element 16 mismatches -> trims vl to 16 without trapping!
    h.csrs.regs[VTYPE] = 0;  // e8, m1
    h.csrs.regs[VL] = 16;
    h.csrs.regs[VSTART] = 0;
    // Wait: VLMAX for e8 m1 is 16 (VLEN=128). Use m2 so vl = 24!
    h.csrs.regs[VTYPE] = 1;  // e8, m2 (VLMAX=32)
    h.csrs.regs[VL] = 24;
    poke32(h, RAM + 48, insnVle8ff(2, A0));
    h.pc = RAM + 48;
    h.regs[A0] = tagPtr4(DATA, 0xa);
    h.step();
    CHECK(!h.trapped && h.csrs.regs[VL] == 16);

    // Vector VLE64 at DATA+16 with wrong tag traps.
    h.csrs.regs[VTYPE] = 3 << VTYPE_VSEW_SHIFT;  // e64, m1
    h.csrs.regs[VL] = 1;
    poke32(h, RAM + 52, insnVle64(4, A0));
    poke32(h, RAM + 56, insnVse64(4, A0));
    h.pc = RAM + 52;
    h.regs[A0] = tagPtr4(DATA + 16, 0xa);
    h.step();
    CHECK(h.trapped && h.lastTrap.code == EXCEPTION_SOFTWARE_CHECK && h.lastTrap.val == 4);

    // CBO.ZERO: 64 bytes = 4 chunks. Chunks 0..3 have tags {0xa, 0x5, 0, 0} -> mismatches!
    poke32(h, RAM + 60, insnCboZero(A0));
    h.pc = RAM + 60;
    h.regs[A0] = tagPtr4(DATA, 0xa);
    h.step();
    CHECK(h.trapped && h.lastTrap.code == EXCEPTION_SOFTWARE_CHECK && h.lastTrap.val == 4);
    CHECK(peek(h, DATA) == 0x1122334455667789ull);
    // Tag all 4 chunks with 0xa, then CBO.ZERO succeeds.
    poke32(h, RAM + 64, insnSettag(A0, 3));
    h.pc = RAM + 64;
    h.step(); CHECK(!h.trapped);
    h.pc = RAM + 60;
    h.step(); CHECK(!h.trapped && peek(h, DATA) == 0);

    // Switch to 7-bit tags (shift 4): mvitt = VITT_PHYS - (RAM >> 4).
    h.csrs.write(MVITT, VITT_PHYS - (RAM >> 4));
    h.csrs.write(MSECCFG, PMLEN7 | MT_TAG7);
    // Tag 16 chunks (countMinus1 = 15) with tag 0x5d.
    poke32(h, RAM + 68, insnSettag(A0, 15));
    poke32(h, RAM + 72, insnChecktag(A0, 15));
    h.pc = RAM + 68;
    h.regs[A0] = tagPtr7(DATA, 0x5d);
    h.step(); CHECK(!h.trapped);
    for (unsigned i = 0; i < 16; ++i)
        CHECK(peek8(h, VITT_PHYS + ((DATA - RAM) >> 4) + i) == 0x5d);
    h.step(); CHECK(!h.trapped);  // checktag 16 chunks passes!
    // Corrupt 16th chunk's tag -> checktag 16 chunks traps with Software Check!
    poke8(h, VITT_PHYS + ((DATA - RAM) >> 4) + 15, 0x5e);
    h.pc = RAM + 72;
    h.step();
    CHECK(h.trapped && h.lastTrap.code == EXCEPTION_SOFTWARE_CHECK && h.lastTrap.val == 4);
}

// 4. Sv39 U-mode & S-mode: PTE.MTAG rules (tagged-data page, tagcheck-exempt
//    code page, Rule 5 straddling code, Rule 6 straddling data, supervisor
//    access to U page, non-leaf/G-stage rejection, tag page fault, idempotency).
static void testSv39PagingRules() {
    Hart h;
    h.memory.addRegion(RAM, RAM_SIZE);
    h.reset(RAM);
    openPmp(h);
    h.csrs.regs[MTVEC] = TRAP_VEC;

    // Page table layout in RAM:
    // L2 root at RAM + 0x1000
    // L1 user (VPN2=0) at RAM + 0x2000, L0 user (VPN1=0) at RAM + 0x3000
    // L1 user VITT (VPN2=1, VA 0x40000000) at RAM + 0x4000, L0 at RAM + 0x5000
    // L1 sup (VPN2=0x100, VA 0xffffffc000000000) at RAM + 0x6000, L0 at RAM + 0x7000
    // L1 sup VITT (VPN2=0x180, VA 0xffffffe000000000 -> +8GiB = 0xffffffe200000000) at RAM + 0x8000, L0 at RAM + 0x9000
    constexpr u64 L2 = RAM + 0x1000;
    constexpr u64 L1_U = RAM + 0x2000, L0_U = RAM + 0x3000;
    constexpr u64 L1_UV = RAM + 0x4000, L0_UV = RAM + 0x5000;
    constexpr u64 L1_S = RAM + 0x6000, L0_S = RAM + 0x7000;
    constexpr u64 L1_SV = RAM + 0x8000, L0_SV = RAM + 0x9000;

    // Backing physical pages:
    constexpr u64 P_CODE_NORM   = RAM + 0x10000;  // U VA 0x0000 (normal code)
    constexpr u64 P_CODE_EXEMPT = RAM + 0x11000;  // U VA 0x1000 (exempt code: X=1, MTAG=1)
    constexpr u64 P_DATA_TAGGED = RAM + 0x12000;  // U VA 0x2000 (tagged data: R/W, MTAG=1)
    constexpr u64 P_DATA_NORMAL = RAM + 0x13000;  // U VA 0x3000 (normal data: R/W, MTAG=0)
    constexpr u64 P_DATA_EXEC   = RAM + 0x14000;  // U VA 0x4000 (R/W/X, MTAG=1 -> NOT tagged data!)
    constexpr u64 P_VITT_U0     = RAM + 0x15000;  // U VITT page 0 (for VA 0x0000..0x1ffff in 4-bit)
    constexpr u64 P_VITT_U1     = RAM + 0x16000;  // U VITT page 1 (RO to test store fault!)
    constexpr u64 P_S_CODE      = RAM + 0x17000;  // S VA 0xffffffc0_0000_0000
    constexpr u64 P_S_DATA      = RAM + 0x18000;  // S VA 0xffffffc0_0000_1000 (tagged S data)
    constexpr u64 P_VITT_S0     = RAM + 0x19000;  // S VITT page 0 (VA 0xffffffe2_0000_0000)

    constexpr u64 VA_CODE_NORM   = 0x0000ull;
    constexpr u64 VA_CODE_EXEMPT = 0x1000ull;
    constexpr u64 VA_DATA_TAGGED = 0x2000ull;
    constexpr u64 VA_DATA_NORMAL = 0x3000ull;
    constexpr u64 VA_DATA_EXEC   = 0x4000ull;
    constexpr u64 VA_UVITT_BASE  = 0x40000000ull;  // VPN2 = 1
    constexpr u64 VA_UVITT_ALT   = 0x5000ull;      // Alternate RO mapping of P_VITT_U0 outside VITT!
    constexpr u64 VA_S_CODE      = 0xffffffc000000000ull;
    constexpr u64 VA_S_DATA      = 0xffffffc000001000ull;
    constexpr u64 VA_SVITT_CSR   = 0xffffffe000000000ull;
    // S VITT start for 4-bit tags = 0xffffffe0_0000_0000 + (2^38 >> 5) = 0xffffffe2_0000_0000.
    // VPN2 of 0xffffffe2_0000_0000 is (0x180 + 8) = 0x188!
    constexpr u64 VA_SVITT_START = 0xffffffe200000000ull;

    poke(h, L2 + 0 * 8, ptePtr(L1_U));
    poke(h, L1_U + 0 * 8, ptePtr(L0_U));
    poke(h, L0_U + 0 * 8, pteLeaf(P_CODE_NORM, PTE_R | PTE_X | PTE_U));
    poke(h, L0_U + 1 * 8, pteLeaf(P_CODE_EXEMPT, PTE_R | PTE_X | PTE_U | PTE_MTAG));
    poke(h, L0_U + 2 * 8, pteLeaf(P_DATA_TAGGED, PTE_R | PTE_W | PTE_U | PTE_MTAG));
    poke(h, L0_U + 3 * 8, pteLeaf(P_DATA_NORMAL, PTE_R | PTE_W | PTE_U));
    poke(h, L0_U + 4 * 8, pteLeaf(P_DATA_EXEC, PTE_R | PTE_W | PTE_X | PTE_U | PTE_MTAG));
    poke(h, L0_U + 5 * 8, pteLeaf(P_VITT_U0, PTE_R | PTE_U));  // alternate RO view

    poke(h, L2 + 1 * 8, ptePtr(L1_UV));
    poke(h, L1_UV + 0 * 8, ptePtr(L0_UV));
    poke(h, L0_UV + 0 * 8, pteLeaf(P_VITT_U0, PTE_R | PTE_W | PTE_U));
    poke(h, L0_UV + 1 * 8, pteLeaf(P_VITT_U1, PTE_R | PTE_U));  // read-only second VITT page!

    poke(h, L2 + ((VA_S_CODE >> 30) & 0x1ff) * 8, ptePtr(L1_S));
    poke(h, L1_S + 0 * 8, ptePtr(L0_S));
    poke(h, L0_S + 0 * 8, pteLeaf(P_S_CODE, PTE_R | PTE_X));
    poke(h, L0_S + 1 * 8, pteLeaf(P_S_DATA, PTE_R | PTE_W | PTE_MTAG));

    poke(h, L2 + ((VA_SVITT_START >> 30) & 0x1ff) * 8, ptePtr(L1_SV));
    poke(h, L1_SV + 0 * 8, ptePtr(L0_SV));
    poke(h, L0_SV + 0 * 8, pteLeaf(P_VITT_S0, PTE_R | PTE_W));

    h.csrs.regs[SATP] = (SATP_MODE_SV39 << SATP_MODE_SHIFT) | (L2 >> 12);
    h.csrs.write(SVITTU, VA_UVITT_BASE);
    h.csrs.write(SVITTS, VA_SVITT_CSR);
    h.csrs.write(SENVCFG, PMLEN16 | MT_TAG4);
    h.csrs.write(MENVCFG, PMLEN16 | MT_TAG4 | MENVCFG_PBMTE);
    h.flushTlb();

    poke(h, P_DATA_TAGGED, 0xaaaa1111ull);
    poke(h, P_DATA_NORMAL, 0xbbbb2222ull);
    poke(h, P_DATA_EXEC,   0xcccc3333ull);
    poke(h, P_S_DATA,      0xdddd4444ull);

    // Put tag 0x7 on VA_DATA_TAGGED (0x2000) via U-mode settag!
    poke32(h, P_CODE_NORM + 0, insnSettag(A0, 0));
    poke32(h, P_CODE_NORM + 4, insnLd(A1, A0, 0));
    poke32(h, P_CODE_NORM + 8, insnChecktag(A0, 0));
    h.csrs.privilege = PRIV_U;
    h.pc = VA_CODE_NORM;
    h.regs[A0] = tagPtr4(VA_DATA_TAGGED, 7);
    h.step(); CHECK(!h.trapped);
    // Verify via alternate RO mapping outside VITT!
    h.pc = VA_CODE_NORM + 4;
    h.regs[A0] = VA_UVITT_ALT + (VA_DATA_TAGGED >> 5);
    h.step(); CHECK(!h.trapped && (h.regs[A1] & 0xf) == 7);

    // Direct load to VITT range itself raises Load Access Fault!
    h.pc = VA_CODE_NORM + 4;
    h.regs[A0] = VA_UVITT_BASE + (VA_DATA_TAGGED >> 5);
    h.step();
    CHECK(h.trapped && h.lastTrap.code == EXCEPTION_LOAD_ACCESS
          && h.lastTrap.val == VA_UVITT_BASE + (VA_DATA_TAGGED >> 5));

    // Normal code -> tagged data page: right tag passes, wrong tag traps.
    h.csrs.privilege = PRIV_U;
    h.pc = VA_CODE_NORM + 4;
    h.regs[A0] = tagPtr4(VA_DATA_TAGGED, 7);
    h.step(); CHECK(!h.trapped && h.regs[A1] == 0xaaaa1111ull);
    h.pc = VA_CODE_NORM + 4;
    h.regs[A0] = tagPtr4(VA_DATA_TAGGED, 8);
    h.step(); CHECK(h.trapped && h.lastTrap.code == EXCEPTION_SOFTWARE_CHECK && h.lastTrap.val == 4);

    // Normal code -> normal data page (MTAG=0): wrong tag succeeds (unchecked)!
    h.csrs.privilege = PRIV_U;
    h.pc = VA_CODE_NORM + 4;
    h.regs[A0] = tagPtr4(VA_DATA_NORMAL, 9);
    h.step(); CHECK(!h.trapped && h.regs[A1] == 0xbbbb2222ull);

    // Normal code -> executable page with MTAG=1 (X=1): NOT tagged-data page -> unchecked!
    h.pc = VA_CODE_NORM + 4;
    h.regs[A0] = tagPtr4(VA_DATA_EXEC, 9);
    h.step(); CHECK(!h.trapped && h.regs[A1] == 0xcccc3333ull);

    // Exempt code page (X=1, MTAG=1) -> tagged data page: unchecked!
    poke32(h, P_CODE_EXEMPT + 0, insnLd(A1, A0, 0));
    poke32(h, P_CODE_EXEMPT + 4, insnChecktag(A0, 0));
    h.pc = VA_CODE_EXEMPT;
    h.regs[A0] = tagPtr4(VA_DATA_TAGGED, 8);  // wrong tag!
    h.step(); CHECK(!h.trapped && h.regs[A1] == 0xaaaa1111ull);
    // checktag on exempt code page STILL checks!
    h.step(); CHECK(h.trapped && h.lastTrap.code == EXCEPTION_SOFTWARE_CHECK && h.lastTrap.val == 4);

    // Rule 5: 32-bit load straddling normal code page (0x0ffe) and exempt code page (0x1000)
    // is treated as normal code page -> MUST check!
    const u32 ldInsn = insnLd(A1, A0, 0);
    poke16(h, P_CODE_NORM + 0xffe, static_cast<u16>(ldInsn & 0xffff));
    poke16(h, P_CODE_EXEMPT + 0,   static_cast<u16>(ldInsn >> 16));
    h.csrs.privilege = PRIV_U;
    h.pc = VA_CODE_NORM + 0xffe;
    h.regs[A0] = tagPtr4(VA_DATA_TAGGED, 8);  // wrong tag
    h.step();
    CHECK(h.trapped && h.lastTrap.code == EXCEPTION_SOFTWARE_CHECK && h.lastTrap.val == 4);

    // Rule 6: 8-byte load straddling tagged-data page (0x2ffc) and normal data page (0x3000)
    // is checked as tagged-data page across BOTH pages!
    // Tag chunk 0x2ff0 with 0x7, leave chunk 0x3000 with tag 0x0 -> load at 0x2ffc with tag 7 MUST trap!
    h.csrs.privilege = PRIV_U;
    h.pc = VA_CODE_NORM + 0;
    h.regs[A0] = tagPtr4(VA_DATA_TAGGED + 0xff0, 7);
    h.step(); CHECK(!h.trapped);  // settag chunk 0x2ff0 = 7
    h.pc = VA_CODE_NORM + 4;
    h.regs[A0] = tagPtr4(VA_DATA_TAGGED + 0xffc, 7);
    h.step();
    CHECK(h.trapped && h.lastTrap.code == EXCEPTION_SOFTWARE_CHECK && h.lastTrap.val == 4);
    // Now tag chunk 0x3000 with 7 too -> straddling load succeeds!
    h.csrs.privilege = PRIV_U;
    h.pc = VA_CODE_NORM + 0;
    h.regs[A0] = tagPtr4(VA_DATA_NORMAL, 7);
    h.step(); CHECK(!h.trapped);
    h.pc = VA_CODE_NORM + 4;
    h.regs[A0] = tagPtr4(VA_DATA_TAGGED + 0xffc, 7);
    h.step(); CHECK(!h.trapped);

    // Page-crossing settag where 2nd VITT page is RO: raises Store Page Fault at 2nd VITT page
    // and leaves 1st VITT page untouched!
    // 4-bit tag: 1 VITT page (4096 bytes) covers 4096 * 32 = 0x20000 bytes of VA.
    // VA 0x1ff80 -> VITT offset 0xffc (4 bytes before end of page 0). 16 chunks = 8 bytes -> crosses into page 1!
    poke8(h, P_VITT_U0 + 0xffc, 0x33);
    h.pc = VA_CODE_NORM + 12;
    poke32(h, P_CODE_NORM + 12, insnSettag(A0, 15));
    h.regs[A0] = tagPtr4(0x1ff80ull, 0x9);
    h.step();
    CHECK(h.trapped && h.lastTrap.code == EXCEPTION_STORE_PAGE
          && h.lastTrap.val == VA_UVITT_BASE + 0x1000);
    CHECK(peek8(h, P_VITT_U0 + 0xffc) == 0x33);  // untouched!

    // Tag load page fault during a checked store raises LOAD page fault with tval = mc_tag_va!
    // Map VA 0x20000 (VPN0 = 32) as tagged-data page; its VITT byte is at VA_UVITT_BASE + 0x1000.
    // Make P_VITT_U1 unmapped (clear V) -> store to 0x20000 raises Load Page Fault at VA_UVITT_BASE + 0x1000!
    poke(h, L0_U + 32 * 8, pteLeaf(P_DATA_TAGGED, PTE_R | PTE_W | PTE_U | PTE_MTAG));
    poke(h, L0_UV + 1 * 8, 0);
    h.flushTlb();
    poke32(h, P_CODE_NORM + 16, insnSd(A1, A0, 0));
    h.csrs.privilege = PRIV_U;
    h.pc = VA_CODE_NORM + 16;
    h.regs[A0] = tagPtr4(0x20000ull, 5);
    h.step();
    CHECK(h.trapped && h.lastTrap.code == EXCEPTION_LOAD_PAGE
          && h.lastTrap.val == VA_UVITT_BASE + 0x1000);

    // S-mode Sv39 tagging + supervisor access to user page (SUM=1) is unchecked!
    poke32(h, P_S_CODE + 0, insnSettag(A0, 0));
    poke32(h, P_S_CODE + 4, insnLd(A1, A0, 0));
    h.csrs.privilege = PRIV_S;
    h.csrs.regs[MSTATUS] |= MSTATUS_SUM;
    h.pc = VA_S_CODE;
    h.regs[A0] = tagPtr4(VA_S_DATA, 0xc);
    h.step(); CHECK(!h.trapped);
    CHECK(peek8(h, P_VITT_S0 + (0x1000 >> 5)) == 0x0c);
    // S-mode load to tagged S data: matching tag succeeds, wrong tag traps.
    h.step(); CHECK(!h.trapped && h.regs[A1] == 0xdddd4444ull);
    h.pc = VA_S_CODE + 4;
    h.regs[A0] = tagPtr4(VA_S_DATA, 0x3);
    h.step(); CHECK(h.trapped && h.lastTrap.code == EXCEPTION_SOFTWARE_CHECK && h.lastTrap.val == 4);
    // S-mode access to tagged U page with SUM=1: unchecked!
    h.csrs.privilege = PRIV_S;
    h.pc = VA_S_CODE + 4;
    h.regs[A0] = tagPtr4(VA_DATA_TAGGED, 0x1);  // wrong tag, but U-page from S-mode!
    h.step(); CHECK(!h.trapped && h.regs[A1] == 0xaaaa1111ull);

    // Non-leaf PTE with PTE_MTAG set raises a page fault.
    poke(h, L2 + 0 * 8, ptePtr(L1_U) | PTE_MTAG);
    h.flushTlb();
    h.csrs.privilege = PRIV_U;
    h.pc = VA_CODE_NORM;
    h.step();
    CHECK(h.trapped && h.lastTrap.code == EXCEPTION_INSTR_PAGE);
}

// 5. MPRV (mstatus.MTAG_I) and Hypervisor (HLV*/HSV*, hstatus.VUMT_MODE,
//    hstatus.MTAG_I, hstatus.GVA, and depositing MTAG_I on nonzero tinst).
static void testMprvAndHypervisor() {
    Hart h;
    h.memory.addRegion(RAM, RAM_SIZE);
    h.reset(RAM);
    openPmp(h);
    h.csrs.regs[MTVEC] = TRAP_VEC;
    h.csrs.regs[STVEC] = TRAP_VEC + 0x100;
    h.csrs.write(MEDELEG, (1ull << EXCEPTION_SOFTWARE_CHECK)
                        | (1ull << EXCEPTION_LOAD_GUEST_PAGE));

    // Guest Bare VS/VU memory + VITT:
    // Use 4-bit tags: vsvittu maps RAM (0x8000_0000) -> VITT_U (RAM + 0x20000)
    //                 vsvitts maps RAM (0x8000_0000) -> VITT_S (RAM + 0x24000)
    constexpr u64 DATA = RAM + 0x10000;
    constexpr u64 VITT_U = RAM + 0x20000;
    constexpr u64 VITT_S = RAM + 0x24000;
    poke(h, DATA, 0x5555666677778888ull);
    // Tag DATA with 0x6 in VU VITT and 0x9 in VS VITT.
    poke8(h, VITT_U + ((DATA - RAM) >> 5), 0x06);
    poke8(h, VITT_S + ((DATA - RAM) >> 5), 0x09);

    h.csrs.write(VSVITTU, VITT_U - (RAM >> 5));
    h.csrs.write(VSVITTS, VITT_S - (RAM >> 5));
    h.csrs.write(SVITTU, VITT_U - (RAM >> 5));
    h.csrs.write(SENVCFG, PMLEN16 | MT_TAG4);
    h.csrs.write(HENVCFG, PMLEN16 | MT_TAG4);
    h.csrs.write(HSTATUS, HSTATUS_HU | (ENVCFG_PMM_PMLEN16 << HSTATUS_HUPMM_SHIFT)
                        | (MT_MODE_TAG4 << HSTATUS_VUMT_MODE_SHIFT));

    // --- MPRV from M-mode with MPP=U, MPV=0 ---
    poke32(h, RAM + 0, insnLd(A1, A0, 0));
    h.csrs.regs[MSTATUS] = MSTATUS_MPRV | (PRIV_U << MSTATUS_MPP_SHIFT);
    h.pc = RAM;
    h.regs[A0] = tagPtr4(DATA, 0x6);
    h.step(); CHECK(!h.trapped && h.regs[A1] == 0x5555666677778888ull);
    h.pc = RAM;
    h.regs[A0] = tagPtr4(DATA, 0x2);  // mismatch!
    h.step(); CHECK(h.trapped && h.lastTrap.code == EXCEPTION_SOFTWARE_CHECK && h.lastTrap.val == 4);
    // With mstatus.MTAG_I=1, MPRV access is unchecked!
    h.csrs.regs[MSTATUS] = MSTATUS_MPRV | (PRIV_U << MSTATUS_MPP_SHIFT) | MSTATUS_MTAG_I;
    h.pc = RAM;
    h.regs[A0] = tagPtr4(DATA, 0x2);
    h.step(); CHECK(!h.trapped && h.regs[A1] == 0x5555666677778888ull);
    h.csrs.regs[MSTATUS] = 0;

    // --- HLV/HSV from HS-mode targeting VS (SPVP=1) and VU (SPVP=0) ---
    poke32(h, RAM + 4, insnHlvD(A1, A0));
    poke32(h, RAM + 8, insnHsvD(A2, A0));
    poke32(h, RAM + 12, insnHlvxWu(A1, A0));
    h.csrs.privilege = PRIV_S;
    h.csrs.virt = false;

    // SPVP=1 (VS): tag 0x9 matches, 0x6 mismatches -> traps to HS with tval=4 and GVA=1!
    h.csrs.regs[HSTATUS] |= HSTATUS_SPVP;
    h.pc = RAM + 4;
    h.regs[A0] = tagPtr4(DATA, 0x9);
    h.step(); CHECK(!h.trapped && h.regs[A1] == 0x5555666677778888ull);
    h.pc = RAM + 4;
    h.regs[A0] = tagPtr4(DATA, 0x6);
    h.step();
    CHECK(h.trapped && h.lastTrap.code == EXCEPTION_SOFTWARE_CHECK && h.lastTrap.val == 4);
    CHECK((h.csrs.regs[HSTATUS] & HSTATUS_GVA) != 0);

    // hstatus.MTAG_I=1 suppresses HLV/HSV checks.
    h.csrs.regs[HSTATUS] |= HSTATUS_MTAG_I;
    h.pc = RAM + 4;
    h.regs[A0] = tagPtr4(DATA, 0x6);
    h.step(); CHECK(!h.trapped && h.regs[A1] == 0x5555666677778888ull);
    h.csrs.regs[HSTATUS] &= ~HSTATUS_MTAG_I;

    // HLVX is always unchecked (and unmasked).
    h.pc = RAM + 12;
    h.regs[A0] = DATA;
    h.step(); CHECK(!h.trapped && h.regs[A1] == 0x77778888ull);

    // SPVP=0 (VU) from HU-mode (U-mode with hstatus.HU=1): uses hstatus.VUMT_MODE & vsvittu!
    h.csrs.regs[HSTATUS] &= ~HSTATUS_SPVP;
    h.csrs.regs[SENVCFG] = 0;  // U's own senvcfg is off, proving HU HLV uses hstatus.VUMT_MODE!
    h.csrs.privilege = PRIV_U;
    h.pc = RAM + 4;
    h.regs[A0] = tagPtr4(DATA, 0x6);
    h.step(); CHECK(!h.trapped && h.regs[A1] == 0x5555666677778888ull);
    h.pc = RAM + 8;
    h.regs[A0] = tagPtr4(DATA, 0x1);  // mismatch!
    h.regs[A2] = 0x9999;
    h.step();
    CHECK(h.trapped && h.lastTrap.code == EXCEPTION_SOFTWARE_CHECK && h.lastTrap.val == 4);
    CHECK((h.csrs.regs[HSTATUS] & HSTATUS_GVA) != 0);
    CHECK(peek(h, DATA) == 0x5555666677778888ull);  // store did not land!

    // --- Nonzero htinst deposits VS code-page MTAG bit into hstatus.MTAG_I ---
    // Map VS code at GVA 0x0000 with PTE_MTAG=1 via VSATP, and cause a G-stage fault
    // on a VS-stage page-table read (which sets htinst = TINST_VS_PT_READ != 0).
    constexpr u64 VS_L2 = RAM + 0x30000;
    constexpr u64 VS_L1 = RAM + 0x31000;
    constexpr u64 VS_L0 = RAM + 0x32000;
    constexpr u64 G_ROOT = RAM + 0x34000;  // 16 KiB aligned
    // VS code at GPA 0x1000 (mapped in G-stage), VS data L1 at GPA 0x8000000 (UNMAPPED in G-stage!).
    poke(h, VS_L2 + 0 * 8, ptePtr(VS_L1));
    poke(h, VS_L1 + 0 * 8, ptePtr(VS_L0));
    poke(h, VS_L0 + 0 * 8, pteLeaf(RAM + 0x1000, PTE_R | PTE_X | PTE_MTAG));
    poke(h, VS_L2 + 1 * 8, ptePtr(RAM + 0x40000000));  // 0xc0000000: outside G-stage 1 GiB gigapage!
    poke32(h, RAM + 0x1000, insnLd(A1, A0, 0));

    // G-stage Sv39x4: map 1 GiB gigapage at GPA 0x80000000 -> HPA 0x80000000 (covers RAM),
    // leaving 0xc0000000 unmapped so VS_L2[1] triggers a G-stage fault with htinst = 0x3000!
    poke(h, G_ROOT + (RAM >> 30) * 8, pteLeaf(RAM, PTE_R | PTE_W | PTE_X | PTE_U));
    // Also verify G-stage PTE with PTE_MTAG faults (rejected in G-stage):
    // First run the nonzero htinst test!
    h.csrs.regs[HGATP] = (HGATP_MODE_SV39X4 << SATP_MODE_SHIFT) | (G_ROOT >> 12);
    h.csrs.regs[VSATP] = (SATP_MODE_SV39 << SATP_MODE_SHIFT) | (VS_L2 >> 12);
    h.csrs.regs[HSTATUS] &= ~HSTATUS_MTAG_I;
    h.flushTlb();
    h.csrs.privilege = PRIV_S;
    h.csrs.virt = true;
    h.pc = 0;
    h.regs[A0] = 0x40000000ull;  // VPN2 = 1 -> walks VS_L2[1] -> GPA 0x90000000 -> G-stage fault!
    h.step();
    CHECK(h.trapped && h.lastTrap.code == EXCEPTION_LOAD_GUEST_PAGE);
    CHECK(h.csrs.regs[HTINST] == TINST_VS_PT_READ);
    CHECK((h.csrs.regs[HSTATUS] & HSTATUS_MTAG_I) != 0);

    // G-stage leaf with PTE_MTAG set must fault as guest-page fault.
    poke(h, G_ROOT + (RAM >> 30) * 8, pteLeaf(RAM, PTE_R | PTE_W | PTE_X | PTE_U | PTE_MTAG));
    h.flushTlb();
    h.csrs.privilege = PRIV_S;
    h.csrs.virt = true;
    h.pc = 0;
    h.step();
    CHECK(h.trapped && h.lastTrap.code == EXCEPTION_INSTR_GUEST_PAGE);
}

// 6. settag idempotency (PBMT == IO, MMIO / unmapped VITT) and PMP enforcement
//    on tag memory (U-mode R-only / denied VITT, M-mode locked PMP).
static void testPbmtPmpAndIdempotency() {
    Hart h;
    MemRegion ram(RAM, RAM_SIZE);
    h.memory.addRegion(ram);
    // Attach a tiny dummy MMIO device at 0x1000_0000 to verify settag rejects non-RAM.
    struct DummyMmio : Device {
        u8 reg = 0;
        bool read(u64 off, usize size, u64 &out) override {
            if (off != 0 || size != 1) return false;
            out = reg;
            return true;
        }
        bool write(u64 off, usize size, u64 val) override {
            if (off != 0 || size != 1) return false;
            reg = static_cast<u8>(val);
            return true;
        }
    };
    auto mmio = std::make_shared<DummyMmio>();
    h.memory.addDevice(0x10000000ull, 0x1000, mmio);
    h.reset(RAM);
    openPmp(h);

    // --- Bare M-mode: settag targeting MMIO or unmapped PA faults with Store Access Fault ---
    constexpr u64 DATA = RAM + 0x1000;
    poke32(h, RAM + 0x00, insnSettag(A0, 0));
    poke32(h, RAM + 0x04, insnChecktag(A0, 0));
    h.csrs.write(MSECCFG, (ENVCFG_PMM_PMLEN7 << ENVCFG_PMM_SHIFT)
                        | (MT_MODE_TAG4 << ENVCFG_MT_MODE_SHIFT));
    // Aim mvitt so tag_va(DATA) lands at MMIO 0x1000_0000!
    // tag_va = mvitt + (DATA >> 5).
    const u64 mmioMvitt = (0x10000000ull - (DATA >> 5)) & ~0xfffull;
    const u64 mmioTagVa = mmioMvitt + (DATA >> 5);
    h.csrs.write(MVITT, mmioMvitt);
    h.regs[A0] = tagPtr4(DATA, 0x3);
    h.pc = RAM + 0x00;
    h.step();
    CHECK(h.trapped && h.lastTrap.code == EXCEPTION_STORE_ACCESS && h.lastTrap.val == mmioTagVa);
    CHECK(mmio->reg == 0);
    // Unmapped tag PA (0x5000_0000) also raises Store Access Fault on settag and Load Access Fault on checktag.
    const u64 unmapMvitt = (0x50000000ull - (DATA >> 5)) & ~0xfffull;
    const u64 unmapTagVa = unmapMvitt + (DATA >> 5);
    h.csrs.write(MVITT, unmapMvitt);
    h.pc = RAM + 0x00;
    h.step();
    CHECK(h.trapped && h.lastTrap.code == EXCEPTION_STORE_ACCESS && h.lastTrap.val == unmapTagVa);
    h.pc = RAM + 0x04;
    h.step();
    CHECK(h.trapped && h.lastTrap.code == EXCEPTION_LOAD_ACCESS && h.lastTrap.val == unmapTagVa);

    // --- Sv39 + PBMTE=1: settag rejects PBMT=IO (2), accepts PBMT=NC (1); checktag reads PBMT=IO ---
    h.csrs.write(MSECCFG, 0);
    constexpr u64 L2 = RAM + 0x10000;
    constexpr u64 L1 = RAM + 0x11000;
    constexpr u64 L0_U = RAM + 0x12000;
    constexpr u64 L0_V = RAM + 0x13000;
    constexpr u64 P_CODE = RAM + 0x2000;
    constexpr u64 P_DATA = RAM + 0x3000;
    constexpr u64 P_VITT_IO = RAM + 0x4000;
    constexpr u64 P_VITT_NC = RAM + 0x5000;
    constexpr u64 VA_CODE = 0x00000000ull;
    constexpr u64 VA_DATA_IO = 0x00001000ull;  // tag_va = 0x0020_0080 (in IO VITT page 0x0020_0000)
    constexpr u64 VA_DATA_NC = 0x00020000ull;  // tag_va = 0x0020_1000 (in NC VITT page 0x0020_1000)
    constexpr u64 VA_VITT = 0x00200000ull;

    poke(h, L2 + 0 * 8, ptePtr(L1));
    poke(h, L1 + 0 * 8, ptePtr(L0_U));
    poke(h, L1 + 1 * 8, ptePtr(L0_V));
    poke(h, L0_U + 0 * 8, pteLeaf(P_CODE, PTE_R | PTE_X | PTE_U));
    poke(h, L0_U + 1 * 8, pteLeaf(P_DATA, PTE_R | PTE_W | PTE_U | PTE_MTAG));
    poke(h, L0_U + 32 * 8, pteLeaf(P_DATA, PTE_R | PTE_W | PTE_U | PTE_MTAG));
    poke(h, L0_V + 0 * 8, pteLeaf(P_VITT_IO, PTE_R | PTE_W | PTE_U | (2ull << PTE_PBMT_SHIFT)));  // IO
    poke(h, L0_V + 1 * 8, pteLeaf(P_VITT_NC, PTE_R | PTE_W | PTE_U | (1ull << PTE_PBMT_SHIFT)));  // NC

    poke32(h, P_CODE + 0x00, insnSettag(A0, 0));
    poke32(h, P_CODE + 0x04, insnChecktag(A0, 0));
    poke32(h, P_CODE + 0x08, insnLd(A1, A0, 0));
    poke32(h, P_CODE + 0x0c, insnSd(A2, A0, 0));
    poke8(h, P_VITT_IO + 0x80, 0x07);  // pre-seed tag 7 for VA_DATA_IO
    poke(h, P_DATA, 0xabcdef0123456789ull);

    h.csrs.write(MENVCFG, MENVCFG_PBMTE);
    h.csrs.write(SENVCFG, (ENVCFG_PMM_PMLEN7 << ENVCFG_PMM_SHIFT)
                        | (MT_MODE_TAG4 << ENVCFG_MT_MODE_SHIFT));
    h.csrs.write(SVITTU, VA_VITT);
    h.csrs.regs[SATP] = (SATP_MODE_SV39 << SATP_MODE_SHIFT) | (L2 >> 12);
    h.flushTlb();
    h.csrs.privilege = PRIV_U;

    // settag on PBMT=IO VITT page raises Store Access Fault (non-idempotent!)
    h.regs[A0] = tagPtr4(VA_DATA_IO, 0x5);
    h.pc = VA_CODE + 0x00;
    h.step();
    CHECK(h.trapped && h.lastTrap.code == EXCEPTION_STORE_ACCESS
          && h.lastTrap.val == VA_VITT + (VA_DATA_IO >> 5));
    CHECK(peek8(h, P_VITT_IO + 0x80) == 0x07);
    // checktag and checked LD on PBMT=IO VITT page succeed (only settag requires idempotency)!
    h.csrs.privilege = PRIV_U;
    h.regs[A0] = tagPtr4(VA_DATA_IO, 0x7);
    h.pc = VA_CODE + 0x04;
    h.step(); CHECK(!h.trapped);
    h.pc = VA_CODE + 0x08;
    h.step(); CHECK(!h.trapped && h.regs[A1] == 0xabcdef0123456789ull);
    // settag on PBMT=NC VITT page succeeds!
    h.regs[A0] = tagPtr4(VA_DATA_NC, 0x9);
    h.pc = VA_CODE + 0x00;
    h.step(); CHECK(!h.trapped);
    CHECK(peek8(h, P_VITT_NC) == 0x09);

    // --- PMP enforcement on VITT page in U-mode (R-only vs denied) ---
    // Entry 0: NAPOT 4 KiB covering P_VITT_NC (R-only: 0x19 = A=NAPOT|R)
    // Entry 1: NAPOT all-memory fallback (RWX: 0x1f)
    h.csrs.privilege = PRIV_M;
    h.csrs.write(PMPADDR0, (P_VITT_NC >> 2) | 0x1ffull);  // 4 KiB NAPOT
    h.csrs.write(PMPADDR0 + 1, ~0ull);
    h.csrs.write(PMPCFG0, 0x19ull | (0x1full << 8));
    h.flushTlb();
    h.csrs.privilege = PRIV_U;

    // R-only PMP on VITT: checktag and checked SD succeed, settag raises Store Access Fault!
    h.regs[A0] = tagPtr4(VA_DATA_NC, 0x9);
    h.pc = VA_CODE + 0x04;
    h.step(); CHECK(!h.trapped);
    h.regs[A2] = 0x1111222233334444ull;
    h.pc = VA_CODE + 0x0c;
    h.step(); CHECK(!h.trapped && peek(h, P_DATA) == 0x1111222233334444ull);
    h.regs[A0] = tagPtr4(VA_DATA_NC, 0x4);
    h.pc = VA_CODE + 0x00;
    h.step();
    CHECK(h.trapped && h.lastTrap.code == EXCEPTION_STORE_ACCESS
          && h.lastTrap.val == VA_VITT + (VA_DATA_NC >> 5));

    // Deny R/W/X in PMP on P_VITT_NC (0x18 = A=NAPOT, R=W=X=0):
    // checktag and checked SD raise Load Access Fault; settag raises Store Access Fault!
    h.csrs.privilege = PRIV_M;
    h.csrs.write(PMPCFG0, 0x18ull | (0x1full << 8));
    h.flushTlb();
    h.csrs.privilege = PRIV_U;
    h.regs[A0] = tagPtr4(VA_DATA_NC, 0x9);
    h.pc = VA_CODE + 0x04;
    h.step();
    CHECK(h.trapped && h.lastTrap.code == EXCEPTION_LOAD_ACCESS
          && h.lastTrap.val == VA_VITT + (VA_DATA_NC >> 5));
    h.csrs.privilege = PRIV_U;
    h.pc = VA_CODE + 0x0c;
    h.step();
    CHECK(h.trapped && h.lastTrap.code == EXCEPTION_LOAD_ACCESS
          && h.lastTrap.val == VA_VITT + (VA_DATA_NC >> 5));
    h.csrs.privilege = PRIV_U;
    h.pc = VA_CODE + 0x00;
    h.step();
    CHECK(h.trapped && h.lastTrap.code == EXCEPTION_STORE_ACCESS
          && h.lastTrap.val == VA_VITT + (VA_DATA_NC >> 5));

    // --- M-mode locked PMP denying VITT ---
    h.csrs.privilege = PRIV_M;
    h.csrs.regs[SATP] = 0;
    h.csrs.write(SENVCFG, 0);
    h.csrs.write(MSECCFG, (ENVCFG_PMM_PMLEN7 << ENVCFG_PMM_SHIFT)
                        | (MT_MODE_TAG4 << ENVCFG_MT_MODE_SHIFT));
    const u64 lockedMvitt = P_VITT_NC - (RAM >> 5);
    const u64 lockedTagVa = P_VITT_NC + ((DATA - RAM) >> 5);
    h.csrs.write(MVITT, lockedMvitt);
    // Lock entry 0 (L=1, A=NAPOT, R=W=X=0 -> 0x98) covering P_VITT_NC!
    h.csrs.write(PMPCFG0, 0x98ull | (0x1full << 8));
    h.flushTlb();
    h.regs[A0] = tagPtr4(DATA, 0x2);
    h.pc = RAM + 0x00;
    h.step();
    CHECK(h.trapped && h.lastTrap.code == EXCEPTION_STORE_ACCESS && h.lastTrap.val == lockedTagVa);
    h.pc = RAM + 0x04;
    h.step();
    CHECK(h.trapped && h.lastTrap.code == EXCEPTION_LOAD_ACCESS && h.lastTrap.val == lockedTagVa);
}

// 7. Reverse Rule 5 & Rule 6 straddles, both-exempt Rule 5, non-canonical
//    settag/checktag boundary, multi-chunk settag entering VITT, non-ZERO CBO,
//    settag/checktag immunity to MPRV, and PMLEN16 (PMM=3).
static void testStraddleCanonicalCboAndMprv() {
    Hart h;
    MemRegion ram(RAM, RAM_SIZE);
    h.memory.addRegion(ram);
    h.reset(RAM);
    openPmp(h);

    constexpr u64 L2 = RAM + 0x10000;
    constexpr u64 L1 = RAM + 0x11000;
    constexpr u64 L0_U = RAM + 0x12000;
    constexpr u64 L0_V = RAM + 0x13000;
    constexpr u64 P_EX0 = RAM + 0x2000;
    constexpr u64 P_NM1 = RAM + 0x3000;
    constexpr u64 P_EX2 = RAM + 0x4000;
    constexpr u64 P_EX3 = RAM + 0x5000;
    constexpr u64 P_DNM = RAM + 0x6000;  // normal data page (MTAG=0)
    constexpr u64 P_DTG = RAM + 0x7000;  // tagged data page (MTAG=1)
    constexpr u64 P_VIT = RAM + 0x8000;

    // VA layout:
    //   0x0000: P_EX0 (X, MTAG=1)   0x1000: P_NM1 (X, MTAG=0) -> straddle at 0x0ffe (exempt -> normal: NOT exempt!)
    //   0x2000: P_EX2 (X, MTAG=1)   0x3000: P_EX3 (X, MTAG=1) -> straddle at 0x2ffe (exempt -> exempt: EXEMPT!)
    //   0x4000: P_DNM (RW, MTAG=0)  0x5000: P_DTG (RW, MTAG=1) -> straddle at 0x4ffc (normal -> tagged: CHECKED!)
    //   0x0020_0000: P_VIT (RW, MTAG=0)
    constexpr u64 VA_VITT = 0x00200000ull;
    poke(h, L2 + 0 * 8, ptePtr(L1));
    poke(h, L1 + 0 * 8, ptePtr(L0_U));
    poke(h, L1 + 1 * 8, ptePtr(L0_V));
    poke(h, L0_U + 0 * 8, pteLeaf(P_EX0, PTE_R | PTE_X | PTE_U | PTE_MTAG));
    poke(h, L0_U + 1 * 8, pteLeaf(P_NM1, PTE_R | PTE_X | PTE_U));
    poke(h, L0_U + 2 * 8, pteLeaf(P_EX2, PTE_R | PTE_X | PTE_U | PTE_MTAG));
    poke(h, L0_U + 3 * 8, pteLeaf(P_EX3, PTE_R | PTE_X | PTE_U | PTE_MTAG));
    poke(h, L0_U + 4 * 8, pteLeaf(P_DNM, PTE_R | PTE_W | PTE_U));
    poke(h, L0_U + 5 * 8, pteLeaf(P_DTG, PTE_R | PTE_W | PTE_U | PTE_MTAG));
    poke(h, L0_V + 0 * 8, pteLeaf(P_VIT, PTE_R | PTE_W | PTE_U));

    // Place 32-bit `ld a1, 0(a0)` across 0x0ffe..0x1001 and across 0x2ffe..0x3001
    const u32 ldInsn = insnLd(A1, A0, 0);
    poke16(h, P_EX0 + 0xffe, static_cast<u16>(ldInsn & 0xffff));
    poke16(h, P_NM1 + 0x000, static_cast<u16>(ldInsn >> 16));
    poke16(h, P_EX2 + 0xffe, static_cast<u16>(ldInsn & 0xffff));
    poke16(h, P_EX3 + 0x000, static_cast<u16>(ldInsn >> 16));

    // Normal code helpers at P_NM1 + 0x100 (VA 0x1100)
    poke32(h, P_NM1 + 0x100, insnLd(A1, A0, 0));
    poke32(h, P_NM1 + 0x104, insnSd(A2, A0, 0));
    poke32(h, P_NM1 + 0x108, insnSettag(A0, 1));   // 2 chunks
    poke32(h, P_NM1 + 0x10c, insnChecktag(A0, 1)); // 2 chunks
    poke32(h, P_NM1 + 0x110, insnCbo(FUNCT12_CBO_CLEAN, A0));
    poke32(h, P_NM1 + 0x114, insnCbo(FUNCT12_CBO_FLUSH, A0));

    h.csrs.write(MENVCFG, ENVCFG_CBCFE | ENVCFG_CBZE);
    h.csrs.write(SENVCFG, (ENVCFG_PMM_PMLEN7 << ENVCFG_PMM_SHIFT)
                        | (MT_MODE_TAG4 << ENVCFG_MT_MODE_SHIFT) | ENVCFG_CBCFE | ENVCFG_CBZE);
    h.csrs.write(SVITTU, VA_VITT);
    h.csrs.regs[SATP] = (SATP_MODE_SV39 << SATP_MODE_SHIFT) | (L2 >> 12);
    h.flushTlb();
    h.csrs.privilege = PRIV_U;

    // Seed tag 0x6 for VA 0x5000 (chunk 0 of P_DTG) -> tag_va = VA_VITT + (0x5000 >> 5) = VA_VITT + 0x280
    poke8(h, P_VIT + 0x280, 0x06);

    // Rule 5 reverse: exempt (0x0ffe) -> normal (0x1000) MUST check!
    h.regs[A0] = tagPtr4(0x5000ull, 0x9);  // wrong tag
    h.pc = 0x0ffe;
    h.step();
    CHECK(h.trapped && h.lastTrap.code == EXCEPTION_SOFTWARE_CHECK && h.lastTrap.val == 4);

    // Rule 5 both exempt: exempt (0x2ffe) -> exempt (0x3000) MUST NOT check!
    h.csrs.privilege = PRIV_U;
    h.regs[A0] = tagPtr4(0x5000ull, 0x9);  // wrong tag
    h.pc = 0x2ffe;
    h.step();
    CHECK(!h.trapped);

    // Rule 6 reverse: load/store at 0x4ffc (normal 0x4ff0 [tag 0] -> tagged 0x5000 [tag 6])
    // With tag 6: chunk 0x4ff0 mismatches (0 != 6) -> MUST trap!
    h.regs[A0] = tagPtr4(0x4ffcull, 0x6);
    h.pc = 0x1100;
    h.step();
    CHECK(h.trapped && h.lastTrap.code == EXCEPTION_SOFTWARE_CHECK && h.lastTrap.val == 4);
    // Tag chunk 0x4ff0 with 6 too (0x4ff0 >> 5 = 0x27f, odd chunk -> high nibble 0x60) -> passes!
    h.csrs.privilege = PRIV_U;
    poke8(h, P_VIT + 0x27f, 0x60);
    h.pc = 0x1100;
    h.step(); CHECK(!h.trapped);
    h.regs[A2] = 0xdeadbeefcafebabeull;
    h.pc = 0x1104;
    h.step(); CHECK(!h.trapped);

    // Non-canonical Sv39 address directly (0x40_0000_0000) AND straddling canonical boundary:
    // First directly non-canonical:
    h.regs[A0] = tagPtr4(0x0000004000000000ull, 0x4);
    h.pc = 0x1108;  // settag 2 chunks
    h.step();
    CHECK(h.trapped && h.lastTrap.code == EXCEPTION_STORE_PAGE && h.lastTrap.val == 0x4000000000ull);
    h.csrs.privilege = PRIV_U;
    h.pc = 0x110c;  // checktag 2 chunks
    h.step();
    CHECK(h.trapped && h.lastTrap.code == EXCEPTION_LOAD_PAGE && h.lastTrap.val == 0x4000000000ull);
    // Straddling 0x0000_003f_ffff_fff0 -> 0x40_0000_0000 with chunk 0's VITT page (0x2_001f_f000) mapped:
    // L2[8] = 1 GiB leaf covering 0x2_0000_0000..0x2_3fff_ffff? Wait: 1 GiB leaf needs 1 GiB PA alignment;
    // instead map L2[8] -> L1_HI -> L0_HI -> P_VIT at VPN1=0, VPN0=0x1ff (VA 0x2_001f_f000)!
    constexpr u64 L1_HI = RAM + 0x14000;
    constexpr u64 L0_HI = RAM + 0x15000;
    poke(h, L2 + 8 * 8, ptePtr(L1_HI));
    poke(h, L1_HI + 0 * 8, ptePtr(L0_HI));
    poke(h, L0_HI + 0x1ff * 8, pteLeaf(P_VIT, PTE_R | PTE_W | PTE_U));
    h.flushTlb();
    poke8(h, P_VIT + 0xfff, 0x40);  // odd chunk 0x3f_ffff_fff0 has tag 0x4!
    h.csrs.privilege = PRIV_U;
    h.regs[A0] = tagPtr4(0x0000003ffffffff0ull, 0x4);
    h.pc = 0x110c;  // checktag 2 chunks: chunk 0 matches (0x4), chunk 1 is non-canonical -> LOAD_PAGE!
    h.step();
    CHECK(h.trapped && h.lastTrap.code == EXCEPTION_LOAD_PAGE && h.lastTrap.val == 0x4000000000ull);
    h.csrs.privilege = PRIV_U;
    h.regs[A0] = tagPtr4(0x0000003ffffffff0ull, 0x9);
    h.pc = 0x1108;  // settag 2 chunks: chunk 0 valid, chunk 1 non-canonical -> STORE_PAGE & chunk 0 untouched!
    h.step();
    CHECK(h.trapped && h.lastTrap.code == EXCEPTION_STORE_PAGE && h.lastTrap.val == 0x4000000000ull);
    CHECK(peek8(h, P_VIT + 0xfff) == 0x40);  // untouched!

    // Multi-chunk settag entering VITT on chunk 1: VA_VITT - 16 (2 chunks -> chunk 1 = VA_VITT)
    // Must raise Store Access Fault at VA_VITT and NOT touch chunk 0's tag byte!
    h.csrs.privilege = PRIV_M;
    poke(h, L0_U + 0x10 * 8, pteLeaf(P_VIT, PTE_R | PTE_W | PTE_U));  // map 0x10000 -> P_VIT
    h.csrs.write(SVITTU, 0x00010000ull);
    h.flushTlb();
    h.csrs.privilege = PRIV_U;
    poke8(h, P_VIT + 0x7ff, 0x22);
    h.regs[A0] = tagPtr4(0x0000fff0ull, 0x7);  // chunk 0 = 0xfff0, chunk 1 = 0x10000 (VITT start!)
    h.pc = 0x1108;  // settag 2 chunks
    h.step();
    CHECK(h.trapped && h.lastTrap.code == EXCEPTION_STORE_ACCESS && h.lastTrap.val == 0x00010000ull);
    CHECK(peek8(h, P_VIT + 0x7ff) == 0x22);  // untouched!

    // Non-ZERO CBO (CBO.CLEAN / CBO.FLUSH): unchecked on tagged page, but traps on VITT overlap!
    h.csrs.privilege = PRIV_U;
    h.regs[A0] = tagPtr4(0x5000ull, 0xf);  // wrong tag on P_DTG
    h.pc = 0x1110;  // cbo.clean
    h.step(); CHECK(!h.trapped);
    h.pc = 0x1114;  // cbo.flush
    h.step(); CHECK(!h.trapped);
    h.regs[A0] = tagPtr4(0x00010000ull, 0x0);  // inside VITT!
    h.pc = 0x1110;  // cbo.clean overlapping VITT -> Store Access Fault
    h.step();
    CHECK(h.trapped && h.lastTrap.code == EXCEPTION_STORE_ACCESS && h.lastTrap.val == 0x00010000ull);

    // --- settag / checktag immune to MPRV ---
    h.csrs.privilege = PRIV_M;
    h.csrs.regs[MSTATUS] = (h.csrs.regs[MSTATUS] & ~(MSTATUS_MPP_MASK << MSTATUS_MPP_SHIFT)) | MSTATUS_MPRV;  // MPP=U, MPRV=1
    poke32(h, RAM + 0x00, insnSettag(A0, 0));
    poke32(h, RAM + 0x04, insnChecktag(A0, 0));
    poke32(h, RAM + 0x08, insnLd(A1, A0, 0));
    // M-mode MT disabled (mseccfg=0), U-mode MT enabled (senvcfg=TAG4):
    // settag & checktag are no-ops, while LD uses U-mode tagging via MPRV!
    h.csrs.write(MSECCFG, 0);
    h.regs[A0] = tagPtr4(0x5000ull, 0x9);  // wrong tag for U's 0x5000 (tag 6)
    h.pc = RAM + 0x00; h.step(); CHECK(!h.trapped);  // settag no-op
    h.pc = RAM + 0x04; h.step(); CHECK(!h.trapped);  // checktag no-op
    h.pc = RAM + 0x08; h.step();
    CHECK(h.trapped && h.lastTrap.code == EXCEPTION_SOFTWARE_CHECK);  // LD checked under U!

    // Vice versa: M-mode MT enabled (mseccfg=TAG4), U-mode MT disabled (senvcfg=0), MPRV=1:
    // settag/checktag still use M-mode mvitt, while LD under MPRV (U) is unchecked!
    h.csrs.write(SENVCFG, 0);
    h.csrs.write(MSECCFG, (ENVCFG_PMM_PMLEN16 << ENVCFG_PMM_SHIFT)
                        | (MT_MODE_TAG4 << ENVCFG_MT_MODE_SHIFT));
    const u64 mMvitt = ((RAM + 0x20000) - (RAM >> 5)) & ~0xfffull;
    h.csrs.write(MVITT, mMvitt);
    h.regs[A0] = tagPtr4(RAM + 0x1000, 0xb) | (0x55ull << 48);  // PMLEN16 metadata in [55:48]!
    h.pc = RAM + 0x00; h.step(); CHECK(!h.trapped);  // settag under M-mode!
    h.pc = RAM + 0x04; h.step(); CHECK(!h.trapped);  // checktag under M-mode!
    h.regs[A0] = tagPtr4(RAM + 0x1000, 0x3) | (0x55ull << 48);  // wrong tag!
    h.pc = RAM + 0x04; h.step();
    CHECK(h.trapped && h.lastTrap.code == EXCEPTION_SOFTWARE_CHECK);

    // PMLEN16 (PMM=3) regular load/store in M-mode: ignores non-zero metadata in [56:48]
    // for both 4-bit and 7-bit tags!
    h.csrs.regs[MSTATUS] &= ~MSTATUS_MPRV;
    h.regs[A0] = tagPtr4(RAM + 0x1000, 0xb) | (0x55ull << 48);
    h.pc = RAM + 0x08; h.step(); CHECK(!h.trapped);
    h.csrs.write(MSECCFG, (ENVCFG_PMM_PMLEN16 << ENVCFG_PMM_SHIFT)
                        | (MT_MODE_TAG7 << ENVCFG_MT_MODE_SHIFT));
    h.csrs.write(MVITT, ((RAM + 0x20000) - (RAM >> 4)) & ~0xfffull);
    h.regs[A0] = tagPtr7(RAM + 0x1000, 0x4d) | (0x01ffull << 48);  // metadata in [56:48]
    h.pc = RAM + 0x00; h.step(); CHECK(!h.trapped);
    h.pc = RAM + 0x08; h.step(); CHECK(!h.trapped);
    h.regs[A0] = tagPtr7(RAM + 0x1000, 0x4e) | (0x01ffull << 48);  // wrong 7-bit tag
    h.pc = RAM + 0x08; h.step();
    CHECK(h.trapped && h.lastTrap.code == EXCEPTION_SOFTWARE_CHECK);
}

// 8. Per-privilege gentag exclusion masks, vector masked/strided/vle8ff edge
//    cases, VS 2-stage G-stage tag faults, and medeleg/hedeleg delegation.
static void testPerPrivExclVectorAndDelegation() {
    Hart h;
    MemRegion ram(RAM, RAM_SIZE);
    h.memory.addRegion(ram);
    h.reset(RAM);
    openPmp(h);

    // --- Per-privilege exclusion masks in gentag ---
    poke32(h, RAM + 0x00, insnGentag(A0));
    h.csrs.write(MENVCFG, (ENVCFG_PMM_PMLEN7 << ENVCFG_PMM_SHIFT) | (MT_MODE_TAG4 << ENVCFG_MT_MODE_SHIFT));
    h.csrs.write(SENVCFG, (ENVCFG_PMM_PMLEN7 << ENVCFG_PMM_SHIFT) | (MT_MODE_TAG4 << ENVCFG_MT_MODE_SHIFT));
    h.csrs.write(HENVCFG, (ENVCFG_PMM_PMLEN7 << ENVCFG_PMM_SHIFT) | (MT_MODE_TAG4 << ENVCFG_MT_MODE_SHIFT));
    h.csrs.write(MSECCFG, (ENVCFG_PMM_PMLEN7 << ENVCFG_PMM_SHIFT) | (MT_MODE_TAG4 << ENVCFG_MT_MODE_SHIFT));
    h.csrs.write(MMTAGEXCLUDE0, 0xffffull ^ (1ull << 2));      // M  -> 0x2
    h.csrs.write(MENVMTAGEXCLUDE0, 0xffffull ^ (1ull << 5));   // HS -> 0x5
    h.csrs.write(HENVMTAGEXCLUDE0, 0xffffull ^ (1ull << 9));   // VS -> 0x9
    h.csrs.write(SENVMTAGEXCLUDE0, 0xffffull ^ (1ull << 12));  // U/VU -> 0xc

    auto checkGentagPriv = [&](u64 priv, bool virt, u64 wantTag) {
        h.csrs.privilege = priv;
        h.csrs.virt = virt;
        h.pc = RAM;
        h.regs[A0] = 0;
        h.step();
        CHECK(!h.trapped && h.regs[A0] == (wantTag << 60));
    };
    checkGentagPriv(PRIV_M, false, 2);
    checkGentagPriv(PRIV_S, false, 5);
    checkGentagPriv(PRIV_S, true, 9);
    checkGentagPriv(PRIV_U, false, 12);
    checkGentagPriv(PRIV_U, true, 12);

    // --- Vector edge cases (masked inactive element, strided, vle8ff elem 0 & VITT overlap) ---
    h.csrs.privilege = PRIV_M;
    h.csrs.virt = false;
    h.csrs.regs[MSTATUS] |= 1ull << MSTATUS_VS_SHIFT;
    constexpr u64 DATA = RAM + 0x1000;
    constexpr u64 VITT_PHYS = RAM + 0x20000;
    h.csrs.write(MVITT, (VITT_PHYS - (RAM >> 5)) & ~0xfffull);
    // Tag chunk 0 (DATA) = 0xa, chunk 1 (DATA+16) = 0x5
    poke8(h, VITT_PHYS + ((DATA - RAM) >> 5), 0x5a);
    poke32(h, RAM + 0x10, insnVle8Masked(2, A0));
    poke32(h, RAM + 0x14, insnVlse64(2, A0, A1));
    poke32(h, RAM + 0x18, insnVle8ff(2, A0));

    // Masked vle8.v across 32 bytes (e8, m2) with v0 = 0x0000ffff (only elem 0..15 active,
    // elem 16..31 inactive in chunk 1 whose tag is 0x5 != 0xa): MUST NOT TRAP!
    h.csrs.regs[VTYPE] = 1;  // e8, m2
    h.csrs.regs[VL] = 32;
    h.csrs.regs[VSTART] = 0;
    std::memset(h.vregs, 0, VLEN_BYTES);
    h.vregs[0] = 0xff;
    h.vregs[1] = 0xff;
    h.regs[A0] = tagPtr4(DATA, 0xa);
    h.pc = RAM + 0x10;
    h.step(); CHECK(!h.trapped);
    // Activate element 16 (v0 bit 16 = 1) -> MUST TRAP!
    h.vregs[2] = 0x01;
    h.pc = RAM + 0x10;
    h.step(); CHECK(h.trapped && h.lastTrap.code == EXCEPTION_SOFTWARE_CHECK);

    // Strided vlse64.v (e64, m1, vl=2, stride=16): elem 0 in chunk 0 (0xa), elem 1 in chunk 1 (0x5) -> traps!
    h.csrs.regs[VTYPE] = 3 << VTYPE_VSEW_SHIFT;  // e64, m1
    h.csrs.regs[VL] = 2;
    h.csrs.regs[VSTART] = 0;
    h.regs[A0] = tagPtr4(DATA, 0xa);
    h.regs[A1] = 16;
    h.pc = RAM + 0x14;
    h.step(); CHECK(h.trapped && h.lastTrap.code == EXCEPTION_SOFTWARE_CHECK);

    // vle8ff.v with element 0 mismatching tag -> MUST trap (not trim vl to 0)!
    h.csrs.regs[VTYPE] = 1;  // e8, m2
    h.csrs.regs[VL] = 32;
    h.csrs.regs[VSTART] = 0;
    h.regs[A0] = tagPtr4(DATA, 0x3);  // elem 0 mismatches!
    h.pc = RAM + 0x18;
    h.step(); CHECK(h.trapped && h.lastTrap.code == EXCEPTION_SOFTWARE_CHECK);

    // vle8ff.v starting 16 bytes before VITT (VITT_PHYS - 16): tag chunk VITT_PHYS-16 with 0xa;
    // elem 0..15 succeed, elem 16 hits VITT overlap -> MUST trim vl to 16 without trapping!
    const u64 preVitt = VITT_PHYS - 16;
    poke8(h, VITT_PHYS + ((preVitt - RAM) >> 5), 0xa0);  // odd chunk -> high nibble!
    h.csrs.regs[VTYPE] = 1;
    h.csrs.regs[VL] = 32;
    h.csrs.regs[VSTART] = 0;
    h.regs[A0] = tagPtr4(preVitt, 0xa);
    h.pc = RAM + 0x18;
    h.step(); CHECK(!h.trapped && h.csrs.regs[VL] == 16);

    // --- VS 2-stage G-stage tag faults (RO G-stage VITT & unmapped G-stage VITT) ---
    h.csrs.write(MSECCFG, 0);
    constexpr u64 VS_L2 = RAM + 0x10000;
    constexpr u64 VS_L1 = RAM + 0x11000;
    constexpr u64 VS_L0 = RAM + 0x12000;
    constexpr u64 VS_LV = RAM + 0x13000;
    constexpr u64 G_ROOT = RAM + 0x14000;  // 16 KiB aligned
    constexpr u64 G_L1 = RAM + 0x18000;
    constexpr u64 G_L0 = RAM + 0x19000;
    constexpr u64 P_VSC = RAM + 0x2000;
    constexpr u64 P_VSD = RAM + 0x3000;
    constexpr u64 P_VSV0 = RAM + 0x4000;  // RW in G-stage
    constexpr u64 P_VSV1 = RAM + 0x5000;  // RO in G-stage!
    // Map GPA 0x8000_0000..0x8003_ffff via G-stage 4 KiB pages (L2[2] -> G_L1 -> G_L0)
    // except P_VSV1 is R-only in G-stage, and GPA 0x8000_6000 is UNMAPPED in G-stage!
    poke(h, G_ROOT + 2 * 8, ptePtr(G_L1));
    poke(h, G_L1 + 0 * 8, ptePtr(G_L0));
    for (u64 pg = 0; pg < 64; ++pg)
        poke(h, G_L0 + pg * 8, pteLeaf(RAM + pg * 0x1000, PTE_R | PTE_W | PTE_X | PTE_U));
    poke(h, G_L0 + ((P_VSV1 - RAM) >> 12) * 8, pteLeaf(P_VSV1, PTE_R | PTE_U));  // RO in G-stage!
    poke(h, G_L0 + 6 * 8, 0);  // GPA RAM + 0x6000 UNMAPPED in G-stage!

    // VS-stage Sv39: S-mode VAs live at 0xffffffc0_0000_0000 (VPN2 = 256):
    //   GVA_CODE = 0xffffffc0_0000_0000 -> P_VSC
    //   GVA_DATA = 0xffffffc0_0004_0000 -> P_VSD (tagged! tag_va = GVA_VITT + 0x2000 -> UNMAPPED G-stage!)
    //   GVA_VITT = 0xffffffc0_0020_0000 -> P_VSV0 (RW G-stage), +0x1000 -> P_VSV1 (RO G-stage), +0x2000 -> unmapped G-stage!
    // Remember VS S-mode idx = (1<<38) | low, so vsvitts = GVA_VITT - (1<<33)!
    constexpr u64 GVA_BASE = 0xffffffc000000000ull;
    constexpr u64 GVA_VITT = GVA_BASE + 0x00200000ull;
    poke(h, VS_L2 + 256 * 8, ptePtr(VS_L1));
    poke(h, VS_L1 + 0 * 8, ptePtr(VS_L0));
    poke(h, VS_L1 + 1 * 8, ptePtr(VS_LV));
    poke(h, VS_L0 + 0 * 8, pteLeaf(P_VSC, PTE_R | PTE_X));
    poke(h, VS_L0 + 64 * 8, pteLeaf(P_VSD, PTE_R | PTE_W | PTE_MTAG));  // 0x40000 -> tag offset 0x2000
    poke(h, VS_LV + 0 * 8, pteLeaf(P_VSV0, PTE_R | PTE_W));
    poke(h, VS_LV + 1 * 8, pteLeaf(P_VSV1, PTE_R | PTE_W));  // VS thinks RW, G-stage says RO!
    poke(h, VS_LV + 2 * 8, pteLeaf(RAM + 0x6000, PTE_R | PTE_W));  // VS thinks RW, G-stage UNMAPPED!

    poke32(h, P_VSC + 0x00, insnSettag(A0, 1));  // 2 chunks
    poke32(h, P_VSC + 0x04, insnSd(A2, A0, 0));
    poke32(h, P_VSC + 0x08, insnLd(A1, A0, 0));
    poke8(h, P_VSV0 + 0xfff, 0x44);  // sentinel at end of P_VSV0

    h.csrs.regs[HGATP] = (HGATP_MODE_SV39X4 << SATP_MODE_SHIFT) | (G_ROOT >> 12);
    h.csrs.regs[VSATP] = (SATP_MODE_SV39 << SATP_MODE_SHIFT) | (VS_L2 >> 12);
    h.csrs.write(VSVITTS, (GVA_VITT - (1ull << 33)) & ~0xfffull);
    h.csrs.write(MEDELEG, (1ull << EXCEPTION_LOAD_GUEST_PAGE) | (1ull << EXCEPTION_STORE_GUEST_PAGE)
                        | (1ull << EXCEPTION_SOFTWARE_CHECK));
    h.csrs.write(STVEC, RAM + 0x30000);
    h.csrs.write(VSTVEC, RAM + 0x31000);
    h.flushTlb();

    // VS settag crossing from P_VSV0 (0x1fff0 -> offset 0xfff) into P_VSV1 (0x20000 -> offset 0x1000, RO in G-stage):
    // Must raise Store Guest Page Fault (23) with tval = GVA_VITT + 0x1000, htval = P_VSV1 >> 2,
    // and leave P_VSV0[0xfff] untouched!
    h.csrs.privilege = PRIV_S;
    h.csrs.virt = true;
    h.regs[A0] = tagPtr4(GVA_BASE + 0x1fff0ull, 0x7);
    h.pc = GVA_BASE + 0x00;
    h.step();
    CHECK(h.trapped && h.lastTrap.code == EXCEPTION_STORE_GUEST_PAGE);
    CHECK(h.lastTrap.val == GVA_VITT + 0x1000);
    CHECK(h.csrs.regs[HTVAL] == (P_VSV1 >> 2));
    CHECK(peek8(h, P_VSV0 + 0xfff) == 0x44);  // untouched!

    // VS checked store to GVA_BASE + 0x40000 (whose tag GPA RAM+0x6000 is unmapped in G-stage):
    // Must raise Load Guest Page Fault (21) with tval = GVA_VITT + 0x2000, htval = (RAM+0x6000)>>2!
    h.csrs.privilege = PRIV_S;
    h.csrs.virt = true;
    h.regs[A0] = tagPtr4(GVA_BASE + 0x40000ull, 0x7);
    h.pc = GVA_BASE + 0x04;
    h.step();
    CHECK(h.trapped && h.lastTrap.code == EXCEPTION_LOAD_GUEST_PAGE);
    CHECK(h.lastTrap.val == GVA_VITT + 0x2000);
    CHECK(h.csrs.regs[HTVAL] == ((RAM + 0x6000) >> 2));

    // --- Trap delegation for EXCEPTION_SOFTWARE_CHECK (18) ---
    // Map GVA 0x0000 (VPN0=0, U) -> P_VSC, GVA 0x1000 (VPN0=1, U, MTAG) -> P_VSD,
    // GVA 0x200000 -> P_VSV0 (U) so VU can trigger tag mismatch!
    h.csrs.privilege = PRIV_M;
    h.csrs.virt = false;
    poke(h, VS_L2 + 0 * 8, ptePtr(VS_L1));
    poke(h, VS_L0 + 0 * 8, pteLeaf(P_VSC, PTE_R | PTE_X | PTE_U));
    poke(h, VS_L0 + 1 * 8, pteLeaf(P_VSD, PTE_R | PTE_W | PTE_U | PTE_MTAG));
    poke(h, VS_LV + 0 * 8, pteLeaf(P_VSV0, PTE_R | PTE_W | PTE_U));
    h.csrs.write(VSVITTU, 0x00200000ull);
    h.flushTlb();

    // 1) VU mismatch with medeleg[18]=1, hedeleg[18]=0 -> traps to HS with scause=18, stval=4, hstatus.GVA=1
    h.csrs.write(HEDELEG, 0);
    h.csrs.privilege = PRIV_U;
    h.csrs.virt = true;
    h.regs[A0] = tagPtr4(0x1000ull, 0x9);  // tag in P_VSV0 is 0 != 9
    h.pc = 0x0008;  // ld
    h.step();
    CHECK(h.trapped && h.csrs.privilege == PRIV_S && !h.csrs.virt);
    CHECK(h.csrs.regs[SCAUSE] == EXCEPTION_SOFTWARE_CHECK && h.csrs.regs[STVAL] == 4);
    CHECK((h.csrs.regs[HSTATUS] & HSTATUS_GVA) != 0);

    // 2) VU mismatch with medeleg[18]=1, hedeleg[18]=1 -> traps to VS with vscause=18, vstval=4
    h.csrs.privilege = PRIV_M;
    h.csrs.virt = false;
    h.csrs.write(HEDELEG, 1ull << EXCEPTION_SOFTWARE_CHECK);
    h.csrs.privilege = PRIV_U;
    h.csrs.virt = true;
    h.regs[A0] = tagPtr4(0x1000ull, 0x9);
    h.pc = 0x0008;  // ld
    h.step();
    CHECK(h.trapped && h.csrs.privilege == PRIV_S && h.csrs.virt);
    CHECK(h.csrs.regs[VSCAUSE] == EXCEPTION_SOFTWARE_CHECK && h.csrs.regs[VSTVAL] == 4);
}

int main() {
    testCsrs();
    testGentagAndAddtag();
    testMModeBare();
    testSv39PagingRules();
    testMprvAndHypervisor();
    testPbmtPmpAndIdempotency();
    testStraddleCanonicalCboAndMprv();
    testPerPrivExclVectorAndDelegation();
    if (failures) {
        std::fprintf(stderr, "zimt: %d check(s) failed\n", failures);
        return 1;
    }
    std::printf("zimt: all checks passed\n");
    return 0;
}
