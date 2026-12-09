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

#include <bit>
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

// VS has to be on in mstatus, and in a guest in vsstatus too.
void Hart::requireVector(const Instr &instr) const {
    const auto off = [](u64 status) {
        return ((status >> MSTATUS_VS_SHIFT) & MSTATUS_FS_MASK) == MSTATUS_FS_OFF;
    };
    if (off(csrs.regs[MSTATUS]) || (csrs.virt && off(csrs.regs[VSSTATUS])))
        throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.raw);
}

void Hart::markVsDirty() { csrs.markDirty(MSTATUS_VS_SHIFT); }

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
            // Fault-only-first marks VS Dirty only once a field has been
            // loaded: a segment's first fields can load before a later one
            // faults, even at element 0, and then the trap leaves it Dirty.
            if (!faultFirst || i == 0) {
                access(addr, vd + j * stride, i, eewBytes);
                if (faultFirst) markVsDirty();
                continue;
            }
            // Fault-only-first: only element 0 may trap; a fault past it
            // ends the instruction there, with vl cut to the elements done.
            // The fields loaded before it stay loaded, as in sail.
            try {
                access(addr, vd + j * stride, i, eewBytes);
                markVsDirty();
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
    // vror.vi takes a sixth bit from funct6's lowest.
    const bool uimm = vi && (f6 == 0b100101 || (f6 >= 0b101000 && f6 <= 0b101111)
                             || f6 == 0b001100 || f6 == 0b001110 || f6 == 0b001111
                             || f6 == 0b110101);
    const bool ror6 = vi && (f6 >> 1) == 0b01010;
    const u64 scalar = ror6 ? (u64(f6 & 1) << 5 | vs1)
                     : vi ? (uimm ? u64(vs1) : static_cast<u64>(sext(vs1, 5))) : regs[vs1];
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
    // `unary`: vs1 picks the operation and is no register.
    const auto checkSingle = [&](bool unary = false) {
        requireStartZero();
        requireDest();
        requireAligned(vd, lmul);
        requireAligned(vs2, lmul);
        requireSrc(vs2);
        if (vv && !unary) {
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
        case 0b000001:  // vandn (Zvkb): vs2 & ~(vs1 or x[rs1])
            if (vi) throw illegal();
            checkSingle();
            each([&](u64 i) { return get(vs2, i, bytes) & ~op1(i); });
            return;
        case 0b010100: case 0b010101: {
            // vror, and vrol (010101) but for .vi, where 010101 is vror
            // with the immediate's sixth bit set (Zvkb). The amount takes
            // log2(SEW) bits.
            checkSingle();
            const bool left = f6 & 1 && !vi;
            each([&](u64 i) {
                const u64 a = get(vs2, i, bytes);
                unsigned sh = op1(i) & (sew - 1);
                if (left && sh) sh = sew - sh;
                return sh ? (a >> sh) | (a << (sew - sh)) : a;
            });
            return;
        }
        case 0b110101: {
            // vwsll (Zvbb): vs2 zero-extended to 2*SEW and shifted left by
            // the amount's low log2(2*SEW) bits; .vi's immediate is uimm5.
            if (sew > 32 || !validEmul(lmul + 1)) throw illegal();
            requireStartZero();
            requireDest();
            requireAligned(vd, lmul + 1);
            requireSrc(vs2);
            if (!validRegOverlap(vs2, vd, lmul, lmul + 1)) throw illegal();
            if (vv) {
                requireSrc(vs1);
                if (!validRegOverlap(vs1, vd, lmul, lmul + 1)) throw illegal();
            }
            const unsigned wide = 2 * sew;
            for (u64 i = vstart; i < vl; ++i)
                if (active(i))
                    setVelt(vd, i, 2 * bytes, trunc(get(vs2, i, bytes) << (op1(i) & (wide - 1)), wide));
            return;
        }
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
            requireSrc(vs2);
            requireSrc(vs1);
            if (!validSrcOverlap(vs2, sew, lmul, vs1, 2 * sew, 0)) throw illegal();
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
        requireSrc(vs1);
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
    case F6_VXUNARY0: {  // vzext.vf2/4/8, vsext.vf2/4/8, and Zvbb's unary ops
        if (!vv) throw illegal();
        if (vs1 >= 0b01000) {
            // vbrev8 vrev8 (Zvkb), vbrev vclz vctz vcpop.v (Zvbb), element
            // by element at SEW.
            if (vs1 == 0b01011 || vs1 > 0b01110) throw illegal();
            checkSingle(true);
            const auto brev8 = [](u64 v) {
                v = ((v >> 1) & 0x5555555555555555ull) | ((v & 0x5555555555555555ull) << 1);
                v = ((v >> 2) & 0x3333333333333333ull) | ((v & 0x3333333333333333ull) << 2);
                return ((v >> 4) & 0x0f0f0f0f0f0f0f0full) | ((v & 0x0f0f0f0f0f0f0f0full) << 4);
            };
            const auto rev8 = [&](u64 v) { return __builtin_bswap64(v) >> (64 - sew); };
            each([&](u64 i) -> u64 {
                const u64 a = get(vs2, i, bytes);
                switch (vs1) {
                case 0b01000: return brev8(a);
                case 0b01001: return rev8(a);
                case 0b01010: return rev8(brev8(a));
                case 0b01100: return a ? __builtin_clzll(a) - (64 - sew) : sew;
                case 0b01101: return a ? __builtin_ctzll(a) : sew;
                default: return __builtin_popcountll(a);
                }
            });
            return;
        }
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

namespace {

// The vector estimate instructions' 7-bit tables, indexed by the
// significand's top bits (and, for the square root, the exponent's lowest).
constexpr u8 RSQRT7_TABLE[128] = {
    52, 51, 50, 48, 47, 46, 44, 43, 42, 41, 40, 39, 38, 36, 35, 34,
    33, 32, 31, 30, 30, 29, 28, 27, 26, 25, 24, 23, 23, 22, 21, 20,
    19, 19, 18, 17, 16, 16, 15, 14, 14, 13, 12, 12, 11, 10, 10, 9,
    9, 8, 7, 7, 6, 6, 5, 4, 4, 3, 3, 2, 2, 1, 1, 0,
    127, 125, 123, 121, 119, 118, 116, 114, 113, 111, 109, 108, 106, 105, 103, 102,
    100, 99, 97, 96, 95, 93, 92, 91, 90, 88, 87, 86, 85, 84, 83, 82,
    80, 79, 78, 77, 76, 75, 74, 73, 72, 71, 70, 70, 69, 68, 67, 66,
    65, 64, 63, 63, 62, 61, 60, 59, 59, 58, 57, 56, 56, 55, 54, 53,
};
constexpr u8 RECIP7_TABLE[128] = {
    127, 125, 123, 121, 119, 117, 116, 114, 112, 110, 109, 107, 105, 104, 102, 100,
    99, 97, 96, 94, 93, 91, 90, 88, 87, 85, 84, 83, 81, 80, 79, 77,
    76, 75, 74, 72, 71, 70, 69, 68, 66, 65, 64, 63, 62, 61, 60, 59,
    58, 57, 56, 55, 54, 53, 52, 51, 50, 49, 48, 47, 46, 45, 44, 43,
    42, 41, 40, 40, 39, 38, 37, 36, 35, 35, 34, 33, 32, 31, 31, 30,
    29, 28, 28, 27, 26, 25, 25, 24, 23, 23, 22, 21, 21, 20, 19, 19,
    18, 17, 17, 16, 15, 15, 14, 14, 13, 12, 12, 11, 11, 10, 9, 9,
    8, 8, 7, 7, 6, 5, 5, 4, 4, 3, 3, 2, 2, 1, 1, 0,
};

// One format's field widths, for the estimates.
struct FpLayout {
    unsigned expBits, sigBits;
    u64 canonicalNan;
    explicit FpLayout(softfp::Fmt fmt)
        : expBits(fmt == softfp::Fmt::D ? 11 : 8), sigBits(fmt == softfp::Fmt::D ? 52 : 23),
          canonicalNan(fmt == softfp::Fmt::D ? softfp::F64_CANONICAL_NAN : softfp::F32_CANONICAL_NAN) {}
    u64 expMask() const { return (u64(1) << expBits) - 1; }
    u64 sigMask() const { return (u64(1) << sigBits) - 1; }
    u64 pack(u64 sign, u64 exp, u64 sig) const {
        return (sign << (expBits + sigBits)) | ((exp & expMask()) << sigBits) | (sig & sigMask());
    }
    u64 inf(u64 sign) const { return pack(sign, expMask(), 0); }
};

// FCLASS's bits, by name, for the estimates' special cases.
constexpr u32 CLASS_NEG_INF = 1 << 0, CLASS_NEG_NORMAL = 1 << 1, CLASS_NEG_SUBNORMAL = 1 << 2,
              CLASS_NEG_ZERO = 1 << 3, CLASS_POS_ZERO = 1 << 4, CLASS_POS_SUBNORMAL = 1 << 5,
              CLASS_POS_INF = 1 << 7, CLASS_SNAN = 1 << 8, CLASS_QNAN = 1 << 9;

// A subnormal's significand normalized: the exponent it would have (zero or
// below) and the significand with its leading one shifted out.
void normalize(const FpLayout &f, u64 &exp, u64 &sig, unsigned &leadingZeros) {
    leadingZeros = static_cast<unsigned>(std::countl_zero(sig << (64 - f.sigBits)));
    exp = static_cast<u64>(-static_cast<i64>(leadingZeros));
    sig = (sig << (1 + leadingZeros)) & f.sigMask();
}

// vfrsqrt7: 1/sqrt(x) to 7 bits, the spec's table and special cases.
u64 rsqrt7(softfp::Fmt fmt, u64 a, unsigned &flags) {
    const FpLayout f(fmt);
    const u32 cls = softfp::classify(fmt, a);
    if (cls & (CLASS_NEG_INF | CLASS_NEG_NORMAL | CLASS_NEG_SUBNORMAL | CLASS_SNAN)) {
        flags |= softfp::FLAG_NV;
        return f.canonicalNan;
    }
    if (cls & CLASS_QNAN) return f.canonicalNan;
    if (cls & (CLASS_NEG_ZERO | CLASS_POS_ZERO)) {
        flags |= softfp::FLAG_DZ;
        return f.inf(cls & CLASS_NEG_ZERO ? 1 : 0);
    }
    if (cls & CLASS_POS_INF) return 0;
    u64 exp = (a >> f.sigBits) & f.expMask(), sig = a & f.sigMask();
    if (cls & CLASS_POS_SUBNORMAL) {
        unsigned lz;
        normalize(f, exp, sig, lz);
    }
    const unsigned idx = static_cast<unsigned>(((exp & 1) << 6) | (sig >> (f.sigBits - 6)));
    const i64 bias = (i64(1) << (f.expBits - 1)) - 1;
    const u64 outExp = static_cast<u64>((3 * bias - 1 - static_cast<i64>(exp)) / 2);
    return f.pack(0, outExp, u64(RSQRT7_TABLE[idx]) << (f.sigBits - 7));
}

// vfrec7: 1/x to 7 bits. A subnormal small enough that its reciprocal
// overflows rounds per rm to infinity or the largest finite value.
u64 recip7(softfp::Fmt fmt, u64 a, unsigned rm, unsigned &flags) {
    const FpLayout f(fmt);
    const u32 cls = softfp::classify(fmt, a);
    const u64 sign = a >> (f.expBits + f.sigBits) & 1;
    if (cls & (CLASS_NEG_INF | CLASS_POS_INF)) return f.pack(sign, 0, 0);
    if (cls & (CLASS_NEG_ZERO | CLASS_POS_ZERO)) {
        flags |= softfp::FLAG_DZ;
        return f.inf(sign);
    }
    if (cls & CLASS_SNAN) {
        flags |= softfp::FLAG_NV;
        return f.canonicalNan;
    }
    if (cls & CLASS_QNAN) return f.canonicalNan;
    u64 exp = (a >> f.sigBits) & f.expMask(), sig = a & f.sigMask();
    if (cls & (CLASS_NEG_SUBNORMAL | CLASS_POS_SUBNORMAL)) {
        unsigned lz;
        normalize(f, exp, sig, lz);
        if (lz > 1) {
            flags |= softfp::FLAG_NX | softfp::FLAG_OF;
            const bool toMax = rm == softfp::RM_RTZ || (rm == softfp::RM_RDN && !sign)
                            || (rm == softfp::RM_RUP && sign);
            return toMax ? f.pack(sign, f.expMask() - 1, f.sigMask()) : f.inf(sign);
        }
    }
    const unsigned idx = static_cast<unsigned>(sig >> (f.sigBits - 7));
    const i64 bias = (i64(1) << (f.expBits - 1)) - 1;
    u64 outExp = static_cast<u64>(2 * bias - 1 - static_cast<i64>(exp)) & f.expMask();
    u64 outSig = u64(RECIP7_TABLE[idx]) << (f.sigBits - 7);
    if (outExp == 0) {
        outSig = (outSig >> 1) | (u64(1) << (f.sigBits - 1));
    } else if (outExp == f.expMask()) {
        outExp = 0;
        outSig = (outSig >> 2) | (u64(1) << (f.sigBits - 2));
    }
    return f.pack(sign, outExp, outSig);
}

// An f32 converted to a 16-bit integer: through 32 bits, then saturated,
// where saturating raises NV alone (sail's riscv_f32ToI16).
u64 toInt16(u64 a, bool isSigned, unsigned rm, unsigned &flags) {
    unsigned f = 0;
    const u64 r = softfp::toInt(softfp::Fmt::S, a, 32, isSigned, rm, f);
    if (isSigned) {
        const i64 v = static_cast<i32>(r);
        if (v > 0x7fff) { flags |= softfp::FLAG_NV; return 0x7fff; }
        if (v < -0x8000) { flags |= softfp::FLAG_NV; return 0x8000; }
    } else if (static_cast<u32>(r) > 0xffff) {
        flags |= softfp::FLAG_NV;
        return 0xffff;
    }
    flags |= f;
    return r & 0xffff;
}

}  // namespace

// OPFVV and OPFVF. Only SEW 32 and 64 have arithmetic (no Zvfh); SEW 16
// reaches the conversions between 16-bit integers and singles, and
// Zvfhmin's between halves and singles. Every one
// needs F's state on (mstatus.FS) and a valid frm, even those that round
// nothing, as in sail.
void Hart::executeVectorFp(const Instr &instr) {
    using softfp::Fmt;
    const auto illegal = [&] { return Exception(EXCEPTION_ILLEGAL_INSTR, instr.raw); };
    requireFpu(instr);
    const u32 f6 = instr.funct6();
    const bool vv = instr.funct3() == OPFVV;
    const bool masked = !vm(instr);
    const unsigned vd = instr.rd(), vs1 = instr.rs1(), vs2 = instr.rs2();
    const VType vt(csrs.regs[VTYPE]);
    const u64 vl = csrs.regs[VL];
    const u64 vstart = csrs.regs[VSTART];
    const unsigned sew = 8u << (vt.sewPow - 3);
    const unsigned bytes = vt.sewBytes();
    const int lmul = vt.lmulPow;
    if (vt.vill) throw illegal();
    const unsigned rm = (csrs.regs[FCSR] >> FCSR_FRM_SHIFT) & 7;
    if (rm > softfp::RM_RMM) throw illegal();

    alignas(16) u8 src[sizeof vregs];
    std::memcpy(src, vregs, sizeof vregs);
    const auto get = [&](unsigned reg, u64 i, unsigned b) {
        u64 v = 0;
        std::memcpy(&v, src + reg * VLEN_BYTES + i * b, b);
        return v;
    };
    const auto bit = [&](unsigned reg, u64 i) { return (src[reg * VLEN_BYTES + i / 8] >> (i % 8)) & 1; };
    const auto active = [&](u64 i) { return !masked || bit(0, i); };
    unsigned flags = 0;

    const bool arith = sew == 32 || sew == 64;
    const Fmt fmt = sew == 64 ? Fmt::D : Fmt::S;
    const auto requireArith = [&] { if (!arith) throw illegal(); };
    // The widening forms take singles to doubles: SEW 32 only.
    const auto requireWiden = [&] { if (sew != 32 || !validEmul(lmul + 1)) throw illegal(); };
    const auto requireStartZero = [&] { if (vstart != 0) throw illegal(); };
    const auto requireDest = [&] { if (masked && vd == 0) throw illegal(); };
    const auto requireSrc = [&](unsigned reg) { if (masked && reg == 0) throw illegal(); };
    const auto requireAligned = [&](unsigned reg, int emul) { if (!alignedGroup(reg, emul)) throw illegal(); };
    // `unary`: vs1 selects the operation rather than naming a register.
    const auto checkSingle = [&](bool unary = false) {
        requireArith();
        requireStartZero();
        requireDest();
        requireAligned(vd, lmul);
        requireAligned(vs2, lmul);
        requireSrc(vs2);
        if (vv && !unary) {
            requireAligned(vs1, lmul);
            requireSrc(vs1);
        }
    };
    // f[rs1] at SEW, unboxed; read only once SEW is known to be 32 or 64.
    const auto scalar = [&] { return readFp(fmt, vs1); };
    const auto each = [&](auto &&f) {
        const u64 fs = vv ? 0 : scalar();
        for (u64 i = vstart; i < vl; ++i)
            if (active(i)) setVelt(vd, i, bytes, f(i, vv ? get(vs1, i, bytes) : fs));
    };
    const auto signBit = u64(1) << (sew - 1);

    switch (f6) {
    case 0b000000: case 0b000010: case 0b000100: case 0b000110:
    case 0b001000: case 0b001001: case 0b001010:
    case 0b100000: case 0b100100:
        checkSingle();
        each([&](u64 i, u64 b) -> u64 {
            const u64 a = get(vs2, i, bytes);
            switch (f6) {
            case 0b000000: return softfp::add(fmt, a, b, rm, flags);
            case 0b000010: return softfp::sub(fmt, a, b, rm, flags);
            case 0b000100: return softfp::min(fmt, a, b, flags);
            case 0b000110: return softfp::max(fmt, a, b, flags);
            case 0b001000: return (a & ~signBit) | (b & signBit);
            case 0b001001: return (a & ~signBit) | (~b & signBit);
            case 0b001010: return a ^ (b & signBit);
            case 0b100000: return softfp::div(fmt, a, b, rm, flags);
            default: return softfp::mul(fmt, a, b, rm, flags);
            }
        });
        break;
    case 0b100001: case 0b100111:  // vfrdiv.vf vfrsub.vf: the scalar first
        if (vv) throw illegal();
        checkSingle();
        each([&](u64 i, u64 b) {
            const u64 a = get(vs2, i, bytes);
            return f6 == 0b100001 ? softfp::div(fmt, b, a, rm, flags) : softfp::sub(fmt, b, a, rm, flags);
        });
        break;
    case 0b001110:  // vfslide1up.vf
        if (vv) throw illegal();
        checkSingle();
        if (vd == vs2) throw illegal();
        each([&](u64 i, u64 b) { return i == 0 ? b : get(vs2, i - 1, bytes); });
        break;
    case 0b001111:  // vfslide1down.vf
        if (vv) throw illegal();
        checkSingle();
        each([&](u64 i, u64 b) { return i + 1 == vl ? b : get(vs2, i + 1, bytes); });
        break;
    case 0b101000: case 0b101001: case 0b101010: case 0b101011:
    case 0b101100: case 0b101101: case 0b101110: case 0b101111: {
        // vfmadd vfnmadd vfmsub vfnmsub (vd is a factor) and vfmacc
        // vfnmacc vfmsac vfnmsac (vd is the addend); bit 0 negates the
        // product, bit 1 the addend unless bit 0 does it too.
        checkSingle();
        const bool vdFactor = !(f6 & 0b100);
        const bool negProduct = f6 & 1;
        const bool negAddend = ((f6 >> 1) & 1) != negProduct;
        each([&](u64 i, u64 b) {
            const u64 a = get(vs2, i, bytes), d = get(vd, i, bytes);
            return vdFactor ? softfp::mulAdd(fmt, b, d, a, negProduct, negAddend, rm, flags)
                            : softfp::mulAdd(fmt, b, a, d, negProduct, negAddend, rm, flags);
        });
        break;
    }
    case 0b110000: case 0b110010: case 0b110100: case 0b110110: case 0b111000:
    case 0b111100: case 0b111101: case 0b111110: case 0b111111: {
        // The widening ops: singles in, doubles out; the .w forms take vs2
        // already double.
        requireWiden();
        requireStartZero();
        requireDest();
        requireAligned(vd, lmul + 1);
        requireSrc(vs2);
        const bool wideSrc = f6 == 0b110100 || f6 == 0b110110;
        if (wideSrc) requireAligned(vs2, lmul + 1);
        else if (!validRegOverlap(vs2, vd, lmul, lmul + 1)) throw illegal();
        if (vv) {
            requireSrc(vs1);
            if (!validRegOverlap(vs1, vd, lmul, lmul + 1)) throw illegal();
        }
        const auto widen = [&](u64 x) { return softfp::convert(Fmt::D, Fmt::S, x, rm, flags); };
        const u64 fs = vv ? 0 : readFp(Fmt::S, vs1);
        for (u64 i = vstart; i < vl; ++i) {
            if (!active(i)) continue;
            const u64 a = wideSrc ? get(vs2, i, 8) : widen(get(vs2, i, 4));
            const u64 b = widen(vv ? get(vs1, i, 4) : fs);
            const u64 d = get(vd, i, 8);
            u64 r;
            switch (f6) {
            case 0b110000: case 0b110100: r = softfp::add(Fmt::D, a, b, rm, flags); break;
            case 0b110010: case 0b110110: r = softfp::sub(Fmt::D, a, b, rm, flags); break;
            case 0b111000: r = softfp::mul(Fmt::D, a, b, rm, flags); break;
            default: {
                const bool negProduct = f6 & 1;
                const bool negAddend = ((f6 >> 1) & 1) != negProduct;
                r = softfp::mulAdd(Fmt::D, b, a, d, negProduct, negAddend, rm, flags);
                break;
            }
            }
            setVelt(vd, i, 8, r);
        }
        break;
    }
    case 0b011000: case 0b011001: case 0b011011: case 0b011100:
    case 0b011101: case 0b011111: {
        // The compares, into a mask; vmfgt and vmfge exist only as .vf.
        if (vv && (f6 == 0b011101 || f6 == 0b011111)) throw illegal();
        requireArith();
        requireStartZero();
        requireAligned(vs2, lmul);
        requireSrc(vs2);
        if (vv) {
            requireAligned(vs1, lmul);
            requireSrc(vs1);
        }
        const u64 fs = vv ? 0 : scalar();
        for (u64 i = vstart; i < vl; ++i) {
            if (!active(i)) continue;
            const u64 a = get(vs2, i, bytes), b = vv ? get(vs1, i, bytes) : fs;
            bool r;
            switch (f6) {
            case 0b011000: r = softfp::eq(fmt, a, b, flags); break;
            case 0b011001: r = softfp::le(fmt, a, b, flags); break;
            case 0b011011: r = softfp::lt(fmt, a, b, flags); break;
            case 0b011100: r = !softfp::eq(fmt, a, b, flags); break;
            case 0b011101: r = softfp::lt(fmt, b, a, flags); break;
            default: r = softfp::le(fmt, b, a, flags); break;
            }
            setVmaskBit(vd, i, r);
        }
        break;
    }
    case 0b010111: {  // vfmerge.vfm (masked) / vfmv.v.f
        if (vv) throw illegal();
        requireArith();
        requireStartZero();
        requireAligned(vd, lmul);
        const u64 fs = scalar();
        if (masked) {
            if (vd == 0 || vs2 == 0) throw illegal();
            requireAligned(vs2, lmul);
            for (u64 i = vstart; i < vl; ++i) setVelt(vd, i, bytes, bit(0, i) ? fs : get(vs2, i, bytes));
        } else {
            if (vs2 != 0) throw illegal();
            for (u64 i = vstart; i < vl; ++i) setVelt(vd, i, bytes, fs);
        }
        break;
    }
    case 0b010000:
        requireArith();
        if (masked) throw illegal();
        // sail.json's vstart.zero_required.scalar_move.
        requireStartZero();
        if (vv) {  // vfmv.f.s
            if (vs1 != 0) throw illegal();
            writeFp(fmt, vd, get(vs2, 0, bytes));
        } else {   // vfmv.s.f
            if (vs2 != 0) throw illegal();
            if (vl > 0) setVelt(vd, 0, bytes, scalar());
        }
        break;
    case 0b010011: {  // VFUNARY1: vfsqrt, vfrsqrt7, vfrec7, vfclass
        if (!vv) throw illegal();
        if (vs1 != 0b00000 && vs1 != 0b00100 && vs1 != 0b00101 && vs1 != 0b10000) throw illegal();
        checkSingle(true);
        each([&](u64 i, u64) -> u64 {
            const u64 a = get(vs2, i, bytes);
            switch (vs1) {
            case 0b00000: return softfp::sqrt(fmt, a, rm, flags);
            case 0b00100: return rsqrt7(fmt, a, flags);
            case 0b00101: return recip7(fmt, a, rm, flags);
            default: return softfp::classify(fmt, a);
            }
        });
        break;
    }
    case 0b010010: {  // VFUNARY0: the conversions, picked by vs1
        if (!vv) throw illegal();
        const unsigned kind = vs1 >> 3;   // 0 single-width, 1 widening, 2 narrowing
        const unsigned op = vs1 & 7;
        // op: 0 f->xu, 1 f->x, 2 xu->f, 3 x->f, 4 f->f, 5 f->f round-to-odd,
        // 6 f->xu RTZ, 7 f->x RTZ.
        const unsigned opRm = op >= 6 ? softfp::RM_RTZ : rm;
        const bool isSigned = op & 1;
        if (kind == 0) {
            if (op == 4 || op == 5) throw illegal();
            checkSingle(true);
            each([&](u64 i, u64) -> u64 {
                const u64 a = get(vs2, i, bytes);
                if (op == 2 || op == 3) return softfp::fromInt(fmt, a, sew, isSigned, opRm, flags);
                return trunc(softfp::toInt(fmt, a, sew, isSigned, opRm, flags), sew);
            });
            break;
        }
        if (kind > 2) throw illegal();
        // Which SEWs each conversion has: F->F between singles and doubles
        // (SEW 32), and between halves and singles (SEW 16, Zvfhmin; not
        // round-to-odd, which is Zvfh's), integer->float from 16 (into singles) or 32, float->
        // integer from singles (SEW 32) widening, and narrowing from
        // singles into 16 bits or from doubles into 32.
        bool ok;
        if (kind == 1) {
            ok = op == 5 ? false : (op == 2 || op == 3 || op == 4) ? (sew == 16 || sew == 32) : sew == 32;
        } else {
            ok = (op == 2 || op == 3 || op == 5) ? sew == 32 : (sew == 16 || sew == 32);
        }
        if (!ok || !validEmul(lmul + 1)) throw illegal();
        requireStartZero();
        requireDest();
        requireSrc(vs2);
        if (kind == 1) {
            requireAligned(vd, lmul + 1);
            if (!validRegOverlap(vs2, vd, lmul, lmul + 1)) throw illegal();
            for (u64 i = vstart; i < vl; ++i) {
                if (!active(i)) continue;
                const u64 a = get(vs2, i, bytes);
                u64 r;
                if (op == 4) {
                    r = sew == 16 ? softfp::convert(Fmt::S, Fmt::H, a, rm, flags)
                                  : softfp::convert(Fmt::D, Fmt::S, a, rm, flags);
                } else if (op == 2 || op == 3) {
                    // A 16-bit integer becomes a single, a 32-bit one a double.
                    const u64 x = isSigned ? static_cast<u64>(sext(a, sew)) : a;
                    r = softfp::fromInt(sew == 16 ? Fmt::S : Fmt::D, x, 64, isSigned, opRm, flags);
                } else {
                    r = softfp::toInt(Fmt::S, a, 64, isSigned, opRm, flags);
                }
                setVelt(vd, i, 2 * bytes, r);
            }
        } else {
            requireAligned(vd, lmul);
            if (!validRegOverlap(vs2, vd, lmul + 1, lmul)) throw illegal();
            for (u64 i = vstart; i < vl; ++i) {
                if (!active(i)) continue;
                const u64 a = get(vs2, i, 2 * bytes);
                u64 r;
                if (op == 4) {
                    r = sew == 16 ? softfp::convert(Fmt::H, Fmt::S, a, rm, flags)
                                  : softfp::convert(Fmt::S, Fmt::D, a, rm, flags);
                } else if (op == 5) {
                    // Round to odd: truncate, and jam a 1 into the lowest
                    // bit of anything inexact.
                    unsigned f = 0;
                    r = softfp::convert(Fmt::S, Fmt::D, a, softfp::RM_RTZ, f);
                    if ((f & softfp::FLAG_NX) && softfp::classify(Fmt::S, r) & ~(CLASS_SNAN | CLASS_QNAN)) r |= 1;
                    flags |= f;
                } else if (op == 2 || op == 3) {
                    r = softfp::fromInt(Fmt::S, a, 64, isSigned, opRm, flags);
                } else if (sew == 16) {
                    r = toInt16(a, isSigned, opRm, flags);
                } else {
                    r = trunc(softfp::toInt(Fmt::D, a, 32, isSigned, opRm, flags), 32);
                }
                setVelt(vd, i, bytes, r);
            }
        }
        break;
    }
    case 0b000001: case 0b000011: case 0b000101: case 0b000111: {
        // vfredusum vfredosum vfredmin vfredmax: in element order, the
        // unordered sum too, as sail and Spike both do it.
        if (!vv) throw illegal();
        requireArith();
        requireStartZero();
        requireAligned(vs2, lmul);
        requireSrc(vs2);
        requireSrc(vs1);
        if (vl == 0) break;
        u64 acc = get(vs1, 0, bytes);
        for (u64 i = 0; i < vl; ++i) {
            if (!active(i)) continue;
            const u64 a = get(vs2, i, bytes);
            if (f6 == 0b000101) acc = softfp::min(fmt, acc, a, flags);
            else if (f6 == 0b000111) acc = softfp::max(fmt, acc, a, flags);
            else acc = softfp::add(fmt, acc, a, rm, flags);
        }
        setVelt(vd, 0, bytes, acc);
        break;
    }
    case 0b110001: case 0b110011: {  // vfwredusum vfwredosum
        if (!vv || sew != 32) throw illegal();
        requireStartZero();
        requireSrc(vs2);
        requireSrc(vs1);
        if (!validSrcOverlap(vs2, sew, lmul, vs1, 2 * sew, 0)) throw illegal();
        if (vl == 0) break;
        u64 acc = get(vs1, 0, 8);
        for (u64 i = 0; i < vl; ++i)
            if (active(i))
                acc = softfp::add(Fmt::D, acc, softfp::convert(Fmt::D, Fmt::S, get(vs2, i, 4), rm, flags), rm, flags);
        setVelt(vd, 0, 8, acc);
        break;
    }
    default:
        throw illegal();
    }
    accrueFflags(flags);
}
