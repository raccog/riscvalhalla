#include "rv64gc.h"

#include <bit>
#include <cstring>

// Memory moves guest values in and out of RAM with memcpy, which is only the
// guest's (little-endian) byte order on a little-endian host.
static_assert(std::endian::native == std::endian::little,
              "riscvalhalla assumes a little-endian host");

// Guest values are 1, 2, 4 or 8 bytes. A memcpy of a constant size compiles
// to a single load or store; one of a variable size is a library call, which
// costs more than the copy itself.
static u64 loadLE(const u8 *p, u64 len) {
    switch (len) {
    case 1: return *p;
    case 2: { u16 v; std::memcpy(&v, p, 2); return v; }
    case 4: { u32 v; std::memcpy(&v, p, 4); return v; }
    case 8: { u64 v; std::memcpy(&v, p, 8); return v; }
    }
    u64 v = 0;
    std::memcpy(&v, p, len);
    return v;
}

static void storeLE(u8 *p, u64 len, u64 value) {
    switch (len) {
    case 1: *p = static_cast<u8>(value); return;
    case 2: { u16 v = static_cast<u16>(value); std::memcpy(p, &v, 2); return; }
    case 4: { u32 v = static_cast<u32>(value); std::memcpy(p, &v, 4); return; }
    case 8: std::memcpy(p, &value, 8); return;
    }
    std::memcpy(p, &value, len);
}

MemRegion::MemRegion(u64 _base, u64 _size) : base{_base}, size{_size} {
    data.resize(size, 0);
}

bool MemRegion::contains(u64 addr) const {
    return addr >= base && addr < (base + size);
}

bool MemRegion::contains(u64 addr, u64 len) const {
    return len != 0 && len <= size && addr >= base && (addr - base) <= (size - len);
}

Memory::Memory() : regions{} {}

const MemRegion *Memory::findRegion(u64 addr, u64 len) const {
    if (lastRegion && lastRegion->contains(addr, len)) return lastRegion;
    for (const auto &[base, region] : regions) {
        if (region.contains(addr, len)) {
            lastRegion = &region;
            return lastRegion;
        }
    }
    return nullptr;
}

u32 MemRegion::fetch(u64 pc) const {
    if (!contains(pc, 2)) {
        throw Exception(EXCEPTION_INSTR_ACCESS, pc);
    }
    // A full instruction is 32 bits, but a compressed one sitting at the very
    // end of a region only has 16 bits behind it, so fetch what is there and
    // let the decoder decide how much of it is an instruction.
    u64 width = std::min<u64>(4, base + size - pc);
    if (width < 2) {
        throw Exception(EXCEPTION_INSTR_ACCESS, pc);
    }
    return static_cast<u32>(loadLE(&data[pc - base], width));
}

[[noreturn]]
static void throwAccessFault(Access type, u64 addr) {
    switch (type) {
    case Access::Load:
        throw Exception(EXCEPTION_LOAD_ACCESS, addr);
    case Access::Fetch:
        throw Exception(EXCEPTION_INSTR_ACCESS, addr);
    case Access::Store:
        throw Exception(EXCEPTION_STORE_ACCESS, addr);
    }
}

u64 MemRegion::read(u64 addr, u64 len, Access type) const {
    if (!contains(addr, len) || len > 8) {
        throwAccessFault(type, addr);
    }
    return loadLE(&data[addr - base], len);
}

void MemRegion::write(u64 addr, u64 len, u64 value, Access type) {
    if (!contains(addr, len) || len > 8) {
        throwAccessFault(type, addr);
    }
    storeLE(&data[addr - base], len, value);
}

u32 Memory::fetch(u64 pc) const {
    // rv64gc includes the C extension, so instructions are 16-bit aligned.
    if (pc & 1) {
        throw Exception(EXCEPTION_INSTR_MISALIGN, pc);
    }
    if (const MemRegion *region = findRegion(pc, 2)) {
        return region->fetch(pc);
    }
    throw Exception(EXCEPTION_INSTR_ACCESS, pc);
}

bool Memory::inRam(u64 addr, u64 len) const {
    while (len) {
        const MemRegion *region = findRegion(addr, 1);
        if (!region) return false;
        const u64 span = std::min(len, region->base + region->size - addr);
        addr += span;
        len -= span;
    }
    return true;
}

bool Memory::mapped(u64 addr, u64 len) const {
    if (inRam(addr, len)) return true;
    for (const auto &mapping : devices) {
        if (mapping.contains(addr, len)) return true;
    }
    return false;
}

bool DeviceMapping::contains(u64 addr, u64 len) const {
    return len != 0 && len <= size && addr >= base && (addr - base) <= (size - len);
}

// Out of line, so that a commit record's bookkeeping does not swell the
// access paths every step runs through.
[[gnu::noinline]] static void recordIo(std::vector<DeviceAccess> *log, const DeviceAccess &a) {
    log->push_back(a);
}

u64 Memory::read(u64 addr, u64 len, Access type) const {
    if (const MemRegion *region = findRegion(addr, len)) {
        return region->read(addr, len, type);
    }
    // Device windows are I/O regions, which the PMAs make non-executable, so
    // a fetch from one is an access fault rather than a read with side
    // effects. Hart::fetchInstr reads through here, not through fetch().
    if (type != Access::Fetch) {
        for (const auto &mapping : devices) {
            if (mapping.contains(addr, len)) {
                // Any access can change what a device drives; tick it next.
                mapping.due = 0;
                nextDue = 0;
                u64 value = 0;
                const bool ok = mapping.device->read(addr - mapping.base, len, value);
                if (COMMIT_RECORDING && ioLog) [[unlikely]] recordIo(ioLog, {addr, len, value, false, ok});
                if (ok) return value;
                break;
            }
        }
    }
    throwAccessFault(type, addr);
}

void Memory::write(u64 addr, u64 len, u64 value, Access type) {
    // findRegion hands back a pointer to const for the read path's sake; the
    // region itself belongs to this (non-const) Memory.
    if (const MemRegion *region = findRegion(addr, len)) {
        const_cast<MemRegion *>(region)->write(addr, len, value, type);
        return;
    }
    for (const auto &mapping : devices) {
        if (mapping.contains(addr, len)) {
            mapping.due = 0;
            nextDue = 0;
            const bool ok = mapping.device->write(addr - mapping.base, len, value);
            if (COMMIT_RECORDING && ioLog) [[unlikely]] recordIo(ioLog, {addr, len, value, true, ok});
            if (ok) return;
            break;
        }
    }
    throwAccessFault(type, addr);
}

void Memory::addDevice(u64 base, u64 size, std::shared_ptr<Device> device) {
    const usize index = devices.size();
    device->scheduleTick = [this, index] {
        devices[index].due = 0;
        nextDue = 0;
    };
    devices.push_back({base, size, std::move(device)});
    nextDue = 0;
}

void Memory::tickDevices(Hart &hart, u64 now) {
    if (now < nextDue) return;
    // A device ticked here can make another due -- the UART's line moving
    // makes the PLIC request a tick -- so nextDue is recomputed afterwards
    // from every device, not just the ones ticked.
    for (const auto &mapping : devices) {
        if (mapping.due <= now) {
            const u64 delay = mapping.device->tick(hart);
            mapping.due = (delay == Device::NEVER || delay > Device::NEVER - now)
                ? Device::NEVER : now + std::max<u64>(delay, 1);
        }
    }
    nextDue = Device::NEVER;
    for (const auto &mapping : devices) nextDue = std::min(nextDue, mapping.due);
}

void Memory::scheduleAllDevices() {
    for (const auto &mapping : devices) mapping.due = 0;
    nextDue = 0;
}

Exception::Exception(u64 _code, u64 _val, bool _interrupt) : code{_code}, val(_val), interrupt{_interrupt} {}

void Memory::addRegion(u64 base, u64 size) {
    regions.insert({base, MemRegion(base, size)});
}

void Memory::addRegion(MemRegion region) {
    regions.insert({region.base, region});
}

void Memory::loadElf(const Elf &elf) {
    if (elf.header.type != ET_EXEC) {
        throw std::runtime_error("Tried to load a non-executable ELF file");
    }
    for (const auto &segment : elf.segments) {
        if (segment.header.type == PT_LOAD) {
            MemRegion region = MemRegion(segment.header.paddr, segment.header.memsz);
            region.data = segment.data;
            // map::insert would quietly keep the first of two segments at
            // one address and drop the second's contents.
            if (regions.count(region.base)) {
                throw std::runtime_error("ELF has two loadable segments at one address");
            }
            addRegion(region);
        }
    }
}

u16 Instr::rawC() const {
    return raw & 0xffff;
}

u32 Instr::opcode() const {
    return raw & 0x7f;
}

bool Instr::isCompressed() const {
    return ((raw & 3) != 3);
}

u32 Instr::rd() const {
    return (raw >> 7) & 0x1f;
}

u32 Instr::rs1() const {
    return (raw >> 15) & 0x1f;
}

u32 Instr::rs2() const {
    return (raw >> 20) & 0x1f;
}

u32 Instr::funct3() const {
    return (raw >> 12) & 7;
}

u32 Instr::rs3() const {
    return (raw >> 27) & 0x1f;
}

u32 Instr::fmt() const {
    return (raw >> 25) & 0b11;
}

u32 Instr::funct5() const {
    return (raw >> 27) & 0x1f;
}

u32 Instr::funct6() const {
    return (raw >> 26) & 0x3f;
}

u32 Instr::funct7() const {
    return (raw >> 25) & 0x7f;
}

u32 Instr::func12() const {
    return (raw >> 20) & 0xfff;
}

u32 Instr::shamt() const {
    return (raw >> 20) & 0x3f;
}

i64 Instr::immI() const {
    u32 imm = (raw >> 20) & 0xfff;
    return sext<12>(imm);
}

i64 Instr::immS() const {
    u32 imm = ((raw >> 25) & 0x7f) << 5
        | ((raw >> 7) & 0x1f);
    return sext<12>(imm);
}

i64 Instr::immB() const {
    u32 imm = ((raw >> 31) & 1) << 12
        | ((raw >> 7) & 1) << 11
        | ((raw >> 25) & 0x3f) << 5
        | ((raw >> 8) & 0xf) << 1;
    return sext<13>(imm);
}

i64 Instr::immU() const {
    // Bit 31 is the sign bit: the 32-bit result has to be widened as signed so
    // AUIPC and LUI see a negative offset rather than a 4GiB-ish positive one.
    return sext<32>(raw & 0xfffff000);
}

i64 Instr::immJ() const {
    u32 imm = ((raw >> 31) & 1) << 20
        | ((raw >> 12) & 0xff) << 12
        | ((raw >> 20) & 1) << 11
        | ((raw >> 21) & 0x3ff) << 1;
    return sext<21>(imm);
}

i64 Instr::immJC() const {
    u32 imm = ((raw << 3) & 0x20) | ((raw >> 2) & 0xe) | ((raw >> 1) & 0xb40) | ((raw << 1) & 0x80)
        | ((raw << 2) & 0x400) | ((raw >> 7) & 0x10);
    return sext<12>(imm);
}

i64 Instr::immBC() const {
    u32 imm = ((raw >> 4) & 0x100) | ((raw >> 7) & 0x18) | ((raw << 1) & 0xc0)
        | ((raw >> 2) & 6) | ((raw << 3) & 0x20);
    return sext<9>(imm);
}

u64 Instr::immWC() const {
    return ((raw >> 4) & 4) | ((raw << 1) & 0x40) | ((raw >> 7) & 0x38);
}

u64 Instr::immDC() const {
    return ((raw << 1) & 0xc0) | ((raw >> 7) & 0x38);
}

u64 Instr::immByteC() const {
    // Bit 6 is offset[0] and bit 5 is offset[1], the reverse of the order the
    // wider accesses use, because Zcb reuses bit 5 as the halfword accesses'
    // only offset bit.
    return ((raw >> 6) & 1) | ((raw >> 4) & 2);
}

u64 Instr::immHalfC() const {
    // Only offset[1] is encoded -- bit 6 belongs to the opcode, where it picks
    // C.LH over C.LHU -- so these accesses are always halfword aligned.
    return (raw >> 4) & 2;
}

u64 Instr::immLwspC() const {
    return ((raw >> 7) & 0x20) | ((raw >> 2) & 0x1c) | ((raw << 4) & 0xc0);
}

u64 Instr::immLdspC() const {
    return ((raw >> 7) & 0x20) | ((raw >> 2) & 0x18) | ((raw << 4) & 0x1c0);
}

u64 Instr::immSwspC() const {
    return ((raw >> 7) & 0x3c) | ((raw >> 1) & 0xc0);
}

u64 Instr::immSdspC() const {
    return ((raw >> 7) & 0x38) | ((raw >> 1) & 0x1c0);
}

u16 Instr::quadrant() const {
    return raw & 0b11;
}

u16 Instr::funct3C() const {
    return (raw >> 13) & 0b111;
}

u16 Instr::funct4C() const {
    return (raw >> 12) & 0b1111;
}

u16 Instr::funct6C() const {
    return (raw >> 10) & 0b111111;
}

u16 Instr::funct2C() const {
    return (raw >> 5) & 0b11;
}

u16 Instr::funct2CB() const {
    return (raw >> 10) & 0b11;
}

u16 Instr::rdC() const {
    return ((raw >> 2) & 0b111) | 0b1000;
}

u16 Instr::rs1C() const {
    return ((raw >> 7) & 0b111) | 0b1000;
}

u16 Instr::rs2C() const {
    return ((raw >> 2) & 0b111) | 0b1000;
}

u16 Instr::rs2CR() const {
    return (raw >> 2) & 0b11111;
}

u64 Instr::nzuimm() const {
    return ((raw >> 4) & 4) | ((raw >> 2) & 8) | ((raw >> 1) & 0x3c0) | ((raw >> 7) & 0x30);
}

i64 Instr::nzimm() const {
    return sext<6>(((raw >> 2) & 0x1f) | ((raw >> 7) & 0x20));
}

i64 Instr::immAddi16spC() const {
    u32 imm = ((raw >> 3) & 0x200) | ((raw >> 2) & 0x10) | ((raw << 1) & 0x40)
        | ((raw << 4) & 0x180) | ((raw << 3) & 0x20);
    return sext<10>(imm);
}

i64 Instr::immLuiC() const {
    // Landed in bits 17:12 the way LUI's own immediate is, so the caller adds
    // nothing: C.LUI writes this value, it does not shift it again.
    u32 imm = ((raw << 5) & 0x20000) | ((raw << 10) & 0x1f000);
    return sext<18>(imm);
}

u32 Instr::shamtC() const {
    return ((raw >> 7) & 0x20) | ((raw >> 2) & 0x1f);
}

void Registers::clear() {
    std::fill(std::begin(regs), std::end(regs), 0);
}

void FloatRegisters::clear() {
    std::fill(std::begin(regs), std::end(regs), 0);
}

// satp.MODE is WARL, and the spec makes an unsupported mode reject the write
// whole -- no field of satp changes -- rather than coercing MODE to something
// legal. Software probes for Sv39 by writing it and reading satp back, so
// coercing here would tell it translation is on when it is not.
static u64 legalizeSatp(u64 old, u64 written) {
    u64 mode = written >> SATP_MODE_SHIFT;
    if (mode != SATP_MODE_BARE && mode != SATP_MODE_SV39) {
        return old;
    }
    return written;
}

// SD is read-only and derived: it reads as 1 exactly while an extension state
// field is Dirty, FS or VS on this hart. Deriving it on
// write rather than at read time keeps the stored mstatus self-consistent, so
// the paths that reach regs[MSTATUS] directly -- trapEntry and trapExit --
// do not each have to maintain it. Both mstatus and sstatus write FS, so both
// carry SD in their write masks and run this; whatever software puts in SD
// itself is dropped here, which is what makes it read-only through either view.
//
// MPP is WARL over the modes that exist, and 0b10 (H) is not one of them: an
// mret into it would leave the hart in a privilege no comparison understands.
// Writing it keeps the MPP already there, as sail does.
static u64 legalizeStatus(u64 old, u64 written) {
    if (((written >> MSTATUS_MPP_SHIFT) & MSTATUS_MPP_MASK) == 2) {
        written = (written & ~(MSTATUS_MPP_MASK << MSTATUS_MPP_SHIFT)) | (old & (MSTATUS_MPP_MASK << MSTATUS_MPP_SHIFT));
    }
    const u64 fs = (written >> MSTATUS_FS_SHIFT) & MSTATUS_FS_MASK;
    const u64 vs = (written >> MSTATUS_VS_SHIFT) & MSTATUS_FS_MASK;
    const bool dirty = fs == MSTATUS_FS_DIRTY || vs == MSTATUS_FS_DIRTY;
    return (written & ~MSTATUS_SD) | (dirty ? MSTATUS_SD : 0);
}

// xtvec.MODE is WARL over Direct and Vectored. A reserved mode keeps the old
// one (sail's Xtvec_Ignore) while the base still takes the write; treating it
// as Direct would make a probe for it read back a mode the hart lacks.
static u64 legalizeTvec(u64 old, u64 written) {
    return (written & 3) >= 2 ? (written & ~3ull) | (old & 3) : written;
}

// CBIE's reserved 0b10 becomes 0b00 (sail's Xenvcfg_ClearPermissions), the
// one choice that cannot hand a lower mode an operation nobody enabled.
// PMM's and MT_MODE's reserved 0b01 leave their fields as they were.
static u64 legalizeEnvcfg(u64 old, u64 written) {
    if (((written & ENVCFG_CBIE_MASK) >> ENVCFG_CBIE_SHIFT) == ENVCFG_CBIE_RESERVED)
        written &= ~ENVCFG_CBIE_MASK;
    if (((written & ENVCFG_PMM_MASK) >> ENVCFG_PMM_SHIFT) == ENVCFG_PMM_RESERVED)
        written = (written & ~ENVCFG_PMM_MASK) | (old & ENVCFG_PMM_MASK);
    if (((written & ENVCFG_MT_MODE_MASK) >> ENVCFG_MT_MODE_SHIFT) == MT_MODE_RESERVED)
        written = (written & ~ENVCFG_MT_MODE_MASK) | (old & ENVCFG_MT_MODE_MASK);
    return written;
}

static u64 legalizeSeccfg(u64 old, u64 written) {
    if (((written & ENVCFG_PMM_MASK) >> ENVCFG_PMM_SHIFT) == ENVCFG_PMM_RESERVED)
        written = (written & ~ENVCFG_PMM_MASK) | (old & ENVCFG_PMM_MASK);
    if (((written & ENVCFG_MT_MODE_MASK) >> ENVCFG_MT_MODE_SHIFT) == MT_MODE_RESERVED)
        written = (written & ~ENVCFG_MT_MODE_MASK) | (old & ENVCFG_MT_MODE_MASK);
    return written;
}

// Zimt tag generation exclusion mask (low 64 bits): WARL must leave at least
// one bit clear in [15:0] so gentag always has at least one permitted tag in
// both 4-bit and 7-bit modes.
static u64 legalizeTagExclude0(u64 /*old*/, u64 written) {
    if ((written & 0xffffull) == 0xffffull) written &= ~1ull;
    return written;
}

// hgatp.MODE is WARL over Bare and Sv39x4. Another mode keeps the old one
// while the rest of the write lands, and the root page number's low two
// bits stay zero (the Sv39x4 root is 16 KiB), as Spike has it.
static u64 legalizeHgatp(u64 old, u64 written) {
    const u64 mode = written >> SATP_MODE_SHIFT;
    if (mode != SATP_MODE_BARE && mode != HGATP_MODE_SV39X4)
        written = (written & ~(0xfull << SATP_MODE_SHIFT)) | (old & (0xfull << SATP_MODE_SHIFT));
    return written & ~3ull;
}

// vsatp written by name, rather than as satp from VS-mode, keeps its old mode
// for one the hart lacks and takes the rest: the spec's other choice, and
// Spike's.
static u64 legalizeVsatp(u64 old, u64 written) {
    const u64 mode = written >> SATP_MODE_SHIFT;
    if (mode != SATP_MODE_BARE && mode != SATP_MODE_SV39)
        written = (written & ~(0xfull << SATP_MODE_SHIFT)) | (old & (0xfull << SATP_MODE_SHIFT));
    return written;
}

// hstatus.HUPMM's and VUMT_MODE's reserved 0b01 keep their fields as they were.
static u64 legalizeHstatus(u64 old, u64 written) {
    if (((written & HSTATUS_HUPMM_MASK) >> HSTATUS_HUPMM_SHIFT) == ENVCFG_PMM_RESERVED)
        written = (written & ~HSTATUS_HUPMM_MASK) | (old & HSTATUS_HUPMM_MASK);
    if (((written & HSTATUS_VUMT_MODE_MASK) >> HSTATUS_VUMT_MODE_SHIFT) == MT_MODE_RESERVED)
        written = (written & ~HSTATUS_VUMT_MODE_MASK) | (old & HSTATUS_VUMT_MODE_MASK);
    return written;
}

Csrs::Csrs() {
    // Floating Point CSRs
    implement({0, 0x1f, 0x1f, FFLAGS, FCSR});
    implement({0, 0x7, 0x7, FRM, FCSR, 5});
    implement({0, 0xff, 0xff, FCSR});
    // Vector CSRs. vstart takes every value an element index can have;
    // vxsat and vxrm are vcsr's fields. vl and vtype are read-only here,
    // set by vset{i}vl{i} alone, and reset to vill with vl 0 -- the
    // recommended reset, under which a vector instruction traps until
    // software picks a vtype.
    implement({0, VSTART_MASK, VSTART_MASK, VSTART});
    implement({0, 0x1, 0x1, VXSAT, VCSR});
    implement({0, 0x3, 0x3, VXRM, VCSR, VCSR_VXRM_SHIFT});
    implement({0, 0x7, 0x7, VCSR});
    implement({0, 0, ~0ull, VL});
    implement({VTYPE_VILL, 0, ~0ull, VTYPE});
    implement({VLEN_BYTES, 0, ~0ull, VLENB});

    // A CSR exists here only if the extension it belongs to is claimed and
    // implemented. Holding one as plain storage for an absent extension
    // (Sscsrind, Smrnmi, PMP, seed and others once were) swallows
    // the illegal-instruction trap that software -- OpenSBI among it --
    // probes for, and lets it program state that does nothing.

    // Unprivileged Counter/Timers
    // cycle and instret are read-only views of the machine counters. time
    // shadows mtime, which lives in a memory-mapped CLINT rather than a CSR:
    // tickCounters advances it on its own, and a platform with a CLINT
    // overwrites it with mtime on every tick.
    implement({0, 0, ~0ull, CYCLE, MCYCLE});
    implement({0, 0, ~0ull, TIME});
    implement({0, 0, ~0ull, INSTRET, MINSTRET});

    // Supervisor Trap Setup
    // sstatus is the S-mode view of mstatus (SIE, SPIE, SPP) and sie/sip are
    // the S-mode views of mie/mip (SSI, STI, SEI).
    // UXL is read-only 2 (64-bit U-mode) and is visible through sstatus too.
    // FS, VS and SD are in the S view as well: a context switch is S-mode's
    // job, and it has to reach them to decide whether the FP and vector
    // register files need saving, without holding mstatus.
    implement({0, 0x80000000000C6722, 0x80000003000C6722, SSTATUS, MSTATUS,
               std::nullopt, legalizeStatus});
    // Through sie and sip, a bit is visible only while mideleg hands its
    // interrupt to S-mode; Csrs::read and write narrow these masks by it.
    implement({0, 0x2222, 0x2222, SIE, MIE});
    implement({0, ~0ull, ~0ull, STVEC, std::nullopt, std::nullopt, legalizeTvec});
    // Every bit is writable (sail.json's scounteren_writable_bits, and
    // Sscounterenw requires it for each counter that exists). Linux sets CY,
    // TM and IR so that user space reads the clock directly -- the vDSO's
    // clock_gettime is an rdtime in U-mode, which with these stuck at zero
    // dies of SIGILL in every libc program.
    implement({0, COUNTEREN_IMPLEMENTED, 0xffffffff, SCOUNTEREN});
    // Supervisor Configuration
    implement({0, ENVCFG_SENVCFG_WRITABLE, ENVCFG_SENVCFG_WRITABLE, SENVCFG,
               std::nullopt, std::nullopt, legalizeEnvcfg});
    // Ssstateen. Every bit sstateen0 could hold (C, FCSR, JVT) gates state
    // that is absent or always on here, so all four are read-only zero; they
    // exist so that S-mode's access to them follows mstateenN.SE.
    for (unsigned addr = SSTATEEN0; addr <= SSTATEEN3; ++addr)
        implement({0, 0, 0xffffffff, static_cast<u16>(addr)});
    // Supervisor Trap Handling
    implement({0, ~0ull, ~0ull, SSCRATCH});
    // C extension enabled, so IALIGN=16.
    implement({0, ~1ull, ~0ull, SEPC});
    implement({0, ~0ull, 0x800000000000001f, SCAUSE});
    implement({0, ~0ull, ~0ull, STVAL});
    // Of sip, only SSIP and LCOFIP are writable. STIP and SEIP are set by
    // the timer and the interrupt controller (and by M-mode through mip); a
    // write through sip must not reach them. LCOFIP is set by an overflow but
    // left for the handler to clear, which Sscofpmf lets it do through sip.
    implement({0, 0x2002, 0x2222, SIP, MIP});
    // Sstc. stimecmp has no architectural reset value; all ones keeps STIP
    // low until software arms it, whenever STCE is turned on.
    implement({~0ull, ~0ull, ~0ull, STIMECMP});
    // Supervisor Protection and Translation
    // MODE, all 16 ASID bits and PPN: every bit is writable, and legalizeSatp
    // turns away the modes there are none of.
    implement({0, ~0ull, ~0ull, SATP, std::nullopt, std::nullopt, legalizeSatp});
    // Svatag / Zimt supervisor CSRs: VITT bases (4 KiB aligned) and U/VU
    // tag generation exclusion mask.
    implement({0, VITT_BASE_MASK, ~0ull, SVITTU});
    implement({0, VITT_BASE_MASK, ~0ull, SVITTS});
    implement({0, ~0ull, ~0ull, SENVMTAGEXCLUDE0, std::nullopt, std::nullopt, legalizeTagExclude0});
    implement({0, ~0ull, ~0ull, SENVMTAGEXCLUDE1});

    // Hypervisor (H). hstatus resets with VSXL = 2 (VS-mode is 64-bit only).
    implement({HSTATUS_VSXL_64, HSTATUS_WRITABLE, HSTATUS_WRITABLE | (3ull << 32), HSTATUS,
               std::nullopt, std::nullopt, legalizeHstatus});
    implement({0, HEDELEG_DELEGATABLE, ~0ull, HEDELEG});
    // hideleg hands VS-mode its own three interrupts. LCOFI stays with HS:
    // without the AIA's hvien there is no VS-level counter overflow (Spike
    // has hideleg's mask as MIP_VS_MASK alone).
    implement({0, MIP_VS_MASK, ~0ull, HIDELEG});
    // hie and hip are the H bits of mie and mip. Of hip only VSSIP is
    // writable; VSTIP and VSEIP are hvip's (and Sstc's), SGEIP the guest
    // interrupt files', of which there are none.
    implement({0, MIP_HS_MASK, MIP_HS_MASK, HIE, MIE});
    implement({0, MIP_VSSIP, MIP_HS_MASK, HIP, MIP});
    // hvip's VSSIP is mip's bit itself (read() and write() route it), so
    // this register holds VSTIP and VSEIP, which mip() ORs in.
    implement({0, MIP_VSTIP | MIP_VSEIP, MIP_VS_MASK, HVIP});
    implement({0, ~0ull, ~0ull, HTIMEDELTA});
    // Shcounterenw: every bit is writable, as in mcounteren and scounteren.
    implement({0, COUNTEREN_IMPLEMENTED, 0xffffffff, HCOUNTEREN});
    // GEILEN is 0: no guest external interrupt files, so hgeie and hgeip
    // hold nothing.
    implement({0, 0, ~0ull, HGEIE});
    implement({0, 0, ~0ull, HGEIP});
    implement({0, HENVCFG_WRITABLE, HENVCFG_WRITABLE, HENVCFG,
               std::nullopt, std::nullopt, legalizeEnvcfg});
    // hstateen0 holds SE and ENVCFG, opening sstateen0 and senvcfg to
    // VS-mode; mstateenN masks it (read() and write()). hstateen1-3 hold
    // SE alone, which Smstateen makes always writable, opening sstateen1-3.
    implement({0, MSTATEEN0_WRITABLE, ~0ull, HSTATEEN0});
    for (unsigned addr = HSTATEEN0 + 1; addr <= HSTATEEN3; ++addr)
        implement({0, STATEEN_SE, ~0ull, static_cast<u16>(addr)});
    implement({0, ~0ull, ~0ull, HTVAL});
    implement({0, ~0ull, ~0ull, HTINST});
    implement({0, ~0ull, ~0ull, HGATP, std::nullopt, std::nullopt, legalizeHgatp});
    // Svatag / Zimt hypervisor CSRs: guest VITT bases and VS exclusion mask.
    implement({0, VITT_BASE_MASK, ~0ull, VSVITTU});
    implement({0, VITT_BASE_MASK, ~0ull, VSVITTS});
    implement({0, ~0ull, ~0ull, HENVMTAGEXCLUDE0, std::nullopt, std::nullopt, legalizeTagExclude0});
    implement({0, ~0ull, ~0ull, HENVMTAGEXCLUDE1});
    // The VS CSRs, VS-mode's supervisor CSRs. vsstatus has sstatus's fields
    // (UXL read-only 2); vsie and vsip are views of mie and mip that read()
    // and write() work out, so they hold nothing of their own.
    implement({0x200000000, 0x80000000000C6722, 0x80000003000C6722, VSSTATUS,
               std::nullopt, std::nullopt, legalizeStatus});
    implement({0, 0, 0, VSIE, MIE});
    implement({0, 0, 0, VSIP, MIP});
    implement({0, ~0ull, ~0ull, VSTVEC, std::nullopt, std::nullopt, legalizeTvec});
    implement({0, ~0ull, ~0ull, VSSCRATCH});
    implement({0, ~1ull, ~0ull, VSEPC});
    implement({0, ~0ull, 0x800000000000001f, VSCAUSE});
    implement({0, ~0ull, ~0ull, VSTVAL});
    implement({~0ull, ~0ull, ~0ull, VSTIMECMP});
    implement({0, ~0ull, ~0ull, VSATP, std::nullopt, std::nullopt, legalizeVsatp});

    // Machine Information Registers
    // Nothing here has an ID to report, and there is no configuration
    // structure, so they are all read-only zero.
    implement({0, 0, ~0ull, MVENDORID});
    implement({0, 0, ~0ull, MARCHID});
    implement({0, 0, ~0ull, MIMPID});
    implement({0, 0, ~0ull, MHARTID});
    implement({0, 0, ~0ull, MCONFIGPTR});
    // Machine Trap Setup
    // mstatus is a superset of sstatus: MIE/MPIE/MPP plus the SIE/SPIE/SPP
    // bits that the sstatus alias writes into the same storage.
    // TVM (20) traps S-mode satp access and SFENCE.VMA, TW (21) traps an
    // S-mode WFI that would have to wait, and TSR (22) traps SRET in S-mode.
    // UXL (33:32) and SXL (35:34) are read-only 2: S and U mode are both
    // 64-bit only, so they reset to 2 and are excluded from the write mask.
    // FS is writable now that there is an FP register file behind it, and it
    // resets to Off so that an FP instruction traps until software turns the
    // unit on. VS (10:9) is the same for the vector unit. SD sits in the
    // write mask only so legalizeStatus can place it.
    // With H, MPV (39) and GVA (38) are writable too; Zimt adds MTAG_I (40).
    implement({0xa00000000, 0x800000C0007E7FAA | MSTATUS_MTAG_I,
               0x800000CF007E7FAA | MSTATUS_MTAG_I, MSTATUS,
               std::nullopt, std::nullopt, legalizeStatus});
    implement({MISA_VAL, 0, ~0ull, MISA});
    implement({0, MEDELEG_DELEGATABLE, ~0ull, MEDELEG});
    // LCOFI (13) is delegatable, as sail has it: Linux's perf handles the
    // overflow in S-mode. H's four (VSSI, VSTI, VSEI, SGEI) are delegated
    // for good: they reset set and lie outside the write mask.
    implement({MIP_HS_MASK, 0x2222, ~0ull, MIDELEG});
    // Likewise mie covers the M, S and H interrupt-enable bits.
    implement({0, 0x2aaa | MIP_HS_MASK, 0x2aaa | MIP_HS_MASK, MIE});
    implement({0, ~0ull, ~0ull, MTVEC, std::nullopt, std::nullopt, legalizeTvec});
    // Every bit is writable (sail.json's mcounteren_writable_bits). Sstc
    // makes TM the gate on S-mode's stimecmp, and an SBI that finds the
    // bits writable lets S-mode read the counters directly instead of
    // trapping to have every rdtime and rdcycle emulated.
    implement({0, COUNTEREN_IMPLEMENTED, 0xffffffff, MCOUNTEREN});
    // Machine Trap Handling
    implement({0, ~0ull, ~0ull, MSCRATCH});
    // C extension enabled, so IALIGN=16.
    implement({0, ~1ull, ~0ull, MEPC});
    implement({0, ~0ull, 0x800000000000001f, MCAUSE});
    implement({0, ~0ull, ~0ull, MTVAL});
    implement({0, ~0ull, ~0ull, MTINST});
    implement({0, ~0ull, ~0ull, MTVAL2});
    // VSSIP is writable here (hip's and hvip's VSSIP are this bit); VSTIP
    // and VSEIP come from hvip and Sstc, through mip().
    implement({0, 0x2222 | MIP_VSSIP, 0x2aaa | MIP_HS_MASK, MIP});
    // Machine Configuration
    implement({0, MENVCFG_WRITABLE, MENVCFG_WRITABLE, MENVCFG,
               std::nullopt, std::nullopt, legalizeEnvcfg});
    // Smmpm / Zimt / Smvatag machine CSRs: mseccfg (PMM + MT_MODE), mvitt,
    // and the M-mode and S/HS-mode tag generation exclusion masks.
    implement({0, MSECCFG_WRITABLE, MSECCFG_WRITABLE, MSECCFG,
               std::nullopt, std::nullopt, legalizeSeccfg});
    implement({0, VITT_BASE_MASK, ~0ull, MVITT});
    implement({0, ~0ull, ~0ull, MMTAGEXCLUDE0, std::nullopt, std::nullopt, legalizeTagExclude0});
    implement({0, ~0ull, ~0ull, MMTAGEXCLUDE1});
    implement({0, ~0ull, ~0ull, MENVMTAGEXCLUDE0, std::nullopt, std::nullopt, legalizeTagExclude0});
    implement({0, ~0ull, ~0ull, MENVMTAGEXCLUDE1});
    // Smstateen. Reset clears every writable bit, so until M-mode opts in,
    // senvcfg and sstateen0 trap below M.
    implement({0, MSTATEEN0_WRITABLE, ~0ull, MSTATEEN0});
    // mstateen1-3 hold SE (bit 63), gating sstateen1-3 and hstateen1-3: with
    // H it may not be read-only zero.
    for (unsigned addr = MSTATEEN0 + 1; addr <= MSTATEEN3; ++addr)
        implement({0, STATEEN_SE, ~0ull, static_cast<u16>(addr)});
    // Machine Memory Protection: 16 entries, so pmpcfg0 and pmpcfg2 and
    // pmpaddr0-15; the CSRs of entries 16-63 do not exist, as in sail with
    // pmp.count 16. Reset clears every entry's A and L (the spec's one
    // requirement), which leaves S and U no memory at all until M-mode
    // grants some. Locks and the reserved R=0 W=1 are write() and
    // legalizePmpcfg's.
    implement({0, ~0ull, ~0ull, PMPCFG0});
    implement({0, ~0ull, ~0ull, PMPCFG2});
    for (unsigned i = 0; i < PMP_ENTRIES; ++i)
        implement({0, PMPADDR_MASK, ~0ull, static_cast<u16>(PMPADDR0 + i)});
    // Debug/Trace Registers
    implement({0, 0, ~0ull, TSELECT});
    implement({0, 0, ~0ull, TDATA1});
    implement({0, ~0ull, ~0ull, TDATA2});
    // Machine Counter/Timers
    implement({0, ~0ull, ~0ull, MCYCLE});
    implement({0, ~0ull, ~0ull, MINSTRET});
    // Machine Counter Setup
    implement({0, COUNTINHIBIT_IMPLEMENTED, 0xffffffff, MCOUNTINHIBIT});
    // The event selects what a counter counts (HPM_EVENT_*); Sscofpmf adds
    // OF and the mode inhibits above it. A write here, or to mcountinhibit,
    // recomputes which counters count (updateHpmCounting).
    for (unsigned addr = MHPMEVENT3; addr <= MHPMEVENT31; ++addr)
        implement({0, MHPMEVENT_WRITABLE, ~0ull, static_cast<u16>(addr)});
    // Zihpm's counters, writable at full width. Below M the counter-enable
    // check in read() gates hpmcounterN on mcounteren and scounteren.
    for (unsigned addr = MHPMCOUNTER3; addr <= MHPMCOUNTER31; ++addr)
        implement({0, ~0ull, ~0ull, static_cast<u16>(addr)});
    for (unsigned addr = HPMCOUNTER3; addr <= HPMCOUNTER31; ++addr)
        implement({0, 0, ~0ull, static_cast<u16>(addr),
                   static_cast<u16>(addr - HPMCOUNTER3 + MHPMCOUNTER3)});
    // Sscofpmf. Its value is gathered from the OF bits on every read (see
    // readImpl), so the register itself holds nothing.
    implement({0, 0, ~0ull, SCOUNTOVF});

    reset();
}

std::vector<u16> Csrs::storedCsrs() const {
    std::vector<u16> out;
    for (const auto &[addr, entry] : table)
        if (!entry.alias) out.push_back(addr);
    return out;
}

void Csrs::implement(const CsrEntry &entry) {
    implemented.set(entry.addr);
    table[entry.addr] = entry;
}

void Csrs::reset() {
    std::fill(std::begin(regs), std::end(regs), 0);
    for (const auto &[addr, entry] : table) {
        regs[addr] = entry.resetValue;
    }
    privilege = PRIV_M;
    hpmWritten = 0;
    updateHpmCounting();
    updatePmp();
}

// The CSRs mstatus.FS and mstatus.VS gate: with the field Off, any access
// to them is illegal, exactly as the instructions are.
static bool isFpCsr(unsigned addr) { return addr >= FFLAGS && addr <= FCSR; }
static bool isVectorCsr(unsigned addr) {
    return addr == VSTART || addr == VXSAT || addr == VXRM || addr == VCSR
        || (addr >= VL && addr <= VLENB);
}
static u64 extensionField(u64 mstatus, unsigned shift) {
    return (mstatus >> shift) & MSTATUS_FS_MASK;
}

u64 Csrs::read(unsigned addr) {
    return readImpl(addr, true);
}

unsigned Csrs::virtualAlias(unsigned addr) {
    switch (addr) {
    case SSTATUS: return VSSTATUS;
    case SIE: return VSIE;
    case STVEC: return VSTVEC;
    case SSCRATCH: return VSSCRATCH;
    case SEPC: return VSEPC;
    case SCAUSE: return VSCAUSE;
    case STVAL: return VSTVAL;
    case SIP: return VSIP;
    case STIMECMP: return VSTIMECMP;
    case SATP: return VSATP;
    case SVITTU: return VSVITTU;
    case SVITTS: return VSVITTS;
    default: return 0;
    }
}

[[noreturn]] static void illegalCsr() { throw Exception(EXCEPTION_ILLEGAL_INSTR, 0); }
[[noreturn]] static void virtualCsr() { throw Exception(EXCEPTION_VIRTUAL_INSTR, 0); }

unsigned Csrs::checkAccess(unsigned addr, bool write) const {
    // A CSR the hart lacks is illegal from every mode, VS and VU included:
    // the virtual-instruction exception is only for what HS-mode has. The
    // debug registers (0x7b0-0x7bf) are reachable from Debug Mode alone,
    // which this hart has none of.
    if (!implemented.test(addr) || (addr & 0xff0) == 0x7b0) illegalCsr();
    if (write && (addr >> 10) == 0b11) illegalCsr();
    // Bits 9:8 name the lowest privilege allowed: U, S, H (HS-mode and the
    // VS CSRs) or M. HS-mode ranks between S and M for this, which is what
    // keeps VS-mode out of the hypervisor's CSRs.
    const unsigned need = (addr >> 8) & 0b11;
    const unsigned have = privilege == PRIV_M ? 3 : privilege == PRIV_S ? (virt ? 1 : 2) : 0;
    if (have < need) {
        // From VS or VU, an access HS-mode could make (TVM aside, as the
        // H spec says: it is HS-mode's alone) is the
        // hypervisor's to emulate or refuse: a virtual-instruction
        // exception. One HS-mode could not make either is illegal.
        if (virt && need <= 2) {
            checkGates(addr, PRIV_S, false, false);
            virtualCsr();
        }
        illegalCsr();
    }
    return checkGates(addr, privilege, virt);
}

unsigned Csrs::checkGates(unsigned addr, u64 priv, bool v, bool tvm) const {
    const auto stateen = [&](unsigned index) { return regs[MSTATEEN0 + index]; };
    switch (addr) {
    case SATP:
        // TVM traps HS-mode's satp, and VTVM VS-mode's (which is vsatp).
        if (v ? (regs[HSTATUS] & HSTATUS_VTVM) != 0 : (tvm && priv == PRIV_S && (regs[MSTATUS] & MSTATUS_TVM)))
            v ? virtualCsr() : illegalCsr();
        break;
    case HGATP:
        if (tvm && !v && priv == PRIV_S && (regs[MSTATUS] & MSTATUS_TVM)) illegalCsr();
        break;
    case STIMECMP:
    case VSTIMECMP:
        // Below M, (v)stimecmp needs menvcfg.STCE and mcounteren.TM; from
        // VS-mode it needs henvcfg.STCE and hcounteren.TM too, and lacking
        // those is the hypervisor's business.
        if (priv < PRIV_M && (!(regs[MENVCFG] & MENVCFG_STCE) || !(regs[MCOUNTEREN] & MCOUNTEREN_TM)))
            illegalCsr();
        if (v && (!(regs[HCOUNTEREN] & MCOUNTEREN_TM) || !(regs[HENVCFG] & MENVCFG_STCE)))
            virtualCsr();
        break;
    case SENVCFG:
        if (priv < PRIV_M && !(stateen(0) & MSTATEEN0_ENVCFG)) illegalCsr();
        if (v && !(regs[HSTATEEN0] & stateen(0) & MSTATEEN0_ENVCFG)) virtualCsr();
        break;
    case HENVCFG:
        if (priv < PRIV_M && !(stateen(0) & MSTATEEN0_ENVCFG)) illegalCsr();
        break;
    case SVITTU:
    case SVITTS:
    case SENVMTAGEXCLUDE0:
    case SENVMTAGEXCLUDE1:
        if (priv < PRIV_M && !(stateen(0) & MSTATEEN0_MT)) illegalCsr();
        if (v && !(regs[HSTATEEN0] & stateen(0) & MSTATEEN0_MT)) virtualCsr();
        break;
    case VSVITTU:
    case VSVITTS:
    case HENVMTAGEXCLUDE0:
    case HENVMTAGEXCLUDE1:
        if (priv < PRIV_M && !(stateen(0) & MSTATEEN0_MT)) illegalCsr();
        break;
    default:
        if (addr >= SSTATEEN0 && addr <= SSTATEEN3) {
            const unsigned i = addr - SSTATEEN0;
            if (priv < PRIV_M && !(stateen(i) & STATEEN_SE)) illegalCsr();
            if (v && !(regs[HSTATEEN0 + i] & stateen(i) & STATEEN_SE)) virtualCsr();
        } else if (addr >= HSTATEEN0 && addr <= HSTATEEN3) {
            if (priv < PRIV_M && !(stateen(addr - HSTATEEN0) & STATEEN_SE)) illegalCsr();
        } else if ((addr & ~0x1fu) == 0xc00) {
            // cycle/time/instret/hpmcounterN: below M only if mcounteren
            // enables the bit; in VS and VU only if hcounteren does too, and
            // in U and VU only if scounteren does as well.
            const u64 bit = 1ull << (addr & 0x1f);
            if (priv < PRIV_M && !(regs[MCOUNTEREN] & bit)) illegalCsr();
            if (v && !(regs[HCOUNTEREN] & bit)) virtualCsr();
            if (priv == PRIV_U && !(regs[SCOUNTEREN] & bit)) v ? virtualCsr() : illegalCsr();
        } else if (isFpCsr(addr) || isVectorCsr(addr)) {
            // fflags, frm and fcsr are FP state, and with FS Off every
            // access to them is illegal, exactly as an FP instruction is;
            // the vector CSRs likewise with VS. With V = 1 vsstatus's field
            // must be on as well as mstatus's.
            const unsigned shift = isFpCsr(addr) ? MSTATUS_FS_SHIFT : MSTATUS_VS_SHIFT;
            if (extensionField(regs[MSTATUS], shift) == MSTATUS_FS_OFF
                    || (v && extensionField(regs[VSSTATUS], shift) == MSTATUS_FS_OFF))
                illegalCsr();
        }
        break;
    }
    if (v) {
        if (const unsigned alias = virtualAlias(addr)) return alias;
    }
    return addr;
}

u64 Csrs::readImpl(unsigned addr, bool withSeipLine) {
    addr = checkAccess(addr, false);
    // The views no mask and alias can express: VS-mode's interrupt CSRs,
    // which show the VS bits of mip and mie one place lower and only where
    // hideleg delegates them, hvip, whose VSSIP is mip's, and hstateenN,
    // where every bit mstateenN clears reads zero.
    switch (addr) {
    case VSIP: return (mip() & regs[HIDELEG] & MIP_VS_MASK) >> 1;
    case VSIE: return (regs[MIE] & regs[HIDELEG] & MIP_VS_MASK) >> 1;
    case HVIP: return (regs[HVIP] | regs[MIP]) & MIP_VS_MASK;
    default:
        if (addr >= HSTATEEN0 && addr <= HSTATEEN3) return regs[addr] & regs[MSTATEEN0 + addr - HSTATEEN0];
        break;
    }
    const CsrEntry &entry = table[addr];
    const u64 readMask = entry.readMask & sViewMask(addr);
    addr = entry.alias ? *entry.alias : addr;
    // VS and VU read the guest's time, which is the hart's offset by
    // htimedelta.
    u64 reg = (addr == MIP && withSeipLine) ? mip()
            : addr == TIME ? time() + (virt ? regs[HTIMEDELTA] : 0)
            : addr == SCOUNTOVF ? scountovf()
            : regs[addr];
    u64 val = entry.shift ? reg >> *entry.shift : reg;
    return val & readMask;
}

// sie and sip show S-mode only the interrupts mideleg gives it: an
// undelegated bit reads zero and ignores writes there, whatever mie and mip
// hold.
u64 Csrs::sViewMask(unsigned addr) const {
    return (addr == SIE || addr == SIP) ? regs[MIDELEG] : ~0ull;
}

std::optional<u64> Csrs::debugRead(unsigned addr) {
    const u64 savedPrivilege = privilege, savedStatus = regs[MSTATUS];
    const bool savedVirt = virt;
    privilege = PRIV_M;
    virt = false;
    // Only the FP and vector CSRs need FS or VS on; raised for the rest,
    // mstatus and sstatus would read back as Dirty (without SD) instead of
    // what they hold.
    if (isFpCsr(addr)) regs[MSTATUS] |= MSTATUS_FS_DIRTY << MSTATUS_FS_SHIFT;
    if (isVectorCsr(addr)) regs[MSTATUS] |= MSTATUS_FS_DIRTY << MSTATUS_VS_SHIFT;
    std::optional<u64> value;
    try {
        value = read(addr);
    } catch (const Exception &) {
    }
    privilege = savedPrivilege;
    virt = savedVirt;
    regs[MSTATUS] = savedStatus;
    return value;
}

bool Csrs::debugWrite(unsigned addr, u64 value) {
    const u64 savedPrivilege = privilege, savedStatus = regs[MSTATUS];
    const bool savedVirt = virt;
    const bool fpCsr = isFpCsr(addr), vectorCsr = isVectorCsr(addr);
    privilege = PRIV_M;
    virt = false;
    if (fpCsr) regs[MSTATUS] |= MSTATUS_FS_DIRTY << MSTATUS_FS_SHIFT;
    if (vectorCsr) regs[MSTATUS] |= MSTATUS_FS_DIRTY << MSTATUS_VS_SHIFT;
    bool ok = true;
    try {
        write(addr, value);
    } catch (const Exception &) {
        ok = false;
    }
    privilege = savedPrivilege;
    virt = savedVirt;
    // A write to an FP or vector CSR leaves FS, VS and SD as it found them;
    // any other write, mstatus's own included, stands.
    if (fpCsr || vectorCsr) regs[MSTATUS] = savedStatus;
    return ok;
}

void Csrs::write(unsigned addr, u64 value) {
    const unsigned target = checkAccess(addr, true);
    // VS-mode's satp turns away a mode the hart lacks whole, as satp does;
    // a write to vsatp by name only keeps the old mode (legalizeVsatp), as
    // Spike has the two.
    if (addr == SATP && target == VSATP) value = legalizeSatp(regs[VSATP], value);
    addr = target;
    switch (addr) {
    case VSIP: {
        const u64 mask = regs[HIDELEG] & MIP_VSSIP;
        regs[MIP] = (regs[MIP] & ~mask) | ((value << 1) & mask);
        return;
    }
    case VSIE: {
        const u64 mask = regs[HIDELEG] & MIP_VS_MASK;
        regs[MIE] = (regs[MIE] & ~mask) | ((value << 1) & mask);
        return;
    }
    case HVIP:
        regs[MIP] = (regs[MIP] & ~MIP_VSSIP) | (value & MIP_VSSIP);
        regs[HVIP] = value & (MIP_VSTIP | MIP_VSEIP);
        return;
    default:
        break;
    }
    const CsrEntry &entry = table[addr];
    u64 writeMask = entry.writeMask & sViewMask(addr);
    // henvcfg's STCE and PBMTE take a write only while menvcfg's are set
    // (Spike's henvcfg); hstateenN's bits only where mstateenN's are.
    if (addr == HENVCFG) writeMask &= regs[MENVCFG] | ~(MENVCFG_STCE | MENVCFG_PBMTE);
    if (addr >= HSTATEEN0 && addr <= HSTATEEN3) writeMask &= regs[MSTATEEN0 + addr - HSTATEEN0];
    addr = entry.alias ? *entry.alias : addr;
    u64 old = regs[addr];
    // Clearing STCE hands STIP back to software, holding the value Sstc last
    // gave it (as sail's per-tick update leaves it). Software that wants it
    // low clears it through mip, as the arch tests' cleanup does.
    const bool stipLatch = addr == MENVCFG && (old & MENVCFG_STCE);
    const bool stipNow = stipLatch && (mip() & MIP_STIP);
    // A legalizer sees the raw written value and the register it is replacing,
    // so a WARL field whose illegal values reject the whole write can return
    // `old` unchanged. The write mask still applies to whatever it returns.
    if (entry.legalize) value = entry.legalize(old, value);
    const bool pmp = addr == PMPCFG0 || addr == PMPCFG2
                  || (addr >= PMPADDR0 && addr < PMPADDR0 + PMP_ENTRIES);
    if (addr == PMPCFG0 || addr == PMPCFG2) value = legalizePmpcfg(old, value);
    if (addr >= PMPADDR0 && addr < PMPADDR0 + PMP_ENTRIES && pmpaddrLocked(addr - PMPADDR0))
        value = old;
    // A shifted entry names a field sitting inside the register it aliases, so
    // the value and the mask both move into place before the merge and the
    // bits on either side of the field keep what the register already held.
    // Shifting the merged result instead would splice `old`'s low bits in
    // beside the field and carry the whole register upward: writing frm that
    // way lands fcsr's fflags in bits 9:5 and leaves fflags itself zero.
    unsigned shift = entry.shift.value_or(0);
    u64 mask = writeMask << shift;
    regs[addr] = ((value << shift) & mask) | (old & ~mask);
    if (addr == MINSTRET) instretWritten = true;
    if (addr >= MHPMCOUNTER3 && addr <= MHPMCOUNTER31)
        hpmWritten |= 1u << (addr - MHPMCOUNTER3 + 3);
    if ((addr >= MHPMEVENT3 && addr <= MHPMEVENT31) || addr == MCOUNTINHIBIT)
        updateHpmCounting();
    if (pmp) updatePmp();
    if (stipLatch && !(regs[MENVCFG] & MENVCFG_STCE)) {
        regs[MIP] = (regs[MIP] & ~MIP_STIP) | (stipNow ? MIP_STIP : 0);
    }
    // A write to any view of fcsr modifies FP state, which makes it Dirty
    // whether or not the value changed; so does one to vstart or vcsr for
    // the vector state (sail's set_vstart and write_vcsr). With V = 1 the
    // guest's vsstatus goes Dirty as well.
    if (addr == FCSR) markDirty(MSTATUS_FS_SHIFT);
    if (addr == VSTART || addr == VCSR) markDirty(MSTATUS_VS_SHIFT);
}

void Csrs::markDirty(unsigned shift) {
    regs[MSTATUS] |= (MSTATUS_FS_DIRTY << shift) | MSTATUS_SD;
    if (virt) regs[VSSTATUS] |= (MSTATUS_FS_DIRTY << shift) | MSTATUS_SD;
}

// The read half of a CSRRS/CSRRC leaves out the SEIP line (see seipLine);
// the instruction still returns the full read() in rd.
void Csrs::bitset(unsigned addr, u64 mask) {
    write(addr, readImpl(addr, false) | mask);
}

void Csrs::bitclear(unsigned addr, u64 mask) {
    write(addr, readImpl(addr, false) & ~mask);
}

void Csrs::tickCounters(bool instructionRetired, u64 priv) {
    if (!(regs[MCOUNTINHIBIT] & 0x1)) regs[MCYCLE]++;
    // A direct write to minstret suppresses the automatic increment for the
    // instruction that wrote it, so the value written -- not written-plus-
    // one -- is what a subsequent read sees.
    if (instructionRetired && !instretWritten && !(regs[MCOUNTINHIBIT] & 0x4))
        regs[MINSTRET]++;
    instretWritten = false;
    if (hpmCycles | hpmInstret) {
        countHpm(hpmCycles & ~hpmWritten, priv, 1);
        if (instructionRetired) countHpm(hpmInstret & ~hpmWritten, priv, 1);
    }
    hpmWritten = 0;
    // time tracks a real-time clock rather than the retired-instruction
    // counters, so mcountinhibit (whose TM bit is read-only zero) never
    // gates it.
    regs[TIME]++;
}

void Csrs::idleCounters(u64 n, u64 priv) {
    if (!(regs[MCOUNTINHIBIT] & 0x1)) regs[MCYCLE] += n;
    countHpm(hpmCycles, priv, n);
    regs[TIME] += n;
}

// `mode` is Csrs::mode()'s: VS and VU have inhibit bits of their own.
u64 Csrs::inhibitBit(u64 mode) {
    switch (mode) {
    case PRIV_M: return MHPMEVENT_MINH;
    case PRIV_S: return MHPMEVENT_SINH;
    case PRIV_S | MODE_VIRT: return MHPMEVENT_VSINH;
    case PRIV_U | MODE_VIRT: return MHPMEVENT_VUINH;
    default: return MHPMEVENT_UINH;
    }
}

void Csrs::updateHpmCounting() {
    hpmCycles = hpmInstret = 0;
    for (unsigned n = 3; n <= 31; ++n) {
        if (regs[MCOUNTINHIBIT] & (1ull << n)) continue;
        const u64 event = regs[MHPMEVENT3 + n - 3] & MHPMEVENT_EVENT;
        if (event == HPM_EVENT_CYCLES) hpmCycles |= 1u << n;
        if (event == HPM_EVENT_INSTRET) hpmInstret |= 1u << n;
    }
}

void Csrs::countHpm(u32 mask, u64 priv, u64 n) {
    const u64 inhibit = inhibitBit(priv);
    for (; mask; mask &= mask - 1) {
        const unsigned i = std::countr_zero(mask);
        u64 &event = regs[MHPMEVENT3 + i - 3];
        if (event & inhibit) continue;
        u64 &counter = regs[MHPMCOUNTER3 + i - 3];
        const u64 before = counter;
        counter += n;
        // A wrap sets OF, and only setting it -- not finding it already set
        // -- raises LCOFIP: software that leaves OF set has said it has not
        // handled the last overflow, and gets no second interrupt for it.
        if (counter < before) {
            if (!(event & MHPMEVENT_OF)) regs[MIP] |= MIP_LCOFIP;
            event |= MHPMEVENT_OF;
        }
    }
}

u64 Csrs::cyclesUntilOverflow(u64 priv) const {
    u64 until = UINT64_MAX;
    const u64 inhibit = inhibitBit(priv);
    for (u32 mask = hpmCycles; mask; mask &= mask - 1) {
        const unsigned i = std::countr_zero(mask);
        if (regs[MHPMEVENT3 + i - 3] & inhibit) continue;
        const u64 counter = regs[MHPMCOUNTER3 + i - 3];
        if (counter) until = std::min(until, -counter);
    }
    return until;
}

// Each entry's byte on its own: a locked one keeps what it holds whatever is
// written, and reserved bits 6:5 read zero. R=0 W=1 is reserved, and is
// written as no permission at all, as sail does (Spike drops W alone): of
// the legal values, the one that grants least.
u64 Csrs::legalizePmpcfg(u64 old, u64 written) const {
    u64 value = 0;
    for (unsigned i = 0; i < 8; ++i) {
        const u8 before = static_cast<u8>(old >> (8 * i));
        u8 cfg = static_cast<u8>(written >> (8 * i)) & PMP_CFG_WRITABLE;
        if (before & PMP_L) cfg = before;
        else if ((cfg & PMP_W) && !(cfg & PMP_R)) cfg &= ~(PMP_R | PMP_W | PMP_X);
        value |= static_cast<u64>(cfg) << (8 * i);
    }
    return value;
}

// A locked entry's address is locked with it, and so is the address below a
// locked TOR entry, which is that entry's base.
bool Csrs::pmpaddrLocked(unsigned entry) const {
    if (pmpCfg(entry) & PMP_L) return true;
    if (entry + 1 >= PMP_ENTRIES) return false;
    const u8 next = pmpCfg(entry + 1);
    return (next & PMP_L) && ((next & PMP_A_MASK) >> PMP_A_SHIFT) == PMP_A_TOR;
}

void Csrs::updatePmp() {
    pmpRuleCount = 0;
    pmpBindsM = false;
    for (unsigned i = 0; i < PMP_ENTRIES; ++i) {
        const u8 cfg = pmpCfg(i);
        const u64 addr = regs[PMPADDR0 + i];
        u64 lo, hi;
        switch ((cfg & PMP_A_MASK) >> PMP_A_SHIFT) {
        case PMP_A_TOR:
            // Entry 0's base is address 0; every other's is the pmpaddr below
            // it, whatever that entry's own mode.
            lo = i == 0 ? 0 : regs[PMPADDR0 + i - 1] << PMP_SHIFT;
            hi = addr << PMP_SHIFT;
            break;
        case PMP_A_NA4:
            lo = addr << PMP_SHIFT;
            hi = lo + 4;
            break;
        case PMP_A_NAPOT: {
            // The trailing ones give the size: n of them, 2^(n+3) bytes.
            // All 54 bits set is the whole of the 56-bit physical space and
            // then some, which the u64 still holds.
            const unsigned ones = std::countr_one(addr);
            lo = (addr & ~((2ull << ones) - 1)) << PMP_SHIFT;
            hi = lo + (1ull << (ones + 3));
            break;
        }
        default:
            continue;
        }
        if (lo >= hi) continue;
        pmpRules[pmpRuleCount++] = {lo, hi, static_cast<u8>(cfg & (PMP_R | PMP_W | PMP_X)),
                                    static_cast<bool>(cfg & PMP_L)};
        if (cfg & PMP_L) pmpBindsM = true;
    }
    pmpChanged = true;
}

bool Csrs::pmpGrants(u64 addr, u64 len, u8 need, u64 priv) const {
    const u64 last = addr + len - 1;
    for (unsigned i = 0; i < pmpRuleCount; ++i) {
        const PmpRule &rule = pmpRules[i];
        if (last < rule.lo || addr >= rule.hi) continue;
        // An access only partly inside the entry it first touches fails,
        // whatever the entry allows.
        if (addr < rule.lo || last >= rule.hi) return false;
        return (priv == PRIV_M && !rule.locked) || (rule.perm & need);
    }
    return priv == PRIV_M;
}

u8 Csrs::pmpPagePerms(u64 page) const {
    const u64 last = page + PGSIZE - 1;
    for (unsigned i = 0; i < pmpRuleCount; ++i) {
        const PmpRule &rule = pmpRules[i];
        if (last < rule.lo || page >= rule.hi) continue;
        return (page >= rule.lo && last < rule.hi) ? rule.perm : 0;
    }
    return 0;
}

u64 Csrs::scountovf() const {
    u64 value = 0;
    for (unsigned n = 3; n <= 31; ++n)
        value |= (regs[MHPMEVENT3 + n - 3] >> 63) << n;
    // S-mode sees only the counters M-mode has opened to it, and VS-mode
    // only those HS-mode has opened to it as well.
    if (privilege != PRIV_M) value &= regs[MCOUNTEREN];
    if (virt) value &= regs[HCOUNTEREN];
    return value;
}

Hart::Hart() : pc{0} {}

void Hart::idle(u64 steps) {
    stepCount += steps;
    // What `steps` calls to tickCounters(false) would have done: cycles pass
    // (unless inhibited), nothing retires, and time moves on.
    csrs.idleCounters(steps, csrs.mode());
}

void Hart::loadElf(const Elf &elf) {
    memory.loadElf(elf);
}

void Hart::reset(u64 entry) {
    pc = entry;
    halted = false;
    trapped = false;
    waiting = false;
    regs.clear();
    fregs.clear();
    std::memset(vregs, 0, sizeof vregs);
    csrs.reset();

    reserveValid = false;
    reserveAddr = 0;
    reserveSize = 0;
    instrFetchMtag = false;
    spBaseAccess = false;
    tagPrngState = 0x9e3779b97f4a7c15ull;

    flushTlb();

    // The reset cleared the mip bits devices drive; let them drive them again.
    memory.scheduleAllDevices();
}

Instr Hart::decode() {
    u32 raw = fetchInstr(pc);
    return Instr{raw};
}

u64 Hart::execute() {
    spBaseAccess = false;
    Instr instr = decode();

    u64 next_pc = pc + 2;
    if (!instr.isCompressed()) {
        next_pc += 2;
    }
    u64 &rd = regs[instr.rd()];
    u64 rs1 = regs[instr.rs1()];
    u64 rs2 = regs[instr.rs2()];
    i64 rs1_i64 = static_cast<i64>(rs1);
    i64 rs2_i64 = static_cast<i64>(rs2);
    u32 rs1_u32 = static_cast<u32>(rs1);
    u32 rs2_u32 = static_cast<u32>(rs2);
    i32 rs1_i32 = static_cast<i32>(rs1);
    i32 rs2_i32 = static_cast<i32>(rs2);

    // The compressed formats put their register fields in four different
    // places, and an instruction reads only the ones its own format defines,
    // so each quadrant names its own rather than binding all of them up front.
    if (instr.isCompressed()) {
        switch (instr.quadrant()) {
        case QUADRANT0: {
            // CIW, CL and CS: rs1' at bits 9:7, rd'/rs2' at bits 4:2.
            u64 &rdC = regs[instr.rdC()];
            const u64 rs1C = regs[instr.rs1C()];
            const u64 rs2C = regs[instr.rs2C()];
            switch (instr.funct3C()) {
            case FUNCT3C_ADDI4SPN:
                if (instr.nzuimm() == 0) {
                    throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.rawC());
                }
                rdC = regs[2] + instr.nzuimm();
                break;
            case FUNCT3C_LW:
                rdC = sext<32>(load(rs1C + instr.immWC(), 4));
                break;
            case FUNCT3C_SW:
                store(rs1C + instr.immWC(), 4, rs2C);
                break;
            case FUNCT3C_LD:
                rdC = load(rs1C + instr.immDC(), 8);
                break;
            // Zcd, which C implies now that D is here. On RV64 these slots
            // belong to it alone: Zcf's C.FLW/C.FSW exist only on RV32.
            case FUNCT3C_FLD:
                requireFpu(instr);
                writeFp(softfp::Fmt::D, instr.rdC(), load(rs1C + instr.immDC(), 8));
                break;
            case FUNCT3C_FSD:
                requireFpu(instr);
                store(rs1C + instr.immDC(), 8, fregs[instr.rs2C()]);
                break;
            case FUNCT3C_SD:
                store(rs1C + instr.immDC(), 8, rs2C);
                break;
            case FUNCT3C_ZCB:
                // Zcb's byte and halfword accesses, which are LBU/LHU/LH/SB/SH
                // with a 2-bit offset and so fault exactly as those do.
                switch (instr.funct6C()) {
                case FUNCT6C_LBU:
                    rdC = load(rs1C + instr.immByteC(), 1);
                    break;
                case FUNCT6C_LH:
                    if ((instr.rawC() >> 6) & 1) {
                        rdC = sext<16>(load(rs1C + instr.immHalfC(), 2));
                    } else {
                        rdC = load(rs1C + instr.immHalfC(), 2);
                    }
                    break;
                case FUNCT6C_SB:
                    store(rs1C + instr.immByteC(), 1, rs2C);
                    break;
                case FUNCT6C_SH:
                    // Bit 6 set would be a sign-extending store, which is not
                    // a thing: the encoding is reserved.
                    if ((instr.rawC() >> 6) & 1) {
                        throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.rawC());
                    }
                    store(rs1C + instr.immHalfC(), 2, rs2C);
                    break;
                default:
                    throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.rawC());
                }
                break;
            default:
                throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.rawC());
            }
            break;
        }
        case QUADRANT1: {
            // CB and CA name one 3-bit register at bits 9:7 that they both read
            // and write, so rs1C is the destination too; CA's second operand is
            // the 3-bit field at bits 4:2. The CI forms in this quadrant use the
            // full 5-bit field at 11:7 instead, which `rd` already names.
            u64 &rs1C = regs[instr.rs1C()];
            const u64 rs2C = regs[instr.rs2C()];
            switch (instr.funct3C()) {
            case FUNCT3C_ADDI:
                rd = rd + instr.nzimm();
                break;
            case FUNCT3C_ADDIW:
                // Unlike C.ADDI, whose rd = x0 is a HINT, C.ADDIW's is
                // reserved.
                if (instr.rd() == 0) {
                    throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.rawC());
                }
                rd = sext<32>(rd + instr.nzimm());
                break;
            case FUNCT3C_LI:
                rd = instr.nzimm();
                break;
            case FUNCT3C_LUI:
                if (instr.rd() == 2) {
                    if (instr.immAddi16spC() == 0) {
                        throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.rawC());
                    }
                    regs[2] += instr.immAddi16spC();
                } else if (instr.immLuiC() == 0) {
                    // rd=x0 stays the pre-Zcmop HINT; Zcmop only defines the
                    // eight C.MOP.n encodings with odd rd below 16 (n = rd).
                    // Everything else with a zero immediate is still reserved.
                    if (instr.rd() != 0
                            && (instr.rd() % 2 == 0 || instr.rd() >= 16)) {
                        throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.rawC());
                    }
                } else {
                    rd = instr.immLuiC();
                }
                break;
            case FUNCT3C_ALU:
                switch (instr.funct2CB()) {
                case FUNCT2CB_SRLI:
                    rs1C = rs1C >> instr.shamtC();
                    break;
                case FUNCT2CB_SRAI:
                    rs1C = static_cast<i64>(rs1C) >> instr.shamtC();
                    break;
                case FUNCT2CB_ANDI:
                    rs1C &= instr.nzimm();
                    break;
                default:
                    // The remaining funct2 is the register-register group, and
                    // bit 12 picks the word-wide ops out of the full-width ones.
                    switch ((instr.rawC() >> 12) & 1) {
                    case 0:
                        switch (instr.funct2C()) {
                        case FUNCT2C_SUB:
                            rs1C -= rs2C;
                            break;
                        case FUNCT2C_XOR:
                            rs1C ^= rs2C;
                            break;
                        case FUNCT2C_OR:
                            rs1C |= rs2C;
                            break;
                        case FUNCT2C_AND:
                            rs1C &= rs2C;
                            break;
                        }
                        break;
                    default:
                        switch (instr.funct2C()) {
                        case FUNCT2C_SUBW:
                            rs1C = sext<32>(rs1C - rs2C);
                            break;
                        case FUNCT2C_ADDW:
                            rs1C = sext<32>(rs1C + rs2C);
                            break;
                        // Zcb. C.MUL is MUL, so it needs M or Zmmul, and the
                        // unary ops borrow from Zbb (sext.b/h, zext.h) and Zba
                        // (zext.w is add.uw with rs2 = x0); all three are
                        // here, so none of these needs a gate of its own.
                        case FUNCT2C_MUL:
                            rs1C *= rs2C;
                            break;
                        case FUNCT2C_UNARY:
                            switch ((instr.rawC() >> 2) & 0b111) {
                            case UNARYC_ZEXT_B:
                                rs1C = static_cast<u8>(rs1C);
                                break;
                            case UNARYC_SEXT_B:
                                rs1C = sext<8>(rs1C);
                                break;
                            case UNARYC_ZEXT_H:
                                rs1C = static_cast<u16>(rs1C);
                                break;
                            case UNARYC_SEXT_H:
                                rs1C = sext<16>(rs1C);
                                break;
                            case UNARYC_ZEXT_W:
                                rs1C = static_cast<u32>(rs1C);
                                break;
                            case UNARYC_NOT:
                                rs1C = ~rs1C;
                                break;
                            default:
                                // 0b110 and 0b111 are reserved.
                                throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.rawC());
                            }
                            break;
                        }
                        break;
                    }
                    break;
                }
                break;
            case FUNCT3C_J:
                next_pc = pc + instr.immJC();
                break;
            case FUNCT3C_BEQZ:
                if (rs1C == 0) {
                    next_pc = pc + instr.immBC();
                }
                break;
            case FUNCT3C_BNEZ:
                if (rs1C != 0) {
                    next_pc = pc + instr.immBC();
                }
                break;
            default:
                throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.rawC());
            }
            break;
        }
        case QUADRANT2: {
            // CR and CSS keep a full 5-bit rs2 at bits 6:2, which is what lets
            // C.MV/C.ADD and the SP-relative stores reach every register.
            const u64 rs2CR = regs[instr.rs2CR()];
            switch (instr.funct3C()) {
            case FUNCT3C_SLLI:
                rd = rd << instr.shamtC();
                break;
            // A load into x0 is reserved in both SP-relative forms.
            case FUNCT3C_LWSP:
                if (instr.rd() == 0) {
                    throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.rawC());
                }
                spBaseAccess = true;
                rd = sext<32>(load(regs[2] + instr.immLwspC(), 4));
                break;
            case FUNCT3C_SWSP:
                spBaseAccess = true;
                store(regs[2] + instr.immSwspC(), 4, rs2CR);
                break;
            case FUNCT3C_LDSP:
                if (instr.rd() == 0) {
                    throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.rawC());
                }
                spBaseAccess = true;
                rd = load(regs[2] + instr.immLdspC(), 8);
                break;
            case FUNCT3C_FLDSP:
                requireFpu(instr);
                spBaseAccess = true;
                writeFp(softfp::Fmt::D, instr.rd(), load(regs[2] + instr.immLdspC(), 8));
                break;
            case FUNCT3C_FSDSP:
                requireFpu(instr);
                spBaseAccess = true;
                store(regs[2] + instr.immSdspC(), 8, fregs[instr.rs2CR()]);
                break;
            case FUNCT3C_SDSP:
                spBaseAccess = true;
                store(regs[2] + instr.immSdspC(), 8, rs2CR);
                break;
            case FUNCT3C_CR:
                // Which instruction this is turns on whether the register
                // fields are zero, so the tests read the fields themselves --
                // a register that merely holds zero decodes like any other.
                if (((instr.rawC() >> 12) & 1) == 0) {
                    if (instr.rs2CR() != 0) {
                        rd = rs2CR;                     // C.MV
                    } else if (instr.rd() != 0) {
                        next_pc = rd & ~1ull;           // C.JR
                    } else {
                        throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.rawC());
                    }
                } else {
                    if (instr.rs2CR() != 0) {
                        rd += rs2CR;                    // C.ADD
                    } else if (instr.rd() != 0) {
                        // C.JALR reads its target before writing the link,
                        // since rd may be the register holding it.
                        const u64 target = rd & ~1ull;
                        regs[1] = pc + 2;
                        next_pc = target;
                    } else {
                        throw Exception(EXCEPTION_BREAKPOINT, pc);  // C.EBREAK
                    }
                }
                break;
            default:
                throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.rawC());
            }
            break;
        }
        default:
            throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.rawC());
        }
        return next_pc;
    }

    switch (instr.opcode()) {
    case OPCODE_JAL:
        rd = pc + 4;
        next_pc = pc + instr.immJ();
        break;
    case OPCODE_JALR: {
        rd = pc + 4;
        next_pc = (rs1 + instr.immI()) & ~1ull;
        break;
    }
    case OPCODE_LUI:
        rd = instr.immU();
        break;
    case OPCODE_AUIPC:
        rd = pc + instr.immU();
        break;
    case OPCODE_LOAD:
        spBaseAccess = (instr.rs1() == 2);
        switch (instr.funct3()) {
        case FUNCT3_LB:
            rd = sext<8>(load(rs1 + instr.immI(), 1));
            break;
        case FUNCT3_LH:
            rd = sext<16>(load(rs1 + instr.immI(), 2));
            break;
        case FUNCT3_LW:
            rd = sext<32>(load(rs1 + instr.immI(), 4));
            break;
        case FUNCT3_LD:
            rd = load(rs1 + instr.immI(), 8);
            break;
        case FUNCT3_LBU:
            rd = load(rs1 + instr.immI(), 1);
            break;
        case FUNCT3_LHU:
            rd = load(rs1 + instr.immI(), 2);
            break;
        case FUNCT3_LWU:
            rd = load(rs1 + instr.immI(), 4);
            break;
        default:
            throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.raw);
        }
        break;
    case OPCODE_STORE:
        spBaseAccess = (instr.rs1() == 2);
        switch (instr.funct3()) {
        case FUNCT3_SB:
            store(rs1 + instr.immS(), 1, rs2 & 0xff);
            break;
        case FUNCT3_SH:
            store(rs1 + instr.immS(), 2, rs2 & 0xffff);
            break;
        case FUNCT3_SW:
            store(rs1 + instr.immS(), 4, 
                    rs2 & 0xffffffff);
            break;
        case FUNCT3_SD:
            store(rs1 + instr.immS(), 8, rs2);
            break;
        default:
            throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.raw);
        }
        break;
    case OPCODE_OP:
        switch (instr.funct7()) {
        case FUNCT7_OP:
            switch (instr.funct3()) {
            case FUNCT3_ADD:
                rd = rs1 + rs2;
                break;
            case FUNCT3_SLL:
                // Only rs2's low six bits name the shift (five in the W
                // forms). Shifting a C++ integer by its width or more is
                // undefined, not the wrap RISC-V asks for.
                rd = rs1 << (rs2 & 0x3f);
                break;
            case FUNCT3_SLT:
                rd = (rs1_i64 < rs2_i64) ? 1 : 0;
                break;
            case FUNCT3_SLTU:
                rd = (rs1 < rs2) ? 1 : 0;
                break;
            case FUNCT3_XOR:
                rd = rs1 ^ rs2;
                break;
            case FUNCT3_OR:
                rd = rs1 | rs2;
                break;
            case FUNCT3_AND:
                rd = rs1 & rs2;
                break;
            case FUNCT3_SRL:
                rd = rs1 >> (rs2 & 0x3f);
                break;
            default:
                throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.raw);
            }
            break;
        case FUNCT7_OP_ALT:
            switch (instr.funct3()) {
            case FUNCT3_SUB:
                rd = rs1 - rs2;
                break;
            case FUNCT3_SRA:
                rd = rs1_i64 >> (rs2 & 0x3f);
                break;
            case FUNCT3_ANDN:
                rd = rs1 & ~rs2;
                break;
            case FUNCT3_ORN:
                rd = rs1 | ~rs2;
                break;
            case FUNCT3_XNOR:
                rd = ~(rs1 ^ rs2);
                break;
            default:
                throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.raw);
            }
            break;
        case FUNCT7_SHADD:
            switch (instr.funct3()) {
            case FUNCT3_SH1ADD:
                rd = rs2 + (rs1 << 1);
                break;
            case FUNCT3_SH2ADD:
                rd = rs2 + (rs1 << 2);
                break;
            case FUNCT3_SH3ADD:
                rd = rs2 + (rs1 << 3);
                break;
            default:
                throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.raw);
            }
            break;
        case FUNCT7_MULDIV:
            switch (instr.funct3()) {
            case FUNCT3_MUL:
                rd = rs1 * rs2;
                break;
            case FUNCT3_MULH: {
                __int128 product = static_cast<__int128>(rs1_i64) * static_cast<__int128>(rs2_i64);
                rd = static_cast<u64>(product >> 64);
                break;
            }
            case FUNCT3_MULHSU: {
                __int128 product = static_cast<__int128>(rs1_i64) * static_cast<__int128>(rs2);
                rd = static_cast<u64>(product >> 64);
                break;
                                }
            case FUNCT3_MULHU: {
                // Both operands reach 2^64, so their product needs the
                // unsigned type: as signed __int128 it can overflow.
                unsigned __int128 product = static_cast<unsigned __int128>(rs1) * rs2;
                rd = static_cast<u64>(product >> 64);
                break;
                               }
            case FUNCT3_DIV:
                if (rs2 == 0) {
                    rd = static_cast<u64>(-1);
                    break;
                }
                if (rs1 == (1ull << 63) && rs2_i64 == -1) {
                    rd = rs1;
                    break;
                }
                rd = rs1_i64 / rs2_i64;
                break;
            case FUNCT3_DIVU:
                if (rs2 == 0) {
                    rd = ~0ull;
                    break;
                }
                rd = rs1 / rs2;
                break;
            case FUNCT3_REM:
                if (rs2 == 0) {
                    rd = rs1;
                    break;
                }
                if (rs1 == (1ull << 63) && rs2_i64 == -1) {
                    rd = 0;
                    break;
                }
                rd = rs1_i64 % rs2_i64;
                break;
            case FUNCT3_REMU:
                if (rs2 == 0) {
                    rd = rs1;
                    break;
                }
                rd = rs1 % rs2;
                break;
            default:
                throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.raw);
            }
            break;
        case FUNCT7_MIN_MAX:
            switch (instr.funct3()) {
            case FUNCT3_MAX:
                rd = rs1_i64 > rs2_i64 ? rs1 : rs2;
                break;
            case FUNCT3_MAXU:
                rd = rs1 > rs2 ? rs1 : rs2;
                break;
            case FUNCT3_MIN:
                rd = rs1_i64 < rs2_i64 ? rs1 : rs2;
                break;
            case FUNCT3_MINU:
                rd = rs1 < rs2 ? rs1 : rs2;
                break;
            default:
                throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.raw);
            }
            break;
        case FUNCT7_ROTATE:
            switch (instr.funct3()) {
            case FUNCT3_ROL: {
                u32 shamt = rs2 & 0x3f;
                if (shamt == 0) {
                    rd = rs1;
                } else {
                    rd = (rs1 << shamt) | (rs1 >> (64 - shamt));
                }
                break;
            }
            case FUNCT3_ROR: {
                u32 shamt = rs2 & 0x3f;
                if (shamt == 0) {
                    rd = rs1;
                } else {
                    rd = (rs1 >> shamt) | (rs1 << (64 - shamt));
                }
                break;
            }
            default:
                throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.raw);
            }
            break;
        case FUNCT7_BSET:
            if (instr.funct3() != FUNCT3_BSET) {
                throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.raw);
            }
            rd = rs1 | (1ull << (rs2 & 63));
            break;
        case FUNCT7_BCLR_BEXT:
            switch (instr.funct3()) {
            case FUNCT3_BCLR:
                rd = rs1 & ~(1ull << (rs2 & 63));
                break;
            case FUNCT3_BEXT:
                rd = (rs1 >> (rs2 & 63)) & 1;
                break;
            default:
                throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.raw);
            }
            break;
        case FUNCT7_BINV:
            if (instr.funct3() != FUNCT3_BINV) {
                throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.raw);
            }
            rd = rs1 ^ (1ull << (rs2 & 63));
            break;
        case FUNCT7_ZICOND:
            switch (instr.funct3()) {
            case FUNCT3_CZERO_EQZ:
                rd = (rs2 == 0) ? 0 : rs1;
                break;
            case FUNCT3_CZERO_NEZ:
                rd = (rs2 != 0) ? 0 : rs1;
                break;
            default:
                throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.raw);
            }
            break;
        default:
            throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.raw);
        }
        break;
    case OPCODE_OP_IMM:
        switch (instr.funct3()) {
        case FUNCT3_ADDI:
            rd = rs1 + instr.immI();
            break;
        case FUNCT3_ORI:
            // With rd = x0 this is also Zicbop's PREFETCH.I/R/W (rs2 field 0,
            // 1 and 3). They are hints with no architectural effect, and the
            // spec forbids them from raising any exception -- no page, access
            // or misaligned fault on the address they name -- so translating
            // or touching that address here would be wrong, not just slow.
            // The ORI's own write to x0 is already all a prefetch may do.
            rd = rs1 | instr.immI();
            break;
        case FUNCT3_XORI:
            rd = rs1 ^ instr.immI();
            break;
        case FUNCT3_ANDI:
            rd = rs1 & instr.immI();
            break;
        case FUNCT3_SLTI:
            rd = (rs1_i64 < instr.immI()) ? 1 : 0;
            break;
        case FUNCT3_SLTIU:
            rd = (rs1 < static_cast<u64>(instr.immI())) ? 1 : 0;
            break;
        case FUNCT3_SLLI: {
            switch (instr.funct6()) {
            case FUNCT6_SLLI: {
                u64 shift = instr.shamt();
                rd = rs1 << shift;
                break;
            }
            case FUNCT6_BSETI:
                rd = rs1 | (1ull << (instr.shamt() & 63));
                break;
            case FUNCT6_BCLRI_BEXTI:
                rd = rs1 & ~(1ull << (instr.shamt() & 63));
                break;
            case FUNCT6_BINVI:
                rd = rs1 ^ (1ull << (instr.shamt() & 63));
                break;
            default:
                switch (instr.func12()) {
                case FUNCT12_CLZ:
                    rd = std::countl_zero(rs1);
                    break;
                case FUNCT12_CTZ:
                    rd = std::countr_zero(rs1);
                    break;
                case FUNCT12_CPOP:
                    rd = std::popcount(rs1);
                    break;
                case FUNCT12_SEXT_B:
                    rd = sext<8>(rs1 & 0xff);
                    break;
                case FUNCT12_SEXT_H:
                    rd = sext<16>(rs1 & 0xffff);
                    break;
                default:
                    throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.raw);
                }
                break;
            }
            break;
        }
        case FUNCT3_SRLI_SRAI:
            switch (instr.funct6()) {
            case FUNCT6_SRLI:
                rd = rs1 >> instr.shamt();
                break;
            case FUNCT6_SRAI:
                rd = rs1_i64 >> instr.shamt();
                break;
            case FUNCT6_RORI:
                rd = std::rotr(rs1, static_cast<int>(instr.shamt()));
                break;
            case FUNCT6_BCLRI_BEXTI:
                rd = (rs1 >> (instr.shamt() & 63)) & 1;
                break;
            default:
                switch (instr.func12()) {
                case FUNCT12_ORC_B: {
                    u64 result = 0;
                    for (int i = 0; i < 8; ++i) {
                        if ((rs1 >> (i * 8)) & 0xff) {
                            result |= 0xffull << (i * 8);
                        }
                    }
                    rd = result;
                    break;
                }
                case FUNCT12_REV8: {
                    u64 result = 0;
                    for (int i = 0; i < 8; ++i) {
                        result |= ((rs1 >> (i * 8)) & 0xff) << ((7 - i) * 8);
                    }
                    rd = result;
                    break;
                }
                default:
                    throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.raw);
                }
                break;
            }
            break;
        default:
            throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.raw);
        }
        break;
    case OPCODE_OP_IMM_32:
        switch (instr.funct3()) {
        case FUNCT3_ADDIW:
            rd = sext<32>(rs1 + instr.immI());
            break;
        case FUNCT3_SLLI:
            switch (instr.funct6()) {
            case FUNCT6_SLLIW:
                if (instr.shamt() >= 32) {
                    throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.raw);
                }
                rd = sext<32>(rs1 << instr.immI());
                break;
            case FUNCT6_SLLI_UW:
                rd = static_cast<u64>(rs1_u32) << instr.shamt();
                break;
            default:
                switch (instr.func12()) {
                case FUNCT12_CLZ:
                    rd = std::countl_zero(rs1_u32);
                    break;
                case FUNCT12_CTZ:
                    rd = std::countr_zero(rs1_u32);
                    break;
                case FUNCT12_CPOP:
                    rd = std::popcount(rs1_u32);
                    break;
                default:
                    throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.raw);
                }
                break;
            }
            break;
        case FUNCT3_SRLIW_SRAIW:
            // funct7 has already chosen the operation, so the shift is shamt
            // alone: immI would still carry SRAIW's funct7 bit and shift by
            // 1024 more. The W forms only have five shamt bits, and the sixth
            // is reserved -- RORIW's included -- the same as SLLIW above.
            if (instr.shamt() >= 32) {
                throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.raw);
            }
            switch (instr.funct7()) {
            case FUNCT7_SRLI:
                rd = sext<32>(rs1_u32 >> instr.shamt());
                break;
            case FUNCT7_SRAI:
                rd = sext<32>(rs1_i32 >> instr.shamt());
                break;
            case FUNCT7_ROTATE:
                rd = sext<32>(std::rotr(rs1_u32, static_cast<int>(instr.shamt())));
                break;
            default:
                throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.raw);
            }
            break;
        default:
            throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.raw);
        }
        break;
    case OPCODE_OP_32:
        switch (instr.funct7()) {
        case FUNCT7_OP:
            switch (instr.funct3()) {
            case FUNCT3_ADD:
                rd = sext<32>(rs1 + rs2);
                break;
            case FUNCT3_SLL:
                rd = sext<32>(rs1_u32 << (rs2 & 0x1f));
                break;
            case FUNCT3_SRL:
                    rd = sext<32>(rs1_u32 >> (rs2 & 0x1f));
                    break;
            default:
                throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.raw);
            }
            break;
        case FUNCT7_OP_ALT:
            switch (instr.funct3()) {
            case FUNCT3_SUB:
                rd = sext<32>(rs1 - rs2);
                break;
            case FUNCT3_SRA:
                rd = sext<32>(rs1_i32 >> (rs2 & 0x1f));
                break;
            default:
                throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.raw);
            }
            break;
        case FUNCT7_ADD_UW:
            switch (instr.funct3()) {
            case FUNCT3_ADD_UW:
                rd = rs1_u32 + rs2;
                break;
            case FUNCT3_ZEXT_H:
                if (instr.rs2() != 0) {
                    throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.raw);
                }
                rd = static_cast<u16>(rs1);
                break;
            default:
                throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.raw);
            }
            break;
        case FUNCT7_SHADD:
            switch (instr.funct3()) {
            case FUNCT3_SH1ADD:
                rd = rs2 + (static_cast<u64>(rs1_u32) << 1);
                break;
            case FUNCT3_SH2ADD:
                rd = rs2 + (static_cast<u64>(rs1_u32) << 2);
                break;
            case FUNCT3_SH3ADD:
                rd = rs2 + (static_cast<u64>(rs1_u32) << 3);
                break;
            default:
                throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.raw);
            }
            break;
        case FUNCT7_MULDIV:
            switch (instr.funct3()) {
            case FUNCT3_MULW:
                rd = sext<32>(rs1_u32 * rs2_u32);
                break;
            case FUNCT3_DIVW:
                if (rs2_i32 == 0) {
                    rd = 0xffffffffffffffff;
                    break;
                }
                // Overflow is judged on the low words alone -- rs1's upper
                // half is whatever it is -- and yields the dividend, -2^31.
                if (rs1_i32 == INT32_MIN && rs2_i32 == -1) {
                    rd = sext<32>(rs1);
                    break;
                }
                rd = rs1_i32 / rs2_i32;
                break;
            case FUNCT3_DIVUW:
                if (rs2_u32 == 0) {
                    rd = ~0ull;
                    break;
                }
                rd = sext<32>(rs1_u32 / rs2_u32);
                break;
            case FUNCT3_REMW:
                if (rs2_i32 == 0) {
                    rd = sext<32>(rs1);
                    break;
                }
                if (rs1_i32 == INT32_MIN && rs2_i32 == -1) {
                    rd = 0;
                    break;
                }
                rd = sext<32>(rs1_i32 % rs2_i32);
                break;
            case FUNCT3_REMUW:
                if (rs2_u32 == 0) {
                    rd = sext<32>(rs1);
                    break;
                }
                rd = sext<32>(rs1_u32 % rs2_u32);
                break;
            default:
                throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.raw);
            }
            break;
        case FUNCT7_ROTATE:
            switch (instr.funct3()) {
            case FUNCT3_ROL: {
                rd = sext<32>(std::rotl(rs1_u32, static_cast<int>(rs2 & 0x1f)));
                break;
            }
            case FUNCT3_ROR: {
                rd = sext<32>(std::rotr(rs1_u32, static_cast<int>(rs2 & 0x1f)));
                break;
            }
            default:
                throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.raw);
            }
            break;
        default:
            throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.raw);
        }
        break;
    case OPCODE_BRANCH:
        switch (instr.funct3()) {
        case FUNCT3_BNE:
            if (rs1 != rs2) {
                next_pc = pc + instr.immB();
            }
            break;
        case FUNCT3_BEQ:
            if (rs1 == rs2) {
                next_pc = pc + instr.immB();
            }
            break;
        case FUNCT3_BLT:
            if (rs1_i64 < rs2_i64) {
                next_pc = pc + instr.immB();
            }
            break;
        case FUNCT3_BGE:
            if (rs1_i64 >= rs2_i64) {
                next_pc = pc + instr.immB();
            }
            break;
        case FUNCT3_BLTU:
            if (rs1 < rs2) {
                next_pc = pc + instr.immB();
            }
            break;
        case FUNCT3_BGEU:
            if (rs1 >= rs2) {
                next_pc = pc + instr.immB();
            }
            break;
        default:
            throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.raw);
        }
        break;
    case OPCODE_AMO: {
        // Keep the raw pointer for Zimt tag extraction while using the masked
        // address for alignment checks, the reservation and misaligned tval.
        spBaseAccess = (instr.rs1() == 2);
        const u64 rawRs1 = rs1;
        const u64 addr = maskAddress(rawRs1);
        // MISALIGNED_AMO is false, so a read-modify-write AMO traps rather
        // than splitting the access, and LRSC_MISALIGNED_BEHAVIOR makes SC
        // trap whether or not its reservation is still live. LR is excluded:
        // it reports a load-misaligned cause, and it has to reject its
        // reserved rs2!=0 encoding first, since an illegal instruction
        // outranks an address-misaligned one.
        if (instr.funct5() != FUNCT5_LR) {
            if ((instr.funct3() == FUNCT3_AMO_32 && addr % 4 != 0)
                    || (instr.funct3() == FUNCT3_AMO_64 && addr % 8 != 0)) {
                throw Exception(EXCEPTION_STORE_MISALIGN, addr);
            }
        }
        switch (instr.funct5()) {
        case FUNCT5_LR:
            if (instr.rs2() != 0) {
                throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.raw);
            }
            switch (instr.funct3()) {
            case FUNCT3_AMO_32:
                if (addr % 4 != 0) {
                    throw Exception(EXCEPTION_LOAD_MISALIGN, addr);
                }
                // The reservation is taken only once the load has succeeded:
                // an LR that faults must not let a later SC pair with it.
                rd = sext<32>(load(rawRs1, 4));
                reserveSize = 4;
                reserveAddr = addr;
                reserveValid = true;
                break;
            case FUNCT3_AMO_64:
                if (addr % 8 != 0) {
                    throw Exception(EXCEPTION_LOAD_MISALIGN, addr);
                }
                rd = load(rawRs1, 8);
                reserveSize = 8;
                reserveAddr = addr;
                reserveValid = true;
                break;
            default:
                throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.raw);
            }
            break;
        case FUNCT5_SC:
            // An SC is checked as the store it would be -- translation, PMP,
            // PMAs and Zimt tag/VITT checks -- before its reservation is, so
            // one that would fault faults even without a reservation to fail
            // on, as in sail. The misaligned cases are already out (above).
            if (instr.funct3() == FUNCT3_AMO_32 || instr.funct3() == FUNCT3_AMO_64) {
                const u64 size = instr.funct3() == FUNCT3_AMO_32 ? 4 : 8;
                const u64 mstatus = csrs.regs[MSTATUS];
                u64 effPriv = csrs.privilege;
                bool effVirt = csrs.virt;
                if (mstatus & MSTATUS_MPRV) {
                    effPriv = (mstatus >> MSTATUS_MPP_SHIFT) & MSTATUS_MPP_MASK;
                    effVirt = (mstatus & MSTATUS_MPV) && effPriv != PRIV_M;
                }
                const u64 mtMode = (effPriv != PRIV_M && ((mstatus | (effVirt ? csrs.regs[VSSTATUS] : 0)) & MSTATUS_MXR))
                                 ? MT_MODE_DISABLED : effectiveMtMode(effPriv, effVirt, false, false);
                u64 vittFault = addr;
                if (mtMode != MT_MODE_DISABLED && overlapsVitt(addr, size, effPriv, effVirt, mtMode, &vittFault))
                    throw Exception(EXCEPTION_STORE_ACCESS, vittFault);
                u64 leaf = 0;
                if (!memory.mapped(translate(addr, Access::Store, size, &leaf), size))
                    throw Exception(EXCEPTION_STORE_ACCESS, addr);
                if (mtMode != MT_MODE_DISABLED)
                    checkRegularMemTag(rawRs1, addr, size, Access::Store, true, leaf, false, 0);
            }
            switch (instr.funct3()) {
            case FUNCT3_AMO_32:
                if (reserveValid && reserveSize == 4 && (reserveAddr & ~7ull) == (addr & ~7ull)) {
                    if (reserveAddr % reserveSize != 0) {
                        throw Exception(EXCEPTION_STORE_MISALIGN, addr);
                    }
                    store(rawRs1, 4, rs2);
                    rd = 0;
                } else {
                    rd = 1;
                }
                break;
            case FUNCT3_AMO_64:
                if (reserveValid && reserveSize == 8 && (reserveAddr & ~7ull) == (addr & ~7ull)) {
                    if (reserveAddr % reserveSize != 0) {
                        throw Exception(EXCEPTION_STORE_MISALIGN, addr);
                    }
                    store(rawRs1, 8, rs2);
                    rd = 0;
                } else {
                    rd = 1;
                }
                break;
            default:
                throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.raw);
            }
            reserveValid = false;
            reserveAddr = 0;
            reserveSize = 0;
            break;
        case FUNCT5_ADD:
            switch(instr.funct3()) {
            case FUNCT3_AMO_32: {
                u64 tmp = sext<32>(load(rawRs1, 4, Access::Store));
                store(rawRs1, 4, tmp + rs2_u32);
                rd = tmp;
                break;
            }
            case FUNCT3_AMO_64: {
                u64 tmp = load(rawRs1, 8, Access::Store);
                store(rawRs1, 8, tmp + rs2);
                rd = tmp;
                break;
            }
            default:
                throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.raw);
            }
            break;
        case FUNCT5_SWAP:
            switch(instr.funct3()) {
            case FUNCT3_AMO_32: {
                u64 tmp = sext<32>(load(rawRs1, 4, Access::Store));
                store(rawRs1, 4, rs2_u32);
                rd = tmp;
                break;
            }
            case FUNCT3_AMO_64: {
                u64 tmp = load(rawRs1, 8, Access::Store);
                store(rawRs1, 8, rs2);
                rd = tmp;
                break;
            }
            default:
                throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.raw);
            }
            break;
        case FUNCT5_AND:
            switch(instr.funct3()) {
            case FUNCT3_AMO_32: {
                u64 tmp = sext<32>(load(rawRs1, 4, Access::Store));
                store(rawRs1, 4, tmp & rs2_u32);
                rd = tmp;
                break;
            }
            case FUNCT3_AMO_64: {
                u64 tmp = load(rawRs1, 8, Access::Store);
                store(rawRs1, 8, tmp & rs2);
                rd = tmp;
                break;
            }
            default:
                throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.raw);
            }
            break;
        case FUNCT5_XOR:
            switch(instr.funct3()) {
            case FUNCT3_AMO_32: {
                u64 tmp = sext<32>(load(rawRs1, 4, Access::Store));
                store(rawRs1, 4, tmp ^ rs2_u32);
                rd = tmp;
                break;
            }
            case FUNCT3_AMO_64: {
                u64 tmp = load(rawRs1, 8, Access::Store);
                store(rawRs1, 8, tmp ^ rs2);
                rd = tmp;
                break;
            }
            default:
                throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.raw);
            }
            break;
        case FUNCT5_OR:
            switch(instr.funct3()) {
            case FUNCT3_AMO_32: {
                u64 tmp = sext<32>(load(rawRs1, 4, Access::Store));
                store(rawRs1, 4, tmp | rs2_u32);
                rd = tmp;
                break;
            }
            case FUNCT3_AMO_64: {
                u64 tmp = load(rawRs1, 8, Access::Store);
                store(rawRs1, 8, tmp | rs2);
                rd = tmp;
                break;
            }
            default:
                throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.raw);
            }
            break;
        case FUNCT5_MAX:
            switch(instr.funct3()) {
            case FUNCT3_AMO_32: {
                u64 tmp = sext<32>(load(rawRs1, 4, Access::Store));
                store(rawRs1, 4, static_cast<i32>(tmp) > rs2_i32 ? tmp : rs2);
                rd = tmp;
                break;
            }
            case FUNCT3_AMO_64: {
                u64 tmp = load(rawRs1, 8, Access::Store);
                store(rawRs1, 8, static_cast<i64>(tmp) > rs2_i64 ? tmp : rs2);
                rd = tmp;
                break;
            }
            default:
                throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.raw);
            }
            break;
        case FUNCT5_MIN:
            switch(instr.funct3()) {
            case FUNCT3_AMO_32: {
                u64 tmp = sext<32>(load(rawRs1, 4, Access::Store));
                store(rawRs1, 4, static_cast<i32>(tmp) < rs2_i32 ? tmp : rs2);
                rd = tmp;
                break;
            }
            case FUNCT3_AMO_64: {
                u64 tmp = load(rawRs1, 8, Access::Store);
                store(rawRs1, 8, static_cast<i64>(tmp) < static_cast<i64>(rs2)
                    ? tmp : rs2);
                rd = tmp;
                break;
            }
            default:
                throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.raw);
            }
            break;
        case FUNCT5_MAXU:
            switch(instr.funct3()) {
            case FUNCT3_AMO_32: {
                u64 tmp = sext<32>(load(rawRs1, 4, Access::Store));
                store(rawRs1, 4, static_cast<u32>(tmp) > static_cast<u32>(rs2)
                    ? tmp : rs2);
                rd = tmp;
                break;
            }
            case FUNCT3_AMO_64: {
                u64 tmp = load(rawRs1, 8, Access::Store);
                store(rawRs1, 8, tmp > rs2
                    ? tmp : rs2);
                rd = tmp;
                break;
            }
            default:
                throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.raw);
            }
            break;
        case FUNCT5_MINU:
            switch(instr.funct3()) {
            case FUNCT3_AMO_32: {
                u64 tmp = sext<32>(load(rawRs1, 4, Access::Store));
                store(rawRs1, 4, static_cast<u32>(tmp) < static_cast<u32>(rs2)
                    ? tmp : rs2);
                rd = tmp;
                break;
            }
            case FUNCT3_AMO_64: {
                u64 tmp = load(rawRs1, 8, Access::Store);
                store(rawRs1, 8, tmp < rs2
                    ? tmp : rs2);
                rd = tmp;
                break;
            }
            default:
                throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.raw);
            }
            break;
        default:
            throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.raw);
        }
        break;
    }
    case OPCODE_SYSTEM:
        switch (instr.funct3()) {
        case 0b000:
            // Every instruction here has rd = 0, and all but the SFENCE/SINVAL
            // family rs1 = 0 too; any other value is a reserved encoding,
            // which traps (as sail has it) rather than running as its
            // neighbor. A nonzero rs1 sends the decode to the funct7 cases
            // below, where only that family is accepted.
            if (instr.rd() != 0) {
                throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.raw);
            }
            switch (instr.rs1() == 0 ? instr.func12() : ~0u) {
            case FUNCT12_ECALL:
                // VS-mode's ECALL has a cause of its own (10); VU-mode's is
                // U-mode's.
                if (csrs.privilege == PRIV_M) throw Exception(EXCEPTION_M_ECALL, 0);
                if (csrs.privilege == PRIV_S)
                    throw Exception(csrs.virt ? EXCEPTION_VS_ECALL : EXCEPTION_S_ECALL, 0);
                throw Exception(EXCEPTION_U_ECALL, 0);
            case FUNCT12_EBREAK:
                throw Exception(EXCEPTION_BREAKPOINT, pc);
            case FUNCT12_MRET:
                if (csrs.privilege < PRIV_M) {
                    throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.raw);
                }
                trapExit(PRIV_M);
                next_pc = pc;
                break;
            case FUNCT12_SRET:
                // In V = 1, SRET is VS-mode's own unless hstatus.VTSR hands
                // it to HS-mode; VU-mode's is a virtual instruction. In V = 0,
                // mstatus.TSR keeps HS-mode from returning on its own, so
                // that M-mode software can step in on every SRET.
                if (csrs.virt) {
                    if (csrs.privilege == PRIV_U || (csrs.regs[HSTATUS] & HSTATUS_VTSR))
                        throw Exception(EXCEPTION_VIRTUAL_INSTR, instr.raw);
                } else if (csrs.privilege < PRIV_S
                        || (csrs.privilege == PRIV_S && (csrs.regs[MSTATUS] & MSTATUS_TSR))) {
                    throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.raw);
                }
                trapExit(PRIV_S);
                next_pc = pc;
                break;
            case FUNCT12_WRS_NTO:
            case FUNCT12_WRS_STO:
                // Zawrs lets both stalls end at any time, and here they end at
                // once (ZAWRS_NTO_IS_NOP in the DUT yaml, is_nop in sail.json).
                // mstatus.TW only traps a WRS.NTO that fails to complete within
                // a bounded time, so one that completes immediately never
                // reaches that trap -- in any mode, whatever TW holds.
                break;
            case FUNCT12_WFI: {
                // WFI completes at once if an interrupt is already pending and
                // locally enabled -- the global enables do not matter -- and
                // otherwise waits for one (see Hart::step). Below M-mode the
                // spec lets a wait trap once it outlasts a bounded time; the
                // bound here is zero. U-mode WFI always traps, as sail.json's
                // wfi_available_to_user_mode = false has it, and S-mode WFI
                // traps under mstatus.TW when it would have to wait. With
                // TW clear, VU-mode's WFI is a virtual instruction, and so is
                // a VS-mode WFI that would wait under hstatus.VTW.
                const bool tw = csrs.regs[MSTATUS] & MSTATUS_TW;
                if (csrs.privilege == PRIV_U) {
                    throw Exception(csrs.virt && !tw ? EXCEPTION_VIRTUAL_INSTR : EXCEPTION_ILLEGAL_INSTR,
                                    instr.raw);
                }
                const bool wake = csrs.mip() & csrs.regs[MIE];
                if (!wake && csrs.privilege == PRIV_S) {
                    if (tw) throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.raw);
                    if (csrs.virt && (csrs.regs[HSTATUS] & HSTATUS_VTW))
                        throw Exception(EXCEPTION_VIRTUAL_INSTR, instr.raw);
                }
                // The WFI itself retires either way, so a wake-up interrupt
                // is taken with the PC already past it, as the spec requires.
                waiting = !wake;
                break;
            }
            default:
                // SFENCE.VMA, SINVAL.VMA, SFENCE.W.INVAL and SFENCE.INVAL.IR
                // are all S-mode-or-higher: illegal in U-mode outright, and a
                // virtual instruction in VU-mode. TVM (VTVM in VS-mode) only
                // traps supervisor MMU management proper (SFENCE.VMA and
                // SINVAL.VMA), not the ordering fences: SFENCE.W.INVAL and
                // SFENCE.INVAL.IR stay legal in S-mode regardless of TVM.
                switch (instr.funct7()) {
                case FUNCT7_SFENCE_VMA:
                case FUNCT7_SINVAL_VMA:
                    if (csrs.virt) {
                        if (csrs.privilege == PRIV_U || (csrs.regs[HSTATUS] & HSTATUS_VTVM))
                            throw Exception(EXCEPTION_VIRTUAL_INSTR, instr.raw);
                    } else if (csrs.privilege == PRIV_U
                            || (csrs.privilege == PRIV_S && (csrs.regs[MSTATUS] & MSTATUS_TVM))) {
                        throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.raw);
                    }
                    // rs1 = x0 means every address and rs2 = x0 every
                    // ASID; ASID bits above ASIDLEN are ignored. A guest's
                    // fences every guest entry, which is more than enough.
                    if (csrs.virt) {
                        fenceGuestTlb();
                        break;
                    }
                    fenceTlb(instr.rs1() ? std::optional<u64>(regs[instr.rs1()]) : std::nullopt,
                             instr.rs2() ? std::optional<u64>(regs[instr.rs2()] & SATP_ASID_MASK)
                                         : std::nullopt);
                    break;
                case FUNCT7_SFENCE_W_INVAL_IR:
                    // rs2 picks SFENCE.W.INVAL (0) or SFENCE.INVAL.IR (1);
                    // neither takes an operand.
                    if (instr.rs2() > 1 || instr.rs1() != 0) {
                        throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.raw);
                    }
                    if (csrs.privilege == PRIV_U) {
                        throw Exception(csrs.virt ? EXCEPTION_VIRTUAL_INSTR : EXCEPTION_ILLEGAL_INSTR,
                                        instr.raw);
                    }
                    break;
                case FUNCT7_HFENCE_VVMA:
                case FUNCT7_HINVAL_VVMA:
                case FUNCT7_HFENCE_GVMA:
                case FUNCT7_HINVAL_GVMA: {
                    // HS-mode's (and M-mode's) fences for the guest's two
                    // translation stages; TVM keeps the G-stage ones from
                    // HS-mode as it does SFENCE.VMA.
                    const bool gstage = instr.funct7() == FUNCT7_HFENCE_GVMA
                                     || instr.funct7() == FUNCT7_HINVAL_GVMA;
                    if (csrs.virt) throw Exception(EXCEPTION_VIRTUAL_INSTR, instr.raw);
                    if (csrs.privilege == PRIV_U
                            || (gstage && csrs.privilege == PRIV_S && (csrs.regs[MSTATUS] & MSTATUS_TVM))) {
                        throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.raw);
                    }
                    fenceGuestTlb();
                    break;
                }
                default:
                    throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.raw);
                }
                break;
            }
            break;
        case FUNCT3_CSRRW: {
            try {
                u64 old = (instr.rd() != 0) ? csrs.read(instr.func12()) : 0;
                csrs.write(instr.func12(), rs1);
                if (instr.rd() != 0)
                    rd = old;
                break;
            } catch (Exception &e) {
                e.val = instr.raw;
                throw e;
            }
        }
        case FUNCT3_CSRRS: {
            try {
                u64 old = csrs.read(instr.func12());
                if (instr.rs1() != 0)
                    csrs.bitset(instr.func12(), rs1);
                rd = old;
                break;
            } catch (Exception &e) {
                e.val = instr.raw;
                throw e;
            }
        }
        case FUNCT3_CSRRC: {
            try {
                u64 old = csrs.read(instr.func12());
                if (instr.rs1() != 0)
                    csrs.bitclear(instr.func12(), rs1);
                rd = old;
                break;
            } catch (Exception &e) {
                e.val = instr.raw;
                throw e;
            }
        }
        case FUNCT3_CSRRWI: {
            try {
                u64 old = (instr.rd() != 0) ? csrs.read(instr.func12()) : 0;
                csrs.write(instr.func12(), instr.rs1());
                if (instr.rd() != 0)
                    rd = old;
                break;
            } catch (Exception &e) {
                e.val = instr.raw;
                throw e;
            }
        }
        case FUNCT3_CSRRSI: {
            try {
                u64 old = csrs.read(instr.func12());
                if (instr.rs1() != 0)
                    csrs.bitset(instr.func12(), instr.rs1());
                rd = old;
                break;
            } catch (Exception &e) {
                e.val = instr.raw;
                throw e;
            }
        }
        case FUNCT3_CSRRCI: {
            try {
                u64 old = csrs.read(instr.func12());
                if (instr.rs1() != 0)
                    csrs.bitclear(instr.func12(), instr.rs1());
                rd = old;
                break;
            } catch (Exception &e) {
                e.val = instr.raw;
                throw e;
            }
        }
        case FUNCT3_MOP:
            // H's hypervisor loads and stores share the funct3 with the
            // MOPs, at funct7 0110xxx where the MOPs have bit 6 set.
            if ((instr.funct7() >> 3) == FUNCT7_HLSV_TOP) {
                hypervisorAccess(instr);
                break;
            }
            if ((instr.funct7() & FUNCT7_MOP_FIXED_MASK) != FUNCT7_MOP_FIXED_BITS) {
                throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.raw);
            }
            // MOP.R.n also uses rs2 to hold part of n, so it fixes rs2's top
            // bits to keep that field from reading as a real register operand.
            if (!(instr.funct7() & FUNCT7_MOP_RR_BIT)
                    && (instr.rs2() & RS2_MOP_R_FIXED_MASK) != RS2_MOP_R_FIXED_BITS) {
                throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.raw);
            }
            // Zimt carves settag out of MOP.RR.0 and gentag/addtag/checktag
            // out of MOP.RR.1, all with rs2[4] == 0.
            if (instr.funct7() == FUNCT7_MOP_RR_0 && instr.rd() == 0 && !(instr.rs2() & 0x10)) {
                executeSettag(rs1, instr.rs2() & 0xf);
                break;
            }
            if (instr.funct7() == FUNCT7_MOP_RR_1 && !(instr.rs2() & 0x10)) {
                const u32 imm4 = instr.rs2() & 0xf;
                if (instr.rd() == 0) {
                    executeChecktag(rs1, imm4);
                    break;
                }
                if (imm4 == 0 && instr.rs1() == 0) {
                    rd = executeGentag();
                    break;
                }
                if (imm4 != 0) {
                    rd = executeAddtag(rs1, imm4);
                    break;
                }
            }
            // Remaining Zimop encodings write 0.
            rd = 0;
            break;
        default:
            throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.raw);
        }
        break;
    case OPCODE_LOAD_FP:
    case OPCODE_STORE_FP:
        spBaseAccess = (instr.rs1() == 2);
        // The widths F and D leave unused (and FLQ's 100, which no Q makes
        // reserved) are V's: 000 for 8-bit elements, 101/110/111 for 16/32/64.
        switch (instr.funct3()) {
        case VWIDTH_8:
        case VWIDTH_16:
        case VWIDTH_32:
        case VWIDTH_64:
            executeVector(instr);
            break;
        default:
            executeFp(instr);
            break;
        }
        break;
    case OPCODE_OP_V:
        executeVector(instr);
        break;
    case OPCODE_MADD:
    case OPCODE_MSUB:
    case OPCODE_NMSUB:
    case OPCODE_NMADD:
    case OPCODE_OP_FP:
        executeFp(instr);
        break;
    case OPCODE_MISC_MEM:
        // One hart, no caches and no write buffer: memory is always ordered
        // and instruction fetch always sees the latest store, so FENCE (with
        // its PAUSE and NTL hints) and FENCE.I have nothing to do. Their
        // unused fields are left for future finer-grained fences, which the
        // spec has base implementations ignore. Everything else here traps.
        switch (instr.funct3()) {
        case FUNCT3_FENCE:
        case FUNCT3_FENCE_I:
            break;
        case FUNCT3_CBO:
            spBaseAccess = (instr.rs1() == 2);
            if (instr.rd() != 0) throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.raw);
            switch (instr.func12()) {
            case FUNCT12_CBO_CLEAN:
            case FUNCT12_CBO_FLUSH:
                requireCbo(ENVCFG_CBCFE, instr);
                cacheBlockManage(rs1);
                break;
            case FUNCT12_CBO_INVAL:
                // CBIE only chooses between flushing and invalidating, which
                // without a cache are the same nothing; 0b00 alone matters.
                requireCbo(ENVCFG_CBIE_MASK, instr);
                cacheBlockManage(rs1);
                break;
            case FUNCT12_CBO_ZERO:
                requireCbo(ENVCFG_CBZE, instr);
                cacheBlockZero(rs1);
                break;
            default:
                throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.raw);
            }
            break;
        default:
            throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.raw);
        }
        break;
    default:
        throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.raw);
    }
    return next_pc;
}

// FS has to be on in mstatus, and in a guest in vsstatus too; either off is
// an illegal instruction, not a virtual one.
void Hart::requireFpu(const Instr &instr) const {
    const auto off = [](u64 status) {
        return ((status >> MSTATUS_FS_SHIFT) & MSTATUS_FS_MASK) == MSTATUS_FS_OFF;
    };
    if (off(csrs.regs[MSTATUS]) || (csrs.virt && off(csrs.regs[VSSTATUS]))) {
        // The Zcd forms land here too, and a compressed instruction reports
        // its own 16 bits, not whatever follows it.
        throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.isCompressed() ? instr.rawC() : instr.raw);
    }
}

// A reserved rm is an illegal instruction, and so is a dynamic one while frm
// holds a reserved mode: the check happens when an instruction uses frm, not
// when frm is written, since frm is WARL with every value storable.
unsigned Hart::roundingMode(const Instr &instr) const {
    unsigned rm = instr.funct3();
    if (rm == softfp::RM_DYN) rm = (csrs.regs[FCSR] >> FCSR_FRM_SHIFT) & 0b111;
    if (rm > softfp::RM_RMM) {
        throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.raw);
    }
    return rm;
}

void Hart::markFpDirty() { csrs.markDirty(MSTATUS_FS_SHIFT); }

// The flags accrue. FS goes Dirty only when fflags actually changes, which is
// sail's Fflags_Dirty_Precise: an instruction raising a flag already set has
// modified nothing.
void Hart::accrueFflags(unsigned flags) {
    u64 &fcsr = csrs.regs[FCSR];
    if (flags & ~fcsr & FCSR_FFLAGS_MASK) {
        fcsr |= flags;
        markFpDirty();
    }
}

// A value narrower than the register is NaN-boxed: every bit above it must be
// one, and a register that is not a valid box reads as the canonical NaN.
u64 Hart::readFp(softfp::Fmt fmt, unsigned reg) const {
    const u64 value = fregs[reg];
    switch (fmt) {
    case softfp::Fmt::D:
        return value;
    case softfp::Fmt::S:
        return (value >> 32) == 0xffffffff ? static_cast<u32>(value)
                                           : softfp::F32_CANONICAL_NAN;
    case softfp::Fmt::H:
        return (value >> 16) == 0xffffffffffffull ? static_cast<u16>(value)
                                                  : softfp::F16_CANONICAL_NAN;
    }
    return value;
}

void Hart::writeFp(softfp::Fmt fmt, unsigned reg, u64 value) {
    switch (fmt) {
    case softfp::Fmt::D: fregs[reg] = value; break;
    case softfp::Fmt::S: fregs[reg] = 0xffffffff00000000ull | static_cast<u32>(value); break;
    case softfp::Fmt::H: fregs[reg] = 0xffffffffffff0000ull | static_cast<u16>(value); break;
    }
    markFpDirty();
}

// The format an fmt (or FCVT's source rs2) field names. Q is not implemented,
// so its encoding is illegal; H is Zfhmin's, and the decoder narrows it to the
// few instructions Zfhmin has.
static softfp::Fmt fpFormat(u32 field, const Instr &instr) {
    switch (field) {
    case FMT_S: return softfp::Fmt::S;
    case FMT_D: return softfp::Fmt::D;
    case FMT_H: return softfp::Fmt::H;
    default: throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.raw);
    }
}

// The integer side of an FCVT, from rs2.
static void fcvtInteger(const Instr &instr, unsigned &width, bool &isSigned) {
    switch (instr.rs2()) {
    case RS2_FCVT_W: width = 32; isSigned = true; return;
    case RS2_FCVT_WU: width = 32; isSigned = false; return;
    case RS2_FCVT_L: width = 64; isSigned = true; return;
    case RS2_FCVT_LU: width = 64; isSigned = false; return;
    default: throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.raw);
    }
}

void Hart::executeFp(const Instr &instr) {
    using softfp::Fmt;
    // FS Off makes the whole extension illegal, ahead of any other check --
    // a reserved encoding and a faulting address included.
    requireFpu(instr);
    const auto illegal = [&] { return Exception(EXCEPTION_ILLEGAL_INSTR, instr.raw); };
    const u64 rs1 = regs[instr.rs1()];
    unsigned flags = 0;

    switch (instr.opcode()) {
    case OPCODE_LOAD_FP:
        switch (instr.funct3()) {
        case FUNCT3_FLH:
            writeFp(Fmt::H, instr.rd(), load(rs1 + instr.immI(), 2));
            return;
        case FUNCT3_FLW:
            writeFp(Fmt::S, instr.rd(), load(rs1 + instr.immI(), 4));
            return;
        case FUNCT3_FLD:
            writeFp(Fmt::D, instr.rd(), load(rs1 + instr.immI(), 8));
            return;
        default:
            throw illegal();
        }
    case OPCODE_STORE_FP:
        // A store writes the register's bits as they are: FSW the low half
        // and FSH the low quarter, boxed or not.
        switch (instr.funct3()) {
        case FUNCT3_FSH:
            store(rs1 + instr.immS(), 2, fregs[instr.rs2()] & 0xffff);
            return;
        case FUNCT3_FSW:
            store(rs1 + instr.immS(), 4, fregs[instr.rs2()] & 0xffffffff);
            return;
        case FUNCT3_FSD:
            store(rs1 + instr.immS(), 8, fregs[instr.rs2()]);
            return;
        default:
            throw illegal();
        }
    case OPCODE_MADD:
    case OPCODE_MSUB:
    case OPCODE_NMSUB:
    case OPCODE_NMADD: {
        const Fmt fmt = fpFormat(instr.fmt(), instr);
        if (fmt == Fmt::H) throw illegal();  // Zfh's, not Zfhmin's
        const unsigned rm = roundingMode(instr);
        const bool negProduct = instr.opcode() == OPCODE_NMSUB || instr.opcode() == OPCODE_NMADD;
        const bool negAddend = instr.opcode() == OPCODE_MSUB || instr.opcode() == OPCODE_NMADD;
        const u64 result = softfp::mulAdd(fmt, readFp(fmt, instr.rs1()), readFp(fmt, instr.rs2()),
                                          readFp(fmt, instr.rs3()), negProduct, negAddend,
                                          rm, flags);
        accrueFflags(flags);
        writeFp(fmt, instr.rd(), result);
        return;
    }
    default:
        break;
    }

    // OP-FP. fmt names the operands' format, except for the conversions out
    // of an integer (and FMV into an f register), where it names the result's.
    const Fmt fmt = fpFormat(instr.fmt(), instr);
    if (fmt == Fmt::H) {
        executeZfhmin(instr);
        return;
    }
    const u64 a = readFp(fmt, instr.rs1());
    const u64 b = readFp(fmt, instr.rs2());
    const u64 signBit = fmt == Fmt::S ? 1ull << 31 : 1ull << 63;
    switch (instr.funct5()) {
    case FUNCT5_FADD:
    case FUNCT5_FSUB:
    case FUNCT5_FMUL:
    case FUNCT5_FDIV: {
        const unsigned rm = roundingMode(instr);
        u64 result;
        switch (instr.funct5()) {
        case FUNCT5_FADD: result = softfp::add(fmt, a, b, rm, flags); break;
        case FUNCT5_FSUB: result = softfp::sub(fmt, a, b, rm, flags); break;
        case FUNCT5_FMUL: result = softfp::mul(fmt, a, b, rm, flags); break;
        default: result = softfp::div(fmt, a, b, rm, flags); break;
        }
        accrueFflags(flags);
        writeFp(fmt, instr.rd(), result);
        return;
    }
    case FUNCT5_FSQRT: {
        if (instr.rs2() != 0) throw illegal();
        const unsigned rm = roundingMode(instr);
        const u64 result = softfp::sqrt(fmt, a, rm, flags);
        accrueFflags(flags);
        writeFp(fmt, instr.rd(), result);
        return;
    }
    case FUNCT5_FSGNJ: {
        // Sign injection is not arithmetic: it never raises a flag and passes
        // a NaN through with its payload, though an improperly boxed single
        // still reads as the canonical NaN.
        u64 sign;
        switch (instr.funct3()) {
        case FUNCT3_FSGNJ: sign = b; break;
        case FUNCT3_FSGNJN: sign = ~b; break;
        case FUNCT3_FSGNJX: sign = a ^ b; break;
        default: throw illegal();
        }
        writeFp(fmt, instr.rd(), (a & ~signBit) | (sign & signBit));
        return;
    }
    case FUNCT5_FMINMAX: {
        u64 result;
        switch (instr.funct3()) {
        case FUNCT3_FMIN: result = softfp::min(fmt, a, b, flags); break;
        case FUNCT3_FMAX: result = softfp::max(fmt, a, b, flags); break;
        case FUNCT3_FMINM: result = softfp::minimum(fmt, a, b, flags); break;
        case FUNCT3_FMAXM: result = softfp::maximum(fmt, a, b, flags); break;
        default: throw illegal();
        }
        accrueFflags(flags);
        writeFp(fmt, instr.rd(), result);
        return;
    }
    case FUNCT5_FCVT_FP: {
        if (instr.rs2() == RS2_FROUND || instr.rs2() == RS2_FROUNDNX) {
            const unsigned rm = roundingMode(instr);
            const u64 result = softfp::roundToIntegral(fmt, a, rm,
                                                       instr.rs2() == RS2_FROUNDNX, flags);
            accrueFflags(flags);
            writeFp(fmt, instr.rd(), result);
            return;
        }
        // FCVT.S.D, FCVT.D.S, FCVT.S.H and FCVT.D.H: rs2 holds the source
        // format, which has to be another one -- converting a format to itself
        // is not an instruction. Widening is exact, but rm must still be legal.
        const Fmt from = fpFormat(instr.rs2(), instr);
        if (from == fmt) throw illegal();
        const unsigned rm = roundingMode(instr);
        const u64 result = softfp::convert(fmt, from, readFp(from, instr.rs1()), rm, flags);
        accrueFflags(flags);
        writeFp(fmt, instr.rd(), result);
        return;
    }
    case FUNCT5_FCMP: {
        bool result;
        switch (instr.funct3()) {
        case FUNCT3_FEQ: result = softfp::eq(fmt, a, b, flags); break;
        case FUNCT3_FLT: result = softfp::lt(fmt, a, b, flags); break;
        case FUNCT3_FLE: result = softfp::le(fmt, a, b, flags); break;
        case FUNCT3_FLTQ: result = softfp::ltQuiet(fmt, a, b, flags); break;
        case FUNCT3_FLEQ: result = softfp::leQuiet(fmt, a, b, flags); break;
        default: throw illegal();
        }
        accrueFflags(flags);
        regs[instr.rd()] = result;
        return;
    }
    case FUNCT5_FCVT_INT_FP: {
        if (instr.rs2() == RS2_FCVTMOD_W) {
            // Only the D form exists, and only with rm fixed at RTZ: the other
            // rm values, DYN included, are reserved rather than resolved.
            if (fmt != Fmt::D || instr.funct3() != FUNCT3_FCVTMOD_RM) throw illegal();
            const u64 result = softfp::toInt32Modular(a, flags);
            accrueFflags(flags);
            regs[instr.rd()] = result;
            return;
        }
        unsigned width;
        bool isSigned;
        fcvtInteger(instr, width, isSigned);
        const unsigned rm = roundingMode(instr);
        const u64 result = softfp::toInt(fmt, a, width, isSigned, rm, flags);
        accrueFflags(flags);
        regs[instr.rd()] = result;
        return;
    }
    case FUNCT5_FCVT_FP_INT: {
        unsigned width;
        bool isSigned;
        fcvtInteger(instr, width, isSigned);
        const unsigned rm = roundingMode(instr);
        const u64 result = softfp::fromInt(fmt, rs1, width, isSigned, rm, flags);
        accrueFflags(flags);
        writeFp(fmt, instr.rd(), result);
        return;
    }
    case FUNCT5_FMV_X_FCLASS:
        if (instr.rs2() != 0) throw illegal();
        switch (instr.funct3()) {
        case FUNCT3_FMV_X:
            // A bit-for-bit move with no unboxing: FMV.X.W is how software
            // reads a register's raw low half, sign-extended.
            regs[instr.rd()] = fmt == Fmt::S ? sext<32>(fregs[instr.rs1()] & 0xffffffff)
                                             : fregs[instr.rs1()];
            return;
        case FUNCT3_FCLASS:
            regs[instr.rd()] = softfp::classify(fmt, a);
            return;
        default:
            throw illegal();
        }
    case FUNCT5_FMV_FP_X:
        if (instr.rs2() == RS2_FLI && instr.funct3() == FUNCT3_FLI) {
            writeFp(fmt, instr.rd(), softfp::fliConstant(fmt, instr.rs1()));
            return;
        }
        if (instr.rs2() != 0 || instr.funct3() != FUNCT3_FMV_FP_X) throw illegal();
        writeFp(fmt, instr.rd(), rs1);
        return;
    default:
        throw illegal();
    }
}

// OP-FP with fmt = H. Zfhmin is only the moves and the conversions to and
// from S and D; everything else with fmt = H belongs to Zfh, which is absent.
// That includes Zfa's half-precision forms: FLI.H needs Zfh or Zvfh, and
// FMINM/FMAXM/FROUND/FROUNDNX/FLEQ/FLTQ.H need Zfh, so with Zfhmin alone they
// stay illegal.
void Hart::executeZfhmin(const Instr &instr) {
    using softfp::Fmt;
    const auto illegal = [&] { return Exception(EXCEPTION_ILLEGAL_INSTR, instr.raw); };
    switch (instr.funct5()) {
    case FUNCT5_FCVT_FP: {
        // FCVT.H.S and FCVT.H.D, which round once from the source.
        if (instr.rs2() != FMT_S && instr.rs2() != FMT_D) throw illegal();
        const Fmt from = instr.rs2() == FMT_S ? Fmt::S : Fmt::D;
        const unsigned rm = roundingMode(instr);
        unsigned flags = 0;
        const u64 result = softfp::convert(Fmt::H, from, readFp(from, instr.rs1()), rm, flags);
        accrueFflags(flags);
        writeFp(Fmt::H, instr.rd(), result);
        return;
    }
    case FUNCT5_FMV_X_FCLASS:
        // FMV.X.H, like FMV.X.W, moves the raw bits with no unboxing. FCLASS.H
        // is Zfh's.
        if (instr.rs2() != 0 || instr.funct3() != FUNCT3_FMV_X) throw illegal();
        regs[instr.rd()] = sext<16>(fregs[instr.rs1()] & 0xffff);
        return;
    case FUNCT5_FMV_FP_X:
        if (instr.rs2() != 0 || instr.funct3() != FUNCT3_FMV_FP_X) throw illegal();
        writeFp(Fmt::H, instr.rd(), regs[instr.rs1()]);
        return;
    default:
        throw illegal();
    }
}

[[noreturn]]
static void throwPageFault(Access type, u64 vaddr) {
    switch (type) {
    case Access::Load:
        throw Exception(EXCEPTION_LOAD_PAGE, vaddr);
    case Access::Fetch:
        throw Exception(EXCEPTION_INSTR_PAGE, vaddr);
    case Access::Store:
        throw Exception(EXCEPTION_STORE_PAGE, vaddr);
    }
}

void Hart::flushTlb() {
    for (auto &entry : itlb) entry.vpn = ~0ull;
    for (auto &entry : dtlb) entry.vpn = ~0ull;
}

void Hart::fenceTlb(std::optional<u64> vaddr, std::optional<u64> asid) {
    if (!vaddr && !asid) {
        flushTlb();
        return;
    }
    const auto fence = [&](TlbEntry &entry) {
        // A guest's entries are not HS-mode's to fence.
        if (entry.vpn == ~0ull || (entry.satp & GUEST_TAG) == GUEST_TAG) return;
        if (asid && ((entry.pte & PTE_G)
                     || ((entry.satp >> SATP_ASID_SHIFT) & SATP_ASID_MASK) != *asid))
            return;
        // A superpage's leaf, or a NAPOT one, maps every 4 KiB page cached
        // from it, so fencing any address in it drops them all.
        const u64 level = (entry.pte >> TLB_LEVEL_SHIFT) & 3;
        const unsigned span = (entry.pte & PTE_N) ? 4 : VPN_BITS * level;
        if (vaddr && ((entry.vpn ^ (*vaddr >> PAGE_SHIFT)) >> span) != 0) return;
        entry.vpn = ~0ull;
    };
    for (auto &entry : itlb) fence(entry);
    for (auto &entry : dtlb) fence(entry);
}

void Hart::fenceGuestTlb() {
    for (auto *tlb : {&itlb, &dtlb})
        for (auto &entry : *tlb)
            if ((entry.satp & GUEST_TAG) == GUEST_TAG) entry.vpn = ~0ull;
    guestContextCount = 0;
    lastGuestVsatp = lastGuestHgatp = ~0ull;
}

static u8 pmpNeed(Access type) {
    // An AMO reads through its store's type, and needs W for it, which
    // implies R: pmpcfg never holds W without R.
    return type == Access::Fetch ? PMP_X : type == Access::Load ? PMP_R : PMP_W;
}

void Hart::pmpCheck(u64 paddr, u64 vaddr, u64 len, Access type, u64 priv) const {
    const u8 need = pmpNeed(type);
    if (std::has_single_bit(len) && !(paddr & (len - 1))) {
        if (!csrs.pmpGrants(paddr, len, need, priv)) throwAccessFault(type, vaddr);
        return;
    }
    if (paddr + len < paddr) throwAccessFault(type, vaddr);
    // A misaligned access is checked as the aligned pieces sail splits it
    // into, each on its own and lowest first. Those are never wider than the
    // access's alignment, which is below 8, so none crosses a 4-byte grain
    // and checking grain by grain is the same; the piece that fails begins
    // where its grain does, or at the access itself.
    for (u64 at = paddr, end = paddr + len; at < end;) {
        const u64 next = std::min((at | 3) + 1, end);
        if (!csrs.pmpGrants(at, next - at, need, priv)) throwAccessFault(type, vaddr + (at - paddr));
        at = next;
    }
}

// Whether a leaf PTE allows the access: every check walk() makes once it has
// found a leaf, short of the ones a cached entry has already passed (its PPN
// is aligned and A is set, or it would not have been filled).
static bool tlbPermits(u64 pte, Access type, u64 priv, u64 mstatus) {
    const bool user = pte & PTE_U;
    if (priv == PRIV_U && !user) return false;
    switch (type) {
    case Access::Fetch:
        return (pte & PTE_X) && !(priv == PRIV_S && user);
    case Access::Load:
        if (priv == PRIV_S && user && !(mstatus & MSTATUS_SUM)) return false;
        return (pte & PTE_R) || ((mstatus & MSTATUS_MXR) && (pte & PTE_X));
    case Access::Store:
        if (priv == PRIV_S && user && !(mstatus & MSTATUS_SUM)) return false;
        return (pte & PTE_W) && (pte & PTE_D);
    }
    return false;
}

u64 Hart::maskAddressFor(u64 vaddr, u64 priv, bool virt, bool forHlsv, bool isHlvx,
                         bool respectMxr) const {
    if (isHlvx) return vaddr;
    // MXR below M turns pointer masking off for explicit data accesses (sail's
    // is_pmm_applicable): software reading code as data with it set means the
    // address as written. M-mode is always Bare and unaffected.
    if (respectMxr && priv != PRIV_M
            && ((csrs.regs[MSTATUS] | (virt ? csrs.regs[VSSTATUS] : 0)) & MSTATUS_MXR))
        return vaddr;
    u64 pmm;
    if (priv == PRIV_M)
        pmm = (csrs.regs[MSECCFG] & ENVCFG_PMM_MASK) >> ENVCFG_PMM_SHIFT;
    else if (priv == PRIV_S)
        pmm = (csrs.regs[virt ? HENVCFG : MENVCFG] & ENVCFG_PMM_MASK) >> ENVCFG_PMM_SHIFT;
    else if (forHlsv && csrs.privilege == PRIV_U)
        pmm = (csrs.regs[HSTATUS] & HSTATUS_HUPMM_MASK) >> HSTATUS_HUPMM_SHIFT;
    else
        pmm = (csrs.regs[SENVCFG] & ENVCFG_PMM_MASK) >> ENVCFG_PMM_SHIFT;
    if (pmm != ENVCFG_PMM_PMLEN7 && pmm != ENVCFG_PMM_PMLEN16) return vaddr;
    // The low XLEN-PMLEN bits survive. A virtual address is sign-extended
    // from the top of them, so it is canonical whenever the bits Sv39 reads
    // are; a physical one (M-mode, or satp/vsatp Bare) is zero-extended.
    const unsigned keep = 64 - (pmm == ENVCFG_PMM_PMLEN7 ? 7 : 16);
    if (priv != PRIV_M && (csrs.regs[virt ? VSATP : SATP] >> SATP_MODE_SHIFT) == SATP_MODE_SV39)
        return static_cast<u64>(static_cast<i64>(vaddr << (64 - keep)) >> (64 - keep));
    return vaddr & ((1ull << keep) - 1);
}

u64 Hart::maskAddress(u64 vaddr) const {
    // The common case pays one test: every PMM field is clear unless
    // software has asked for masking somewhere.
    static_assert(HSTATUS_HUPMM_SHIFT - ENVCFG_PMM_SHIFT == 16);
    if (!((csrs.regs[SENVCFG] | csrs.regs[HENVCFG] | csrs.regs[MENVCFG]
           | csrs.regs[MSECCFG] | (csrs.regs[HSTATUS] >> 16)) & ENVCFG_PMM_MASK))
        [[likely]] return vaddr;
    const u64 mstatus = csrs.regs[MSTATUS];
    u64 priv = csrs.privilege;
    bool virt = csrs.virt;
    if (forcedVirt) {
        virt = true;
        priv = (csrs.regs[HSTATUS] & HSTATUS_SPVP) ? PRIV_S : PRIV_U;
    } else if (mstatus & MSTATUS_MPRV) {
        priv = (mstatus >> MSTATUS_MPP_SHIFT) & MSTATUS_MPP_MASK;
        virt = (mstatus & MSTATUS_MPV) && priv != PRIV_M;
    }
    return maskAddressFor(vaddr, priv, virt, forcedVirt, hlvx);
}

u64 Hart::effectiveMtMode(u64 priv, bool virt, bool forHlsv, bool isHlvx) const {
    if (isHlvx) return MT_MODE_DISABLED;
    u64 pmm, mt;
    if (priv == PRIV_M) {
        const u64 cfg = csrs.regs[MSECCFG];
        pmm = (cfg & ENVCFG_PMM_MASK) >> ENVCFG_PMM_SHIFT;
        mt = (cfg & ENVCFG_MT_MODE_MASK) >> ENVCFG_MT_MODE_SHIFT;
    } else if (priv == PRIV_S) {
        const u64 cfg = csrs.regs[virt ? HENVCFG : MENVCFG];
        pmm = (cfg & ENVCFG_PMM_MASK) >> ENVCFG_PMM_SHIFT;
        mt = (cfg & ENVCFG_MT_MODE_MASK) >> ENVCFG_MT_MODE_SHIFT;
    } else if (forHlsv && csrs.privilege == PRIV_U) {
        const u64 h = csrs.regs[HSTATUS];
        pmm = (h & HSTATUS_HUPMM_MASK) >> HSTATUS_HUPMM_SHIFT;
        mt = (h & HSTATUS_VUMT_MODE_MASK) >> HSTATUS_VUMT_MODE_SHIFT;
    } else {
        const u64 cfg = csrs.regs[SENVCFG];
        pmm = (cfg & ENVCFG_PMM_MASK) >> ENVCFG_PMM_SHIFT;
        mt = (cfg & ENVCFG_MT_MODE_MASK) >> ENVCFG_MT_MODE_SHIFT;
    }
    // Pointer masking must be enabled for memory tagging to take effect.
    if ((pmm != ENVCFG_PMM_PMLEN7 && pmm != ENVCFG_PMM_PMLEN16)
            || (mt != MT_MODE_TAG4 && mt != MT_MODE_TAG7))
        return MT_MODE_DISABLED;
    return mt;
}

u64 Hart::vittBase(u64 priv, bool virt) const {
    if (priv == PRIV_M) return csrs.regs[MVITT];
    if (virt) return csrs.regs[priv == PRIV_S ? VSVITTS : VSVITTU];
    return csrs.regs[priv == PRIV_S ? SVITTS : SVITTU];
}

u64 Hart::tagVa(u64 va, u64 priv, bool virt, u64 mtMode) const {
    const unsigned shift = mtMode == MT_MODE_TAG4 ? 5 : 4;
    const bool sv39 = priv != PRIV_M
                   && (csrs.regs[virt ? VSATP : SATP] >> SATP_MODE_SHIFT) == SATP_MODE_SV39;
    // Under Sv39, va[38:0] indexes [0, 2^38-1] for U and [2^38, 2^39-1] for
    // S/HS/VS, matching Svatag's LOWEST/HIGHEST_VADDR_CURR_PRIV table.
    const u64 idx = sv39 ? (va & ((1ull << 39) - 1)) : va;
    return vittBase(priv, virt) + (idx >> shift);
}

bool Hart::overlapsVitt(u64 va, u64 len, u64 priv, bool virt, u64 mtMode, u64 *faultAddr) const {
    if (len == 0) return false;
    const unsigned shift = mtMode == MT_MODE_TAG4 ? 5 : 4;
    const bool sv39 = priv != PRIV_M
                   && (csrs.regs[virt ? VSATP : SATP] >> SATP_MODE_SHIFT) == SATP_MODE_SV39;
    const u64 base = vittBase(priv, virt);
    u64 low, high;
    if (sv39) {
        if (priv == PRIV_U) {
            low = 0;
            high = (1ull << 38) - 1;
        } else {
            low = 1ull << 38;
            high = (1ull << 39) - 1;
        }
    } else {
        low = BARE_VITT_LOWEST;
        high = BARE_VITT_HIGHEST;
    }
    const u64 start = base + (low >> shift);
    const u64 end = base + (high >> shift);
    if (end < start) return false;
    const u64 accEnd = va + len - 1;
    if (accEnd < va) {
        if (va <= end || accEnd >= start) {
            if (faultAddr) *faultAddr = (va >= start && va <= end) ? va : start;
            return true;
        }
        return false;
    }
    if (va <= end && accEnd >= start) {
        if (faultAddr) *faultAddr = va >= start ? va : start;
        return true;
    }
    return false;
}

u8 Hart::loadTagByte(u64 tagAddr, u64 priv, bool virt) {
    const u64 phys = translateAt(tagAddr, Access::Load, 1, priv, virt, nullptr, true);
    try {
        return static_cast<u8>(memory.read(phys, 1, Access::Load));
    } catch (const Exception &e) {
        throw Exception(e.code, tagAddr);
    }
}

void Hart::checkRegularMemTag(u64 rawVaddr, u64 maskedVaddr, u64 len, Access /*type*/,
                              bool hasLeaf0, u64 leaf0, bool hasLeaf1, u64 leaf1) {
    static_assert(HSTATUS_VUMT_MODE_SHIFT - ENVCFG_MT_MODE_SHIFT == 16);
    if (!((csrs.regs[SENVCFG] | csrs.regs[HENVCFG] | csrs.regs[MENVCFG]
           | csrs.regs[MSECCFG] | (csrs.regs[HSTATUS] >> 16)) & ENVCFG_MT_MODE_MASK))
        [[likely]] return;
    if (len == 0 || hlvx || spBaseAccess) return;
    const u64 mstatus = csrs.regs[MSTATUS];
    u64 effPriv = csrs.privilege;
    bool effVirt = csrs.virt;
    if (forcedVirt) {
        if (csrs.regs[HSTATUS] & HSTATUS_MTAG_I) return;
        effVirt = true;
        effPriv = (csrs.regs[HSTATUS] & HSTATUS_SPVP) ? PRIV_S : PRIV_U;
    } else if (mstatus & MSTATUS_MPRV) {
        if (mstatus & MSTATUS_MTAG_I) return;
        effPriv = (mstatus >> MSTATUS_MPP_SHIFT) & MSTATUS_MPP_MASK;
        effVirt = (mstatus & MSTATUS_MPV) && effPriv != PRIV_M;
    } else if (instrFetchMtag) {
        return;
    }
    if (effPriv != PRIV_M && ((mstatus | (effVirt ? csrs.regs[VSSTATUS] : 0)) & MSTATUS_MXR))
        return;
    const u64 mtMode = effectiveMtMode(effPriv, effVirt, forcedVirt, hlvx);
    if (mtMode == MT_MODE_DISABLED) return;

    const bool sv39 = effPriv != PRIV_M
                   && (csrs.regs[effVirt ? VSATP : SATP] >> SATP_MODE_SHIFT) == SATP_MODE_SV39;
    if (sv39) {
        const auto isTaggedPage = [&](u64 leaf) {
            // Supervisor accesses to user pages never generate checked accesses.
            if (effPriv == PRIV_S && (leaf & PTE_U)) return false;
            return (leaf & PTE_MTAG) != 0 && (leaf & PTE_X) == 0;
        };
        // Rule 6: an access straddling a tagged-data page and a normal page is
        // checked as a tagged-data page across both pages.
        if (!((hasLeaf0 && isTaggedPage(leaf0)) || (hasLeaf1 && isTaggedPage(leaf1))))
            return;
    }

    const unsigned width = mtMode == MT_MODE_TAG4 ? 4 : 7;
    const u8 ptrTag = static_cast<u8>(rawVaddr >> (64 - width));
    const u64 c0 = maskedVaddr & ~0xfull;
    const u64 c1 = (maskedVaddr + len - 1) & ~0xfull;
    for (u64 c = c0; ; c += 16) {
        const u64 tva = tagVa(c, effPriv, effVirt, mtMode);
        const u8 tb = loadTagByte(tva, effPriv, effVirt);
        const u8 mcTag = mtMode == MT_MODE_TAG4
                       ? (((c >> 4) & 1) ? static_cast<u8>(tb >> 4) : static_cast<u8>(tb & 0xf))
                       : tb;
        if (mcTag != ptrTag) throw Exception(EXCEPTION_SOFTWARE_CHECK, TVAL_SOFTWARE_CHECK_MTAG);
        if (c == c1) break;
    }
}

u64 Hart::executeGentag() {
    const u64 mtMode = effectiveMtMode(csrs.privilege, csrs.virt, false, false);
    if (mtMode == MT_MODE_DISABLED) return 0;
    const unsigned width = mtMode == MT_MODE_TAG4 ? 4 : 7;
    unsigned excl0Csr, excl1Csr;
    if (csrs.privilege == PRIV_M) {
        excl0Csr = MMTAGEXCLUDE0;
        excl1Csr = MMTAGEXCLUDE1;
    } else if (csrs.privilege == PRIV_S) {
        excl0Csr = csrs.virt ? HENVMTAGEXCLUDE0 : MENVMTAGEXCLUDE0;
        excl1Csr = csrs.virt ? HENVMTAGEXCLUDE1 : MENVMTAGEXCLUDE1;
    } else {
        excl0Csr = SENVMTAGEXCLUDE0;
        excl1Csr = SENVMTAGEXCLUDE1;
    }
    const u64 lo = width == 4 ? (~csrs.regs[excl0Csr] & 0xffffull) : ~csrs.regs[excl0Csr];
    const u64 hi = width == 4 ? 0 : ~csrs.regs[excl1Csr];
    const unsigned permitted = static_cast<unsigned>(std::popcount(lo) + std::popcount(hi));
    // Step xorshift64* state deterministically on each enabled gentag.
    u64 x = tagPrngState;
    x ^= x << 13;
    x ^= x >> 7;
    x ^= x << 17;
    tagPrngState = x;
    if (permitted == 0) return 0;
    unsigned target = static_cast<unsigned>(((x & 0xffffull) * permitted) >> 16);
    const unsigned loCnt = static_cast<unsigned>(std::popcount(lo));
    u64 word = lo;
    unsigned base = 0;
    if (target >= loCnt) {
        target -= loCnt;
        word = hi;
        base = 64;
    }
    unsigned tag = 0;
    for (unsigned b = 0; b < 64; ++b) {
        if ((word >> b) & 1) {
            if (target == 0) {
                tag = base + b;
                break;
            }
            --target;
        }
    }
    return static_cast<u64>(tag) << (64 - width);
}

u64 Hart::executeAddtag(u64 rs1Val, u32 imm4) const {
    const u64 mtMode = effectiveMtMode(csrs.privilege, csrs.virt, false, false);
    // When Zimt is implemented but disabled in the current execution
    // environment, addtag copies rs1 into rd so pointers stay valid.
    if (mtMode == MT_MODE_DISABLED) return rs1Val;
    const unsigned width = mtMode == MT_MODE_TAG4 ? 4 : 7;
    return rs1Val + (static_cast<u64>(imm4 & 0xf) << (64 - width));
}

void Hart::executeSettag(u64 rawRs1, u32 chunkCount) {
    const u64 priv = csrs.privilege;
    const bool virt = csrs.virt;
    const u64 mtMode = effectiveMtMode(priv, virt, false, false);
    if (mtMode == MT_MODE_DISABLED) return;
    const unsigned width = mtMode == MT_MODE_TAG4 ? 4 : 7;
    const u8 ptrTag = static_cast<u8>(rawRs1 >> (64 - width));
    const u64 va0 = maskAddressFor(rawRs1, priv, virt, false, false, false) & ~0xfull;
    const unsigned nChunks = (chunkCount & 0xf) + 1;
    const bool sv39 = priv != PRIV_M
                   && (csrs.regs[virt ? VSATP : SATP] >> SATP_MODE_SHIFT) == SATP_MODE_SV39;

    // Validate canonicality, VITT-overlap, translation and idempotency chunk by
    // chunk before writing any byte, so a fault leaves tag memory untouched and
    // matches the RTL's per-chunk pass order.
    struct PendingTagByte {
        u64 tva;
        u64 phys;
        u8 mask;
        u8 val;
    };
    PendingTagByte bytes[16];
    unsigned count = 0;

    for (unsigned i = 0; i < nChunks; ++i) {
        const u64 va = va0 + static_cast<u64>(i) * 16;
        if (sv39 && sext<39>(va) != static_cast<i64>(va))
            throw Exception(EXCEPTION_STORE_PAGE, va);
        u64 vittFault = va;
        if (overlapsVitt(va, 16, priv, virt, mtMode, &vittFault))
            throw Exception(EXCEPTION_STORE_ACCESS, vittFault);
        const u64 tva = tagVa(va, priv, virt, mtMode);
        u8 mask, val;
        if (mtMode == MT_MODE_TAG4) {
            if ((va >> 4) & 1) {
                mask = 0xf0;
                val = static_cast<u8>(ptrTag << 4);
            } else {
                mask = 0x0f;
                val = ptrTag;
            }
        } else {
            mask = 0xff;
            val = ptrTag;
        }
        if (count > 0 && bytes[count - 1].tva == tva) {
            bytes[count - 1].mask |= mask;
            bytes[count - 1].val |= val;
        } else {
            u64 leaf = 0;
            const u64 phys = translateAt(tva, Access::Store, 1, priv, virt, &leaf, true);
            if (!memory.inRam(phys, 1) || (leaf & PTE_PBMT_MASK) == (2ull << PTE_PBMT_SHIFT))
                throw Exception(EXCEPTION_STORE_ACCESS, tva);
            bytes[count++] = {tva, phys, mask, val};
        }
    }

    for (unsigned i = 0; i < count; ++i) {
        u8 out = bytes[i].val;
        if (bytes[i].mask != 0xff) {
            const u8 cur = static_cast<u8>(memory.read(bytes[i].phys, 1, Access::Load));
            out = static_cast<u8>((cur & ~bytes[i].mask) | bytes[i].val);
        }
        memory.write(bytes[i].phys, 1, out, Access::Store);
    }
}

void Hart::executeChecktag(u64 rawRs1, u32 chunkCount) {
    const u64 priv = csrs.privilege;
    const bool virt = csrs.virt;
    const u64 mtMode = effectiveMtMode(priv, virt, false, false);
    if (mtMode == MT_MODE_DISABLED) return;
    const unsigned width = mtMode == MT_MODE_TAG4 ? 4 : 7;
    const u8 ptrTag = static_cast<u8>(rawRs1 >> (64 - width));
    const u64 va0 = maskAddressFor(rawRs1, priv, virt, false, false, false) & ~0xfull;
    const unsigned nChunks = (chunkCount & 0xf) + 1;
    const bool sv39 = priv != PRIV_M
                   && (csrs.regs[virt ? VSATP : SATP] >> SATP_MODE_SHIFT) == SATP_MODE_SV39;

    for (unsigned i = 0; i < nChunks; ++i) {
        const u64 va = va0 + static_cast<u64>(i) * 16;
        if (sv39 && sext<39>(va) != static_cast<i64>(va))
            throw Exception(EXCEPTION_LOAD_PAGE, va);
        const u64 tva = tagVa(va, priv, virt, mtMode);
        const u8 tb = loadTagByte(tva, priv, virt);
        const u8 mcTag = mtMode == MT_MODE_TAG4
                       ? (((va >> 4) & 1) ? static_cast<u8>(tb >> 4) : static_cast<u8>(tb & 0xf))
                       : tb;
        if (mcTag != ptrTag) throw Exception(EXCEPTION_SOFTWARE_CHECK, TVAL_SOFTWARE_CHECK_MTAG);
    }
}

u64 Hart::translate(u64 vaddr, Access type, u64 len, u64 *leafOut) {
    // MPRV redirects load/store (never fetch) through MPP's privilege, and
    // with MPV through a guest's translation; a hypervisor load or store
    // goes through a guest's at hstatus.SPVP's privilege.
    u64 priv = csrs.privilege;
    u64 mstatus = csrs.regs[MSTATUS];
    bool virt = csrs.virt;
    if (type != Access::Fetch) {
        if (forcedVirt) [[unlikely]] {
            virt = true;
            priv = (csrs.regs[HSTATUS] & HSTATUS_SPVP) ? PRIV_S : PRIV_U;
        } else if (mstatus & MSTATUS_MPRV) {
            priv = (mstatus >> MSTATUS_MPP_SHIFT) & MSTATUS_MPP_MASK;
            virt = (mstatus & MSTATUS_MPV) && priv != PRIV_M;
        }
    }
    return translateAt(vaddr, type, len, priv, virt, leafOut, false);
}

u64 Hart::translateAt(u64 vaddr, Access type, u64 len, u64 priv, bool virt,
                      u64 *leafOut, bool tagAccess) {
    if (virt) [[unlikely]] return translateGuest(vaddr, type, len, priv, leafOut, tagAccess);

    const u64 satp = csrs.regs[SATP];
    if (priv == PRIV_M || (satp >> SATP_MODE_SHIFT) != SATP_MODE_SV39) {
        // M-mode is bound only by locked entries, and needs no look without.
        if (priv != PRIV_M || csrs.pmpBindsM) pmpCheck(vaddr, vaddr, len, type, priv);
        if (leafOut) *leafOut = 0;
        return vaddr;
    }

    if (csrs.pmpChanged) [[unlikely]] {
        flushTlb();
        csrs.pmpChanged = false;
    }
    // Tag loads require read permission (--R) without relying on MXR.
    const u64 mstatus = tagAccess ? (csrs.regs[MSTATUS] & ~MSTATUS_MXR) : csrs.regs[MSTATUS];
    // A non-canonical vaddr never matches: entries are only filled from
    // canonical ones, and the tag keeps every upper bit.
    TlbEntry &entry = (type == Access::Fetch ? itlb : dtlb)
        [(vaddr >> PAGE_SHIFT) & (TLB_ENTRIES - 1)];
    // menvcfg.PBMTE is read live too: clearing it makes a cached NC or IO
    // leaf reserved again at once, fence or not, as in sail, which caches
    // nothing.
    const bool pbmte = csrs.regs[MENVCFG] & MENVCFG_PBMTE;
    if (entry.vpn == (vaddr >> PAGE_SHIFT) && (entry.satp == satp || (entry.pte & PTE_G))
            && tlbPermits(entry.pte, type, priv, mstatus)
            && (pbmte || !(entry.pte & PTE_PBMT_MASK))) {
        const u64 phys = (entry.ppn << PAGE_SHIFT) | (vaddr & (PGSIZE - 1));
        // A page PMP does not wholly grant (split between entries, or not
        // granted at all) is checked access by access, which raises the
        // fault if there is one.
        if (!(entry.pte & (static_cast<u64>(pmpNeed(type)) << TLB_PMP_SHIFT))) [[unlikely]]
            pmpCheck(phys, vaddr, len, type, priv);
        if (leafOut) *leafOut = entry.pte;
        return phys;
    }

    u64 leaf;
    unsigned level;
    const u64 page = walkSv39(vaddr, type, priv, mstatus, pbmte, satp, false, leaf, level);
    const u8 perms = csrs.pmpPagePerms(page << PAGE_SHIFT);
    entry = {vaddr >> PAGE_SHIFT, page,
             leaf | (static_cast<u64>(perms) << TLB_PMP_SHIFT)
                 | (static_cast<u64>(level) << TLB_LEVEL_SHIFT),
             satp};
    const u64 phys = (page << PAGE_SHIFT) | (vaddr & (PGSIZE - 1));
    if (!(perms & pmpNeed(type))) pmpCheck(phys, vaddr, len, type, priv);
    if (leafOut) *leafOut = leaf;
    return phys;
}

// The Sv39 walk, for satp's translation (guest false) or vsatp's (guest
// true), where each PTE's address is a guest physical one that the G-stage
// translates as an implicit load. `status` supplies SUM and MXR, and `pbmte`
// whether a leaf may have a PBMT. Returns the page the leaf maps `vaddr`'s
// 4 KiB page to (a guest physical one for a guest), with the leaf in `leaf`
// (G set if any PTE on the walk had it) and its level in `level`.
u64 Hart::walkSv39(u64 vaddr, Access type, u64 priv, u64 status, bool pbmte, u64 satp, bool guest,
                   u64 &leaf, unsigned &level) {
    if (sext<39>(vaddr) != static_cast<i64>(vaddr)) {
        throwPageFault(type, vaddr);
    }

    u64 root = (satp & SATP_PPN_MASK) << PAGE_SHIFT;
    // G on a pointer makes everything below it global too.
    u64 global = 0;
    for (int i = LEVELS - 1; i >= 0; --i) {
        u64 vpn = (vaddr >> (VPN_BITS * i + PAGE_SHIFT)) & VPN_MASK;
        u64 pteAddr = root + vpn * PTESIZE;
        if (guest) {
            u64 gflags;
            pteAddr = gstage(pteAddr, Access::Load, type, vaddr, true, gflags);
        }
        // PMP checks the walk's reads as S-mode loads, whoever made the
        // access, and a refusal is the access's own access fault.
        if (!csrs.pmpGrants(pteAddr, PTESIZE, PMP_R, PRIV_S)) throwAccessFault(type, vaddr);
        u64 pte;
        try {
            pte = memory.read(pteAddr, PTESIZE, type);
        } catch (const Exception &e) {
            // A fault reading a PTE reports the access that started the walk:
            // the cause it raised stands, the address it named does not.
            throw Exception(e.code, vaddr);
        }

        global |= pte & PTE_G;
        bool readable = pte & PTE_R;
        bool writable = pte & PTE_W;
        // Write-without-read is a reserved encoding, so it faults rather than
        // being taken for a writable page. On a first-stage leaf, PTE_MTAG is
        // valid (and ignored when MT is disabled); on a non-leaf it is rejected
        // below along with D/A/U/PBMT/N.
        if (!(pte & PTE_V) || (!readable && writable) || (pte & PTE_LEAF_RESERVED_MASK)) {
            throwPageFault(type, vaddr);
        }

        if (!readable && !(pte & PTE_X)) {
            // Neither R nor X means this PTE points at the next level down, and
            // D/A/U are reserved on one that does, and so are PBMT (Svpbmt
            // leaves it for future use there, PBMTE or not), Svnapot's N and
            // Zimt's MTAG.
            if (pte & (PTE_D | PTE_A | PTE_U | PTE_PBMT_MASK | PTE_N | PTE_MTAG)) {
                throwPageFault(type, vaddr);
            }
            root = ((pte >> PTE_PPN_SHIFT) & PTE_PPN_MASK) << PAGE_SHIFT;
            continue;
        }

        // A leaf's PBMT is reserved without PBMTE, and 3 is reserved with it.
        const u64 pbmt = pte & PTE_PBMT_MASK;
        if (pbmt && (!pbmte || pbmt == PTE_PBMT_RESERVED)) {
            throwPageFault(type, vaddr);
        }

        // The leaf's permissions, against the access and the privilege. An
        // HLVX reads with X in place of R.
        const u64 perm = hlvx && type == Access::Load ? (pte & ~PTE_R) | ((pte & PTE_X) >> 2) : pte;
        if (!tlbPermits(perm, type, priv, status)) {
            throwPageFault(type, vaddr);
        }

        // A leaf above level 0 is a superpage: the page-number fields below its
        // level must be zero in the PTE and come from the virtual address
        // instead. At level 0 `low` is 0, so both steps fall away.
        u64 ppn = (pte >> PTE_PPN_SHIFT) & PTE_PPN_MASK;
        u64 low = (1ull << (VPN_BITS * i)) - 1;
        if (ppn & low) {
            throwPageFault(type, vaddr);
        }

        // Fault when A=0
        if ((pte & PTE_A) == 0) {
            throwPageFault(type, vaddr);
        }

        // Svnapot: a NAPOT leaf exists only at level 0 and only in the 64 KiB
        // size, whose PPN[3:0] is replaced by VPN[3:0]. Filling the TLB with
        // that 4 KiB translation is enough: each of the 16 pages refills from
        // its own walk, and SFENCE.VMA flushes them all alike.
        if (pte & PTE_N) {
            if (i != 0 || (ppn & PTE_NAPOT_PPN_MASK) != PTE_NAPOT_64K) {
                throwPageFault(type, vaddr);
            }
            low = PTE_NAPOT_PPN_MASK;
        }

        leaf = pte | global;
        level = static_cast<unsigned>(i);
        return (ppn & ~low) | ((vaddr >> PAGE_SHIFT) & low);
    }

    throwPageFault(type, vaddr);
}

// What a G-stage leaf allows: `check` is the access's own type, or Load for
// a VS-stage PTE read (implicit, for which mstatus.MXR does not count). The
// U bit was required to fill a cached one.
static bool gstagePermits(u64 gpte, Access check, bool hlvx, bool mxr) {
    if (!(gpte & PTE_U)) return false;
    if (check == Access::Fetch || hlvx) return gpte & PTE_X;
    if (check == Access::Load) return (gpte & PTE_R) || (mxr && (gpte & PTE_X));
    return (gpte & PTE_R) && (gpte & PTE_W) && (gpte & PTE_D);
}

[[noreturn]]
static void throwGuestPageFault(Access type, u64 gva, u64 gpa, bool implicit) {
    Exception e(type == Access::Fetch ? EXCEPTION_INSTR_GUEST_PAGE
                : type == Access::Load ? EXCEPTION_LOAD_GUEST_PAGE
                : EXCEPTION_STORE_GUEST_PAGE,
                gva);
    e.tval2 = gpa >> 2;
    e.tinst = implicit ? TINST_VS_PT_READ : 0;
    throw e;
}

// The G-stage (Sv39x4) translation of guest physical address `gpa`, for an
// access checked as `check` and faulting as `trap`, made at guest virtual
// address `gva`; `implicit` for a VS-stage PTE read. The leaf's flags and
// PBMT go to `gflags` (a G-stage leaf in TLB form, see translateGuest).
u64 Hart::gstage(u64 gpa, Access check, Access trap, u64 gva, bool implicit, u64 &gflags) {
    const u64 hgatp = csrs.regs[HGATP];
    if ((hgatp >> SATP_MODE_SHIFT) != HGATP_MODE_SV39X4) {
        gflags = PTE_V | PTE_R | PTE_W | PTE_X | PTE_U | PTE_A | PTE_D;
        return gpa;
    }
    if (gpa >> GPA_BITS) throwGuestPageFault(trap, gva, gpa, implicit);
    const bool pbmte = csrs.regs[MENVCFG] & MENVCFG_PBMTE;
    const bool mxr = !implicit && (csrs.regs[MSTATUS] & MSTATUS_MXR);
    u64 root = (hgatp & HGATP_PPN_MASK) << PAGE_SHIFT;
    for (int i = LEVELS - 1; i >= 0; --i) {
        // The root table is four times the size, indexed by two more bits.
        const unsigned bits = i == LEVELS - 1 ? VPN_BITS + 2 : VPN_BITS;
        const u64 idx = (gpa >> (VPN_BITS * i + PAGE_SHIFT)) & ((1ull << bits) - 1);
        const u64 pteAddr = root + idx * PTESIZE;
        if (!csrs.pmpGrants(pteAddr, PTESIZE, PMP_R, PRIV_S)) throwAccessFault(trap, gva);
        u64 pte;
        try {
            pte = memory.read(pteAddr, PTESIZE, trap);
        } catch (const Exception &e) {
            throw Exception(e.code, gva);
        }
        const u64 pbmt = pte & PTE_PBMT_MASK;
        if ((pte & PTE_RESERVED_MASK) || (pbmt && !pbmte) || pbmt == PTE_PBMT_RESERVED) break;
        if ((pte & (PTE_V | PTE_R | PTE_W | PTE_X)) == PTE_V) {
            if (pte & (PTE_D | PTE_A | PTE_U | PTE_PBMT_MASK | PTE_N)) break;
            root = ((pte >> PTE_PPN_SHIFT) & PTE_PPN_MASK) << PAGE_SHIFT;
            continue;
        }
        if (!(pte & PTE_V) || (!(pte & PTE_R) && (pte & PTE_W))) break;
        const u64 ppn = (pte >> PTE_PPN_SHIFT) & PTE_PPN_MASK;
        u64 low = (1ull << (VPN_BITS * i)) - 1;
        if ((pte & PTE_N) && (i != 0 || (ppn & PTE_NAPOT_PPN_MASK) != PTE_NAPOT_64K)) break;
        // There is no hardware A/D update: A, and D for a store, must be set.
        if (!gstagePermits(pte | (check == Access::Store ? 0 : PTE_D), check,
                           hlvx && !implicit, mxr))
            break;
        if (ppn & low) break;
        if (!(pte & PTE_A)) break;
        if (pte & PTE_N) low = PTE_NAPOT_PPN_MASK;
        gflags = (pte & 0xff) | (pbmt >> (PTE_PBMT_SHIFT - 8));
        const u64 page = (ppn & ~low) | ((gpa >> PAGE_SHIFT) & low);
        return (page << PAGE_SHIFT) | (gpa & (PGSIZE - 1));
    }
    throwGuestPageFault(trap, gva, gpa, implicit);
}

// A guest's translation: vsatp's VS-stage and hgatp's G-stage. Its TLB
// entries are tagged with a guest context in place of satp (GUEST_TAG and
// an index into guestContexts, the (vsatp, hgatp) pairs seen since the last
// flush), which no satp can equal, and never have G set, so a guest's
// entries and HS's never match each other's lookups. An entry keeps the
// VS-stage leaf, with the G-stage leaf's flags and PBMT in its PPN field
// (TLB_GSTAGE_SHIFT), so that a hit rechecks both stages' permissions live.
[[gnu::noinline]] u64 Hart::translateGuest(u64 vaddr, Access type, u64 len, u64 priv,
                                         u64 *leafOut, bool tagAccess) {
    if (csrs.pmpChanged) [[unlikely]] {
        flushTlb();
        csrs.pmpChanged = false;
    }
    const u64 vsatp = csrs.regs[VSATP];
    const bool vsBare = (vsatp >> SATP_MODE_SHIFT) != SATP_MODE_SV39;
    const u64 tag = guestTag(vsBare ? 0 : vsatp, csrs.regs[HGATP]);
    const u64 mstatus = tagAccess ? (csrs.regs[MSTATUS] & ~MSTATUS_MXR) : csrs.regs[MSTATUS];
    const u64 vsstatus = tagAccess ? (csrs.regs[VSSTATUS] & ~MSTATUS_MXR) : csrs.regs[VSSTATUS];
    // The VS-stage sees vsstatus.SUM, and MXR from either status.
    const u64 status = (vsstatus & MSTATUS_SUM) | ((vsstatus | mstatus) & MSTATUS_MXR);
    const bool vsPbmte = csrs.regs[HENVCFG] & MENVCFG_PBMTE;
    const bool gPbmte = csrs.regs[MENVCFG] & MENVCFG_PBMTE;

    TlbEntry &entry = (type == Access::Fetch ? itlb : dtlb)
        [(vaddr >> PAGE_SHIFT) & (TLB_ENTRIES - 1)];
    // HLVX always walks: its check (X for R) is not the one a hit makes.
    if (!hlvx && entry.vpn == (vaddr >> PAGE_SHIFT) && entry.satp == tag) {
        const u64 gpte = (entry.pte >> TLB_GSTAGE_SHIFT) & 0x3ff;
        const bool vsOk = vsBare || (tlbPermits(entry.pte, type, priv, status)
                                     && (vsPbmte || !(entry.pte & PTE_PBMT_MASK)));
        if (vsOk && gstagePermits(gpte, type, false, mstatus & MSTATUS_MXR)
                && (gPbmte || !(gpte >> 8))) {
            const u64 phys = (entry.ppn << PAGE_SHIFT) | (vaddr & (PGSIZE - 1));
            if (!(entry.pte & (static_cast<u64>(pmpNeed(type)) << TLB_PMP_SHIFT))) [[unlikely]]
                pmpCheck(phys, vaddr, len, type, priv);
            if (leafOut) *leafOut = vsBare ? 0 : entry.pte;
            return phys;
        }
    }

    u64 leaf = PTE_V | PTE_R | PTE_W | PTE_X | PTE_U | PTE_A | PTE_D;
    unsigned level = 0;
    u64 gpa = vaddr;
    if (!vsBare) {
        gpa = (walkSv39(vaddr, type, priv, status, vsPbmte, vsatp, true, leaf, level) << PAGE_SHIFT)
            | (vaddr & (PGSIZE - 1));
    }
    u64 gflags;
    const u64 phys = gstage(gpa, type, type, vaddr, false, gflags);
    const u8 perms = csrs.pmpPagePerms(phys & ~(PGSIZE - 1));
    entry = {vaddr >> PAGE_SHIFT, phys >> PAGE_SHIFT,
             (leaf & ~(PTE_G | (0x3ffull << TLB_GSTAGE_SHIFT)))
                 | (gflags << TLB_GSTAGE_SHIFT)
                 | (static_cast<u64>(perms) << TLB_PMP_SHIFT)
                 | (static_cast<u64>(level) << TLB_LEVEL_SHIFT),
             tag};
    // An HLVX needs X from PMP too, besides R.
    const u8 need = hlvx ? PMP_R | PMP_X : pmpNeed(type);
    if ((perms & need) != need) {
        if (hlvx && !csrs.pmpGrants(phys, len, PMP_X, priv)) throwAccessFault(type, vaddr);
        pmpCheck(phys, vaddr, len, type, priv);
    }
    if (leafOut) *leafOut = vsBare ? 0 : leaf;
    return phys;
}

// The tag of the guest context for VS-stage root `vsatp` (0 when Bare) and
// G-stage root `hgatp`, adding it if new; when the table is full, every
// guest entry goes and the table starts again.
u64 Hart::guestTag(u64 vsatp, u64 hgatp) {
    if (vsatp == lastGuestVsatp && hgatp == lastGuestHgatp) [[likely]] return lastGuestTag;
    unsigned i = 0;
    while (i < guestContextCount
           && (guestContexts[i].vsatp != vsatp || guestContexts[i].hgatp != hgatp))
        ++i;
    if (i == guestContextCount) {
        if (guestContextCount == guestContexts.size()) {
            fenceGuestTlb();
            i = 0;
        }
        guestContexts[i] = {vsatp, hgatp};
        guestContextCount = i + 1;
    }
    lastGuestVsatp = vsatp;
    lastGuestHgatp = hgatp;
    lastGuestTag = GUEST_TAG | i;
    return lastGuestTag;
}

u64 Hart::load(u64 vaddr, u64 len, Access type) {
    const u64 masked = maskAddress(vaddr);
    if (COMMIT_RECORDING && memLog) [[unlikely]] {
        const u64 value = loadMasked(vaddr, masked, len, type);
        memLog->push_back({masked, len, value, false});
        return value;
    }
    return loadMasked(vaddr, masked, len, type);
}

[[gnu::always_inline]] inline u64 Hart::loadMasked(u64 rawVaddr, u64 vaddr, u64 len, Access type) {
    if (!watchpoints.empty()) [[unlikely]] checkWatch(vaddr, len, false);
    const bool mtAny = ((csrs.regs[SENVCFG] | csrs.regs[HENVCFG] | csrs.regs[MENVCFG]
                         | csrs.regs[MSECCFG] | (csrs.regs[HSTATUS] >> 16)) & ENVCFG_MT_MODE_MASK) != 0;
    if (mtAny) [[unlikely]] {
        const u64 mstatus = csrs.regs[MSTATUS];
        u64 effPriv = csrs.privilege;
        bool effVirt = csrs.virt;
        if (forcedVirt) {
            effVirt = true;
            effPriv = (csrs.regs[HSTATUS] & HSTATUS_SPVP) ? PRIV_S : PRIV_U;
        } else if (mstatus & MSTATUS_MPRV) {
            effPriv = (mstatus >> MSTATUS_MPP_SHIFT) & MSTATUS_MPP_MASK;
            effVirt = (mstatus & MSTATUS_MPV) && effPriv != PRIV_M;
        }
        const bool mxrOff = effPriv != PRIV_M
                         && ((mstatus | (effVirt ? csrs.regs[VSSTATUS] : 0)) & MSTATUS_MXR);
        const u64 mtMode = mxrOff ? MT_MODE_DISABLED : effectiveMtMode(effPriv, effVirt, forcedVirt, hlvx);
        u64 vittFault = vaddr;
        if (mtMode != MT_MODE_DISABLED && overlapsVitt(vaddr, len, effPriv, effVirt, mtMode, &vittFault))
            throwAccessFault(type, vittFault);
    }
    u64 offset = vaddr & (PGSIZE - 1);
    if (offset + len <= PGSIZE) {
        // A fault on the translated physical access still names the vaddr
        // that caused it; translate's own already do.
        u64 leaf = 0;
        const u64 phys = translate(vaddr, type, len, mtAny ? &leaf : nullptr);
        if (mtAny) [[unlikely]] checkRegularMemTag(rawVaddr, vaddr, len, type, true, leaf, false, 0);
        try {
            return memory.read(phys, len, type);
        } catch (const Exception &e) {
            throw Exception(e.code, vaddr);
        }
    }

    // load crosses page boundaries
    u64 lowLen = PGSIZE - offset;
    u64 low, high;
    u64 leaf0 = 0, leaf1 = 0;
    const u64 lowPhys = translate(vaddr, type, lowLen, mtAny ? &leaf0 : nullptr);
    const u64 highPhys = translate(vaddr + lowLen, type, len - lowLen, mtAny ? &leaf1 : nullptr);
    if (mtAny) [[unlikely]] checkRegularMemTag(rawVaddr, vaddr, len, type, true, leaf0, true, leaf1);
    try {
        low = memory.read(lowPhys, lowLen, type);
    } catch (const Exception &e) {
        throw Exception(e.code, vaddr);
    }
    try {
        high = memory.read(highPhys, len - lowLen, type);
    } catch (const Exception &e) {
        throw Exception(e.code, vaddr + lowLen);
    }
    return low | (high << (8 * lowLen));
}

void Hart::store(u64 vaddr, u64 len, u64 value) {
    const u64 masked = maskAddress(vaddr);
    if (COMMIT_RECORDING && memLog) [[unlikely]] {
        storeMasked(vaddr, masked, len, value);
        memLog->push_back({masked, len, len < 8 ? value & ((1ull << (8 * len)) - 1) : value, true});
        return;
    }
    storeMasked(vaddr, masked, len, value);
}

[[gnu::always_inline]] inline void Hart::storeMasked(u64 rawVaddr, u64 vaddr, u64 len, u64 value) {
    if (!watchpoints.empty()) [[unlikely]] checkWatch(vaddr, len, true);
    const bool mtAny = ((csrs.regs[SENVCFG] | csrs.regs[HENVCFG] | csrs.regs[MENVCFG]
                         | csrs.regs[MSECCFG] | (csrs.regs[HSTATUS] >> 16)) & ENVCFG_MT_MODE_MASK) != 0;
    if (mtAny) [[unlikely]] {
        const u64 mstatus = csrs.regs[MSTATUS];
        u64 effPriv = csrs.privilege;
        bool effVirt = csrs.virt;
        if (forcedVirt) {
            effVirt = true;
            effPriv = (csrs.regs[HSTATUS] & HSTATUS_SPVP) ? PRIV_S : PRIV_U;
        } else if (mstatus & MSTATUS_MPRV) {
            effPriv = (mstatus >> MSTATUS_MPP_SHIFT) & MSTATUS_MPP_MASK;
            effVirt = (mstatus & MSTATUS_MPV) && effPriv != PRIV_M;
        }
        const bool mxrOff = effPriv != PRIV_M
                         && ((mstatus | (effVirt ? csrs.regs[VSSTATUS] : 0)) & MSTATUS_MXR);
        const u64 mtMode = mxrOff ? MT_MODE_DISABLED : effectiveMtMode(effPriv, effVirt, forcedVirt, hlvx);
        u64 vittFault = vaddr;
        if (mtMode != MT_MODE_DISABLED && overlapsVitt(vaddr, len, effPriv, effVirt, mtMode, &vittFault))
            throw Exception(EXCEPTION_STORE_ACCESS, vittFault);
    }
    u64 offset = vaddr & (PGSIZE - 1);
    if (offset + len <= PGSIZE) {
        u64 leaf = 0;
        const u64 phys = translate(vaddr, Access::Store, len, mtAny ? &leaf : nullptr);
        if (mtAny) [[unlikely]] checkRegularMemTag(rawVaddr, vaddr, len, Access::Store, true, leaf, false, 0);
        try {
            memory.write(phys, len, value, Access::Store);
        } catch (const Exception &e) {
            throw Exception(e.code, vaddr);
        }
        return;
    }

    // The store crosses a page boundary. Both pages are translated and
    // tag-checked before either is written, so a fault leaves no half-store.
    u64 lowLen = PGSIZE - offset;
    u64 leaf0 = 0, leaf1 = 0;
    const u64 lowPhys = translate(vaddr, Access::Store, lowLen, mtAny ? &leaf0 : nullptr);
    const u64 highPhys = translate(vaddr + lowLen, Access::Store, len - lowLen, mtAny ? &leaf1 : nullptr);
    if (mtAny) [[unlikely]] checkRegularMemTag(rawVaddr, vaddr, len, Access::Store, true, leaf0, true, leaf1);
    try {
        memory.write(lowPhys, lowLen, value, Access::Store);
    } catch (const Exception &e) {
        throw Exception(e.code, vaddr);
    }
    try {
        memory.write(highPhys, len - lowLen, value >> (lowLen * 8), Access::Store);
    } catch (const Exception &e) {
        throw Exception(e.code, vaddr + lowLen);
    }
}

// HLV, HLVX and HSV: a load or store made as a guest would make it, with
// V = 1 at hstatus.SPVP's privilege, from HS-mode or M-mode, or U-mode
// when hstatus.HU allows. funct7 is 0110 then the size (B, H, W, D) then
// 0 for a load, 1 for a store; a load's rs2 is 0 (signed), 1 (unsigned,
// but for D) or 3 (HLVX, H and W only), and a store's rd is 0.
void Hart::hypervisorAccess(const Instr &instr) {
    const u32 f7 = instr.funct7();
    const bool isStore = f7 & 1;
    const unsigned sizeLog = (f7 >> 1) & 3;
    const unsigned kind = isStore ? 0 : instr.rs2();
    const bool valid = isStore ? instr.rd() == 0
                     : kind == 0 || (kind == 1 && sizeLog < 3)
                       || (kind == 3 && (sizeLog == 1 || sizeLog == 2));
    if (!valid) throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.raw);
    if (csrs.virt) throw Exception(EXCEPTION_VIRTUAL_INSTR, instr.raw);
    if (csrs.privilege < ((csrs.regs[HSTATUS] & HSTATUS_HU) ? PRIV_U : PRIV_S))
        throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.raw);

    const u64 len = 1ull << sizeLog;
    const u64 addr = regs[instr.rs1()];
    // Left set if the access faults: the trap's GVA reads forcedVirt.
    forcedVirt = true;
    hlvx = kind == 3;
    if (isStore) {
        store(addr, len, regs[instr.rs2()]);
    } else {
        u64 value = load(addr, len, Access::Load);
        if (kind == 0 && len < 8) {
            const unsigned shift = 64 - 8 * static_cast<unsigned>(len);
            value = static_cast<u64>(static_cast<i64>(value << shift) >> shift);
        }
        if (instr.rd()) regs[instr.rd()] = value;
    }
    forcedVirt = hlvx = false;
}

// A CBO.* runs in M-mode always, in (H)S-mode when menvcfg enables it and in
// U-mode when senvcfg does too; in VS-mode henvcfg must enable it as well,
// and in VU-mode senvcfg too, and what menvcfg allows but henvcfg or senvcfg
// withholds from a guest is a virtual instruction. The real privilege counts,
// not MPRV's: the gate is on executing the instruction, not on the access it
// makes. `field` is a one-bit enable, or CBIE, which any value but 0b00 opens.
void Hart::requireCbo(u64 field, const Instr &instr) const {
    if (csrs.privilege == PRIV_M) return;
    const bool m = csrs.regs[MENVCFG] & field;
    const bool h = csrs.regs[HENVCFG] & field;
    const bool s = csrs.regs[SENVCFG] & field;
    if (!m || (csrs.privilege == PRIV_U && !csrs.virt && !s))
        throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.raw);
    if (csrs.virt && (!h || (csrs.privilege == PRIV_U && !s)))
        throw Exception(EXCEPTION_VIRTUAL_INSTR, instr.raw);
}

void Hart::cacheBlockManage(u64 vaddr) {
    vaddr = maskAddress(vaddr);
    // A block may be cleaned, flushed or invalidated wherever a load or a
    // store may go. In Sv39 W implies R, so that is the load check (MXR
    // included); A must be set, D is never looked at, and the whole block
    // must be RAM or in one device window. Every fault is reported as a
    // store's, at rs1 rather than the block's base, as sail does.
    const u64 block = vaddr & ~(CACHE_BLOCK_SIZE - 1);
    const u64 mstatus = csrs.regs[MSTATUS];
    u64 effPriv = csrs.privilege;
    bool effVirt = csrs.virt;
    if (mstatus & MSTATUS_MPRV) {
        effPriv = (mstatus >> MSTATUS_MPP_SHIFT) & MSTATUS_MPP_MASK;
        effVirt = (mstatus & MSTATUS_MPV) && effPriv != PRIV_M;
    }
    const bool mxrOff = effPriv != PRIV_M
                     && ((mstatus | (effVirt ? csrs.regs[VSSTATUS] : 0)) & MSTATUS_MXR);
    const u64 mtMode = mxrOff ? MT_MODE_DISABLED : effectiveMtMode(effPriv, effVirt, false, false);
    if (mtMode != MT_MODE_DISABLED && overlapsVitt(block, CACHE_BLOCK_SIZE, effPriv, effVirt, mtMode))
        throw Exception(EXCEPTION_STORE_ACCESS, vaddr);
    try {
        if (!memory.mapped(translate(block, Access::Load, CACHE_BLOCK_SIZE), CACHE_BLOCK_SIZE))
            throw Exception(EXCEPTION_STORE_ACCESS, vaddr);
    } catch (const Exception &e) {
        // A guest-page fault keeps its htval and htinst.
        Exception f = e.at(vaddr);
        if (f.code == EXCEPTION_LOAD_PAGE) f.code = EXCEPTION_STORE_PAGE;
        if (f.code == EXCEPTION_LOAD_ACCESS) f.code = EXCEPTION_STORE_ACCESS;
        if (f.code == EXCEPTION_LOAD_GUEST_PAGE) f.code = EXCEPTION_STORE_GUEST_PAGE;
        throw f;
    }
}

void Hart::cacheBlockZero(u64 rawVaddr) {
    const u64 vaddr = maskAddress(rawVaddr);
    // One translation covers the block, which cannot cross a page: it is a
    // store's, so W and D are needed and faults are a store's already. Only
    // main memory supports CBO.ZERO (sail.json's supports_cbo_zero), so a
    // device window is an access fault, not 64 bytes of writes with side
    // effects. Faults name rs1, as in sail.
    const u64 block = vaddr & ~(CACHE_BLOCK_SIZE - 1);
    if (!watchpoints.empty()) [[unlikely]] checkWatch(block, CACHE_BLOCK_SIZE, true);
    const u64 mstatus = csrs.regs[MSTATUS];
    u64 effPriv = csrs.privilege;
    bool effVirt = csrs.virt;
    if (mstatus & MSTATUS_MPRV) {
        effPriv = (mstatus >> MSTATUS_MPP_SHIFT) & MSTATUS_MPP_MASK;
        effVirt = (mstatus & MSTATUS_MPV) && effPriv != PRIV_M;
    }
    const bool mxrOff = effPriv != PRIV_M
                     && ((mstatus | (effVirt ? csrs.regs[VSSTATUS] : 0)) & MSTATUS_MXR);
    const u64 mtMode = mxrOff ? MT_MODE_DISABLED : effectiveMtMode(effPriv, effVirt, false, false);
    if (mtMode != MT_MODE_DISABLED && overlapsVitt(block, CACHE_BLOCK_SIZE, effPriv, effVirt, mtMode))
        throw Exception(EXCEPTION_STORE_ACCESS, vaddr);
    u64 leaf = 0;
    u64 phys;
    try {
        phys = translate(block, Access::Store, CACHE_BLOCK_SIZE, &leaf);
        if (!memory.inRam(phys, CACHE_BLOCK_SIZE))
            throw Exception(EXCEPTION_STORE_ACCESS, vaddr);
    } catch (const Exception &e) {
        throw e.at(vaddr);
    }
    if (mtMode != MT_MODE_DISABLED)
        checkRegularMemTag(rawVaddr, block, CACHE_BLOCK_SIZE, Access::Store, true, leaf, false, 0);
    // A doubleword can straddle two abutting regions, which takes it a
    // byte at a time.
    for (u64 at = phys; at < phys + CACHE_BLOCK_SIZE; at += 8) {
        if (memory.findRegion(at, 8)) {
            memory.write(at, 8, 0, Access::Store);
        } else {
            for (u64 i = 0; i < 8; ++i) memory.write(at + i, 1, 0, Access::Store);
        }
    }
}

void Hart::checkWatch(u64 vaddr, u64 len, bool write) const {
    if (watchSuppressed) return;
    for (const Watchpoint &w : watchpoints) {
        if (!(write ? w.onWrite : w.onRead)) continue;
        // Overlap of [vaddr, vaddr + len) and [w.addr, w.addr + w.len),
        // written so that neither end can wrap.
        if (vaddr - w.addr < w.len || w.addr - vaddr < len)
            throw WatchpointHit{vaddr, write, w};
    }
}

// One Sv39 (or, with `gstage`, Sv39x4) walk without checks, from `root`;
// each table's address goes through `pteAt` first. Only RAM is read.
template <typename F>
static std::optional<u64> debugWalk(const Memory &memory, u64 root, u64 addr, bool gstage,
                                    F pteAt) {
    for (int i = LEVELS - 1; i >= 0; --i) {
        const unsigned bits = gstage && i == LEVELS - 1 ? VPN_BITS + 2 : VPN_BITS;
        const u64 vpn = (addr >> (VPN_BITS * i + PAGE_SHIFT)) & ((1ull << bits) - 1);
        const std::optional<u64> at = pteAt(root + vpn * PTESIZE);
        if (!at) return std::nullopt;
        const MemRegion *region = memory.findRegion(*at, PTESIZE);
        if (!region) return std::nullopt;
        const u64 pte = region->read(*at, PTESIZE, Access::Load);
        if (!(pte & PTE_V) || (!(pte & PTE_R) && (pte & PTE_W))) return std::nullopt;
        const u64 ppn = (pte >> PTE_PPN_SHIFT) & PTE_PPN_MASK;
        if (!(pte & (PTE_R | PTE_X))) {
            root = ppn << PAGE_SHIFT;
            continue;
        }
        // A superpage takes its low page-number bits from the address, and
        // so does a 64 KiB NAPOT page its low four.
        u64 low = (1ull << (VPN_BITS * i)) - 1;
        if (i == 0 && (pte & PTE_N)) low = PTE_NAPOT_PPN_MASK;
        const u64 page = (ppn & ~low) | ((addr >> PAGE_SHIFT) & low);
        return (page << PAGE_SHIFT) | (addr & (PGSIZE - 1));
    }
    return std::nullopt;
}

std::optional<u64> Hart::debugTranslate(u64 vaddr) const {
    if (csrs.privilege == PRIV_M) return vaddr;
    const bool virt = csrs.virt;
    // A guest's guest physical addresses, PTEs' included, go through hgatp.
    const auto gpa = [&](u64 addr) -> std::optional<u64> {
        const u64 hgatp = csrs.regs[HGATP];
        if (!virt || (hgatp >> SATP_MODE_SHIFT) != HGATP_MODE_SV39X4) return addr;
        if (addr >> GPA_BITS) return std::nullopt;
        return debugWalk(memory, (hgatp & HGATP_PPN_MASK) << PAGE_SHIFT, addr, true,
                         [](u64 a) { return std::optional<u64>(a); });
    };
    const u64 satp = csrs.regs[virt ? VSATP : SATP];
    if ((satp >> SATP_MODE_SHIFT) != SATP_MODE_SV39) return gpa(vaddr);
    if (sext<39>(vaddr) != static_cast<i64>(vaddr)) return std::nullopt;
    const auto page = debugWalk(memory, (satp & SATP_PPN_MASK) << PAGE_SHIFT, vaddr, false, gpa);
    return page ? gpa(*page) : std::nullopt;
}

bool Hart::debugRead(u64 vaddr, u8 *out, u64 len) const {
    for (u64 i = 0; i < len; ++i) {
        const std::optional<u64> phys = debugTranslate(vaddr + i);
        const MemRegion *region = phys ? memory.findRegion(*phys, 1) : nullptr;
        if (!region) return false;
        out[i] = region->data[*phys - region->base];
    }
    return true;
}

bool Hart::debugWrite(u64 vaddr, const u8 *in, u64 len) {
    for (u64 i = 0; i < len; ++i) {
        const std::optional<u64> phys = debugTranslate(vaddr + i);
        // findRegion is const, but the region it finds is the Memory's own.
        auto *region = const_cast<MemRegion *>(phys ? memory.findRegion(*phys, 1) : nullptr);
        if (!region) return false;
        region->data[*phys - region->base] = in[i];
    }
    return true;
}

u32 Hart::fetchInstr(u64 vaddr) {
    // Memory::fetch rejected an odd PC on its own; the halfword reads below
    // would not notice, so IALIGN is enforced here instead.
    if (vaddr & 1) {
        throw Exception(EXCEPTION_INSTR_MISALIGN, vaddr);
    }

    // The two halves of a 32-bit instruction are translated separately, because
    // one that straddles a page boundary has its halves in different pages and
    // the second can be unmapped while the first is not. Reading the low half
    // first is what decides the width, so a compressed instruction in a page's
    // last halfword never touches the page after it -- fetching all 32 bits up
    // front would fault on a page the instruction does not occupy.
    // Most instructions sit wholly inside one page, and then one translation
    // and one read cover both halves. A compressed instruction gets only its
    // own 16 bits back, as the halfword path below would give it: the bits
    // after it belong to the next instruction, and must not reach decode or
    // mtval.
    if ((vaddr & (PGSIZE - 1)) <= PGSIZE - 4) {
        // PMP is checked as for a fetch of the halves: the half after a
        // compressed instruction may be one it must not touch. Checking the
        // word answers for both halves at once, except when PMP refuses its
        // second half alone -- only possible at 2 mod 4, where the halves
        // sit in two 4-byte PMP grains -- and then whether the instruction
        // needs that half is the halfword path's to find out. Every other
        // fault translate raises names vaddr, and is the fetch's.
        u64 phys;
        u64 leaf = 0;
        try {
            phys = translate(vaddr, Access::Fetch, 4, &leaf);
        } catch (const Exception &e) {
            if (e.val != vaddr + 2) throw;
            goto halves;
        }
        if (const MemRegion *region = memory.findRegion(phys, 4)) {
            instrFetchMtag = (leaf & PTE_MTAG) != 0;
            const u32 raw = static_cast<u32>(region->read(phys, 4, Access::Fetch));
            return (raw & 3) == 3 ? raw : (raw & 0xffff);
        }
        // Not 4 bytes of RAM behind it (a region ending mid-page, or no RAM
        // at all): the halfword path decides what that means.
    }

halves:
    const auto half = [&](u64 addr, u64 &leafOut) -> u32 {
        try {
            return static_cast<u32>(
                memory.read(translate(addr, Access::Fetch, 2, &leafOut), 2, Access::Fetch));
        } catch (const Exception &e) {
            // translate reports the PTE it stumbled on and Memory the physical
            // address, but a fetch fault names the virtual address of the half
            // that faulted -- which is the second one for a straddling fetch.
            // A guest-page fault keeps its htval.
            throw e.at(addr);
        }
    };

    u64 lowLeaf = 0;
    const u32 low = half(vaddr, lowLeaf);
    if ((low & 3) != 3) {
        instrFetchMtag = (lowLeaf & PTE_MTAG) != 0;
        return low;
    }
    u64 highLeaf = 0;
    const u32 high = half(vaddr + 2, highLeaf);
    // Rule 5: an instruction straddling a tagcheck-exempt code page and a
    // normal code page is treated as fetched from a normal code page.
    instrFetchMtag = ((lowLeaf & PTE_MTAG) != 0) && ((highLeaf & PTE_MTAG) != 0);
    return low | (high << 16);
}

static u64 trapVector(u64 tvec, u64 code, bool interrupt) {
    u64 base = tvec & ~3ull;
    if (interrupt && (tvec & 3) == 1) {
        return base + 4 * (code & 0x3f);
    }
    return base;
}

// Whether a load or store the current instruction makes is a guest's (V = 1
// translation and protection): from VS or VU, under MPRV with MPV set and
// MPP below M, and for the hypervisor loads and stores.
bool Hart::dataAccessVirt() const {
    if (forcedVirt) return true;
    const u64 mstatus = csrs.regs[MSTATUS];
    if (mstatus & MSTATUS_MPRV)
        return (mstatus & MSTATUS_MPV) && ((mstatus >> MSTATUS_MPP_SHIFT) & MSTATUS_MPP_MASK) != PRIV_M;
    return csrs.virt;
}

void Hart::trapEntry(const Exception &e) {
    const u64 bit = e.code & 0x3f;
    const u64 interruptBit = e.interrupt ? 1ull << 63 : 0;
    const u64 priv = csrs.privilege;
    const bool fromVirt = csrs.virt;
    // GVA (hstatus or mstatus) says the trap wrote a guest virtual address to
    // stval or mtval: an address-carrying exception raised by a guest's
    // fetch (or EBREAK, whose tval is its pc) or a guest's load or store.
    bool gva = false;
    if (!e.interrupt) {
        switch (e.code) {
        case EXCEPTION_INSTR_MISALIGN:
        case EXCEPTION_INSTR_ACCESS:
        case EXCEPTION_BREAKPOINT:
        case EXCEPTION_INSTR_PAGE:
        case EXCEPTION_INSTR_GUEST_PAGE:
            gva = fromVirt;
            break;
        case EXCEPTION_LOAD_MISALIGN:
        case EXCEPTION_LOAD_ACCESS:
        case EXCEPTION_STORE_MISALIGN:
        case EXCEPTION_STORE_ACCESS:
        case EXCEPTION_LOAD_PAGE:
        case EXCEPTION_STORE_PAGE:
        case EXCEPTION_LOAD_GUEST_PAGE:
        case EXCEPTION_STORE_GUEST_PAGE:
        case EXCEPTION_SOFTWARE_CHECK:
            gva = dataAccessVirt();
            break;
        default:
            break;
        }
    }

    if (priv <= PRIV_S) {
        // From VS or VU, what HS-mode has delegated onward (hedeleg, under
        // medeleg's; hideleg, for VS-mode's own interrupts) goes straight to
        // VS-mode; what M-mode has delegated goes to HS-mode.
        const u64 hsDeleg = e.interrupt ? csrs.regs[MIDELEG] : csrs.regs[MEDELEG];
        const u64 vsDeleg = !fromVirt ? 0
                          : e.interrupt ? csrs.regs[HIDELEG]
                          : csrs.regs[MEDELEG] & csrs.regs[HEDELEG];
        if ((vsDeleg >> bit) & 1) {
            // VS-mode sees its interrupts where an S-mode would: VSSI, VSTI
            // and VSEI arrive as SSI, STI and SEI.
            const u64 cause = e.interrupt && (e.code == 2 || e.code == 6 || e.code == 10)
                            ? e.code - 1 : e.code;
            csrs.regs[VSEPC] = pc;
            csrs.regs[VSCAUSE] = cause | interruptBit;
            csrs.regs[VSTVAL] = e.val;
            u64 s = csrs.regs[VSSTATUS];
            s = (s & ~MSTATUS_SPP) | (priv == PRIV_S ? MSTATUS_SPP : 0);
            s = (s & ~MSTATUS_SPIE) | ((s & MSTATUS_SIE) ? MSTATUS_SPIE : 0);
            s &= ~MSTATUS_SIE;
            csrs.regs[VSSTATUS] = s;
            csrs.privilege = PRIV_S;
            pc = trapVector(csrs.regs[VSTVEC], cause, e.interrupt);
            return;
        }
        if ((hsDeleg >> bit) & 1) {
            csrs.regs[SEPC] = pc;
            csrs.regs[SCAUSE] = bit | interruptBit;
            csrs.regs[STVAL] = e.val;
            csrs.regs[HTVAL] = e.tval2;
            csrs.regs[HTINST] = e.tinst;
            u64 s = csrs.regs[MSTATUS];
            s = (s & ~MSTATUS_SPP) | (priv == PRIV_S ? MSTATUS_SPP : 0);
            s = (s & ~MSTATUS_SPIE) | ((s & MSTATUS_SIE) ? MSTATUS_SPIE : 0);
            s &= ~MSTATUS_SIE;
            csrs.regs[MSTATUS] = s;
            // SPV and SPVP are where SRET (and the hypervisor loads and
            // stores) go back to; SPVP is left alone by a trap from V = 0.
            u64 h = csrs.regs[HSTATUS];
            if (fromVirt) h = (h & ~HSTATUS_SPVP) | (priv == PRIV_S ? HSTATUS_SPVP : 0);
            h = (h & ~HSTATUS_SPV) | (fromVirt ? HSTATUS_SPV : 0);
            h = (h & ~HSTATUS_GVA) | (gva ? HSTATUS_GVA : 0);
            if (e.tinst != 0)
                h = (h & ~HSTATUS_MTAG_I) | (instrFetchMtag ? HSTATUS_MTAG_I : 0);
            csrs.regs[HSTATUS] = h;
            csrs.privilege = PRIV_S;
            csrs.virt = false;
            pc = trapVector(csrs.regs[STVEC], e.code, e.interrupt);
            return;
        }
    }

    csrs.regs[MEPC] = pc;
    csrs.regs[MCAUSE] = bit | interruptBit;
    csrs.regs[MTVAL] = e.val;
    csrs.regs[MTVAL2] = e.tval2;
    csrs.regs[MTINST] = e.tinst;
    u64 mstatus = csrs.regs[MSTATUS];
    mstatus = (mstatus & ~(MSTATUS_MPP_MASK << MSTATUS_MPP_SHIFT)) | (priv << MSTATUS_MPP_SHIFT);
    mstatus = (mstatus & ~MSTATUS_MPIE) | ((mstatus & MSTATUS_MIE) ? MSTATUS_MPIE : 0);
    mstatus &= ~MSTATUS_MIE;
    mstatus = (mstatus & ~MSTATUS_MPV) | (fromVirt ? MSTATUS_MPV : 0);
    mstatus = (mstatus & ~MSTATUS_GVA) | (gva ? MSTATUS_GVA : 0);
    if (e.tinst != 0)
        mstatus = (mstatus & ~MSTATUS_MTAG_I) | (instrFetchMtag ? MSTATUS_MTAG_I : 0);
    csrs.regs[MSTATUS] = mstatus;
    csrs.privilege = PRIV_M;
    csrs.virt = false;
    pc = trapVector(csrs.regs[MTVEC], e.code, e.interrupt);
}

void Hart::trapExit(u64 from) {
    if (from == PRIV_S && csrs.virt) {
        // SRET in VS-mode returns within the guest, by vsstatus and vsepc.
        u64 s = csrs.regs[VSSTATUS];
        const u64 prev = (s & MSTATUS_SPP) ? PRIV_S : PRIV_U;
        s = (s & ~MSTATUS_SIE) | ((s & MSTATUS_SPIE) ? MSTATUS_SIE : 0);
        s |= MSTATUS_SPIE;
        s &= ~MSTATUS_SPP;
        csrs.regs[VSSTATUS] = s;
        csrs.privilege = prev;
        pc = csrs.regs[VSEPC];
        return;
    }
    if (from == PRIV_S) {
        // From HS-mode (or M-mode) SRET goes to SPP's privilege with
        // hstatus.SPV's V, and MPRV clears as on any return below M.
        u64 s = csrs.regs[MSTATUS];
        const u64 prev = (s & MSTATUS_SPP) ? PRIV_S : PRIV_U;
        s = (s & ~MSTATUS_SIE) | ((s & MSTATUS_SPIE) ? MSTATUS_SIE : 0);
        s |= MSTATUS_SPIE;
        s &= ~(MSTATUS_SPP | MSTATUS_MPRV);
        csrs.regs[MSTATUS] = s;
        const bool prevVirt = csrs.regs[HSTATUS] & HSTATUS_SPV;
        csrs.regs[HSTATUS] &= ~HSTATUS_SPV;
        csrs.privilege = prev;
        csrs.virt = prevVirt;
        pc = csrs.regs[SEPC];
        return;
    }

    u64 s = csrs.regs[MSTATUS];
    const u64 prev = (s >> MSTATUS_MPP_SHIFT) & MSTATUS_MPP_MASK;
    const bool prevVirt = (s & MSTATUS_MPV) && prev != PRIV_M;
    s = (s & ~MSTATUS_MIE) | ((s & MSTATUS_MPIE) ? MSTATUS_MIE : 0);
    s |= MSTATUS_MPIE;
    if (prev != PRIV_M) s &= ~MSTATUS_MPRV;
    s &= ~((MSTATUS_MPP_MASK << MSTATUS_MPP_SHIFT) | MSTATUS_MPV);
    csrs.regs[MSTATUS] = s;
    csrs.privilege = prev;
    csrs.virt = prevVirt;
    pc = csrs.regs[MEPC];
}

std::optional<u64> Hart::pendingInterrupt() {
    const u64 pending = csrs.mip() & csrs.regs[MIE];
    if (!pending) return std::nullopt;

    // Priority: MEI, MSI, MTI, SEI, SSI, STI, then H's SGEI, VSEI, VSSI and
    // VSTI, then Sscofpmf's LCOFI.
    constexpr u64 order[] = {11, 3, 7, 9, 1, 5, 12, 10, 2, 6, 13};
    const auto highest = [&](u64 set) -> std::optional<u64> {
        for (u64 bit : order)
            if ((set >> bit) & 1) return bit;
        return std::nullopt;
    };

    const u64 priv = csrs.privilege;
    const bool virt = csrs.virt;
    const u64 mstatus = csrs.regs[MSTATUS];
    // M-level interrupts first, then HS-level (those mideleg gives S and
    // hideleg keeps), which VS and VU cannot mask, then VS-level, which are
    // only taken in VS or VU, under vsstatus.SIE.
    const bool mEnabled = priv < PRIV_M || (mstatus & MSTATUS_MIE);
    if (mEnabled)
        if (auto bit = highest(pending & ~csrs.regs[MIDELEG])) return bit;
    const bool hsEnabled = virt || priv < PRIV_S || (priv == PRIV_S && (mstatus & MSTATUS_SIE));
    if (hsEnabled)
        if (auto bit = highest(pending & csrs.regs[MIDELEG] & ~csrs.regs[HIDELEG])) return bit;
    if (virt && (priv < PRIV_S || (csrs.regs[VSSTATUS] & MSTATUS_SIE)))
        if (auto bit = highest(pending & csrs.regs[HIDELEG])) return bit;
    return std::nullopt;
}

void Hart::step() {
    trapped = false;
    forcedVirt = hlvx = false;
    instrFetchMtag = spBaseAccess = false;
    // The mode the step runs in, as the counters' inhibit bits see it.
    const u64 priv = csrs.mode();
    memory.tickDevices(*this, ++stepCount);
    // Almost always zero, which spares the priority walk below.
    const u64 mip = csrs.mip();
    if constexpr (COMMIT_RECORDING) lastMip = mip;
    const bool interruptible = mip & csrs.regs[MIE];
    if (waiting) {
        if (!interruptible) {
            csrs.tickCounters(false, priv);
            return;
        }
        waiting = false;
        // The wake-up gets a step of its own, for a debugger that has to see
        // the PC before the instruction after the WFI runs.
        if (wakeAlone) [[unlikely]] {
            csrs.tickCounters(false, priv);
            return;
        }
    }
    if (std::optional<u64> cause; interruptible && (cause = pendingInterrupt())) {
        Exception e{*cause, 0, true};
        trapped = true;
        lastTrap = e;
        trapEntry(e);
        csrs.tickCounters(false, priv);
        return;
    }
    try {
        u64 next_pc = execute();
        regs[0] = 0;
        if (!halted)
            pc = next_pc;
        csrs.tickCounters(true, priv);
    } catch (const Exception& e) {
        trapped = true;
        lastTrap = e;
        trapEntry(e);
        csrs.tickCounters(false, priv);
    }
}

