#include "cosim.h"

#include "spikeref.h"

#include <cinttypes>
#include <cstdio>
#include <cstring>
#include <algorithm>
#include <deque>
#include <set>
#include <sstream>

namespace {

// Counters the hart and the reference cannot agree on: cycles pass in idle
// steps the reference never sees, and the hpm counters count events it does
// not. minstret is deterministic and is compared; time is handed over.
bool isCounter(unsigned addr) {
    return addr == MCYCLE || addr == CYCLE || addr == TIME
        || (addr >= MHPMCOUNTER3 && addr <= MHPMCOUNTER31)
        || (addr >= HPMCOUNTER3 && addr <= HPMCOUNTER31);
}

// Each implementation's own: Spike says it is Spike.
bool isIdentity(unsigned addr) {
    return addr == MVENDORID || addr == MARCHID || addr == MIMPID;
}

// Where Spike and the hart (configured as sail.json describes it) choose
// differently and neither is wrong. A difference confined to these bits is
// not reported, and Spike takes the hart's value where it can hold it, so
// that the two go on from the same state:
//
// - Spike keeps Sdtrig's scontext gate (bit 57) and the custom-state bit 0
//   writable in the stateen registers, and SE in mstateen1-3; the hart holds
//   all of them at zero.
// - The hart keeps medeleg's instruction-misaligned bit writable, which
//   Spike ties to zero with C (the exception cannot happen), and its
//   software-check bit (18), which Spike has only with Zicfilp or Zicfiss.
// - A reserved xtvec mode (2 or 3) keeps the old mode on the hart, as
//   sail's Xtvec_Ignore does; Spike clears bit 1, so a 3 becomes Vectored.
// - misa is read-only on the hart; Spike lets M-mode clear extensions.
// - tdata2 is plain storage on the hart (for riscv-tests' breakpoint test,
//   which only needs it not to trap); Spike, with no triggers, holds zero.
// - mstatus.FS: the hart marks the FP state Dirty only when fflags changes
//   (sail's Fflags_Dirty_Precise), Spike on every instruction that could
//   change it. Tolerated only that way round: Spike Dirty, the hart not Off.
// - pmpcfg's reserved R=0 W=1: the hart, as sail, writes the entry with no
//   permission at all, Spike drops W alone and keeps X. Tolerated in an
//   entry the hart holds with none of R, W and X and Spike without R or W.
// - mhpmevent's selector: the hart holds 32 bits of it (bits 31:0), as sail
//   does; Spike holds bits 55:0.
// - senvcfg.MT_MODE (Zimt, with --zimt): Spike has no Zimt, so holds zero.
struct KnownWarl {
    unsigned addr;
    u64 bits;
};
constexpr KnownWarl KNOWN_WARL[] = {
    {MSTATEEN0, (1ull << 57) | 1},
    {MSTATEEN0 + 1, 1ull << 63},
    {MSTATEEN0 + 2, 1ull << 63},
    {MSTATEEN0 + 3, 1ull << 63},
    {SSTATEEN0, 1},
    {SENVCFG, ENVCFG_MT_MASK},
    {MENVCFG, ENVCFG_MT_MASK},
    {MEDELEG, (1ull << 18) | 1},
    {MTVEC, 1},
    {STVEC, 1},
    {MISA, 0x3ffffff},
    {TDATA2, ~0ull},
};

constexpr u64 FS_BITS = MSTATUS_FS_MASK << MSTATUS_FS_SHIFT;

// The bits of `addr` in which hart value `d` and reference value `r` may
// differ.
u64 tolerated(unsigned addr, u64 d, u64 r) {
    for (const KnownWarl &k : KNOWN_WARL)
        if (k.addr == addr) return k.bits;
    if (addr == PMPCFG0 || addr == PMPCFG2) {
        u64 bits = 0;
        for (unsigned i = 0; i < 8; ++i) {
            const u64 dc = d >> (8 * i), rc = r >> (8 * i);
            if (!(dc & (PMP_R | PMP_W | PMP_X)) && !(rc & (PMP_R | PMP_W)))
                bits |= static_cast<u64>(PMP_X) << (8 * i);
        }
        return bits;
    }
    if (addr == MSTATUS || addr == SSTATUS) {
        u64 bits = 0;
        const u64 dfs = (d >> MSTATUS_FS_SHIFT) & MSTATUS_FS_MASK;
        const u64 rfs = (r >> MSTATUS_FS_SHIFT) & MSTATUS_FS_MASK;
        if (rfs == MSTATUS_FS_DIRTY && dfs != MSTATUS_FS_OFF) bits |= FS_BITS | MSTATUS_SD;
        return bits;
    }
    if (addr >= MHPMEVENT3 && addr < MHPMEVENT3 + 29) return 0x00ffffff00000000ull;
    return 0;
}

// Instructions whose outcome may differ, not just a CSR's bits, and after
// which Spike is brought to the hart's state rather than the run stopped:
// both are allowed to trap under mstatus.TW, and the hart (as sail) lets
// WRS.NTO complete at once and a WFI that need not wait complete too,
// where Spike traps on both.
//
// SC is the other: whether one to an address other than its LR's succeeds
// depends on the size of the reservation set, which is the
// implementation's. The hart's is the LR's own bytes, as sail's; Spike's,
// with Za64rs, is the 64-byte block. Then the memory the SC would have
// written is brought into line too.
// The field of `addr` a write of a reserved value leaves differing, if
// that is how hart value `d` and reference value `r` differ: mstatus.MPP's
// 0b10 (Spike writes U, legalize_privilege) and a PMM field's 0b01 (Spike
// writes 0b00); sail and the hart keep the old value.
static u64 reservedField(unsigned addr, u64 d, u64 r) {
    u64 f = 0;
    if (addr == MSTATUS) f = MSTATUS_MPP_MASK << MSTATUS_MPP_SHIFT;
    else if (addr == SENVCFG || addr == HENVCFG || addr == MENVCFG || addr == MSECCFG) f = ENVCFG_PMM_MASK;
    else if (addr == HSTATUS) f = HSTATUS_HUPMM_MASK;
    return f && (r & f) == 0 && (d & f) != 0 ? f : 0;
}

// Whether `c` is a CSR instruction naming `csr` that did not trap.
static bool writesCsr(const Commit &c, unsigned csr) {
    return !c.trap && c.insnLen == 4 && (c.insn & 0x7f) == 0x73 && ((c.insn >> 12) & 3) != 0
        && (c.insn >> 20) == csr;
}

bool isSc(const Commit &c) {
    return c.insnLen == 4 && (c.insn & 0x7f) == 0x2f && (c.insn >> 27) == 0b00011;
}
// And vfredusum/vfwredusum with no active element: the order of an
// unordered sum is the implementation's, and Spike's (a tree, in effect)
// adds the identity to vs1[0], so a NaN there comes out canonical and a
// signaling one raises NV; the hart, as sail, sums in element order and
// passes vs1[0] through untouched.
bool isUnorderedFpSum(const Commit &c) {
    const u32 f6 = c.insn >> 26;
    return c.insnLen == 4 && (c.insn & 0x7f) == OPCODE_OP_V && ((c.insn >> 12) & 7) == 0b001
        && (f6 == 0b000001 || f6 == 0b110001);
}
// And any CSR instruction naming misa: the hart's is read-only (the DUT
// config's MUTABLE_MISA_* are false), Spike's writable, so clearing a letter
// there -- riscv-hyp-tests clears H -- turns the extension off in Spike alone.
bool writesMisa(const Commit &c) {
    return c.insnLen == 4 && (c.insn & 0x7f) == 0x73 && ((c.insn >> 12) & 3) != 0
        && (c.insn >> 20) == MISA;
}
// And a misaligned AMO, LR or SC, which the spec lets raise either an
// address-misaligned or an access fault. The hart (as sail.json and the DUT
// yaml say) raises address-misaligned before translating; Spike, with
// Zicclsm, translates both halves and then raises an access fault.
bool isMisalignedAtomic(const Commit &c) {
    return c.trap && !c.interrupt && c.insnLen == 4 && (c.insn & 0x7f) == 0x2f
        && (c.cause == EXCEPTION_LOAD_MISALIGN || c.cause == EXCEPTION_STORE_MISALIGN);
}
// And a write to mcountinhibit, whose own retirement minstret counts in
// Spike when the write sets IR and not on the hart, as in sail.
bool writesMcountinhibit(const Commit &c) {
    return !c.trap && c.insnLen == 4 && (c.insn & 0x7f) == 0x73 && ((c.insn >> 12) & 3) != 0
        && (c.insn >> 20) == MCOUNTINHIBIT;
}
// And Zimt (the draft memory-tagging extension, --zimt), which Spike lacks:
// its four MOPs, which Spike runs as MOPs that write rd = 0; a tag-check
// fault, where Spike makes the access (and any store it did is undone from
// the hart's memory); and a CSR instruction naming one of Zimt's CSRs,
// which Spike does not have. settag's tag stores are copied over too.
bool isZimtMop(const Commit &c) {
    const u32 f7 = c.insn >> 25;
    return c.insnLen == 4 && (c.insn & 0x7f) == OPCODE_SYSTEM && ((c.insn >> 12) & 7) == FUNCT3_MOP
        && (f7 == FUNCT7_MOP_RR0 || f7 == FUNCT7_MOP_RR1) && !((c.insn >> 24) & 1);
}
bool isTagFault(const Commit &c) {
    return c.trap && !c.interrupt && c.cause == EXCEPTION_SOFTWARE_CHECK
        && c.tval == SWCHECK_TAG_MISMATCH;
}
// The tag table of privilege `priv` (U or S), if tagging is on there:
// its base CSR's value.
static std::optional<u64> tagTable(ArchState &dut, u64 priv) {
    if (priv != PRIV_U && priv != PRIV_S) return std::nullopt;
    const auto envcfg = dut.csr(priv == PRIV_U ? SENVCFG : MENVCFG);
    const auto base = dut.csr(priv == PRIV_U ? SVITTU : SVITTS);
    if (!envcfg || !base || ((*envcfg & ENVCFG_MT_MASK) >> ENVCFG_MT_SHIFT) != ENVCFG_MT_TAG4)
        return std::nullopt;
    return base;
}
// A tagged pointer's address under Sv39 and PMLEN 7: bits 56:0, sign
// extended (a kernel pointer's top bits are ones).
static u64 untag(u64 v) { return static_cast<u64>(static_cast<i64>(v << 7) >> 7); }
// A U- or S-mode fault on the tag table itself: a load page or access
// fault (store, for settag) whose tval is a tag's address, taken while
// loading or storing the tag of an access Spike makes without one. Linux
// takes these to fill in the table's pages on demand.
static bool isTagTableFault(const Commit &c, ArchState &dut) {
    if (!c.trap || c.interrupt || c.virt) return false;
    if (c.cause != EXCEPTION_LOAD_PAGE && c.cause != EXCEPTION_LOAD_ACCESS
        && c.cause != EXCEPTION_STORE_PAGE && c.cause != EXCEPTION_STORE_ACCESS)
        return false;
    const auto base = tagTable(dut, c.priv);
    if (!base) return false;
    // The tags of the mode's half of Sv39's addresses.
    const u64 start = *base + ((c.priv == PRIV_S ? ~0ull << 38 : 0) >> 5);
    return c.tval - start < (1ull << 38) >> 5;
}
bool isZimtCsr(unsigned a) {
    return a == SVITTU || a == SENVMTAGEXCLUDE0 || a == SENVMTAGEXCLUDE1 || a == SVITTS
        || a == MENVMTAGEXCLUDE0 || a == MENVMTAGEXCLUDE1 || a == MTAGCFG;
}
bool namesZimtCsr(const Commit &c) {
    return c.insnLen == 4 && (c.insn & 0x7f) == 0x73 && ((c.insn >> 12) & 3) != 0
        && isZimtCsr(c.insn >> 20);
}
bool resyncable(const Commit &c) {
    if (isMisalignedAtomic(c) || writesMcountinhibit(c) || isTagFault(c)) return true;
    if (isZimtMop(c) || namesZimtCsr(c)) return true;
    return !c.trap && c.insnLen == 4
        && (c.insn == 0x00d00073 || c.insn == 0x10500073 || isSc(c) || isUnorderedFpSum(c)
            || writesMisa(c));
}

// The CSRs `tolerated` may let differ.
constexpr unsigned ALIGNED_CSRS[] = {
    MSTATEEN0, MSTATEEN0 + 1, MSTATEEN0 + 2, MSTATEEN0 + 3, SSTATEEN0,
    MEDELEG, MTVEC, STVEC, MISA, TDATA2, MSTATUS, PMPCFG0, PMPCFG2,
};

// Compared after every step whatever it did: a trap writes most of these
// without any instruction naming them.
constexpr unsigned KEY_CSRS[] = {
    MSTATUS, MEPC, MCAUSE, MTVAL, MIE, MIP, MEDELEG, MIDELEG, MTVEC,
    SEPC, SCAUSE, STVAL, STVEC, SATP, MENVCFG, SENVCFG, FCSR, MINSTRET,
    VSTART, VCSR, VL, VTYPE,
    HSTATUS, HEDELEG, HIDELEG, HTVAL, HTINST, HGATP, HENVCFG, MTVAL2, MTINST,
    VSSTATUS, VSEPC, VSCAUSE, VSTVAL, VSTVEC, VSATP,
};

std::string vhex(const u8 *bytes) {
    std::string out = "0x";
    char byte[4];
    for (usize i = VLEN_BYTES; i-- > 0;) {
        std::snprintf(byte, sizeof byte, "%02x", bytes[i]);
        out += byte;
    }
    return out;
}

// Spike's vector state set from the hart's: the registers, and vl and
// vtype, which only a vset can write.
void copyVector(SpikeRef &ref, ArchState &dut) {
    u8 bytes[VLEN_BYTES];
    for (unsigned i = 0; i < NUM_REGS; ++i) {
        dut.v(i, bytes);
        ref.setV(i, bytes);
    }
    const auto vl = dut.csr(VL), vtype = dut.csr(VTYPE);
    if (vl && vtype) ref.setVlVtype(*vl, *vtype);
}

std::string hex(u64 value) {
    char buf[24];
    std::snprintf(buf, sizeof buf, "0x%016" PRIx64, value);
    return buf;
}

std::string line(const Commit &c) {
    std::ostringstream out;
    writeCommitLog(out, c);
    std::string s = out.str();
    while (!s.empty() && s.back() == '\n') s.pop_back();
    // A trap is two lines; one reads better in a report.
    for (auto pos = s.find("\ncore   0:          "); pos != std::string::npos;
         pos = s.find("\ncore   0:          "))
        s.replace(pos, 20, ",");
    return s;
}

}  // namespace

struct Cosim::Impl {
    SpikeRef ref;
    std::deque<Commit> history;  // formatted only for a report
    u64 count = 0;
    u64 resyncs = 0;

    Impl(const std::string &isa, const std::string &log) : ref(isa, log, CACHE_BLOCK_SIZE) {}

    // The reference's account of a step, in the commit log's format.
    std::string refLine(const Commit &c, unsigned priv) const {
        std::ostringstream out;
        char word[16];
        std::snprintf(word, sizeof word, "0x%0*x", c.insnLen == 2 ? 4 : 8, c.insn);
        out << "core   0: " << priv << " " << hex(c.pc) << " (" << word << ")";
        for (const auto &[r, v] : ref.xWrites()) out << " x" << r << " " << hex(v);
        for (const auto &[r, v] : ref.fWrites()) out << " f" << r << " " << hex(v);
        for (const auto &[a, v] : ref.csrWrites())
            out << " c" << a << "_" << SpikeRef::csrName(a) << " " << hex(v);
        for (const auto &[a, v, n] : ref.stores()) out << " mem " << hex(a) << " " << hex(v);
        return out.str();
    }
};

Cosim::Cosim(const std::string &isa, const std::string &log)
    : impl(std::make_unique<Impl>(isa, log)) {}

Cosim::~Cosim() = default;

u64 Cosim::steps() const { return impl->count; }
u64 Cosim::resyncs() const { return impl->resyncs; }

void Cosim::addMemory(u64 paddr, const u8 *data, u64 len) {
    impl->ref.addRam(paddr, len);
    impl->ref.writeMemory(paddr, data, len);
}

void Cosim::writeMemory(u64 paddr, const u8 *data, u64 len) {
    impl->ref.writeMemory(paddr, data, len);
}

void Cosim::addHartMemory(const Memory &memory) {
    for (const auto &[base, region] : memory.regions)
        addMemory(region.base, region.data.data(), region.size);
}

// Whether software has turned pointer masking on anywhere: the PMM field
// of senvcfg, henvcfg, menvcfg (Smnpm), mseccfg (Smmpm) or hstatus.HUPMM.
static bool pmmOn(ArchState &dut) {
    u64 any = 0;
    for (unsigned a : {SENVCFG, HENVCFG, MENVCFG, MSECCFG})
        if (const auto v = dut.csr(a)) any |= *v;
    if (const auto v = dut.csr(HSTATUS)) any |= *v >> (HSTATUS_HUPMM_SHIFT - ENVCFG_PMM_SHIFT);
    return any & ENVCFG_PMM_MASK;
}

std::string Cosim::start(ArchState &dut) {
    SpikeRef &ref = impl->ref;
    ref.setPc(dut.pc());
    for (unsigned i = 1; i < NUM_REGS; ++i) ref.setX(i, dut.x(i));
    for (unsigned i = 0; i < NUM_REGS; ++i) ref.setF(i, dut.f(i));
    copyVector(ref, dut);
    // Spike keeps CSRs for extensions it was not asked for (PMP with no
    // regions, Sdtrig's tinfo and contexts, Sdext's dcsr, mseccfg); the hart
    // has only those of what it claims, and OpenSBI probes for the rest by
    // reading them. Which CSRs exist is the hart's to say, so Spike loses
    // the ones the hart lacks and traps on them too. With -v the front ends
    // list them.
    std::string removed;
    const std::vector<u16> have = dut.csrs();
    std::vector<unsigned> refCsrs = ref.csrs();
    std::sort(refCsrs.begin(), refCsrs.end());
    for (unsigned a : refCsrs) {
        if (a >= CSR_REGS || std::find(have.begin(), have.end(), a) != have.end()) continue;
        ref.removeCsr(a);
        removed += " " + ref.csrName(a);
    }
    for (u16 a : have) {
        if (isCounter(a) || isIdentity(a)) continue;
        const auto d = dut.csr(a);
        const auto r = ref.csr(a);
        if (d && r && *d != *r) ref.setCsr(a, *d);
    }
    std::string out = compareCsrs(dut, true);
    if (!removed.empty()) out += "  removed from the reference, which the hart lacks:" + removed + "\n";
    return out;
}

std::string Cosim::compareCsrs(ArchState &dut, bool oneSided) {
    std::ostringstream out;
    std::vector<std::string> dutOnly, refOnly;
    std::set<unsigned> all;
    for (u16 a : dut.csrs()) all.insert(a);
    for (unsigned a : impl->ref.csrs()) if (a < CSR_REGS) all.insert(a);
    for (unsigned a : all) {
        if (isCounter(a) || isIdentity(a)) continue;
        const auto d = dut.csr(a);
        const auto r = impl->ref.csr(a);
        if (d && !r) dutOnly.push_back(csrNameOf(a));
        else if (r && !d) refOnly.push_back(csrNameOf(a));
        else if (d && r && ((*d ^ *r) & ~tolerated(a, *d, *r)))
            out << "  " << csrNameOf(a) << ": hart " << hex(*d) << ", reference " << hex(*r) << "\n";
    }
    const auto list = [&](const char *what, const std::vector<std::string> &names) {
        if (names.empty()) return;
        out << "  " << what << ":";
        for (const auto &n : names) out << " " << n;
        out << "\n";
    };
    if (oneSided) {
        list("only the hart has", dutOnly);
        list("only the reference has", refOnly);
    }
    return out.str();
}

std::optional<std::string> Cosim::step(const Commit &c, ArchState &dut) {
    SpikeRef &ref = impl->ref;
    std::ostringstream diff;
    bool ran = false;

    if (ref.pc() != c.pc || ref.priv() != c.priv || ref.virt() != c.virt) {
        diff << "  the reference is at pc " << hex(ref.pc()) << " in mode " << ref.priv()
             << (ref.virt() ? " (V)" : "") << ", the hart began this step at " << hex(c.pc)
             << " in mode " << static_cast<unsigned>(c.priv) << (c.virt ? " (V)" : "") << "\n";
    } else {
        std::vector<SpikeRef::Io> io;
        io.reserve(c.io.size());
        for (const DeviceAccess &a : c.io) io.push_back({a.paddr, a.len, a.data, a.store, a.ok});
        // Bring the tolerated differences the last step made into line,
        // before this step so that its commit log does not show it.
        std::vector<unsigned> aligned(std::begin(ALIGNED_CSRS), std::end(ALIGNED_CSRS));
        for (unsigned a = MHPMEVENT3; a < MHPMEVENT3 + 29; ++a) aligned.push_back(a);
        for (unsigned a : aligned) {
            const auto d = dut.csr(a);
            const auto r = ref.csr(a);
            if (!d || !r || *d == *r) continue;
            if (const u64 bits = tolerated(a, *d, *r); (*d ^ *r) & bits)
                ref.setCsr(a, (*r & ~bits) | (*d & bits));
        }
        ref.step(COMMIT_IRQ_MASK, c.irq, c.time, io);

        // A counter read takes the hart's value: see isCounter.
        if (!c.trap && c.insnLen == 4 && (c.insn & 0x7f) == OPCODE_SYSTEM && ((c.insn >> 12) & 3)) {
            const unsigned rd = (c.insn >> 7) & 31;
            const unsigned csr = c.insn >> 20;
            if (rd && (isIdentity(csr) || (isCounter(csr) && csr != TIME))) ref.setX(rd, dut.x(rd));
            // So does a read of a known WARL difference, where that is all
            // that differs.
            const u64 dv = dut.x(rd), rv = ref.x(rd);
            if (rd && dv != rv && !((dv ^ rv) & ~tolerated(csr, dv, rv))) ref.setX(rd, dv);
        }
        ran = true;

        if (!ref.ioError().empty()) diff << "  " << ref.ioError() << "\n";
        else if (ref.ioUsed() < c.io.size()) {
            const DeviceAccess &a = c.io[ref.ioUsed()];
            diff << "  the hart made a device " << (a.store ? "write" : "read") << " at "
                 << hex(a.paddr) << " that the reference did not\n";
        }
        if (ref.pc() != dut.pc())
            diff << "  pc: hart " << hex(dut.pc()) << ", reference " << hex(ref.pc()) << "\n";
        if (ref.priv() != dut.priv())
            diff << "  privilege: hart " << dut.priv() << ", reference " << ref.priv() << "\n";
        if (ref.virt() != dut.virt())
            diff << "  V: hart " << dut.virt() << ", reference " << ref.virt() << "\n";
        for (unsigned i = 1; i < NUM_REGS; ++i)
            if (ref.x(i) != dut.x(i))
                diff << "  x" << i << ": hart " << hex(dut.x(i)) << ", reference " << hex(ref.x(i)) << "\n";
        for (unsigned i = 0; i < NUM_REGS; ++i)
            if (ref.f(i) != dut.f(i))
                diff << "  f" << i << ": hart " << hex(dut.f(i)) << ", reference " << hex(ref.f(i)) << "\n";
        for (unsigned i = 0; i < NUM_REGS; ++i) {
            u8 d[VLEN_BYTES], r[VLEN_BYTES];
            dut.v(i, d);
            ref.v(i, r);
            if (std::memcmp(d, r, VLEN_BYTES))
                diff << "  v" << i << ": hart " << vhex(d) << ", reference " << vhex(r) << "\n";
        }

        std::set<unsigned> csrs(std::begin(KEY_CSRS), std::end(KEY_CSRS));
        for (const CsrWrite &w : c.csrWrites) csrs.insert(w.addr);
        for (const auto &[a, v] : ref.csrWrites()) csrs.insert(a);
        for (unsigned a : csrs) {
            if (isCounter(a) || isIdentity(a) || isZimtCsr(a)) continue;
            const auto d = dut.csr(a);
            const auto r = ref.csr(a);
            if (!d && !r) continue;
            // A field written with a reserved value: sail (and the hart)
            // keep the old value, Spike writes another. Spike is given the
            // hart's after the step (before the next would hand a read in
            // that step the new value, and traps and xRET change MPP).
            if (d && r && writesCsr(c, a))
                if (const u64 f = reservedField(a, *d, *r); f && ((*d ^ *r) & ~tolerated(a, *d, *r) & ~f) == 0) {
                    ref.setCsr(a, (*r & ~f) | (*d & f));
                    continue;
                }
            if (!d || !r || ((*d ^ *r) & ~tolerated(a, *d, *r)))
                diff << "  " << csrNameOf(a) << ": hart " << (d ? hex(*d) : "absent")
                     << ", reference " << (r ? hex(*r) : "absent") << "\n";
        }

        std::vector<std::tuple<u64, u64, unsigned>> stores;
        for (const MemAccess &a : c.mem)
            if (a.store) stores.push_back({a.vaddr, a.data, static_cast<unsigned>(a.len)});
        auto refStores = ref.stores();
        // Under pointer masking the hart records a store's masked address,
        // Spike the address as given. While any PMM field is on, a store
        // whose address is Spike's masked to PMLEN 7 or 16 (sign- or
        // zero-extended) is the same store.
        if (pmmOn(dut)) {
            for (usize i = 0; i < std::min(stores.size(), refStores.size()); ++i) {
                const u64 d = std::get<0>(stores[i]), r = std::get<0>(refStores[i]);
                for (unsigned keep : {57u, 48u}) {
                    const u64 zext = r & ((1ull << keep) - 1);
                    const u64 sext = static_cast<u64>(static_cast<i64>(r << (64 - keep)) >> (64 - keep));
                    if (d == zext || d == sext) std::get<0>(refStores[i]) = d;
                }
            }
        }
        for (usize i = 0; i < std::max(stores.size(), refStores.size()); ++i) {
            const auto say = [&](const std::tuple<u64, u64, unsigned> &s) {
                return std::to_string(std::get<2>(s)) + " bytes " + hex(std::get<1>(s)) + " at "
                     + hex(std::get<0>(s));
            };
            if (i >= refStores.size())
                diff << "  store of " << say(stores[i]) << " by the hart only\n";
            else if (i >= stores.size())
                diff << "  store of " << say(refStores[i]) << " by the reference only\n";
            else if (stores[i] != refStores[i])
                diff << "  store: hart " << say(stores[i]) << ", reference " << say(refStores[i]) << "\n";
        }
    }

    ++impl->count;
    // settag: the table bytes it may have written, as the hart has them,
    // whether or not anything else differed -- Spike never writes them,
    // but reads them when the kernel copies the table's pages (a fork).
    // rs1 is unchanged; its address bits are below PMLEN 7's.
    if (ran && !c.trap && isZimtMop(c) && (c.insn >> 25) == FUNCT7_MOP_RR0 && ((c.insn >> 7) & 31) == 0) {
        const u64 rs1 = untag(dut.x((c.insn >> 15) & 31)) & ~15ull;
        const u64 chunks = ((c.insn >> 20) & 15) + 1;
        if (const auto base = tagTable(dut, c.priv)) {
            const u64 first = *base + (rs1 >> 5), last = *base + ((rs1 + 16 * (chunks - 1)) >> 5);
            for (u64 at = first; at - first <= last - first; ++at) {
                u8 byte;
                u64 paddr = 0;
                if (dut.readMemory(at, &byte, 1, paddr)) ref.writeMemory(paddr, &byte, 1);
            }
        }
    }
    const bool tableFault = isTagTableFault(c, dut);
    if (!diff.str().empty() && ran && (resyncable(c) || tableFault)) {
        ref.setPc(dut.pc());
        ref.setPriv(static_cast<unsigned>(dut.priv()), dut.virt());
        for (unsigned i = 1; i < NUM_REGS; ++i) ref.setX(i, dut.x(i));
        for (unsigned i = 0; i < NUM_REGS; ++i) ref.setF(i, dut.f(i));
        copyVector(ref, dut);
        // misa first: what the other CSRs may hold depends on its letters.
        // Only what differs is written: Spike aborts on an fcsr or vector
        // CSR write while mstatus.FS or VS is Off.
        const auto align = [&](unsigned a) {
            if (const auto d = dut.csr(a))
                if (ref.csr(a) != d) ref.setCsr(a, *d);
        };
        align(MISA);
        for (unsigned a : KEY_CSRS)
            if (a != MIP) align(a);
        if (isSc(c) || isTagFault(c) || tableFault) {
            std::vector<std::pair<u64, u64>> written;   // vaddr, len: either side's
            for (const auto &[vaddr, data, len] : ref.stores()) written.push_back({vaddr, len});
            for (const MemAccess &a : c.mem) if (a.store) written.push_back({a.vaddr, a.len});
            for (const auto &[vaddr, len] : written) {
                u8 bytes[8];
                u64 paddr = 0;
                // A tag fault's pointer is tagged: its address is the
                // bits below PMLEN 7's.
                const u64 at = isTagFault(c) || tableFault ? untag(vaddr) : vaddr;
                // As the trapping step's privilege translated it: the
                // trap may have gone to M (a firmware that does not
                // delegate it).
                if (len <= 8 && dut.readMemory(at, bytes, len, paddr, c.priv))
                    ref.writeMemory(paddr, bytes, len);
            }
        }
        ++impl->resyncs;
        diff.str("");
    }
    if (diff.str().empty()) {
        impl->history.push_back(c);
        if (impl->history.size() > 12) impl->history.pop_front();
        return std::nullopt;
    }

    std::ostringstream report;
    report << "cosim: mismatch at step " << c.order << ", pc " << hex(c.pc);
    if (c.insnLen) report << ": " << ref.disassemble(c.insn);
    report << "\n" << diff.str() << "  hart:      " << line(c) << "\n  reference: " << (ran ? impl->refLine(c, c.priv) : "(not run)")
           << "\nthe steps before it, which agreed:\n";
    for (const Commit &h : impl->history) report << "  " << line(h) << "\n";
    return report.str();
}
