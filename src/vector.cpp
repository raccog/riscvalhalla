// The V extension: VLEN 128, ELEN 64, with every vector instruction RVA23
// asks for (Zve32x/f, Zve64x/f/d, Zvl32b/64b/128b).
//
// The reference is sail (0.13.1, the model the arch tests' signatures come
// from, configured by sail.json), and where the spec leaves a choice this
// takes sail's: every tail and inactive element is left undisturbed whatever
// vta and vma say, a reserved vtype sets vill rather than trapping, a
// nonzero vstart makes an arithmetic instruction illegal, and a vstart at or
// past the instruction's VLMAX is illegal for every instruction that reads
// it. Spike chooses the same nearly everywhere; see cosim.cpp for where not.

#include "rv64gc.h"

#include <cstring>

namespace {

// OP-V's funct3: which operands an arithmetic instruction takes (V vector,
// X x register, I immediate, F f register) and which of the three funct6
// tables it decodes from.
constexpr u32 OPIVV = 0b000;
constexpr u32 OPFVV = 0b001;
constexpr u32 OPMVV = 0b010;
constexpr u32 OPIVI = 0b011;
[[maybe_unused]] constexpr u32 OPIVX = 0b100;
constexpr u32 OPFVF = 0b101;
constexpr u32 OPMVX = 0b110;
constexpr u32 OPCFG = 0b111;

// The vector load/store addressing modes, in mop.
constexpr u32 MOP_UNIT = 0b00;
constexpr u32 MOP_INDEXED_UNORDERED = 0b01;
constexpr u32 MOP_STRIDED = 0b10;
constexpr u32 MOP_INDEXED_ORDERED = 0b11;
// A unit-stride access's flavor, in the rs2 field (lumop/sumop).
constexpr u32 LUMOP_NORMAL = 0b00000;
constexpr u32 LUMOP_WHOLE = 0b01000;
constexpr u32 LUMOP_MASK = 0b01011;
constexpr u32 LUMOP_FAULT_FIRST = 0b10000;

// log2 of VLEN, for VLMAX = 2^(LMUL_pow + VLEN_POW - SEW_pow).
constexpr int VLEN_POW = 7;

}  // namespace

static_assert(VLEN == 1u << VLEN_POW);

void Hart::requireVector(const Instr &instr) const {
    if (((csrs.regs[MSTATUS] >> MSTATUS_VS_SHIFT) & MSTATUS_FS_MASK) == MSTATUS_FS_OFF)
        throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.raw);
}

void Hart::markVsDirty() {
    csrs.regs[MSTATUS] |= (MSTATUS_FS_DIRTY << MSTATUS_VS_SHIFT) | MSTATUS_SD;
}

u64 Hart::velt(unsigned reg, u64 index, unsigned bytes) const {
    const u64 at = reg * VLEN_BYTES + index * bytes;
    assert(at + bytes <= sizeof vregs);
    u64 value = 0;
    std::memcpy(&value, vregs + at, bytes);
    return value;
}

void Hart::setVelt(unsigned reg, u64 index, unsigned bytes, u64 value) {
    const u64 at = reg * VLEN_BYTES + index * bytes;
    assert(at + bytes <= sizeof vregs);
    std::memcpy(vregs + at, &value, bytes);
}

namespace {

// What vtype says, decoded. Only meaningful without vill.
struct VType {
    int sewPow;      // log2 of SEW in bits: 3 (e8) to 6 (e64)
    int lmulPow;     // log2 of LMUL: -3 (mf8) to 3 (m8)
    bool vill;

    explicit VType(u64 vtype)
        : sewPow(static_cast<int>((vtype >> VTYPE_VSEW_SHIFT) & 7) + 3),
          lmulPow(static_cast<int>(vtype & 7) >= 4 ? static_cast<int>(vtype & 7) - 8
                                                    : static_cast<int>(vtype & 7)),
          vill(vtype & VTYPE_VILL) {}

    unsigned sewBytes() const { return 1u << (sewPow - 3); }
};

// VLMAX for elements 2^eewPow bits wide in a group of 2^emulPow registers.
u64 vlmaxOf(int eewPow, int emulPow) { return u64(1) << (emulPow + VLEN_POW - eewPow); }

// How many registers a group of 2^emulPow occupies: a fraction takes one.
unsigned groupRegs(int emulPow) { return emulPow > 0 ? 1u << emulPow : 1; }

// A register group must start at a multiple of its size.
bool alignedGroup(unsigned reg, int emulPow) { return reg % groupRegs(emulPow) == 0; }

bool validEmul(int emulPow) { return emulPow >= -3 && emulPow <= 3; }

// sail's valid_reg_overlap: both groups aligned and, between groups of
// different EMUL, an overlap only where the spec allows one -- a widening
// destination may overlap its narrower source only in its highest part
// (and only when that source's EMUL is at least 1), a narrowing
// destination its wider source only in the lowest.
bool validRegOverlap(unsigned rs, unsigned rd, int emulRs, int emulRd) {
    const unsigned rsN = groupRegs(emulRs), rdN = groupRegs(emulRd);
    if (rs % rsN || rd % rdN) return false;
    if (emulRs < emulRd)
        return rs + rsN <= rd || rs >= rd + rdN || (rs + rsN == rd + rdN && emulRs >= 0);
    if (emulRs > emulRd) return rd <= rs || rd >= rs + rsN;
    return true;
}

// sail's valid_disjoint_reg_groups.
bool disjointGroups(unsigned rs, unsigned rd, int emulRs, int emulRd, unsigned rdFields = 1) {
    const unsigned rsN = groupRegs(emulRs), rdN = groupRegs(emulRd);
    if (rs % rsN || rd % rdN) return false;
    return rs + rsN <= rd || rd + rdN * rdFields <= rs;
}

// sail's valid_src_overlap: two source groups of different EEW may not
// overlap at all.
bool validSrcOverlap(unsigned rs1, unsigned eew1, int emul1, unsigned rs2, unsigned eew2, int emul2) {
    const unsigned n1 = groupRegs(emul1), n2 = groupRegs(emul2);
    if (rs1 % n1 || rs2 % n2) return false;
    if (eew1 == eew2) return true;
    return rs1 + n1 <= rs2 || rs2 + n2 <= rs1;
}

u32 vm(const Instr &instr) { return (instr.raw >> 25) & 1; }
u32 nfField(const Instr &instr) { return instr.raw >> 29; }

}  // namespace

void Hart::executeVector(const Instr &instr) {
    // VS Off makes the whole extension illegal, ahead of any other check.
    requireVector(instr);
    if (instr.opcode() != OPCODE_OP_V) {
        executeVectorMemory(instr);
    } else if (instr.funct3() == OPCFG) {
        executeVset(instr);
    } else if (instr.funct3() == OPFVV || instr.funct3() == OPFVF) {
        executeVectorFp(instr);
    } else {
        executeVectorInt(instr);
    }
    // Every instruction that gets this far has written vstart, if only with
    // the zero it ends on, and sail and Spike both count that as a change.
    csrs.regs[VSTART] = 0;
    markVsDirty();
}

void Hart::executeVset(const Instr &instr) {
    const u32 raw = instr.raw;
    // The new vtype as the instruction gives it, in vtype's own layout: bits
    // above vma are reserved (vsetvli's and vsetivli's immediates have three
    // and two of them), and with vill they make the vtype one to refuse.
    u64 next;
    u64 avl;
    bool keepRatio = false;
    if (!(raw >> 31)) {                                  // vsetvli
        next = (raw >> 20) & 0x7ff;
    } else if ((raw >> 30) == 0b11) {                    // vsetivli
        next = (raw >> 20) & 0x3ff;
    } else if (instr.funct7() == 0b1000000) {            // vsetvl
        next = regs[instr.rs2()];
    } else {
        throw Exception(EXCEPTION_ILLEGAL_INSTR, raw);
    }
    if ((raw >> 30) == 0b11) {
        avl = instr.rs1();
    } else if (instr.rs1() != 0) {
        avl = regs[instr.rs1()];
    } else if (instr.rd() != 0) {
        avl = ~0ull;                 // rs1 = x0 asks for VLMAX
    } else {
        // rd = rs1 = x0 keeps vl, which the spec allows only where VLMAX
        // does not change, so where SEW/LMUL does not.
        avl = csrs.regs[VL];
        keepRatio = true;
    }

    const VType now(csrs.regs[VTYPE]);
    const VType want(next);
    const u64 lmulBits = next & 7, sewBits = (next >> VTYPE_VSEW_SHIFT) & 7;
    // A reserved vtype sets vill, as sail does (it may trap instead): LMUL
    // 100, SEW past ELEN, an SEW a fractional LMUL cannot hold (SEW > LMUL *
    // ELEN), reserved bits, or a ratio change where the ratio must hold.
    const bool bad = (next & VTYPE_RESERVED) || lmulBits == 0b100 || sewBits > 0b011
                  || want.sewPow > want.lmulPow + 6
                  || (keepRatio && (now.vill || now.lmulPow - now.sewPow != want.lmulPow - want.sewPow));
    if (bad) {
        csrs.regs[VTYPE] = VTYPE_VILL;
        csrs.regs[VL] = 0;
    } else {
        // AVL past VLMAX gets VLMAX, one of the choices the spec leaves for
        // AVL < 2 * VLMAX and the only one above it; sail makes the same.
        const u64 vlmax = vlmaxOf(want.sewPow, want.lmulPow);
        csrs.regs[VTYPE] = next;
        csrs.regs[VL] = avl < vlmax ? avl : vlmax;
    }
    regs[instr.rd()] = csrs.regs[VL];
}

namespace {

// A load/store's EEW from its width field.
int memEewPow(u32 width) { return width == VWIDTH_8 ? 3 : static_cast<int>(width) - 1; }

// A segment of `fields` groups of 2^emulPow registers from `reg` must fit in
// eight registers and must not run past v31.
bool validSegment(unsigned reg, unsigned fields, int emulPow) {
    if (emulPow > 0 && (fields << emulPow) > 8) return false;
    return reg + fields * groupRegs(emulPow) <= NUM_REGS;
}

}  // namespace

void Hart::executeVectorMemory(const Instr &instr) {
    const auto illegal = [&] { return Exception(EXCEPTION_ILLEGAL_INSTR, instr.raw); };
    const bool isStore = instr.opcode() == OPCODE_STORE_FP;
    const u32 raw = instr.raw;
    const u32 mop = (raw >> 26) & 3;
    const bool masked = !vm(instr);
    const unsigned fields = nfField(instr) + 1;
    const unsigned vd = instr.rd();          // vs3, for a store
    const u64 base = regs[instr.rs1()];
    const int eewPow = memEewPow(instr.funct3());
    const unsigned eewBytes = 1u << (eewPow - 3);
    const u64 vstart = csrs.regs[VSTART];
    const u64 vl = csrs.regs[VL];
    const VType vt(csrs.regs[VTYPE]);
    // mew, for EEWs past 64 bits, is reserved.
    if ((raw >> 28) & 1) throw illegal();

    const auto active = [&](u64 i) { return !masked || vmaskBit(0, i); };
    // One element of one field. vstart names the element in progress, so
    // that a trap leaves it where the access must resume.
    const auto access = [&](u64 addr, unsigned reg, u64 i, unsigned bytes) {
        if (isStore) store(addr, bytes, velt(reg, i, bytes));
        else setVelt(reg, i, bytes, load(addr, bytes));
    };

    if (mop == MOP_UNIT && instr.rs2() == LUMOP_WHOLE) {
        // vl<nf>r / vs<nf>r: whole registers, whatever vtype holds (even
        // vill), in elements of EEW so that vstart counts them; the store
        // has only the byte form.
        if (masked || (fields & (fields - 1)) || (isStore && instr.funct3() != VWIDTH_8)) throw illegal();
        const u64 perReg = VLEN_BYTES / eewBytes;
        const u64 evl = fields * perReg;
        if (vstart >= evl || vd % fields) throw illegal();
        for (u64 e = vstart; e < evl; ++e) {
            csrs.regs[VSTART] = e;
            markVsDirty();
            access(base + e * eewBytes, vd + static_cast<unsigned>(e / perReg), e % perReg, eewBytes);
        }
        return;
    }
    if (mop == MOP_UNIT && instr.rs2() == LUMOP_MASK) {
        // vlm / vsm: a mask register's ceil(vl / 8) bytes.
        if (masked || fields != 1 || instr.funct3() != VWIDTH_8) throw illegal();
        if (vt.vill || vstart >= VLEN_BYTES) throw illegal();
        const u64 evl = (vl + 7) / 8;
        for (u64 i = vstart; i < evl; ++i) {
            csrs.regs[VSTART] = i;
            markVsDirty();
            access(base + i, vd, i, 1);
        }
        return;
    }
    if (mop == MOP_UNIT && instr.rs2() != LUMOP_NORMAL && (isStore || instr.rs2() != LUMOP_FAULT_FIRST))
        throw illegal();
    if (vt.vill) throw illegal();
    if (masked && vd == 0 && !isStore) throw illegal();

    if (mop == MOP_INDEXED_UNORDERED || mop == MOP_INDEXED_ORDERED) {
        // The data is SEW wide in LMUL's group; the index has the width the
        // encoding names, and an EMUL to keep the same element count.
        const int idxEmul = eewPow - vt.sewPow + vt.lmulPow;
        const unsigned vs2 = instr.rs2();
        const unsigned bytes = vt.sewBytes();
        if (!validEmul(idxEmul) || !validSegment(vd, fields, vt.lmulPow)) throw illegal();
        if (vstart >= vlmaxOf(vt.sewPow, vt.lmulPow)) throw illegal();
        if (masked && vs2 == 0) throw illegal();
        if (isStore) {
            if (masked && vd == 0) throw illegal();
            if (!validSrcOverlap(vs2, eewPow, idxEmul, vd, vt.sewPow, vt.lmulPow)) throw illegal();
        } else if (fields == 1 ? !validRegOverlap(vs2, vd, idxEmul, vt.lmulPow)
                               : !disjointGroups(vs2, vd, idxEmul, vt.lmulPow, fields)) {
            throw illegal();
        }
        // Ordered or not, one element after another.
        const unsigned stride = groupRegs(vt.lmulPow);
        for (u64 i = vstart; i < vl; ++i) {
            if (!active(i)) continue;
            csrs.regs[VSTART] = i;
            markVsDirty();
            const u64 offset = velt(vs2, i, eewBytes);
            for (unsigned j = 0; j < fields; ++j)
                access(base + offset + j * bytes, vd + j * stride, i, bytes);
        }
        return;
    }

    // Unit-stride and strided: the element has the encoding's width, with
    // the EMUL that keeps SEW/LMUL's element count.
    const int emul = eewPow - vt.sewPow + vt.lmulPow;
    if (!validEmul(emul) || !alignedGroup(vd, emul) || !validSegment(vd, fields, emul)) throw illegal();
    if (vstart >= vlmaxOf(eewPow, emul)) throw illegal();
    if (isStore && masked && vd == 0) throw illegal();
    const unsigned stride = groupRegs(emul);
    const bool faultFirst = mop == MOP_UNIT && instr.rs2() == LUMOP_FAULT_FIRST;
    const u64 segment = mop == MOP_STRIDED ? regs[instr.rs2()] : u64(fields) * eewBytes;
    for (u64 i = vstart; i < vl; ++i) {
        if (!active(i)) continue;
        if (!faultFirst) {
            csrs.regs[VSTART] = i;
            markVsDirty();
        }
        for (unsigned j = 0; j < fields; ++j) {
            const u64 addr = base + i * segment + j * eewBytes;
            if (!faultFirst || i == 0) {
                access(addr, vd + j * stride, i, eewBytes);
                continue;
            }
            // Fault-only-first: only element 0 may trap; a fault past it
            // ends the instruction there, with vl cut to the elements done.
            // The fields loaded before it stay loaded, as in sail.
            try {
                access(addr, vd + j * stride, i, eewBytes);
            } catch (const Exception &) {
                csrs.regs[VL] = i;
                return;
            }
        }
    }
}

namespace {

i64 sext(u64 value, unsigned bits) {
    return bits >= 64 ? static_cast<i64>(value)
                      : static_cast<i64>(value << (64 - bits)) >> (64 - bits);
}

u64 trunc(u64 value, unsigned bits) { return bits >= 64 ? value : value & ((u64(1) << bits) - 1); }

// The fixed-point rounding of `v >> d` under vxrm: the increment the
// dropped bits earn (RNU rounds half up, RNE half to even, RDN truncates,
// ROD jams a 1 into the lowest bit kept).
__int128 roundShift(__int128 v, unsigned d, unsigned vxrm) {
    if (d == 0) return v;
    const auto bit = [&](unsigned n) { return static_cast<int>((v >> n) & 1); };
    const unsigned __int128 below = static_cast<unsigned __int128>(v) & ((static_cast<unsigned __int128>(1) << d) - 1);
    int r = 0;
    switch (vxrm) {
    case VXRM_RNU: r = bit(d - 1); break;
    case VXRM_RNE:
        r = bit(d - 1) & ((d > 1 && (below & ((static_cast<unsigned __int128>(1) << (d - 1)) - 1)) != 0) | bit(d));
        break;
    case VXRM_RDN: r = 0; break;
    case VXRM_ROD: r = !bit(d) && below != 0; break;
    }
    return (v >> d) + r;
}

// The OPM funct6es the integer side decodes, by name where the table is
// read more than once.
constexpr u32 F6_VWXUNARY0 = 0b010000;
constexpr u32 F6_VXUNARY0 = 0b010010;
constexpr u32 F6_VMUNARY0 = 0b010100;
constexpr u32 F6_VCOMPRESS = 0b010111;

}  // namespace

// OPIVV, OPIVX, OPIVI, OPMVV and OPMVX. Sources are read from a copy of the
// register file taken first, so that a destination overlapping a source
// (where that is legal) never feeds an element its own result, as reading
// every operand before writing does in sail.
void Hart::executeVectorInt(const Instr &instr) {
    const auto illegal = [&] { return Exception(EXCEPTION_ILLEGAL_INSTR, instr.raw); };
    const u32 f3 = instr.funct3();
    const u32 f6 = instr.funct6();
    const bool opm = f3 == OPMVV || f3 == OPMVX;
    const bool vv = f3 == OPIVV || f3 == OPMVV;
    const bool vi = f3 == OPIVI;
    const bool masked = !vm(instr);
    const unsigned vd = instr.rd(), vs1 = instr.rs1(), vs2 = instr.rs2();
    const VType vt(csrs.regs[VTYPE]);
    const u64 vl = csrs.regs[VL];
    const u64 vstart = csrs.regs[VSTART];
    const unsigned sew = 8u << (vt.sewPow - 3);
    const unsigned bytes = vt.sewBytes();
    const int lmul = vt.lmulPow;
    const u64 vlmax = vlmaxOf(vt.sewPow, lmul);
    const unsigned vxrm = (csrs.regs[VCSR] >> VCSR_VXRM_SHIFT) & 3;

    // Whatever else it needs, every instruction here reads vtype.
    if (vt.vill) throw illegal();

    alignas(16) u8 src[sizeof vregs];
    std::memcpy(src, vregs, sizeof vregs);
    const auto get = [&](unsigned reg, u64 i, unsigned b) {
        u64 v = 0;
        std::memcpy(&v, src + reg * VLEN_BYTES + i * b, b);
        return v;
    };
    const auto bit = [&](unsigned reg, u64 i) { return (src[reg * VLEN_BYTES + i / 8] >> (i % 8)) & 1; };
    const auto active = [&](u64 i) { return !masked || bit(0, i); };
    const auto saturated = [&] { csrs.regs[VCSR] |= 1; };

    // The second operand, element i's: vs1's, x[rs1]'s or the immediate's
    // low SEW bits. The immediate is sign-extended except where it is a
    // count or an index (shifts, slides, gathers), where it is uimm5.
    const bool uimm = vi && (f6 == 0b100101 || (f6 >= 0b101000 && f6 <= 0b101111)
                             || f6 == 0b001100 || f6 == 0b001110 || f6 == 0b001111);
    const u64 scalar = vi ? (uimm ? u64(vs1) : static_cast<u64>(sext(vs1, 5))) : regs[vs1];
    const auto op1 = [&](u64 i) { return vv ? get(vs1, i, bytes) : trunc(scalar, sew); };

    // The checks of sail's illegal_normal and its relatives. A nonzero
    // vstart is illegal for every arithmetic instruction (sail.json's
    // vstart.zero_required.arith), which also covers one past VLMAX.
    const auto requireStartZero = [&] { if (vstart != 0) throw illegal(); };
    const auto requireDest = [&] { if (masked && vd == 0) throw illegal(); };
    // A source read at SEW may not be v0 under a mask, which reads v0 at
    // EEW 1: one register, two EEWs.
    const auto requireSrc = [&](unsigned reg) { if (masked && reg == 0) throw illegal(); };
    const auto requireAligned = [&](unsigned reg, int emul) { if (!alignedGroup(reg, emul)) throw illegal(); };
    const auto checkSingle = [&] {
        requireStartZero();
        requireDest();
        requireAligned(vd, lmul);
        requireAligned(vs2, lmul);
        requireSrc(vs2);
        if (vv) {
            requireAligned(vs1, lmul);
            requireSrc(vs1);
        }
    };
    // Writes element results for the active body elements; inactive and
    // tail elements keep their values (sail's undisturbed choice).
    const auto each = [&](auto &&f) {
        for (u64 i = vstart; i < vl; ++i)
            if (active(i)) setVelt(vd, i, bytes, trunc(f(i), sew));
    };
    const auto signedOf = [&](u64 v) { return sext(v, sew); };
    const i64 smax = static_cast<i64>((u64(1) << (sew - 1)) - 1);
    const i64 smin = -smax - 1;
    const u64 umax = trunc(~0ull, sew);

    if (!opm) {
        switch (f6) {
        case 0b000000:  // vadd
            checkSingle();
            each([&](u64 i) { return get(vs2, i, bytes) + op1(i); });
            return;
        case 0b000010:  // vsub
            if (vi) throw illegal();
            checkSingle();
            each([&](u64 i) { return get(vs2, i, bytes) - op1(i); });
            return;
        case 0b000011:  // vrsub
            if (vv) throw illegal();
            checkSingle();
            each([&](u64 i) { return op1(i) - get(vs2, i, bytes); });
            return;
        case 0b000100: case 0b000101: case 0b000110: case 0b000111: {  // vminu vmin vmaxu vmax
            if (vi) throw illegal();
            checkSingle();
            const bool isSigned = f6 & 1, isMax = f6 & 2;
            each([&](u64 i) {
                const u64 a = get(vs2, i, bytes), b = op1(i);
                const bool less = isSigned ? signedOf(a) < signedOf(b) : a < b;
                return less != isMax ? a : b;
            });
            return;
        }
        case 0b001001:
            checkSingle();
            each([&](u64 i) { return get(vs2, i, bytes) & op1(i); });
            return;
        case 0b001010:
            checkSingle();
            each([&](u64 i) { return get(vs2, i, bytes) | op1(i); });
            return;
        case 0b001011:
            checkSingle();
            each([&](u64 i) { return get(vs2, i, bytes) ^ op1(i); });
            return;
        case 0b001100: {  // vrgather
            checkSingle();
            // The destination may overlap neither the table nor (.vv) the
            // indices: elements are read in any order.
            if (vd == vs2 || (vv && vd == vs1)) throw illegal();
            each([&](u64 i) {
                const u64 idx = vv ? get(vs1, i, bytes) : scalar;
                return idx < vlmax ? get(vs2, idx, bytes) : 0;
            });
            return;
        }
        case 0b001110:
            if (vv) {  // vrgatherei16: 16-bit indices at the EMUL that keeps SEW/LMUL's count
                const int emul = 4 - vt.sewPow + lmul;
                requireStartZero();
                requireDest();
                if (!validEmul(emul)) throw illegal();
                requireAligned(vs2, lmul);
                requireSrc(vs2);
                requireSrc(vs1);
                if (!disjointGroups(vs1, vd, emul, lmul) || !validSrcOverlap(vs1, 16, emul, vs2, sew, lmul)) throw illegal();
                if (vd == vs2) throw illegal();
                each([&](u64 i) {
                    const u64 idx = get(vs1, i, 2);
                    return idx < vlmax ? get(vs2, idx, bytes) : 0;
                });
                return;
            } else {  // vslideup: elements below the offset are left alone
                checkSingle();
                if (vd == vs2) throw illegal();
                each([&](u64 i) { return i >= scalar ? get(vs2, i - scalar, bytes) : get(vd, i, bytes); });
                return;
            }
        case 0b001111:  // vslidedown
            if (vv) throw illegal();
            checkSingle();
            each([&](u64 i) {
                return scalar < vlmax && i + scalar < vlmax ? get(vs2, i + scalar, bytes) : 0;
            });
            return;
        case 0b010000: case 0b010010: {  // vadc vsbc: v0 is the carry, not a mask
            if (f6 == 0b010010 && vi) throw illegal();
            if (!masked || vd == 0) throw illegal();
            requireStartZero();
            requireAligned(vd, lmul);
            requireAligned(vs2, lmul);
            if (vv) requireAligned(vs1, lmul);
            for (u64 i = vstart; i < vl; ++i) {
                const u64 a = get(vs2, i, bytes), b = op1(i), c = bit(0, i);
                setVelt(vd, i, bytes, trunc(f6 == 0b010000 ? a + b + c : a - b - c, sew));
            }
            return;
        }
        case 0b010001: case 0b010011: {  // vmadc vmsbc: the carry (borrow) out, as a mask
            if (f6 == 0b010011 && vi) throw illegal();
            requireStartZero();
            requireAligned(vs2, lmul);
            if (vv) requireAligned(vs1, lmul);
            for (u64 i = vstart; i < vl; ++i) {
                const unsigned __int128 a = get(vs2, i, bytes), b = op1(i);
                const unsigned c = masked ? bit(0, i) : 0;
                const bool out = f6 == 0b010001 ? ((a + b + c) >> sew) != 0 : a < b + c;
                setVmaskBit(vd, i, out);
            }
            return;
        }
        case 0b010111:
            requireStartZero();
            requireAligned(vd, lmul);
            if (vv) requireAligned(vs1, lmul);
            if (masked) {  // vmerge: every body element, from op1 where v0 is set
                if (vd == 0) throw illegal();
                requireAligned(vs2, lmul);
                if (vs2 == 0 || (vv && vs1 == 0)) throw illegal();
                for (u64 i = vstart; i < vl; ++i)
                    setVelt(vd, i, bytes, bit(0, i) ? op1(i) : get(vs2, i, bytes));
            } else {       // vmv.v.*: vs2 is not an operand and must be 0
                if (vs2 != 0) throw illegal();
                each([&](u64 i) { return op1(i); });
            }
            return;
        case 0b011000: case 0b011001: case 0b011010: case 0b011011:
        case 0b011100: case 0b011101: case 0b011110: case 0b011111: {
            // The compares: a mask, one bit per element. A mask destination
            // is not checked against the sources, as in sail.
            if ((f6 == 0b011010 || f6 == 0b011011) && vi) throw illegal();
            if ((f6 == 0b011110 || f6 == 0b011111) && vv) throw illegal();
            requireStartZero();
            requireAligned(vs2, lmul);
            requireSrc(vs2);
            if (vv) {
                requireAligned(vs1, lmul);
                requireSrc(vs1);
            }
            for (u64 i = vstart; i < vl; ++i) {
                if (!active(i)) continue;
                const u64 a = get(vs2, i, bytes), b = op1(i);
                const i64 sa = signedOf(a), sb = signedOf(b);
                bool r = false;
                switch (f6) {
                case 0b011000: r = a == b; break;
                case 0b011001: r = a != b; break;
                case 0b011010: r = a < b; break;
                case 0b011011: r = sa < sb; break;
                case 0b011100: r = a <= b; break;
                case 0b011101: r = sa <= sb; break;
                case 0b011110: r = a > b; break;
                case 0b011111: r = sa > sb; break;
                }
                setVmaskBit(vd, i, r);
            }
            return;
        }
        case 0b100000: case 0b100001: case 0b100010: case 0b100011: {  // vsaddu vsadd vssubu vssub
            if ((f6 & 2) && vi) throw illegal();
            checkSingle();
            const bool isSigned = f6 & 1, isSub = f6 & 2;
            each([&](u64 i) {
                const u64 a = get(vs2, i, bytes), b = op1(i);
                if (!isSigned) {
                    if (isSub) {
                        if (a < b) { saturated(); return u64(0); }
                        return a - b;
                    }
                    if (a + b > umax || a + b < a) { saturated(); return umax; }
                    return a + b;
                }
                const __int128 r = isSub ? static_cast<__int128>(signedOf(a)) - signedOf(b)
                                         : static_cast<__int128>(signedOf(a)) + signedOf(b);
                if (r > smax) { saturated(); return static_cast<u64>(smax); }
                if (r < smin) { saturated(); return static_cast<u64>(smin); }
                return static_cast<u64>(static_cast<i64>(r));
            });
            return;
        }
        case 0b100101:  // vsll
            checkSingle();
            each([&](u64 i) { return get(vs2, i, bytes) << (op1(i) & (sew - 1)); });
            return;
        case 0b100111:
            if (vi) {  // vmv<nr>r.v: whole registers, nr from simm5
                const unsigned nr = vs1 + 1;
                if (masked || (nr != 1 && nr != 2 && nr != 4 && nr != 8)) throw illegal();
                requireStartZero();
                if (vd % nr || vs2 % nr) throw illegal();
                std::memcpy(vregs + vd * VLEN_BYTES, src + vs2 * VLEN_BYTES, nr * VLEN_BYTES);
                return;
            }
            checkSingle();  // vsmul: (a * b) >> (SEW - 1), rounded; only -1 * -1 saturates
            each([&](u64 i) {
                const __int128 prod = static_cast<__int128>(signedOf(get(vs2, i, bytes))) * signedOf(op1(i));
                const __int128 r = roundShift(prod, sew - 1, vxrm);
                if (r > smax) { saturated(); return static_cast<u64>(smax); }
                return static_cast<u64>(static_cast<i64>(r));
            });
            return;
        case 0b101000:  // vsrl
            checkSingle();
            each([&](u64 i) { return get(vs2, i, bytes) >> (op1(i) & (sew - 1)); });
            return;
        case 0b101001:  // vsra
            checkSingle();
            each([&](u64 i) { return static_cast<u64>(signedOf(get(vs2, i, bytes)) >> (op1(i) & (sew - 1))); });
            return;
        case 0b101010: case 0b101011: {  // vssrl vssra
            checkSingle();
            const bool isSigned = f6 & 1;
            each([&](u64 i) {
                const u64 a = get(vs2, i, bytes);
                const __int128 v = isSigned ? static_cast<__int128>(signedOf(a)) : static_cast<__int128>(a);
                return static_cast<u64>(roundShift(v, op1(i) & (sew - 1), vxrm));
            });
            return;
        }
        case 0b101100: case 0b101101: case 0b101110: case 0b101111: {
            // vnsrl vnsra vnclipu vnclip: vs2 is 2*SEW wide, the shift
            // takes log2(2*SEW) bits.
            if (sew > 32 || !validEmul(lmul + 1)) throw illegal();
            requireStartZero();
            requireDest();
            requireAligned(vd, lmul);
            requireSrc(vs2);
            if (!validRegOverlap(vs2, vd, lmul + 1, lmul)) throw illegal();
            if (vv) {
                requireAligned(vs1, lmul);
                requireSrc(vs1);
            }
            const bool isSigned = f6 & 1, clip = f6 & 2;
            each([&](u64 i) {
                const u64 a = get(vs2, i, bytes * 2);
                const unsigned sh = op1(i) & (2 * sew - 1);
                const __int128 v = isSigned ? static_cast<__int128>(sext(a, 2 * sew)) : static_cast<__int128>(a);
                if (!clip) return static_cast<u64>(v >> sh);
                const __int128 r = roundShift(v, sh, vxrm);
                if (isSigned) {
                    if (r > smax) { saturated(); return static_cast<u64>(smax); }
                    if (r < smin) { saturated(); return static_cast<u64>(smin); }
                } else if (r > static_cast<__int128>(umax)) {
                    saturated();
                    return umax;
                }
                return static_cast<u64>(r);
            });
            return;
        }
        case 0b110000: case 0b110001: {  // vwredsumu vwredsum
            if (!vv) throw illegal();
            if (sew > 32) throw illegal();
            requireStartZero();
            requireAligned(vs2, lmul);
            requireSrc(vs2);
            if (vl == 0) return;
            u64 acc = get(vs1, 0, bytes * 2);
            for (u64 i = 0; i < vl; ++i)
                if (active(i)) {
                    const u64 a = get(vs2, i, bytes);
                    acc += f6 & 1 ? static_cast<u64>(signedOf(a)) : a;
                }
            setVelt(vd, 0, bytes * 2, trunc(acc, 2 * sew));
            return;
        }
        default:
            throw illegal();
        }
    }

    // OPMVV / OPMVX.
    switch (f6) {
    case 0b000000: case 0b000001: case 0b000010: case 0b000011:
    case 0b000100: case 0b000101: case 0b000110: case 0b000111: {
        // The single-width reductions: vs1[0] and the active elements of
        // vs2 into vd[0], with a vstart of 0 required (sail's mandatory).
        if (!vv) throw illegal();
        requireStartZero();
        requireAligned(vs2, lmul);
        requireSrc(vs2);
        if (vl == 0) return;
        u64 acc = get(vs1, 0, bytes);
        for (u64 i = 0; i < vl; ++i) {
            if (!active(i)) continue;
            const u64 a = get(vs2, i, bytes);
            switch (f6) {
            case 0b000000: acc += a; break;
            case 0b000001: acc &= a; break;
            case 0b000010: acc |= a; break;
            case 0b000011: acc ^= a; break;
            case 0b000100: acc = a < acc ? a : acc; break;
            case 0b000101: acc = signedOf(a) < signedOf(acc) ? a : acc; break;
            case 0b000110: acc = a > acc ? a : acc; break;
            case 0b000111: acc = signedOf(a) > signedOf(acc) ? a : acc; break;
            }
        }
        setVelt(vd, 0, bytes, trunc(acc, sew));
        return;
    }
    case 0b001000: case 0b001001: case 0b001010: case 0b001011: {
        // vaaddu vaadd vasubu vasub: the sum or difference with one more
        // bit, halved with vxrm's rounding.
        checkSingle();
        const bool isSigned = f6 & 1, isSub = f6 & 2;
        each([&](u64 i) {
            const u64 a = get(vs2, i, bytes), b = op1(i);
            const __int128 x = isSigned ? static_cast<__int128>(signedOf(a)) : static_cast<__int128>(a);
            const __int128 y = isSigned ? static_cast<__int128>(signedOf(b)) : static_cast<__int128>(b);
            return static_cast<u64>(roundShift(isSub ? x - y : x + y, 1, vxrm));
        });
        return;
    }
    case 0b001110:  // vslide1up
        if (vv) throw illegal();
        checkSingle();
        if (vd == vs2) throw illegal();
        each([&](u64 i) { return i == 0 ? trunc(scalar, sew) : get(vs2, i - 1, bytes); });
        return;
    case 0b001111:  // vslide1down
        if (vv) throw illegal();
        checkSingle();
        each([&](u64 i) { return i + 1 == vl ? trunc(scalar, sew) : get(vs2, i + 1, bytes); });
        return;
    case F6_VWXUNARY0:
        if (vv) {
            if (vs1 == 0b00000) {  // vmv.x.s
                if (masked) throw illegal();
                // sail.json's vstart.zero_required.scalar_move.
                requireStartZero();
                regs[vd] = static_cast<u64>(signedOf(get(vs2, 0, bytes)));
                return;
            }
            if (vs1 != 0b10000 && vs1 != 0b10001) throw illegal();
            // vcpop.m / vfirst.m, which need vstart 0 whatever sail.json says.
            requireStartZero();
            u64 count = 0;
            i64 first = -1;
            for (u64 i = 0; i < vl; ++i)
                if (active(i) && bit(vs2, i)) {
                    if (first < 0) first = static_cast<i64>(i);
                    ++count;
                }
            regs[vd] = vs1 == 0b10000 ? count : static_cast<u64>(first);
            return;
        }
        // vmv.s.x: vd[0] = x[rs1] when vl > 0; vs2 must be 0.
        if (masked || vs2 != 0) throw illegal();
        requireStartZero();
        if (vl > 0) setVelt(vd, 0, bytes, trunc(scalar, sew));
        return;
    case F6_VXUNARY0: {  // vzext.vf2/4/8, vsext.vf2/4/8
        if (!vv) throw illegal();
        unsigned factorPow;
        switch (vs1) {
        case 0b00110: case 0b00111: factorPow = 1; break;
        case 0b00100: case 0b00101: factorPow = 2; break;
        case 0b00010: case 0b00011: factorPow = 3; break;
        default: throw illegal();
        }
        const int srcEewPow = vt.sewPow - static_cast<int>(factorPow);
        const int srcEmul = lmul - static_cast<int>(factorPow);
        if (srcEewPow < 3 || !validEmul(srcEmul)) throw illegal();
        requireStartZero();
        requireDest();
        requireAligned(vd, lmul);
        requireSrc(vs2);
        if (!validRegOverlap(vs2, vd, srcEmul, lmul)) throw illegal();
        const unsigned srcBytes = 1u << (srcEewPow - 3);
        const bool isSigned = vs1 & 1;
        each([&](u64 i) {
            const u64 a = get(vs2, i, srcBytes);
            return isSigned ? static_cast<u64>(sext(a, srcBytes * 8)) : a;
        });
        return;
    }
    case F6_VMUNARY0: {
        if (!vv) throw illegal();
        if (vs1 == 0b10001) {  // vid.v; vs2 must be 0
            if (vs2 != 0) throw illegal();
            requireStartZero();
            requireDest();
            requireAligned(vd, lmul);
            each([&](u64 i) { return i; });
            return;
        }
        if (vs1 == 0b10000) {  // viota.m: a running count of vs2's active bits
            requireStartZero();
            requireDest();
            requireAligned(vd, lmul);
            if (vd == vs2) throw illegal();
            u64 sum = 0;
            for (u64 i = 0; i < vl; ++i) {
                if (!active(i)) continue;
                setVelt(vd, i, bytes, trunc(sum, sew));
                sum += bit(vs2, i);
            }
            return;
        }
        if (vs1 != 0b00001 && vs1 != 0b00010 && vs1 != 0b00011) throw illegal();
        // vmsbf (00001), vmsof (00010), vmsif (00011): against the first
        // active set bit of vs2.
        requireStartZero();
        requireDest();
        if (vd == vs2) throw illegal();
        bool found = false;
        for (u64 i = 0; i < vl; ++i) {
            if (!active(i)) continue;
            const bool set = bit(vs2, i);
            bool r;
            switch (vs1) {
            case 0b00001: r = !found && !set; break;
            case 0b00011: r = !found; break;
            default: r = !found && set; break;
            }
            if (set) found = true;
            setVmaskBit(vd, i, r);
        }
        return;
    }
    case F6_VCOMPRESS: {
        if (!vv || masked) throw illegal();
        requireStartZero();
        if (!disjointGroups(vs1, vd, 0, lmul) || vs2 == vd || !validSrcOverlap(vs2, sew, lmul, vs1, 1, 0))
            throw illegal();
        u64 out = 0;
        for (u64 i = 0; i < vl; ++i)
            if (bit(vs1, i)) setVelt(vd, out++, bytes, get(vs2, i, bytes));
        return;
    }
    case 0b011000: case 0b011001: case 0b011010: case 0b011011:
    case 0b011100: case 0b011101: case 0b011110: case 0b011111: {
        // The mask logicals, over vl bits.
        if (!vv || masked) throw illegal();
        requireStartZero();
        for (u64 i = vstart; i < vl; ++i) {
            const bool a = bit(vs2, i), b = bit(vs1, i);
            bool r = false;
            switch (f6) {
            case 0b011000: r = a && !b; break;
            case 0b011001: r = a && b; break;
            case 0b011010: r = a || b; break;
            case 0b011011: r = a != b; break;
            case 0b011100: r = a || !b; break;
            case 0b011101: r = !(a && b); break;
            case 0b011110: r = !(a || b); break;
            case 0b011111: r = a == b; break;
            }
            setVmaskBit(vd, i, r);
        }
        return;
    }
    case 0b100000: case 0b100001: case 0b100010: case 0b100011:
        // vdivu vdiv vremu vrem: x/0 is all ones and x%0 is x; the
        // overflowing signed min/-1 is min with remainder 0.
        checkSingle();
        each([&](u64 i) {
            const u64 a = get(vs2, i, bytes), b = op1(i);
            const bool rem = f6 & 2;
            if (!(f6 & 1)) {
                if (b == 0) return rem ? a : umax;
                return rem ? a % b : a / b;
            }
            const i64 sa = signedOf(a), sb = signedOf(b);
            if (sb == 0) return rem ? a : umax;
            if (sa == smin && sb == -1) return rem ? u64(0) : static_cast<u64>(smin);
            return static_cast<u64>(rem ? sa % sb : sa / sb);
        });
        return;
    case 0b100100: case 0b100101: case 0b100110: case 0b100111:
        // vmulhu vmul vmulhsu vmulh: the product's low or high SEW bits.
        checkSingle();
        each([&](u64 i) {
            const u64 a = get(vs2, i, bytes), b = op1(i);
            __int128 p;
            switch (f6) {
            case 0b100100: p = static_cast<__int128>(static_cast<unsigned __int128>(a) * b); break;
            case 0b100110: p = static_cast<__int128>(signedOf(a)) * static_cast<__int128>(b); break;
            default: p = static_cast<__int128>(signedOf(a)) * signedOf(b); break;
            }
            return static_cast<u64>(f6 == 0b100101 ? p : p >> sew);
        });
        return;
    case 0b101001: case 0b101011: case 0b101101: case 0b101111:
        // vmadd vnmsub vmacc vnmsac: vd is the third operand.
        checkSingle();
        each([&](u64 i) {
            const u64 a = get(vs2, i, bytes), b = op1(i), d = get(vd, i, bytes);
            switch (f6) {
            case 0b101001: return b * d + a;
            case 0b101011: return a - b * d;
            case 0b101101: return b * a + d;
            default: return d - b * a;
            }
        });
        return;
    case 0b110000: case 0b110001: case 0b110010: case 0b110011:
    case 0b110100: case 0b110101: case 0b110110: case 0b110111:
    case 0b111000: case 0b111010: case 0b111011:
    case 0b111100: case 0b111101: case 0b111110: case 0b111111: {
        // The widening ops: a 2*SEW result in a 2*LMUL group. The .w forms
        // (0b1101xx) take vs2 already wide.
        if (f6 == 0b111110 && vv) throw illegal();
        if (sew > 32 || !validEmul(lmul + 1)) throw illegal();
        const bool wideSrc = (f6 >> 2) == 0b1101;
        requireStartZero();
        requireDest();
        requireAligned(vd, lmul + 1);
        requireSrc(vs2);
        if (wideSrc) {
            requireAligned(vs2, lmul + 1);
        } else if (!validRegOverlap(vs2, vd, lmul, lmul + 1)) {
            throw illegal();
        }
        if (vv) {
            requireSrc(vs1);
            if (!validRegOverlap(vs1, vd, lmul, lmul + 1)) throw illegal();
        }
        const unsigned wide = 2 * sew;
        const auto u = [](u64 v) { return static_cast<__int128>(v); };
        for (u64 i = vstart; i < vl; ++i) {
            if (!active(i)) continue;
            const u64 a = get(vs2, i, wideSrc ? 2 * bytes : bytes), b = op1(i);
            const __int128 sa = wideSrc ? sext(a, wide) : signedOf(a), sb = signedOf(b);
            const __int128 ua = u(a), ub = u(b);
            const __int128 d = u(get(vd, i, 2 * bytes));
            __int128 r = 0;
            switch (f6) {
            case 0b110000: case 0b110100: r = ua + ub; break;   // vwaddu(.w)
            case 0b110001: case 0b110101: r = sa + sb; break;   // vwadd(.w)
            case 0b110010: case 0b110110: r = ua - ub; break;   // vwsubu(.w)
            case 0b110011: case 0b110111: r = sa - sb; break;   // vwsub(.w)
            case 0b111000: r = ua * ub; break;                  // vwmulu
            case 0b111010: r = sa * ub; break;                  // vwmulsu
            case 0b111011: r = sa * sb; break;                  // vwmul
            case 0b111100: r = d + ua * ub; break;              // vwmaccu
            case 0b111101: r = d + sa * sb; break;              // vwmacc
            case 0b111110: r = d + ub * sa; break;              // vwmaccus: x unsigned, vs2 signed
            case 0b111111: r = d + sb * ua; break;              // vwmaccsu: vs1 signed, vs2 unsigned
            }
            setVelt(vd, i, 2 * bytes, trunc(static_cast<u64>(r), wide));
        }
        return;
    }
    default:
        throw illegal();
    }
}

void Hart::executeVectorFp(const Instr &instr) {
    throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.raw);
}
