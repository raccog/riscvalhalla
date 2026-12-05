// Zimt and Svatag (see the comment below): kept out of rv64gc.cpp, so that
// the interpreter's hot code is laid out as it was before them.
#include "rv64gc.h"

#include <algorithm>
#include <bit>

namespace {
[[noreturn]] void throwAccessFault(Access type, u64 addr) {
    throw Exception(type == Access::Load ? EXCEPTION_LOAD_ACCESS
                    : type == Access::Store ? EXCEPTION_STORE_ACCESS
                                            : EXCEPTION_INSTR_ACCESS,
                    addr);
}
}  // namespace

// Zimt, the RISC-V memory-tagging draft (riscv/riscv-memory-tagging, Nov
// 2026), with Svatag's tag table, for U-mode (senvcfg.MT_MODE, svittu) and
// S-mode (menvcfg.MT_MODE, svitts). A pointer carries a 4-bit tag in bits
// 63:60, which pointer masking leaves out of the address; each 16-byte chunk
// of memory has a 4-bit tag in the mode's tag table, two to a byte (the even
// chunk's in the low nibble) at base + (vaddr >> 5), wrapping. A checked
// access compares the two, chunk by chunk.

int Hart::tagPriv(bool current) const {
    if (!zimt) return -1;
    const auto on = [](u64 envcfg) {
        const u64 pmm = (envcfg & ENVCFG_PMM_MASK) >> ENVCFG_PMM_SHIFT;
        return ((envcfg & ENVCFG_MT_MASK) >> ENVCFG_MT_SHIFT) == ENVCFG_MT_TAG4
            && (pmm == ENVCFG_PMM_PMLEN7 || pmm == ENVCFG_PMM_PMLEN16);
    };
    u64 priv = csrs.privilege;
    bool virt = csrs.virt;
    if (!current) {
        // An access: at MPRV's privilege (mstatus.MTAG_I, the draft's
        // opt-out, is not implemented, so it reads as clear), never a
        // hypervisor load or store's, and not under MXR, which turns
        // masking off.
        const u64 mstatus = csrs.regs[MSTATUS];
        if (forcedVirt || (mstatus & MSTATUS_MXR)) return -1;
        if (mstatus & MSTATUS_MPRV) {
            priv = (mstatus >> MSTATUS_MPP_SHIFT) & MSTATUS_MPP_MASK;
            virt = (mstatus & MSTATUS_MPV) && priv != PRIV_M;
        }
    }
    if (virt) return -1;
    if (priv == PRIV_U && on(csrs.regs[SENVCFG])) return PRIV_U;
    if (priv == PRIV_S && on(csrs.regs[MENVCFG])) return PRIV_S;
    return -1;
}

u64 Hart::tagAddress(u64 vaddr) const {
    return csrs.regs[tagS ? SVITTS : SVITTU] + (vaddr >> 5);
}

// Under Sv39 the table spans the tags of the mode's half: U's [0, 2^38),
// S's the top 2^38 bytes, 8 GiB either way. Under Bare the draft leaves the
// span to the implementation; here it is the tags of main memory, from its
// lowest byte to its highest, so that code and data may sit anywhere
// outside the table itself.
void Hart::checkTagTableOverlap(u64 vaddr, u64 len, Access type) const {
    u64 start, end;
    if ((csrs.regs[SATP] >> SATP_MODE_SHIFT) == SATP_MODE_SV39) {
        const u64 low = tagS ? ~0ull << 38 : 0;
        start = tagAddress(low);
        end = start + ((1ull << 38) >> 5);
    } else {
        if (memory.regions.empty()) return;
        const auto &last = memory.regions.rbegin()->second;
        start = tagAddress(memory.regions.begin()->first);
        end = tagAddress(last.base + last.size - 1) + 1;
    }
    if (vaddr - start < end - start || start - vaddr < len) throwAccessFault(type, vaddr);
}

u8 Hart::loadTag(u64 vaddr) {
    ++tagStats.tagLoads;
    if (tagS) ++tagStats.sTagLoads;
    const u64 at = tagAddress(vaddr);
    const u64 phys = translate(at, Access::Load, 1);
    u64 byte;
    try {
        byte = memory.read(phys, 1, Access::Load);
    } catch (const Exception &e) {
        throw Exception(e.code, at);
    }
    return static_cast<u8>(((vaddr >> 4) & 1 ? byte >> 4 : byte) & 0xf);
}

void Hart::storeTag(u64 vaddr, u8 tag) {
    ++tagStats.tagStores;
    if (tagS) ++tagStats.sTagStores;
    const u64 at = tagAddress(vaddr);
    const u64 phys = translate(at, Access::Store, 1);
    tagStats.tagPagesWritten.insert(phys >> PAGE_SHIFT);
    try {
        const u64 byte = memory.read(phys, 1, Access::Store);
        const unsigned shift = (vaddr >> 4) & 1 ? 4 : 0;
        memory.write(phys, 1, (byte & ~(0xfull << shift)) | (static_cast<u64>(tag) << shift),
                     Access::Store);
    } catch (const Exception &e) {
        throw Exception(e.code, at);
    }
}

void Hart::compareTags(u64 vaddr, u64 len, u64 tag) {
    // mtagcfg.STCMA (riscvalhalla's, not the draft's): an S-mode pointer
    // whose tag bits are what masking extends the address with -- 0xF for
    // a kernel address under Sv39, 0 for any under Bare -- is untagged, and
    // matches every memory tag, as under Arm's TCMA0 and TCMA1.
    if (tagS && tag == (vaddr >> 60) && (csrs.regs[MTAGCFG] & MTAGCFG_STCMA)) return;
    // mtagcfg.STCD (also riscvalhalla's): S-mode's checks off.
    if (tagS && (csrs.regs[MTAGCFG] & MTAGCFG_STCD)) return;
    for (u64 chunk = vaddr & ~15ull; chunk - vaddr < len || chunk < vaddr; chunk += 16)
        if (loadTag(chunk) != tag) {
            ++tagStats.mismatches;
            throw Exception(EXCEPTION_SOFTWARE_CHECK, SWCHECK_TAG_MISMATCH);
        }
}

[[gnu::noinline]] u64 Hart::checkAddressSlow(u64 vaddr, u64 len, Access type) {
    const u64 masked = maskAddress(vaddr);
    if (!zimt) [[likely]] return masked;
    const int mode = tagPriv(false);
    if (mode < 0) return masked;
    tagS = mode == PRIV_S;
    // An AMO's first access is checked with the tag its pointer carried
    // (maskAmoAddress kept it), its second not again.
    if (amoStep == stepCount) {
        if (amoTagDone) return masked;
        vaddr = amoPointer;
        amoTagDone = true;
    }
    ++tagStats.taggedModeAccesses;
    // Svatag: a regular access may not reach the tag table.
    checkTagTableOverlap(masked, len, type);

    // The instruction making the access. One based on sp (rs1, or a
    // C.*SP's implied base) is never checked: the compiler's own frame
    // accesses are taken to be safe.
    // (Read as a debugger would, not with fetchInstr: a second caller would
    // stop it being inlined into the interpreter's own fetch.)
    u32 raw = 0;
    if (!debugRead(pc, reinterpret_cast<u8 *>(&raw), 2)) return masked;
    if ((raw & 3) == 3 && !debugRead(pc + 2, reinterpret_cast<u8 *>(&raw) + 2, 2)) return masked;
    const bool compressed = (raw & 3) != 3;
    if (compressed) {
        const u32 f3 = (raw >> 13) & 7;
        if ((raw & 3) == 2 && f3 != 0 && f3 != 4) {
            ++tagStats.spExempt;
            return masked;
        }
    } else if (((raw >> 15) & 31) == 2) {
        ++tagStats.spExempt;
        return masked;
    }

    const u64 satp = csrs.regs[SATP];
    if ((satp >> SATP_MODE_SHIFT) == SATP_MODE_SV39) {
        // Code on a tag-check-exempt page (MTAG and X) makes unchecked
        // accesses, unless the instruction straddles onto another page.
        const TlbEntry &code = itlb[(pc >> PAGE_SHIFT) & (TLB_ENTRIES - 1)];
        const bool straddles = !compressed && (pc & (PGSIZE - 1)) > PGSIZE - 4;
        if (!straddles && code.vpn == (pc >> PAGE_SHIFT)
                && (code.pte & (PTE_MTAG | PTE_X)) == (PTE_MTAG | PTE_X)) {
            ++tagStats.pageExempt;
            return masked;
        }
        // Only a tagged-data page (MTAG without X) is checked, but an access
        // touching one is checked over both its pages. Translating here
        // raises the access's own page faults ahead of any tag's.
        bool taggedPage = false;
        for (u64 at = masked; at - masked < len; at = (at | (PGSIZE - 1)) + 1) {
            const u64 piece = std::min(len - (at - masked), PGSIZE - (at & (PGSIZE - 1)));
            translate(at, type, piece);
            // S-mode's accesses to user pages are never checked.
            const TlbEntry &data = dtlb[(at >> PAGE_SHIFT) & (TLB_ENTRIES - 1)];
            if (data.vpn == (at >> PAGE_SHIFT) && (data.pte & (PTE_MTAG | PTE_X)) == PTE_MTAG
                    && !(tagS && (data.pte & PTE_U)))
                taggedPage = true;
        }
        if (!taggedPage) {
            ++tagStats.pageExempt;
            return masked;
        }
    }
    // Bare: every page is a tagged-data page.
    ++tagStats.checkedAccesses;
    if (tagS) ++tagStats.sCheckedAccesses;
    if (((masked & 15) + len) > 16) ++tagStats.multiChunk;
    compareTags(masked, len, vaddr >> 60);
    return masked;
}

[[gnu::noinline, gnu::cold]] u64 Hart::executeZimt(const Instr &instr, u64 rs1) {
    // MOP.RR.0 and MOP.RR.1 with rs2's top bit clear; every other MOP
    // writes 0.
    if ((instr.funct7() != FUNCT7_MOP_RR0 && instr.funct7() != FUNCT7_MOP_RR1) || (instr.rs2() & 0x10))
        return 0;
    const u64 imm = instr.rs2() & 0xf;
    const int mode = tagPriv(true);
    const bool on = mode >= 0;
    tagS = mode == PRIV_S;
    if (instr.funct7() == FUNCT7_MOP_RR0) {
        // settag rs1, #n: rs1's tag to chunks 0..n from rs1's (masked)
        // address. Any other rd is a plain MOP.
        if (instr.rd() != 0) return 0;
        ++tagStats.settags;
        if (!on) return 0;
        tagStats.settagChunks += imm + 1;
        const u64 base = maskAddress(rs1) & ~15ull;
        const u64 len = (imm + 1) * 16;
        checkTagTableOverlap(base, len, Access::Store);
        const u8 tag = static_cast<u8>(rs1 >> 60);
        for (u64 i = 0; i <= imm; ++i) storeTag(base + 16 * i, tag);
        return 0;
    }
    if (instr.rd() == 0) {
        // checktag rs1, #n: compare rs1's tag over chunks 0..n, whatever
        // the pages say.
        ++tagStats.checktags;
        if (on) compareTags(maskAddress(rs1) & ~15ull, (imm + 1) * 16, rs1 >> 60);
        return 0;
    }
    if (imm != 0) {
        // addtag rd, rs1, #imm: with Zimt present but off, a move.
        ++tagStats.addtags;
        return on ? rs1 + (imm << 60) : rs1;
    }
    if (instr.rs1() != 0) return 0;
    ++tagStats.gentags;
    if (!on) return 0;
    // gentag rd: a uniformly chosen tag of those the exclusion mask allows
    // (it always allows one), in bits 63:60 of an otherwise clear rd.
    const u64 allowed = ~csrs.regs[tagS ? MENVMTAGEXCLUDE0 : SENVMTAGEXCLUDE0] & 0xffff;
    tagSeed ^= tagSeed << 13;
    tagSeed ^= tagSeed >> 7;
    tagSeed ^= tagSeed << 17;
    unsigned pick = static_cast<unsigned>(tagSeed % std::popcount(allowed));
    u64 tag = 0;
    for (;; ++tag)
        if (((allowed >> tag) & 1) && pick-- == 0) break;
    return tag << 60;
}


std::string Hart::tagStatsReport(const std::string &indent) const {
    const TagStats &t = tagStats;
    std::string out;
    const auto line = [&](const std::string &text) { out += indent + text + "\n"; };
    const auto n = [](u64 v) { return std::to_string(v); };
    line(n(t.checkedAccesses) + " checked accesses, " + n(t.tagLoads) + " tag loads, "
         + n(t.tagStores) + " tag stores, " + n(t.mismatches) + " mismatches");
    line(n(t.taggedModeAccesses) + " accesses with tagging on: " + n(t.spExempt)
         + " sp-based, " + n(t.pageExempt) + " untagged pages or exempt code, "
         + n(t.multiChunk) + " checked over two chunks");
    line("instructions: " + n(t.settags) + " settag (" + n(t.settagChunks) + " chunks), "
         + n(t.checktags) + " checktag, " + n(t.gentags) + " gentag, " + n(t.addtags)
         + " addtag");
    line("S-mode: " + n(t.sCheckedAccesses) + " checked accesses, " + n(t.sTagLoads)
         + " tag loads, " + n(t.sTagStores) + " tag stores");
    line("tag table: " + n(t.tagPagesWritten.size()) + " pages written ("
         + n(t.tagPagesWritten.size() * 4) + " KiB, tagging " + n(t.tagPagesWritten.size() * 128)
         + " KiB)");
    return out;
}
