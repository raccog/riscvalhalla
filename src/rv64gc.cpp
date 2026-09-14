#include "rv64gc.h"

#include <bit>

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

u32 MemRegion::fetch(u64 pc) const {
    if (!contains(pc, 4)) {
        throw Exception(EXCEPTION_INSTR_ACCESS, pc);
    }
    // A full instruction is 32 bits, but a compressed one sitting at the very
    // end of a region only has 16 bits behind it, so fetch what is there and
    // let the decoder decide how much of it is an instruction.
    u64 width = std::min<u64>(4, base + size - pc);
    if (width < 2) {
        throw Exception(EXCEPTION_INSTR_ACCESS, pc);
    }
    u32 instr = 0;
    for (u64 i = 0; i < width; ++i) {
        instr |= static_cast<u32>(data[pc - base + i]) << (8 * i);
    }
    return instr;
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
    if (!contains(addr, len)) {
        throwAccessFault(type, addr);
    }
    u64 value = 0;
    for (u64 i = 0; i < len; ++i) {
        value |= static_cast<u64>(data[addr - base + i]) << (8 * i);
    }
    return value;
}

void MemRegion::write(u64 addr, u64 len, u64 value, Access type) {
    if (!contains(addr, len)) {
        throwAccessFault(type, addr);
    }
    for (u64 i = 0; i < len; ++i) {
        data[addr - base + i] = static_cast<u8>(value >> (8 * i));
    }
}

u32 Memory::fetch(u64 pc) const {
    // rv64gc includes the C extension, so instructions are 16-bit aligned.
    if (pc & 1) {
        throw Exception(EXCEPTION_INSTR_MISALIGN, pc);
    }
    for (const auto &[addr, region] : regions) {
        if (region.contains(pc, 4)) {
            return region.fetch(pc);
        }
    }
    throw Exception(EXCEPTION_INSTR_ACCESS, pc);
}

u64 Memory::read(u64 addr, u64 len, Access type) const {
    for (const auto &[regionBase, region] : regions) {
        if (region.contains(addr, len)) {
            return region.read(addr, len, type);
        }
    }
    throwAccessFault(type, addr);
}

void Memory::write(u64 addr, u64 len, u64 value, Access type) {
    for (auto &[regionBase, region] : regions) {
        if (region.contains(addr, len)) {
            region.write(addr, len, value, type);
            return;
        }
    }
    throwAccessFault(type, addr);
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
            addRegion(region);
        }
    }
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

void Registers::clear() {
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

Csrs::Csrs() {
    // Unprivileged Entropy Source Extension
    // There is no entropy source behind seed, so it reports OPST=DEAD rather
    // than OPST=BIST, which would leave software polling it forever.
    implement({(3ull << 30), 0, 0xffffffff, SEED});

    // Unprivileged Counter/Timers
    // cycle and instret are read-only views of the machine counters. time has
    // no CSR behind it - mtime is a memory-mapped device - so it reads as zero.
    implement({0, 0, ~0ull, CYCLE, MCYCLE});
    implement({0, 0, ~0ull, TIME});
    implement({0, 0, ~0ull, INSTRET, MINSTRET});

    // Supervisor Trap Setup
    // sstatus is the S-mode view of mstatus (SIE, SPIE, SPP) and sie/sip are
    // the S-mode views of mie/mip (SSI, STI, SEI).
    // UXL is read-only 2 (64-bit U-mode) and is visible through sstatus too.
    implement({0, 0xC0122, 0x3000C0122, SSTATUS, MSTATUS});
    implement({0, 0x222, 0x222, SIE, MIE});
    implement({0, ~0ull, ~0ull, STVEC});
    // sail.json's scounteren_writable_bits is 0: hardwired read-only zero.
    implement({0, 0, 0xffffffff, SCOUNTEREN});
    // Supervisor Configuration
    implement({0, 0xf1, 0xf1, SENVCFG});                    // FIOM, CBIE, CBCFE, CBZE
    // Supervisor Counter Setup
    implement({0, 0xffffffff, 0xffffffff, SCOUNTINHIBIT});
    // Supervisor Trap Handling
    implement({0, ~0ull, ~0ull, SSCRATCH});
    // No C extension, so IALIGN=32: sepc[1:0] stays hardwired to 0.
    implement({0, ~0x3ull, ~0ull, SEPC});
    implement({0, ~0ull, 0x800000000000001f, SCAUSE});
    implement({0, ~0ull, ~0ull, STVAL});
    implement({0, 0x222, 0x222, SIP, MIP});
    implement({0, 0, ~0ull, SCOUNTOVF});
    // Supervisor Indirect
    implement({0, ~0ull, ~0ull, SISELECT});
    implement({0, ~0ull, ~0ull, SIREG});
    implement({0, ~0ull, ~0ull, SIREG2});
    implement({0, ~0ull, ~0ull, SIREG3});
    implement({0, ~0ull, ~0ull, SIREG4});
    implement({0, ~0ull, ~0ull, SIREG5});
    implement({0, ~0ull, ~0ull, SIREG6});
    // Supervisor Protection and Translation
    // ASID is hardwired to 0 (ASIDLEN=0): there is no TLB for an ASID to tag,
    // so only MODE and PPN are writable.
    implement({0, 0xF0000FFFFFFFFFFFull, ~0ull, SATP, std::nullopt, legalizeSatp});
    // Supervisor Timer Compare
    implement({0, ~0ull, ~0ull, STIMECMP});
    // Debug/Trace Registers
    implement({0, ~0ull, ~0ull, SCONTEXT});
    // Supervisor Resource Management Configuration
    implement({0, 0x0fff0fff, 0x0fff0fff, SRMCFG});          // RCID, MCID
    // Supervisor State Enable Registers
    implement({0, ~0ull, ~0ull, SSTATEEN0});
    implement({0, ~0ull, ~0ull, SSTATEEN1});
    implement({0, ~0ull, ~0ull, SSTATEEN2});
    implement({0, ~0ull, ~0ull, SSTATEEN3});
    // Supervisor Control Transfer Records Configuration
    implement({0, ~0ull, ~0ull, SCTRCTL});
    implement({0, ~0ull, ~0ull, SCTRSTATUS});
    implement({0, ~0ull, ~0ull, SCTRDEPTH});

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
    // TSR (22) traps SRET in S-mode. TVM (20) and TW (21) stay read-only zero:
    // there is no MMU to protect and WFI retires immediately.
    // UXL (33:32) and SXL (35:34) are read-only 2: S and U mode are both
    // 64-bit only, so they reset to 2 and are excluded from the write mask.
    implement({0xa00000000, 0x7E19AA, 0xF007E19AA, MSTATUS});
    implement({(2ull << 62), 0, ~0ull, MISA});
    implement({0, ~0ull, ~0ull, MEDELEG});
    implement({0, 0x222, ~0ull, MIDELEG});
    // Likewise mie covers both the M and S interrupt-enable bits.
    implement({0, 0xaaa, 0xaaa, MIE});
    implement({0, ~0ull, ~0ull, MTVEC});
    // sail.json's mcounteren_writable_bits is 0: hardwired read-only zero.
    implement({0, 0, 0xffffffff, MCOUNTEREN});
    // Machine Trap Handling
    implement({0, ~0ull, ~0ull, MSCRATCH});
    // No C extension, so IALIGN=32: mepc[1:0] stays hardwired to 0.
    implement({0, ~0x3ull, ~0ull, MEPC});
    implement({0, ~0ull, 0x800000000000001f, MCAUSE});
    implement({0, ~0ull, ~0ull, MTVAL});
    implement({0, 0x222, 0xaaa, MIP});
    implement({0, ~0ull, ~0ull, MTINST});
    implement({0, ~0ull, ~0ull, MTVAL2});
    // Machine Indirect
    implement({0, ~0ull, ~0ull, MISELECT});
    implement({0, ~0ull, ~0ull, MIREG});
    implement({0, ~0ull, ~0ull, MIREG2});
    implement({0, ~0ull, ~0ull, MIREG3});
    implement({0, ~0ull, ~0ull, MIREG4});
    implement({0, ~0ull, ~0ull, MIREG5});
    implement({0, ~0ull, ~0ull, MIREG6});
    // Machine Configuration
    implement({0, 0xf1, 0xf1, MENVCFG});                    // FIOM, CBIE, CBCFE, CBZE
    implement({0, 0x707, 0x707, MSECCFG});                  // MML, MMWP, RLB, USEED, SSEED, MLPE
    // Machine Memory Protection
    // One PMP entry is configured, so only the low byte of pmpcfg0 is live;
    // bits 6:5 of it are reserved, and pmpaddr0 holds address bits 55:2.
    implement({0, 0x9f, 0x9f, PMPCFG0});
    implement({0, 0x003fffffffffffff, 0x003fffffffffffff, PMPADDR0});
    // Machine State Enable Registers
    implement({0, ~0ull, ~0ull, MSTATEEN0});
    implement({0, ~0ull, ~0ull, MSTATEEN1});
    implement({0, ~0ull, ~0ull, MSTATEEN2});
    implement({0, ~0ull, ~0ull, MSTATEEN3});
    // Machine Non-Maskable Interrupt Handling
    implement({0, ~0ull, ~0ull, MNSCRATCH});
    implement({0, ~0ull, ~0ull, MNEPC});
    implement({0, ~0ull, 0x800000000000001f, MNCAUSE});
    implement({0, 0x1888, 0x1888, MNSTATUS});               // NMIE, MNPV, MNPP
    // Debug/Trace Registers
    implement({0, 0, ~0ull, TSELECT});
    implement({0, 0, ~0ull, TDATA1});
    implement({0, ~0ull, ~0ull, TDATA2});
    // Machine Counter/Timers
    implement({0, ~0ull, ~0ull, MCYCLE});
    implement({0, ~0ull, ~0ull, MINSTRET});
    // Machine Counter Setup
    implement({0, ~0ull, ~0ull, MCOUNTINHIBIT});

    reset();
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
}

u64 Csrs::read(unsigned addr) {
    // Throw exception for reading without appropriate privilege
    if (privilege < ((addr >> 8) & 0b11)) {
        throw Exception(EXCEPTION_ILLEGAL_INSTR, 0);
    }
    // cycle/time/instret/hpmcounters are visible below M only if mcounteren
    // enables the bit, and below S only if scounteren also enables it.
    if ((addr & ~0x1fu) == 0xc00) {
        u64 bit = 1ull << (addr & 0x1f);
        if (privilege < PRIV_M && !(regs[MCOUNTEREN] & bit)) {
            throw Exception(EXCEPTION_ILLEGAL_INSTR, 0);
        }
        if (privilege < PRIV_S && !(regs[SCOUNTEREN] & bit)) {
            throw Exception(EXCEPTION_ILLEGAL_INSTR, 0);
        }
    }
    // TVM traps satp access from S-mode, not the rest of the S-mode CSRs.
    if (addr == SATP && privilege == PRIV_S && ((regs[MSTATUS] >> 20) & 1) == 1) {
        throw Exception(EXCEPTION_ILLEGAL_INSTR, 0);
    }
    // Throw exception for accessing debug registers
    if ((addr & 0xff0) == 0x7b0) {
        throw Exception(EXCEPTION_ILLEGAL_INSTR, 0);
    }
    // Throw exception if not implemented
    if (!implemented.test(addr)) {
        throw Exception(EXCEPTION_ILLEGAL_INSTR, 0);
    }
    const CsrEntry &entry = table[addr];
    addr = entry.alias ? *entry.alias : addr;
    return regs[addr] & entry.readMask;
}

void Csrs::write(unsigned addr, u64 value) {
    // Throw exception for writing to read-only CSRs
    if ((addr >> 10) == 0b11) {
        throw Exception(EXCEPTION_ILLEGAL_INSTR, 0);
    }
    // Throw exception for writing without appropriate privilege
    if (privilege < ((addr >> 8) & 0b11)) {
        throw Exception(EXCEPTION_ILLEGAL_INSTR, 0);
    }
    // TVM traps satp access from S-mode, not the rest of the S-mode CSRs.
    if (addr == SATP && privilege == PRIV_S && ((regs[MSTATUS] >> 20) & 1) == 1) {
        throw Exception(EXCEPTION_ILLEGAL_INSTR, 0);
    }
    // Throw exception for accessing debug registers
    if ((addr & 0xff0) == 0x7b0) {
        throw Exception(EXCEPTION_ILLEGAL_INSTR, 0);
    }
    // Throw exception if not implemented
    if (!implemented.test(addr)) {
        throw Exception(EXCEPTION_ILLEGAL_INSTR, 0);
    }
    const CsrEntry &entry = table[addr];
    addr = entry.alias ? *entry.alias : addr;
    u64 old = regs[addr];
    // A legalizer sees the raw written value and the register it is replacing,
    // so a WARL field whose illegal values reject the whole write can return
    // `old` unchanged. The write mask still applies to whatever it returns.
    if (entry.legalize) value = entry.legalize(old, value);
    regs[addr] = (value & entry.writeMask) | (old & ~entry.writeMask);
    if (addr == MINSTRET) instretWritten = true;
}

void Csrs::bitset(unsigned addr, u64 mask) {
    write(addr, read(addr) | mask);
}

void Csrs::bitclear(unsigned addr, u64 mask) {
    write(addr, read(addr) & ~mask);
}

void Csrs::tickCounters(bool instructionRetired) {
    if (!(regs[MCOUNTINHIBIT] & 0x1)) regs[MCYCLE]++;
    // A direct write to minstret suppresses the automatic increment for the
    // instruction that wrote it, so the value written -- not written-plus-
    // one -- is what a subsequent read sees.
    if (instructionRetired && !instretWritten && !(regs[MCOUNTINHIBIT] & 0x4))
        regs[MINSTRET]++;
    instretWritten = false;
    // time tracks a real-time clock rather than the retired-instruction
    // counters, so mcountinhibit (which only has CY and IR bits) never
    // gates it.
    regs[TIME]++;
}

Hart::Hart() : pc{0} {}

void Hart::loadElf(const Elf &elf) {
    memory.loadElf(elf);
}

void Hart::reset(u64 entry) {
    pc = entry;
    halted = false;
    trapped = false;
    regs.clear();
    csrs.reset();

    reserveValid = false;
    reserveAddr = 0;
    reserveSize = 0;
}

Instr Hart::decode() {
    u32 raw = fetchInstr(pc);
    return Instr{raw};
}

u64 Hart::execute() {
    Instr instr = decode();
    u64 next_pc = pc + 4;
    switch (instr.opcode()) {
    case OPCODE_JAL:
        if (((pc + instr.immJ()) & 3) != 0) {
            throw Exception(EXCEPTION_INSTR_MISALIGN, pc + instr.immJ());
        }
        regs[instr.rd()] = pc + 4;
        next_pc = pc + instr.immJ();
        break;
    case OPCODE_JALR: {
        // JALR clears bit 0 of the target, but not bit 1: misa.C is hardwired
        // off, so IALIGN is 32 and a target that is 2 mod 4 still traps. The
        // exception is reported on the jalr itself, so rd must stay untouched.
        u64 target = (regs[instr.rs1()] + instr.immI()) & ~1ull;
        if ((target & 3) != 0) {
            throw Exception(EXCEPTION_INSTR_MISALIGN, target);
        }
        regs[instr.rd()] = pc + 4;
        next_pc = target;
        break;
    }
    case OPCODE_LUI:
        regs[instr.rd()] = instr.immU();
        break;
    case OPCODE_AUIPC:
        regs[instr.rd()] = pc + instr.immU();
        break;
    case OPCODE_LOAD:
        switch (instr.funct3()) {
        case FUNCT3_LB:
            regs[instr.rd()] = sext<8>(load(regs[instr.rs1()] + instr.immI(), 1));
            break;
        case FUNCT3_LH:
            regs[instr.rd()] = sext<16>(load(regs[instr.rs1()] + instr.immI(), 2));
            break;
        case FUNCT3_LW:
            regs[instr.rd()] = sext<32>(load(regs[instr.rs1()] + instr.immI(), 4));
            break;
        case FUNCT3_LD:
            regs[instr.rd()] = load(regs[instr.rs1()] + instr.immI(), 8);
            break;
        case FUNCT3_LBU:
            regs[instr.rd()] = load(regs[instr.rs1()] + instr.immI(), 1);
            break;
        case FUNCT3_LHU:
            regs[instr.rd()] = load(regs[instr.rs1()] + instr.immI(), 2);
            break;
        case FUNCT3_LWU:
            regs[instr.rd()] = load(regs[instr.rs1()] + instr.immI(), 4);
            break;
        default:
            throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.raw);
        }
        break;
    case OPCODE_STORE:
        switch (instr.funct3()) {
        case FUNCT3_SB:
            store(regs[instr.rs1()] + instr.immS(), 1, regs[instr.rs2()] & 0xff);
            break;
        case FUNCT3_SH:
            store(regs[instr.rs1()] + instr.immS(), 2, regs[instr.rs2()] & 0xffff);
            break;
        case FUNCT3_SW:
            store(regs[instr.rs1()] + instr.immS(), 4, 
                    regs[instr.rs2()] & 0xffffffff);
            break;
        case FUNCT3_SD:
            store(regs[instr.rs1()] + instr.immS(), 8, regs[instr.rs2()]);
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
                regs[instr.rd()] = regs[instr.rs1()] + regs[instr.rs2()];
                break;
            case FUNCT3_SLL:
                regs[instr.rd()] = regs[instr.rs1()] << regs[instr.rs2()];
                break;
            case FUNCT3_SLT:
                regs[instr.rd()] = (static_cast<i64>(regs[instr.rs1()])
                        < static_cast<i64>(regs[instr.rs2()])) ? 1 : 0;
                break;
            case FUNCT3_SLTU:
                regs[instr.rd()] = (regs[instr.rs1()] < regs[instr.rs2()]) ? 1 : 0;
                break;
            case FUNCT3_XOR:
                regs[instr.rd()] = regs[instr.rs1()] ^ regs[instr.rs2()];
                break;
            case FUNCT3_OR:
                regs[instr.rd()] = regs[instr.rs1()] | regs[instr.rs2()];
                break;
            case FUNCT3_AND:
                regs[instr.rd()] = regs[instr.rs1()] & regs[instr.rs2()];
                break;
            case FUNCT3_SRL:
                regs[instr.rd()] = regs[instr.rs1()] >> regs[instr.rs2()];
                break;
            default:
                throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.raw);
            }
            break;
        case FUNCT7_OP_ALT:
            switch (instr.funct3()) {
            case FUNCT3_SUB:
                regs[instr.rd()] = regs[instr.rs1()] - regs[instr.rs2()];
                break;
            case FUNCT3_SRA:
                regs[instr.rd()] = static_cast<i64>(regs[instr.rs1()]) 
                    >> regs[instr.rs2()];
                break;
            case FUNCT3_ANDN:
                regs[instr.rd()] = regs[instr.rs1()] & ~regs[instr.rs2()];
                break;
            case FUNCT3_ORN:
                regs[instr.rd()] = regs[instr.rs1()] | ~regs[instr.rs2()];
                break;
            case FUNCT3_XNOR:
                regs[instr.rd()] = ~(regs[instr.rs1()] ^ regs[instr.rs2()]);
                break;
            default:
                throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.raw);
            }
            break;
        case FUNCT7_SHADD:
            switch (instr.funct3()) {
            case FUNCT3_SH1ADD:
                regs[instr.rd()] = regs[instr.rs2()] + (regs[instr.rs1()] << 1);
                break;
            case FUNCT3_SH2ADD:
                regs[instr.rd()] = regs[instr.rs2()] + (regs[instr.rs1()] << 2);
                break;
            case FUNCT3_SH3ADD:
                regs[instr.rd()] = regs[instr.rs2()] + (regs[instr.rs1()] << 3);
                break;
            default:
                throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.raw);
            }
            break;
        case FUNCT7_MULDIV:
            switch (instr.funct3()) {
            case FUNCT3_MUL:
                regs[instr.rd()] = regs[instr.rs1()] * regs[instr.rs2()];
                break;
            case FUNCT3_MULH: {
                __int128 product =
                    static_cast<__int128>(static_cast<i64>(regs[instr.rs1()]))
                    * static_cast<__int128>(static_cast<i64>(regs[instr.rs2()]));
                regs[instr.rd()] = static_cast<u64>(product >> 64);
                break;
            }
            case FUNCT3_MULHSU: {
                __int128 product =
                    static_cast<__int128>(static_cast<i64>(regs[instr.rs1()]))
                    * static_cast<__int128>(regs[instr.rs2()]);
                regs[instr.rd()] = static_cast<u64>(product >> 64);
                break;
                                }
            case FUNCT3_MULHU: {
                __int128 product =
                    static_cast<__int128>(regs[instr.rs1()])
                    * static_cast<__int128>(regs[instr.rs2()]);
                regs[instr.rd()] = static_cast<u64>(product >> 64);
                break;
                               }
            case FUNCT3_DIV:
                if (regs[instr.rs2()] == 0) {
                    regs[instr.rd()] = static_cast<u64>(-1);
                    break;
                }
                if (regs[instr.rs1()] == (1ull << 63) 
                        && static_cast<i64>(regs[instr.rs2()]) == -1) {
                    regs[instr.rd()] = regs[instr.rs1()];
                    break;
                }
                regs[instr.rd()] = static_cast<i64>(regs[instr.rs1()])
                    / static_cast<i64>(regs[instr.rs2()]);
                break;
            case FUNCT3_DIVU:
                if (regs[instr.rs2()] == 0) {
                    regs[instr.rd()] = ~0ull;
                    break;
                }
                regs[instr.rd()] = regs[instr.rs1()] / regs[instr.rs2()];
                break;
            case FUNCT3_REM:
                if (regs[instr.rs2()] == 0) {
                    regs[instr.rd()] = regs[instr.rs1()];
                    break;
                }
                if (regs[instr.rs1()] == (1ull << 63) 
                        && static_cast<i64>(regs[instr.rs2()]) == -1) {
                    regs[instr.rd()] = 0;
                    break;
                }
                regs[instr.rd()] = static_cast<i64>(regs[instr.rs1()])
                    % static_cast<i64>(regs[instr.rs2()]);
                break;
            case FUNCT3_REMU:
                if (regs[instr.rs2()] == 0) {
                    regs[instr.rd()] = regs[instr.rs1()];
                    break;
                }
                regs[instr.rd()] = regs[instr.rs1()] % regs[instr.rs2()];
                break;
            default:
                throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.raw);
            }
            break;
        case FUNCT7_MIN_MAX:
            switch (instr.funct3()) {
            case FUNCT3_MAX:
                regs[instr.rd()] = static_cast<i64>(regs[instr.rs1()]) > static_cast<i64>(regs[instr.rs2()])
                    ? regs[instr.rs1()] : regs[instr.rs2()];
                break;
            case FUNCT3_MAXU:
                regs[instr.rd()] = regs[instr.rs1()] > regs[instr.rs2()] ? regs[instr.rs1()] : regs[instr.rs2()];
                break;
            case FUNCT3_MIN:
                regs[instr.rd()] = static_cast<i64>(regs[instr.rs1()]) < static_cast<i64>(regs[instr.rs2()])
                    ? regs[instr.rs1()] : regs[instr.rs2()];
                break;
            case FUNCT3_MINU:
                regs[instr.rd()] = regs[instr.rs1()] < regs[instr.rs2()] ? regs[instr.rs1()] : regs[instr.rs2()];
                break;
            default:
                throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.raw);
            }
            break;
        case FUNCT7_ROTATE:
            switch (instr.funct3()) {
            case FUNCT3_ROL: {
                u32 shamt = regs[instr.rs2()] & 0x3f;
                u64 rs1 = regs[instr.rs1()];
                regs[instr.rd()] = (rs1 << shamt) | (rs1 >> (64 - shamt));
                break;
            }
            case FUNCT3_ROR: {
                u32 shamt = regs[instr.rs2()] & 0x3f;
                u64 rs1 = regs[instr.rs1()];
                regs[instr.rd()] = (rs1 >> shamt) | (rs1 << (64 - shamt));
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
    case OPCODE_OP_IMM:
        switch (instr.funct3()) {
        case FUNCT3_ADDI:
            regs[instr.rd()] = regs[instr.rs1()] + instr.immI();
            break;
        case FUNCT3_ORI:
            regs[instr.rd()] = regs[instr.rs1()] | instr.immI();
            break;
        case FUNCT3_XORI:
            regs[instr.rd()] = regs[instr.rs1()] ^ instr.immI();
            break;
        case FUNCT3_ANDI:
            regs[instr.rd()] = regs[instr.rs1()] & instr.immI();
            break;
        case FUNCT3_SLTI:
            regs[instr.rd()] = (static_cast<i64>(regs[instr.rs1()])
                    < instr.immI()) ? 1 : 0;
            break;
        case FUNCT3_SLTIU:
            regs[instr.rd()] = (regs[instr.rs1()]
                    < static_cast<u64>(instr.immI())) ? 1 : 0;
            break;
        case FUNCT3_SLLI: {
            switch (instr.funct6()) {
            case FUNCT6_SLLI: {
                u64 shift = instr.shamt();
                regs[instr.rd()] = regs[instr.rs1()] << shift;
                break;
            }
            default:
                switch (instr.func12()) {
                case FUNCT12_CLZ:
                    regs[instr.rd()] = std::countl_zero(regs[instr.rs1()]);
                    break;
                case FUNCT12_CTZ:
                    regs[instr.rd()] = std::countr_zero(regs[instr.rs1()]);
                    break;
                case FUNCT12_CPOP:
                    regs[instr.rd()] = std::popcount(regs[instr.rs1()]);
                    break;
                case FUNCT12_SEXT_B:
                    regs[instr.rd()] = sext<8>(regs[instr.rs1()] & 0xff);
                    break;
                case FUNCT12_SEXT_H:
                    regs[instr.rd()] = sext<16>(regs[instr.rs1()] & 0xffff);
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
                regs[instr.rd()] = regs[instr.rs1()] >> instr.shamt();
                break;
            case FUNCT6_SRAI:
                regs[instr.rd()] = static_cast<i64>(regs[instr.rs1()]) >> instr.shamt();
                break;
            case FUNCT6_RORI:
                regs[instr.rd()] = (regs[instr.rs1()] >> instr.shamt()) | (regs[instr.rs1()] << (64 - instr.shamt()));
                break;
            default:
                switch (instr.func12()) {
                case FUNCT12_ORC_B: {
                    u64 result = 0;
                    for (int i = 0; i < 8; ++i) {
                        if ((regs[instr.rs1()] >> (i * 8)) & 0xff) {
                            result |= 0xffull << (i * 8);
                        }
                    }
                    regs[instr.rd()] = result;
                    break;
                }
                case FUNCT12_REV8: {
                    u64 result = 0;
                    for (int i = 0; i < 8; ++i) {
                        result |= ((regs[instr.rs1()] >> (i * 8)) & 0xff) << ((7 - i) * 8);
                    }
                    regs[instr.rd()] = result;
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
            regs[instr.rd()] = sext<32>(regs[instr.rs1()] + instr.immI());
            break;
        case FUNCT3_SLLI:
            switch (instr.funct6()) {
            case FUNCT6_SLLIW:
                if (instr.shamt() >= 32) {
                    throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.raw);
                }
                regs[instr.rd()] = sext<32>(regs[instr.rs1()] << instr.immI());
                break;
            case FUNCT6_SLLI_UW:
                regs[instr.rd()] = static_cast<u64>(static_cast<u32>(regs[instr.rs1()])) << instr.shamt();
                break;
            default:
                switch (instr.func12()) {
                case FUNCT12_CLZ:
                    regs[instr.rd()] = std::countl_zero(static_cast<u32>(regs[instr.rs1()]));
                    break;
                case FUNCT12_CTZ:
                    regs[instr.rd()] = std::countr_zero(static_cast<u32>(regs[instr.rs1()]));
                    break;
                case FUNCT12_CPOP:
                    regs[instr.rd()] = std::popcount(static_cast<u32>(regs[instr.rs1()]));
                    break;
                default:
                    throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.raw);
                }
                break;
            }
            break;
        case FUNCT3_SRLIW_SRAIW:
            switch (instr.funct7()) {
            case FUNCT7_SRLI:
                regs[instr.rd()] = sext<32>(static_cast<u32>(regs[instr.rs1()])
                   >> instr.immI());
                break;
            case FUNCT7_SRAI:
                regs[instr.rd()] = sext<32>(static_cast<i32>(regs[instr.rs1()])
                       >> instr.immI());
                break;
            case FUNCT7_ROTATE:
                regs[instr.rd()] = sext<32>((static_cast<u32>(regs[instr.rs1()]) >> instr.shamt())
                    | (static_cast<u32>(regs[instr.rs1()]) << (32 - instr.shamt())));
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
                regs[instr.rd()] = sext<32>(regs[instr.rs1()] + regs[instr.rs2()]);
                break;
            case FUNCT3_SLL:
                regs[instr.rd()] = sext<32>(static_cast<u32>(regs[instr.rs1()])
                        << regs[instr.rs2()]);
                break;
            case FUNCT3_SRL:
                    regs[instr.rd()] = sext<32>(static_cast<u32>(regs[instr.rs1()])
                            >> regs[instr.rs2()]);
                    break;
            default:
                throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.raw);
            }
            break;
        case FUNCT7_OP_ALT:
            switch (instr.funct3()) {
            case FUNCT3_SUB:
                regs[instr.rd()] = sext<32>(regs[instr.rs1()] - regs[instr.rs2()]);
                break;
            case FUNCT3_SRA:
                regs[instr.rd()] = sext<32>(static_cast<i32>(regs[instr.rs1()])
                       >> regs[instr.rs2()]);
                break;
            default:
                throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.raw);
            }
            break;
        case FUNCT7_ADD_UW:
            switch (instr.funct3()) {
            case FUNCT3_ADD_UW:
                regs[instr.rd()] = static_cast<u32>(regs[instr.rs1()]) + regs[instr.rs2()];
                break;
            case FUNCT3_ZEXT_H:
                if (instr.rs2() != 0) {
                    throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.raw);
                }
                regs[instr.rd()] = static_cast<u16>(regs[instr.rs1()]);
                break;
            default:
                throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.raw);
            }
            break;
        case FUNCT7_SHADD:
            switch (instr.funct3()) {
            case FUNCT3_SH1ADD:
                regs[instr.rd()] = regs[instr.rs2()] + (static_cast<u64>(static_cast<u32>(regs[instr.rs1()])) << 1);
                break;
            case FUNCT3_SH2ADD:
                regs[instr.rd()] = regs[instr.rs2()] + (static_cast<u64>(static_cast<u32>(regs[instr.rs1()])) << 2);
                break;
            case FUNCT3_SH3ADD:
                regs[instr.rd()] = regs[instr.rs2()] + (static_cast<u64>(static_cast<u32>(regs[instr.rs1()])) << 3);
                break;
            default:
                throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.raw);
            }
            break;
        case FUNCT7_MULDIV:
            switch (instr.funct3()) {
            case FUNCT3_MULW:
                regs[instr.rd()] = sext<32>(static_cast<u32>(regs[instr.rs1()])
                        * static_cast<u32>(regs[instr.rs2()]));
                break;
            case FUNCT3_DIVW:
                if (static_cast<i32>(regs[instr.rs2()]) == 0) {
                    regs[instr.rd()] = 0xffffffffffffffff;
                    break;
                }
                if (regs[instr.rs1()] == (1ull << 31) 
                        && static_cast<i32>(regs[instr.rs2()]) == -1) {
                    regs[instr.rd()] = static_cast<i32>(regs[instr.rs2()]);
                    break;
                }
                regs[instr.rd()] = static_cast<i32>(regs[instr.rs1()])
                    / static_cast<i32>(regs[instr.rs2()]);
                break;
            case FUNCT3_DIVUW:
                if (static_cast<u32>(regs[instr.rs2()]) == 0) {
                    regs[instr.rd()] = ~0ull;
                    break;
                }
                regs[instr.rd()] = sext<32>(static_cast<u32>(regs[instr.rs1()])
                    / static_cast<u32>(regs[instr.rs2()]));
                break;
            case FUNCT3_REMW:
                if (regs[instr.rs2()] == 0) {
                    regs[instr.rd()] = sext<32>(regs[instr.rs1()]);
                    break;
                }
                if (regs[instr.rs1()] == (1ull << 63) 
                        && static_cast<i32>(regs[instr.rs2()]) == -1) {
                    regs[instr.rd()] = 0;
                    break;
                }
                regs[instr.rd()] = sext<32>(static_cast<i32>(regs[instr.rs1()])
                    % static_cast<i32>(regs[instr.rs2()]));
                break;
            case FUNCT3_REMUW:
                if (regs[instr.rs2()] == 0) {
                    regs[instr.rd()] = sext<32>(regs[instr.rs1()]);
                    break;
                }
                regs[instr.rd()] = sext<32>(static_cast<u32>(regs[instr.rs1()]) % static_cast<u32>(regs[instr.rs2()]));
                break;
            default:
                throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.raw);
            }
            break;
        case FUNCT7_ROTATE:
            switch (instr.funct3()) {
            case FUNCT3_ROL: {
                u32 shamt = regs[instr.rs2()] & 0x1f;
                u32 rs1 = static_cast<u32>(regs[instr.rs1()]);
                regs[instr.rd()] = sext<32>((rs1 << shamt) | (rs1 >> (32 - shamt)));
                break;
            }
            case FUNCT3_ROR: {
                u32 shamt = regs[instr.rs2()] & 0x1f;
                u32 rs1 = static_cast<u32>(regs[instr.rs1()]);
                regs[instr.rd()] = sext<32>((rs1 >> shamt) | (rs1 << (32 - shamt)));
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
            if (regs[instr.rs1()] != regs[instr.rs2()]) {
                if (((pc + instr.immB()) & 3) != 0) {
                    throw Exception(EXCEPTION_INSTR_MISALIGN, pc + instr.immB());
                }
                next_pc = pc + instr.immB();
            }
            break;
        case FUNCT3_BEQ:
            if (regs[instr.rs1()] == regs[instr.rs2()]) {
                if (((pc + instr.immB()) & 3) != 0) {
                    throw Exception(EXCEPTION_INSTR_MISALIGN, pc + instr.immB());
                }
                next_pc = pc + instr.immB();
            }
            break;
        case FUNCT3_BLT:
            if (static_cast<i64>(regs[instr.rs1()])
                    < static_cast<i64>(regs[instr.rs2()])) {
                if (((pc + instr.immB()) & 3) != 0) {
                    throw Exception(EXCEPTION_INSTR_MISALIGN, pc + instr.immB());
                }
                next_pc = pc + instr.immB();
            }
            break;
        case FUNCT3_BGE:
            if (static_cast<i64>(regs[instr.rs1()])
                    >= static_cast<i64>(regs[instr.rs2()])) {
                if (((pc + instr.immB()) & 3) != 0) {
                    throw Exception(EXCEPTION_INSTR_MISALIGN, pc + instr.immB());
                }
                next_pc = pc + instr.immB();
            }
            break;
        case FUNCT3_BLTU:
            if (regs[instr.rs1()] < regs[instr.rs2()]) {
                if (((pc + instr.immB()) & 3) != 0) {
                    throw Exception(EXCEPTION_INSTR_MISALIGN, pc + instr.immB());
                }
                next_pc = pc + instr.immB();
            }
            break;
        case FUNCT3_BGEU:
            if (regs[instr.rs1()] >= regs[instr.rs2()]) {
                if (((pc + instr.immB()) & 3) != 0) {
                    throw Exception(EXCEPTION_INSTR_MISALIGN, pc + instr.immB());
                }
                next_pc = pc + instr.immB();
            }
            break;
        default:
            throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.raw);
        }
        break;
    case OPCODE_AMO:
        // MISALIGNED_AMO is false, so a read-modify-write AMO traps rather
        // than splitting the access, and LRSC_MISALIGNED_BEHAVIOR makes SC
        // trap whether or not its reservation is still live. LR is excluded:
        // it reports a load-misaligned cause, and it has to reject its
        // reserved rs2!=0 encoding first, since an illegal instruction
        // outranks an address-misaligned one.
        if (instr.funct5() != FUNCT5_LR) {
            if ((instr.funct3() == FUNCT3_AMO_32 && regs[instr.rs1()] % 4 != 0)
                    || (instr.funct3() == FUNCT3_AMO_64 && regs[instr.rs1()] % 8 != 0)) {
                throw Exception(EXCEPTION_STORE_MISALIGN, regs[instr.rs1()]);
            }
        }
        switch (instr.funct5()) {
        case FUNCT5_LR:
            if (instr.rs2() != 0) {
                throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.raw);
            }
            switch (instr.funct3()) {
            case FUNCT3_AMO_32:
                if (regs[instr.rs1()] % 4 != 0) {
                    throw Exception(EXCEPTION_LOAD_MISALIGN, regs[instr.rs1()]);
                }
                reserveSize = 4;
                reserveAddr = regs[instr.rs1()];
                reserveValid = true;
                regs[instr.rd()] = sext<32>(load(regs[instr.rs1()], reserveSize));
                break;
            case FUNCT3_AMO_64:
                if (regs[instr.rs1()] % 8 != 0) {
                    throw Exception(EXCEPTION_LOAD_MISALIGN, regs[instr.rs1()]);
                }
                reserveSize = 8;
                reserveAddr = regs[instr.rs1()];
                reserveValid = true;
                regs[instr.rd()] = load(regs[instr.rs1()], reserveSize);
                break;
            default:
                throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.raw);
            }
            break;
        case FUNCT5_SC:
            switch (instr.funct3()) {
            case FUNCT3_AMO_32:
                if (reserveValid && reserveSize == 4 && reserveAddr == regs[instr.rs1()]) {
                    if (reserveAddr % reserveSize != 0) {
                        throw Exception(EXCEPTION_STORE_MISALIGN, regs[instr.rs1()]);
                    }
                    store(regs[instr.rs1()], 4, regs[instr.rs2()]);
                    regs[instr.rd()] = 0;
                } else {
                    regs[instr.rd()] = 1;
                }
                break;
            case FUNCT3_AMO_64:
                if (reserveValid && reserveSize == 8 && reserveAddr == regs[instr.rs1()]) {
                    if (reserveAddr % reserveSize != 0) {
                        throw Exception(EXCEPTION_STORE_MISALIGN, regs[instr.rs1()]);
                    }
                    store(regs[instr.rs1()], 8, regs[instr.rs2()]);
                    regs[instr.rd()] = 0;
                } else {
                    regs[instr.rd()] = 1;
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
                u64 tmp = sext<32>(load(regs[instr.rs1()], 4, Access::Store));
                store(regs[instr.rs1()], 4, tmp + static_cast<u32>(regs[instr.rs2()]));
                regs[instr.rd()] = tmp;
                break;
            }
            case FUNCT3_AMO_64: {
                u64 tmp = load(regs[instr.rs1()], 8, Access::Store);
                store(regs[instr.rs1()], 8, tmp + regs[instr.rs2()]);
                regs[instr.rd()] = tmp;
                break;
            }
            default:
                throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.raw);
            }
            break;
        case FUNCT5_SWAP:
            switch(instr.funct3()) {
            case FUNCT3_AMO_32: {
                u64 tmp = sext<32>(load(regs[instr.rs1()], 4, Access::Store));
                store(regs[instr.rs1()], 4, static_cast<u32>(regs[instr.rs2()]));
                regs[instr.rd()] = tmp;
                break;
            }
            case FUNCT3_AMO_64: {
                u64 tmp = load(regs[instr.rs1()], 8, Access::Store);
                store(regs[instr.rs1()], 8, regs[instr.rs2()]);
                regs[instr.rd()] = tmp;
                break;
            }
            default:
                throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.raw);
            }
            break;
        case FUNCT5_AND:
            switch(instr.funct3()) {
            case FUNCT3_AMO_32: {
                u64 tmp = sext<32>(load(regs[instr.rs1()], 4, Access::Store));
                store(regs[instr.rs1()], 4, tmp & static_cast<u32>(regs[instr.rs2()]));
                regs[instr.rd()] = tmp;
                break;
            }
            case FUNCT3_AMO_64: {
                u64 tmp = load(regs[instr.rs1()], 8, Access::Store);
                store(regs[instr.rs1()], 8, tmp & regs[instr.rs2()]);
                regs[instr.rd()] = tmp;
                break;
            }
            default:
                throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.raw);
            }
            break;
        case FUNCT5_XOR:
            switch(instr.funct3()) {
            case FUNCT3_AMO_32: {
                u64 tmp = sext<32>(load(regs[instr.rs1()], 4, Access::Store));
                store(regs[instr.rs1()], 4, tmp ^ static_cast<u32>(regs[instr.rs2()]));
                regs[instr.rd()] = tmp;
                break;
            }
            case FUNCT3_AMO_64: {
                u64 tmp = load(regs[instr.rs1()], 8, Access::Store);
                store(regs[instr.rs1()], 8, tmp ^ regs[instr.rs2()]);
                regs[instr.rd()] = tmp;
                break;
            }
            default:
                throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.raw);
            }
            break;
        case FUNCT5_OR:
            switch(instr.funct3()) {
            case FUNCT3_AMO_32: {
                u64 tmp = sext<32>(load(regs[instr.rs1()], 4, Access::Store));
                store(regs[instr.rs1()], 4, tmp | static_cast<u32>(regs[instr.rs2()]));
                regs[instr.rd()] = tmp;
                break;
            }
            case FUNCT3_AMO_64: {
                u64 tmp = load(regs[instr.rs1()], 8, Access::Store);
                store(regs[instr.rs1()], 8, tmp | regs[instr.rs2()]);
                regs[instr.rd()] = tmp;
                break;
            }
            default:
                throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.raw);
            }
            break;
        case FUNCT5_MAX:
            switch(instr.funct3()) {
            case FUNCT3_AMO_32: {
                u64 tmp = sext<32>(load(regs[instr.rs1()], 4, Access::Store));
                store(regs[instr.rs1()], 4, static_cast<i32>(tmp) > static_cast<i32>(regs[instr.rs2()])
                    ? tmp : regs[instr.rs2()]);
                regs[instr.rd()] = tmp;
                break;
            }
            case FUNCT3_AMO_64: {
                u64 tmp = load(regs[instr.rs1()], 8, Access::Store);
                store(regs[instr.rs1()], 8, static_cast<i64>(tmp) > static_cast<i64>(regs[instr.rs2()])
                    ? tmp : regs[instr.rs2()]);
                regs[instr.rd()] = tmp;
                break;
            }
            default:
                throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.raw);
            }
            break;
        case FUNCT5_MIN:
            switch(instr.funct3()) {
            case FUNCT3_AMO_32: {
                u64 tmp = sext<32>(load(regs[instr.rs1()], 4, Access::Store));
                store(regs[instr.rs1()], 4, static_cast<i32>(tmp) < static_cast<i32>(regs[instr.rs2()])
                    ? tmp : regs[instr.rs2()]);
                regs[instr.rd()] = tmp;
                break;
            }
            case FUNCT3_AMO_64: {
                u64 tmp = load(regs[instr.rs1()], 8, Access::Store);
                store(regs[instr.rs1()], 8, static_cast<i64>(tmp) < static_cast<i64>(regs[instr.rs2()])
                    ? tmp : regs[instr.rs2()]);
                regs[instr.rd()] = tmp;
                break;
            }
            default:
                throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.raw);
            }
            break;
        case FUNCT5_MAXU:
            switch(instr.funct3()) {
            case FUNCT3_AMO_32: {
                u64 tmp = sext<32>(load(regs[instr.rs1()], 4, Access::Store));
                store(regs[instr.rs1()], 4, static_cast<u32>(tmp) > static_cast<u32>(regs[instr.rs2()])
                    ? tmp : regs[instr.rs2()]);
                regs[instr.rd()] = tmp;
                break;
            }
            case FUNCT3_AMO_64: {
                u64 tmp = load(regs[instr.rs1()], 8, Access::Store);
                store(regs[instr.rs1()], 8, tmp > regs[instr.rs2()]
                    ? tmp : regs[instr.rs2()]);
                regs[instr.rd()] = tmp;
                break;
            }
            default:
                throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.raw);
            }
            break;
        case FUNCT5_MINU:
            switch(instr.funct3()) {
            case FUNCT3_AMO_32: {
                u64 tmp = sext<32>(load(regs[instr.rs1()], 4, Access::Store));
                store(regs[instr.rs1()], 4, static_cast<u32>(tmp) < static_cast<u32>(regs[instr.rs2()])
                    ? tmp : regs[instr.rs2()]);
                regs[instr.rd()] = tmp;
                break;
            }
            case FUNCT3_AMO_64: {
                u64 tmp = load(regs[instr.rs1()], 8, Access::Store);
                store(regs[instr.rs1()], 8, tmp < regs[instr.rs2()]
                    ? tmp : regs[instr.rs2()]);
                regs[instr.rd()] = tmp;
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
    case OPCODE_SYSTEM:
        switch (instr.funct3()) {
        case 0b000:
            switch (instr.func12()) {
            case FUNCT12_ECALL: {
                if (csrs.privilege == PRIV_M) {
                    throw Exception(EXCEPTION_M_ECALL, 0);
                } else if (csrs.privilege == PRIV_S) {
                    throw Exception(EXCEPTION_S_ECALL, 0);
                } else if (csrs.privilege == PRIV_U) {
                    throw Exception(EXCEPTION_U_ECALL, 0);
                }
                throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.raw);
                break;
            }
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
                // mstatus.TSR keeps S-mode from returning on its own, so that
                // M-mode software can step in on every sret.
                if (csrs.privilege < PRIV_S
                        || (csrs.privilege == PRIV_S
                            && ((csrs.regs[MSTATUS] >> 22) & 1))) {
                    throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.raw);
                }
                trapExit(PRIV_S);
                next_pc = pc;
                break;
            case FUNCT12_WFI:
                break;
            default:
                // SFENCE.VMA, SINVAL.VMA, SFENCE.W.INVAL and SFENCE.INVAL.IR
                // are all S-mode-or-higher: illegal in U-mode outright. TVM
                // only traps supervisor MMU management proper (SFENCE.VMA
                // and SINVAL.VMA), not the ordering fences: SFENCE.W.INVAL
                // and SFENCE.INVAL.IR stay legal in S-mode regardless of TVM.
                switch (instr.funct7()) {
                case FUNCT7_SFENCE_VMA:
                case FUNCT7_SINVAL_VMA:
                    if (csrs.privilege == PRIV_U
                            || (csrs.privilege == PRIV_S && ((csrs.regs[MSTATUS] >> 20) & 1) == 1)) {
                        throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.raw);
                    }
                    break;
                case FUNCT7_SFENCE_W_INVAL_IR:
                    if (csrs.privilege == PRIV_U) {
                        throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.raw);
                    }
                    break;
                default:
                    throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.raw);
                }
                break;
            }
            break;
        case FUNCT3_CSRRW: {
            try {
                u64 old = (instr.rd() != 0) ? csrs.read(instr.func12()) : 0;
                csrs.write(instr.func12(), regs[instr.rs1()]);
                if (instr.rd() != 0)
                    regs[instr.rd()] = old;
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
                    csrs.bitset(instr.func12(), regs[instr.rs1()]);
                regs[instr.rd()] = old;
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
                    csrs.bitclear(instr.func12(), regs[instr.rs1()]);
                regs[instr.rd()] = old;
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
                    regs[instr.rd()] = old;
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
                regs[instr.rd()] = old;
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
                regs[instr.rd()] = old;
                break;
            } catch (Exception &e) {
                e.val = instr.raw;
                throw e;
            }
        }
        default:
            throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.raw);
        }
        break;
    case OPCODE_MISC_MEM:
        // Fence instructions do nothing yet.
        // But they do not throw illegal instruction exceptions
        break;
    default:
        throw Exception(EXCEPTION_ILLEGAL_INSTR, instr.raw);
    }
    return next_pc;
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

u64 Hart::translate(u64 vaddr, Access type) {
    // MPRV redirects load/store (never fetch) through MPP's privilege.
    u64 priv = csrs.privilege;
    u64 mstatus = csrs.regs[MSTATUS];
    if (type != Access::Fetch && (mstatus & MSTATUS_MPRV))
        priv = (mstatus >> MSTATUS_MPP_SHIFT) & MSTATUS_MPP_MASK;

    u64 satp = csrs.regs[SATP];
    if (priv == PRIV_M || (satp >> SATP_MODE_SHIFT) != SATP_MODE_SV39)
        return vaddr;

    if (sext<39>(vaddr) != static_cast<i64>(vaddr)) {
        throwPageFault(type, vaddr);
    }

    u64 root = (satp & SATP_PPN_MASK) << PAGE_SHIFT;
    for (int i = LEVELS - 1; i >= 0; --i) {
        u64 vpn = (vaddr >> (VPN_BITS * i + PAGE_SHIFT)) & VPN_MASK;
        u64 pte;
        try {
            pte = memory.read(root + vpn * PTESIZE, PTESIZE, type);
        } catch (const Exception &e) {
            // A fault reading a PTE reports the access that started the walk:
            // the cause it raised stands, the address it named does not.
            throw Exception(e.code, vaddr);
        }

        bool readable = pte & PTE_R;
        bool writable = pte & PTE_W;
        // Write-without-read is a reserved encoding, so it faults rather than
        // being taken for a writable page.
        if (!(pte & PTE_V) || (!readable && writable) || (pte & PTE_RESERVED_MASK)) {
            throwPageFault(type, vaddr);
        }

        if (!readable && !(pte & PTE_X)) {
            // Neither R nor X means this PTE points at the next level down, and
            // D/A/U are reserved on one that does.
            if (pte & (PTE_D | PTE_A | PTE_U)) {
                throwPageFault(type, vaddr);
            }
            root = ((pte >> PTE_PPN_SHIFT) & PTE_PPN_MASK) << PAGE_SHIFT;
            continue;
        }

        // Fetch page faults
        if (type == Access::Fetch && ((pte & PTE_X) == 0 || (priv == PRIV_S && ((pte & PTE_U) != 0)))) {
            throw Exception(EXCEPTION_INSTR_PAGE, vaddr);
        }

        // Load page faults
        if (type == Access::Load && !(readable || ((mstatus & MSTATUS_MXR) && (pte & PTE_X)))) {
            throw Exception(EXCEPTION_LOAD_PAGE, vaddr);
        }

        // Store page faults
        if (type == Access::Store && writable == 0) {
            throw Exception(EXCEPTION_STORE_PAGE, vaddr);
        }

        // U mode page
        if (priv == PRIV_U && (pte & PTE_U) == 0) {
            throwPageFault(type, vaddr);
        }

        // S mode page
        if (priv == PRIV_S && ((pte & PTE_U) != 0 && (mstatus & MSTATUS_SUM) == 0)) {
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

        // Fault when storing and D=0
        if (type == Access::Store && (pte & PTE_D) == 0) {
            throwPageFault(type, vaddr);
        }

        return (((ppn & ~low) | ((vaddr >> PAGE_SHIFT) & low)) << PAGE_SHIFT)
            | (vaddr & (PGSIZE - 1));
    }

    throwPageFault(type, vaddr);
}

u64 Hart::load(u64 vaddr, u64 len, Access type) {
    u64 offset = vaddr & (PGSIZE - 1);
    if (offset + len <= PGSIZE) {
        // A fault on the translated physical access still names the vaddr
        // that caused it, same as a fault during the page-table walk itself.
        try {
            return memory.read(translate(vaddr, type), len, type);
        } catch (const Exception &e) {
            throw Exception(e.code, vaddr);
        }
    }

    // load crosses page boundaries
    u64 lowLen = PGSIZE - offset;
    u64 low, high;
    try {
        low = memory.read(translate(vaddr, type), lowLen, type);
    } catch (const Exception &e) {
        throw Exception(e.code, vaddr);
    }
    try {
        high = memory.read(translate(vaddr + lowLen, type), len - lowLen, type);
    } catch (const Exception &e) {
        throw Exception(e.code, vaddr + lowLen);
    }
    return low | (high << (8 * lowLen));
}

void Hart::store(u64 vaddr, u64 len, u64 value) {
    u64 offset = vaddr & (PGSIZE - 1);
    if (offset + len <= PGSIZE) {
        try {
            memory.write(translate(vaddr, Access::Store), len, value, Access::Store);
        } catch (const Exception &e) {
            throw Exception(e.code, vaddr);
        }
        return;
    }

    // store crosses page boundaries
    u64 lowLen = PGSIZE - offset;
    try {
        memory.write(translate(vaddr, Access::Store), lowLen, value, Access::Store);
    } catch (const Exception &e) {
        throw Exception(e.code, vaddr);
    }
    try {
        memory.write(translate(vaddr + lowLen, Access::Store), len - lowLen, value >> (lowLen * 8), Access::Store);
    } catch (const Exception &e) {
        throw Exception(e.code, vaddr + lowLen);
    }
}

u32 Hart::fetchInstr(u64 vaddr) {
    try {
        return memory.fetch(translate(vaddr, Access::Fetch));
    } catch (const Exception &e) {
        throw Exception(e.code, vaddr);
    }
}

static u64 trapVector(u64 tvec, u64 code, bool interrupt) {
    u64 base = tvec & ~3ull;
    if (interrupt && (tvec & 3) == 1) {
        return base + 4 * (code & 0x3f);
    }
    return base;
}

void Hart::trapEntry(const Exception &e) {
    u64 deleg = e.interrupt ? csrs.regs[MIDELEG] : csrs.regs[MEDELEG];
    bool to_s = csrs.privilege <= PRIV_S && ((deleg >> (e.code & 0x3f)) & 1);
    if (to_s) {
        // Save PC to SEPC
        csrs.regs[SEPC] = pc;
        // Save cause and interrupt bit to SCAUSE
        csrs.regs[SCAUSE] = (e.code & 0x3f) | (e.interrupt ? (1ull << 63) : 0);
        // Save val to STVAL
        csrs.regs[STVAL] = e.val;

        u64 sstatus = csrs.regs[MSTATUS];
        // Save privilege
        sstatus = (sstatus & ~(1ull << 8)) | ((csrs.privilege & 1) << 8);
        // Save interrupt enable bit
        sstatus = (sstatus & ~(1ull << 5)) | (((sstatus >> 1) & 1) << 5);
        // Disable interrupts
        sstatus &= ~(1ull << 1);
        csrs.regs[MSTATUS] = sstatus;

        csrs.privilege = PRIV_S;
        // Jump to trap handler
        pc = trapVector(csrs.regs[STVEC], e.code, e.interrupt);
        return;
    }

    // Save PC to MEPC
    csrs.regs[MEPC] = pc;
    // Save cause and interrupt bit to MCAUSE
    csrs.regs[MCAUSE] = (e.code & 0x3f) | (e.interrupt ? (1ull << 63) : 0);
    // Save val to MTVAL
    csrs.regs[MTVAL] = e.val;

    u64 mstatus = csrs.regs[MSTATUS];
    // Save privilege
    mstatus = (mstatus & ~(3ull << 11)) | (csrs.privilege << 11);
    // Save interrupt enable bit
    mstatus = (mstatus & ~(1ull << 7)) | (((mstatus >> 3) & 1) << 7);
    // Disable interrupts
    mstatus &= ~(1ull << 3);
    csrs.regs[MSTATUS] = mstatus;

    csrs.privilege = PRIV_M;
    // Jump to trap handler
    pc = trapVector(csrs.regs[MTVEC], e.code, e.interrupt);
}

void Hart::trapExit(u64 from) {
    if (from == PRIV_S) {
        // Restore interrupts
        csrs.regs[MSTATUS] &= ~(1ull << 1);
        csrs.regs[MSTATUS] |= ((csrs.regs[MSTATUS] >> 5) & 1) << 1;
        csrs.regs[MSTATUS] |= (1ull << 5);
        // Restore privilege
        csrs.privilege = (csrs.regs[MSTATUS] >> 8) & PRIV_S;
        // Clear MPRV
        csrs.regs[MSTATUS] &= ~MSTATUS_MPRV;
        // Clear SPP
        csrs.regs[MSTATUS] &= ~(PRIV_S << 8);

        // Jump to return address
        pc = csrs.regs[SEPC];
        return;
    }

    // Restore interrupts
    csrs.regs[MSTATUS] &= ~(1ull << 3);
    csrs.regs[MSTATUS] |= ((csrs.regs[MSTATUS] >> 7) & 1) << 3;
    csrs.regs[MSTATUS] |= (1ull << 7);
    // Restore privilege
    csrs.privilege = (csrs.regs[MSTATUS] >> 11) & PRIV_M;
    if (csrs.privilege != PRIV_M) {
        // Clear MPRV
        csrs.regs[MSTATUS] &= ~MSTATUS_MPRV;
    }
    // Clear MPP
    csrs.regs[MSTATUS] &= ~(PRIV_M << 11);

    // Jump to return address
    pc = csrs.regs[MEPC];
}

std::optional<u64> Hart::pendingInterrupt() {
    u64 pending = csrs.regs[MIP] & csrs.regs[MIE];
    if (!pending) return std::nullopt;

    // Priority: MEI, MSI, MTI, SEI, SSI, STI
    constexpr u64 order[] = {11, 3, 7, 9, 1, 5};

    u64 mPending = pending & ~csrs.regs[MIDELEG];
    u64 sPending = pending &  csrs.regs[MIDELEG];

    bool mEnabled = csrs.privilege < PRIV_M ||
        (csrs.privilege == PRIV_M && ((csrs.regs[MSTATUS] >> 3) & 1));
    bool sEnabled = csrs.privilege < PRIV_S ||
        (csrs.privilege == PRIV_S && ((csrs.regs[MSTATUS] >> 1) & 1));

    for (u64 bit : order) {
        if (mEnabled && (mPending >> bit) & 1)
            return bit;
    }
    for (u64 bit : order) {
        if (sEnabled && (sPending >> bit) & 1)
            return bit;
    }
    return std::nullopt;
}

void Hart::step() {
    trapped = false;
    if (auto cause = pendingInterrupt()) {
        Exception e{*cause, 0, true};
        trapped = true;
        lastTrap = e;
        trapEntry(e);
        csrs.tickCounters(false);
        return;
    }
    try {
        u64 next_pc = execute();
        regs[0] = 0;
        if (!halted)
            pc = next_pc;
        csrs.tickCounters(true);
    } catch (const Exception& e) {
        trapped = true;
        lastTrap = e;
        trapEntry(e);
        csrs.tickCounters(false);
    }
}

