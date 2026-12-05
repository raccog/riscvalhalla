#include "gdbstub.h"

#include <arpa/inet.h>
#include <cerrno>
#include <cstdio>
#include <cstring>
#include <netinet/in.h>
#include <netinet/tcp.h>
#include <poll.h>
#include <sstream>
#include <stdexcept>
#include <sys/socket.h>
#include <unistd.h>

namespace {

const char HEX[] = "0123456789abcdef";

std::string hexByte(u8 b) {
    return {HEX[b >> 4], HEX[b & 15]};
}

// A register's value as gdb sends it: its bytes in target (little-endian)
// order, two hex digits each.
std::string hexLe(u64 value, unsigned bytes = 8) {
    std::string out;
    for (unsigned i = 0; i < bytes; ++i) out += hexByte(static_cast<u8>(value >> (8 * i)));
    return out;
}

int hexDigit(char c) {
    if (c >= '0' && c <= '9') return c - '0';
    if (c >= 'a' && c <= 'f') return c - 'a' + 10;
    if (c >= 'A' && c <= 'F') return c - 'A' + 10;
    return -1;
}

// A big-endian hex number (addresses, lengths, register numbers), all of
// `text` from `pos` up to a delimiter. False if there are no digits.
bool parseHex(const std::string &text, size_t &pos, u64 &value) {
    const size_t start = pos;
    value = 0;
    while (pos < text.size() && hexDigit(text[pos]) >= 0) {
        value = (value << 4) | static_cast<u64>(hexDigit(text[pos]));
        ++pos;
    }
    return pos != start;
}

bool parseHexAll(const std::string &text, u64 &value) {
    size_t pos = 0;
    return parseHex(text, pos, value) && pos == text.size();
}

// Hex byte pairs into bytes; false on an odd length or a stray character.
bool unhex(const std::string &text, std::vector<u8> &out) {
    if (text.size() % 2) return false;
    out.clear();
    for (size_t i = 0; i < text.size(); i += 2) {
        const int hi = hexDigit(text[i]), lo = hexDigit(text[i + 1]);
        if (hi < 0 || lo < 0) return false;
        out.push_back(static_cast<u8>(hi << 4 | lo));
    }
    return true;
}

// The little-endian register value in `text`: 16 hex digits.
bool parseRegister(const std::string &text, u64 &value) {
    std::vector<u8> bytes;
    if (!unhex(text, bytes) || bytes.size() != 8) return false;
    value = 0;
    for (unsigned i = 0; i < 8; ++i) value |= static_cast<u64>(bytes[i]) << (8 * i);
    return true;
}

}  // namespace

// The names gdb knows the CSRs by; numbered ones are worked out below.
static const char *csrName(unsigned addr) {
    switch (addr) {
    case FFLAGS: return "fflags";
    case FRM: return "frm";
    case FCSR: return "fcsr";
    case VSTART: return "vstart";
    case VXSAT: return "vxsat";
    case VXRM: return "vxrm";
    case VCSR: return "vcsr";
    case VL: return "vl";
    case VTYPE: return "vtype";
    case VLENB: return "vlenb";
    case CYCLE: return "cycle";
    case TIME: return "time";
    case INSTRET: return "instret";
    case SSTATUS: return "sstatus";
    case SIE: return "sie";
    case STVEC: return "stvec";
    case SCOUNTEREN: return "scounteren";
    case SENVCFG: return "senvcfg";
    case SSCRATCH: return "sscratch";
    case SEPC: return "sepc";
    case SCAUSE: return "scause";
    case STVAL: return "stval";
    case SIP: return "sip";
    case STIMECMP: return "stimecmp";
    case SATP: return "satp";
    case 0xda0: return "scountovf";
    case MVENDORID: return "mvendorid";
    case MARCHID: return "marchid";
    case MIMPID: return "mimpid";
    case MHARTID: return "mhartid";
    case MCONFIGPTR: return "mconfigptr";
    case MSTATUS: return "mstatus";
    case MISA: return "misa";
    case MEDELEG: return "medeleg";
    case MIDELEG: return "mideleg";
    case MIE: return "mie";
    case MTVEC: return "mtvec";
    case MCOUNTEREN: return "mcounteren";
    case MENVCFG: return "menvcfg";
    case MCOUNTINHIBIT: return "mcountinhibit";
    case MSCRATCH: return "mscratch";
    case MEPC: return "mepc";
    case MCAUSE: return "mcause";
    case MTVAL: return "mtval";
    case MIP: return "mip";
    case TSELECT: return "tselect";
    case TDATA1: return "tdata1";
    case TDATA2: return "tdata2";
    case MCYCLE: return "mcycle";
    case MINSTRET: return "minstret";
    default: return nullptr;
    }
}

std::string csrNameOf(unsigned addr) {
    if (const char *name = csrName(addr)) return name;
    const auto numbered = [&](const char *prefix, unsigned first, unsigned n) {
        return prefix + std::to_string(addr - first + n);
    };
    if (addr >= SSTATEEN0 && addr <= SSTATEEN3) return numbered("sstateen", SSTATEEN0, 0);
    if (addr >= MSTATEEN0 && addr <= MSTATEEN3) return numbered("mstateen", MSTATEEN0, 0);
    if (addr >= MHPMEVENT3 && addr <= MHPMEVENT31) return numbered("mhpmevent", MHPMEVENT3, 3);
    if (addr >= MHPMCOUNTER3 && addr <= MHPMCOUNTER31)
        return numbered("mhpmcounter", MHPMCOUNTER3, 3);
    if (addr >= HPMCOUNTER3 && addr <= HPMCOUNTER31)
        return numbered("hpmcounter", HPMCOUNTER3, 3);
    char buf[16];
    std::snprintf(buf, sizeof buf, "csr%u", addr);
    return buf;
}

namespace {

const char *ABI_NAMES[32] = {
    "zero", "ra", "sp", "gp", "tp", "t0", "t1", "t2", "fp", "s1", "a0",
    "a1", "a2", "a3", "a4", "a5", "a6", "a7", "s2", "s3", "s4", "s5",
    "s6", "s7", "s8", "s9", "s10", "s11", "t3", "t4", "t5", "t6"};
const char *FP_NAMES[32] = {
    "ft0", "ft1", "ft2", "ft3", "ft4", "ft5", "ft6", "ft7", "fs0", "fs1", "fa0",
    "fa1", "fa2", "fa3", "fa4", "fa5", "fa6", "fa7", "fs2", "fs3", "fs4", "fs5",
    "fs6", "fs7", "fs8", "fs9", "fs10", "fs11", "ft8", "ft9", "ft10", "ft11"};

bool isFpCsr(unsigned addr) {
    return addr >= FFLAGS && addr <= FCSR;
}

}  // namespace

GdbStub::GdbStub(Platform &platform, int fd) : platform(platform), fd(fd) {}

std::string GdbStub::targetXml() const {
    // Register numbers follow gdb's own for RISC-V (riscv-tdep.h), so that
    // its CSR and FP handling finds them where it looks.
    std::string xml =
        "<?xml version=\"1.0\"?>\n"
        "<!DOCTYPE target SYSTEM \"gdb-target.dtd\">\n"
        "<target version=\"1.0\">\n"
        "<architecture>riscv:rv64</architecture>\n"
        "<feature name=\"org.gnu.gdb.riscv.cpu\">\n";
    for (unsigned i = 0; i < 32; ++i) {
        xml += "<reg name=\"" + std::string(ABI_NAMES[i]) + "\" bitsize=\"64\" regnum=\"" +
               std::to_string(i) + "\" type=\"" +
               (i == 1 ? "code_ptr" : i == 2 || i == 8 ? "data_ptr" : "int") + "\"/>\n";
    }
    xml += "<reg name=\"pc\" bitsize=\"64\" regnum=\"32\" type=\"code_ptr\"/>\n"
           "</feature>\n"
           "<feature name=\"org.gnu.gdb.riscv.fpu\">\n"
           "<union id=\"riscv_double\">\n"
           "<field name=\"float\" type=\"ieee_single\"/>\n"
           "<field name=\"double\" type=\"ieee_double\"/>\n"
           "</union>\n";
    for (unsigned i = 0; i < 32; ++i) {
        xml += "<reg name=\"" + std::string(FP_NAMES[i]) + "\" bitsize=\"64\" regnum=\"" +
               std::to_string(REG_F0 + i) + "\" type=\"riscv_double\"/>\n";
    }
    for (unsigned addr = FFLAGS; addr <= FCSR; ++addr) {
        xml += "<reg name=\"" + csrNameOf(addr) + "\" bitsize=\"32\" regnum=\"" +
               std::to_string(REG_CSR0 + addr) + "\" type=\"int\" group=\"float\"/>\n";
    }
    xml += "</feature>\n"
           "<feature name=\"org.gnu.gdb.riscv.csr\">\n";
    for (unsigned addr = 0; addr < 4096; ++addr) {
        if (!platform.hart.csrs.isImplemented(addr) || isFpCsr(addr)) continue;
        xml += "<reg name=\"" + csrNameOf(addr) + "\" bitsize=\"64\" regnum=\"" +
               std::to_string(REG_CSR0 + addr) + "\" type=\"int\" group=\"csr\"/>\n";
    }
    xml += "</feature>\n"
           "<feature name=\"org.gnu.gdb.riscv.virtual\">\n"
           "<reg name=\"priv\" bitsize=\"64\" regnum=\"" + std::to_string(REG_PRIV) +
           "\" type=\"int\" group=\"general\"/>\n"
           "</feature>\n"
           "</target>\n";
    return xml;
}

// --- Transport ---------------------------------------------------------------

// Appends whatever has arrived to `input` without waiting; false once the
// connection has closed.
bool GdbStub::drainSocket() {
    for (;;) {
        pollfd p{fd, POLLIN, 0};
        if (::poll(&p, 1, 0) <= 0) return true;
        char buf[4096];
        const ssize_t n = ::recv(fd, buf, sizeof buf, 0);
        if (n < 0 && errno == EINTR) continue;
        if (n <= 0) return false;
        input.append(buf, static_cast<size_t>(n));
    }
}

void GdbStub::readByte(char &c) {
    while (input.empty()) {
        char buf[4096];
        const ssize_t n = ::recv(fd, buf, sizeof buf, 0);
        if (n < 0 && errno == EINTR) continue;
        if (n <= 0) throw std::runtime_error("connection closed");
        input.append(buf, static_cast<size_t>(n));
    }
    c = input.front();
    input.erase(0, 1);
}

// The next packet's payload, acknowledged. Interrupts (0x03) that arrive
// while the guest is stopped are dropped: there is nothing to interrupt.
bool GdbStub::readPacket(std::string &packet) {
    for (;;) {
        char c;
        readByte(c);
        if (c == '-' && !lastSent.empty()) {
            // A retransmission request for our last packet.
            ::send(fd, lastSent.data(), lastSent.size(), 0);
            continue;
        }
        if (c != '$') continue;  // '+', 0x03 and line noise
        packet.clear();
        u8 sum = 0;
        while (readByte(c), c != '#') {
            packet += c;
            sum = static_cast<u8>(sum + static_cast<u8>(c));
        }
        char hi, lo;
        readByte(hi);
        readByte(lo);
        const bool ok = hexDigit(hi) >= 0 && hexDigit(lo) >= 0 &&
                        static_cast<u8>(hexDigit(hi) << 4 | hexDigit(lo)) == sum;
        if (!noAck) {
            const char ack = ok ? '+' : '-';
            ::send(fd, &ack, 1, 0);
        }
        if (!ok && !noAck) continue;
        // Undo binary escaping (X packets): '}' then the byte XOR 0x20. No
        // other packet contains '}', so doing it for all is harmless.
        std::string unescaped;
        for (size_t i = 0; i < packet.size(); ++i) {
            if (packet[i] == '}' && i + 1 < packet.size()) {
                unescaped += static_cast<char>(packet[++i] ^ 0x20);
            } else {
                unescaped += packet[i];
            }
        }
        packet = std::move(unescaped);
        return true;
    }
}

void GdbStub::send(const std::string &payload) {
    u8 sum = 0;
    for (char c : payload) sum = static_cast<u8>(sum + static_cast<u8>(c));
    lastSent = "$" + payload + "#" + hexByte(sum);
    size_t sent = 0;
    while (sent < lastSent.size()) {
        const ssize_t n = ::send(fd, lastSent.data() + sent, lastSent.size() - sent, 0);
        if (n < 0 && errno == EINTR) continue;
        if (n <= 0) throw std::runtime_error("connection closed");
        sent += static_cast<size_t>(n);
    }
    // The '+' that answers it is consumed by readPacket like any other.
}

// --- Registers and memory ----------------------------------------------------

std::string GdbStub::readRegister(unsigned regnum) {
    Hart &hart = platform.hart;
    if (regnum < 32) return hexLe(hart.regs[regnum]);
    if (regnum == REG_PC) return hexLe(hart.pc);
    if (regnum >= REG_F0 && regnum < REG_F0 + 32) return hexLe(hart.fregs[regnum - REG_F0]);
    if (regnum == REG_PRIV) return hexLe(hart.csrs.privilege);
    if (regnum > REG_CSR0 && regnum < REG_PRIV) {
        const unsigned addr = regnum - REG_CSR0;
        if (!hart.csrs.isImplemented(addr)) return "E01";
        const std::optional<u64> value = hart.csrs.debugRead(addr);
        // Implemented but unreadable even to M (the debug-mode window):
        // gdb's "unavailable".
        if (!value) return std::string(isFpCsr(addr) ? 8 : 16, 'x');
        return hexLe(*value, isFpCsr(addr) ? 4 : 8);
    }
    return "E01";
}

bool GdbStub::writeRegister(unsigned regnum, u64 value) {
    Hart &hart = platform.hart;
    if (regnum < 32) {
        hart.regs[regnum] = value;  // x0 swallows it
        return true;
    }
    if (regnum == REG_PC) {
        hart.pc = value;
        hart.waiting = false;
        return true;
    }
    if (regnum >= REG_F0 && regnum < REG_F0 + 32) {
        hart.fregs[regnum - REG_F0] = value;
        return true;
    }
    if (regnum == REG_PRIV) {
        if (value != PRIV_U && value != PRIV_S && value != PRIV_M) return false;
        hart.csrs.privilege = value;
        return true;
    }
    if (regnum > REG_CSR0 && regnum < REG_PRIV) {
        const unsigned addr = regnum - REG_CSR0;
        return hart.csrs.isImplemented(addr) && hart.csrs.debugWrite(addr, value);
    }
    return false;
}

std::string GdbStub::readMemory(u64 addr, u64 len) {
    // As much as can be read, stopping short at the first unreadable byte;
    // an error only if that is the first.
    std::string out;
    for (u64 i = 0; i < len; ++i) {
        u8 byte;
        if (!platform.hart.debugRead(addr + i, &byte, 1)) break;
        out += hexByte(byte);
    }
    return out.empty() && len ? "E14" : out;
}

// Z/z: "type,addr,kind". Types 0 and 1 (software and hardware breakpoints)
// are the same thing here; 2, 3 and 4 are write, read and access
// watchpoints, with `kind` the length watched.
std::string GdbStub::insertPoint(const std::string &args, bool insert) {
    size_t pos = 0;
    u64 type, addr, kind;
    if (!parseHex(args, pos, type) || pos >= args.size() || args[pos++] != ',' ||
        !parseHex(args, pos, addr) || pos >= args.size() || args[pos++] != ',' ||
        !parseHex(args, pos, kind)) {
        return "E01";
    }
    if (type <= 1) {
        if (insert) breakpoints.insert(addr);
        else breakpoints.erase(addr);
        return "OK";
    }
    if (type > 4) return "";
    const bool onWrite = type == 2 || type == 4;
    const bool onRead = type == 3 || type == 4;
    auto &watches = platform.hart.watchpoints;
    if (insert) {
        watches.push_back({addr, kind ? kind : 1, onRead, onWrite});
    } else {
        for (auto it = watches.begin(); it != watches.end(); ++it) {
            if (it->addr == addr && it->onRead == onRead && it->onWrite == onWrite) {
                watches.erase(it);
                break;
            }
        }
    }
    return "OK";
}

// Zimt's tags, which no gdb packet carries for RISC-V (gdb's memory-tag
// packets are AArch64's alone), so a monitor command shows them:
//
//   monitor tags ADDR [LEN]   the 4-bit tag of each 16-byte chunk of
//                             [ADDR, ADDR + LEN) (LEN 256 by default), read
//                             from the current mode's table (svitts in
//                             S-mode, svittu otherwise) through its
//                             translation; ADDR's own tag bits (63:57,
//                             PMLEN 7's) are ignored, bit 56 extended
//   monitor zimt              whether Zimt is on, its CSRs, and its counts
std::string GdbStub::monitor(const std::string &command) {
    Hart &hart = platform.hart;
    std::istringstream in(command);
    std::string word;
    in >> word;
    std::ostringstream out;
    if (word == "zimt") {
        if (!hart.zimt) return "Zimt is not implemented (run with --zimt)\n";
        const auto mode = [&](const char *name, u64 envcfg, const char *mname, const char *table,
                              u64 base, const char *exclude, u64 mask) {
            const u64 mt = (envcfg & ENVCFG_MT_MASK) >> ENVCFG_MT_SHIFT;
            const u64 pmm = (envcfg & ENVCFG_PMM_MASK) >> ENVCFG_PMM_SHIFT;
            const bool on = mt == ENVCFG_MT_TAG4 && (pmm == ENVCFG_PMM_PMLEN7 || pmm == ENVCFG_PMM_PMLEN16);
            out << mname << ".MT_MODE " << mt << ", " << mname << ".PMM " << pmm << ": " << name
                << "-mode tagging " << (on ? "on" : "off") << "\n" << std::hex << table << " 0x"
                << base << ", " << exclude << " 0x" << mask << std::dec << "\n";
        };
        mode("U", hart.csrs.regs[SENVCFG], "senvcfg", "svittu", hart.csrs.regs[SVITTU],
             "senvmtagexclude0", hart.csrs.regs[SENVMTAGEXCLUDE0]);
        mode("S", hart.csrs.regs[MENVCFG], "menvcfg", "svitts", hart.csrs.regs[SVITTS],
             "menvmtagexclude0", hart.csrs.regs[MENVMTAGEXCLUDE0]);
        out << "mtagcfg.STCMA " << (hart.csrs.regs[MTAGCFG] & MTAGCFG_STCMA) << ", STCD "
            << ((hart.csrs.regs[MTAGCFG] & MTAGCFG_STCD) >> 1) << "\n"
            << hart.tagStats.checkedAccesses << " checked accesses, " << hart.tagStats.tagLoads
            << " tag loads, " << hart.tagStats.tagStores << " tag stores, "
            << hart.tagStats.mismatches << " mismatches\n";
        return out.str();
    }
    if (word == "tags") {
        if (!hart.zimt) return "Zimt is not implemented (run with --zimt)\n";
        u64 addr = 0, len = 256;
        std::string a, l;
        in >> a >> l;
        try {
            addr = std::stoull(a, nullptr, 0);
            if (!l.empty()) len = std::stoull(l, nullptr, 0);
        } catch (const std::exception &) {
            return "usage: monitor tags ADDR [LEN]\n";
        }
        addr = static_cast<u64>(static_cast<i64>(addr << 7) >> 7);
        len = std::min<u64>(len, 4096);
        hart.tagS = hart.csrs.privilege == PRIV_S;
        out << std::hex;
        for (u64 chunk = addr & ~15ull; chunk < addr + len; chunk += 16) {
            u8 byte;
            out << "0x" << chunk << ": ";
            if (hart.debugRead(hart.tagAddress(chunk), &byte, 1))
                out << ((chunk >> 4) & 1 ? byte >> 4 : byte & 15) << "\n";
            else
                out << "(tag table unreadable at 0x" << hart.tagAddress(chunk) << ")\n";
        }
        return out.str();
    }
    return "monitor commands: tags ADDR [LEN], zimt\n";
}

std::string GdbStub::features(const std::string &annex, u64 offset, u64 length) {
    if (annex != "target.xml") return "E00";
    const std::string xml = targetXml();
    if (offset >= xml.size()) return "l";
    std::string chunk = xml.substr(offset, length);
    std::string escaped = offset + length >= xml.size() ? "l" : "m";
    for (char c : chunk) {
        if (c == '$' || c == '#' || c == '}' || c == '*') {
            escaped += '}';
            escaped += static_cast<char>(c ^ 0x20);
        } else {
            escaped += c;
        }
    }
    return escaped;
}

// --- Running -----------------------------------------------------------------

std::string GdbStub::resume(bool step, const std::function<bool()> &hostPoll, bool &finished,
                            End &how, Platform::RunResult &result) {
    Hart &hart = platform.hart;
    interruptRequested = false;
    bool quit = false;
    enum class Why { None, Step, Breakpoint } why = Why::None;
    u64 calls = 0;

    // The instruction resumed at runs past a breakpoint there, and past the
    // watchpoint it stopped on if it did: gdb steps over both itself before
    // continuing, but a client that does not must not stop again without
    // moving. A watchpoint set on an instruction stopped at for any other
    // reason still catches it.
    hart.wakeAlone = true;
    hart.watchSuppressed = watchStopPc == hart.pc;
    watchStopPc.reset();
    platform.beforeStep = [&]() {
        const bool first = calls++ == 0;
        if (first) return true;
        hart.watchSuppressed = false;
        // A step ends once the hart has done something: run an instruction
        // or taken a trap. Waiting in WFI is not that, so stepping over one
        // waits for its interrupt. While it waits the PC is not about to
        // run; once it wakes (wakeAlone) the next call sees it before it
        // does.
        if (hart.waiting) return true;
        if (step) {
            why = Why::Step;
            return false;
        }
        if (breakpoints.count(hart.pc)) {
            why = Why::Breakpoint;
            return false;
        }
        return true;
    };
    const auto poll = [&]() {
        if (hostPoll && !hostPoll()) {
            quit = true;
            return false;
        }
        // In all-stop mode gdb sends nothing but its interrupt while the
        // guest runs; anything else waits for readPacket.
        if (!drainSocket()) {
            closed = true;
            return false;
        }
        for (size_t at; (at = input.find('\x03')) != std::string::npos;) {
            input.erase(at, 1);
            interruptRequested = true;
        }
        return !interruptRequested;
    };

    // A single step checks for an interrupt only between polls, which come
    // far less often than one step's worth: a step that waits in WFI with
    // nothing to wake it is a run like any other.
    result = platform.run(0, poll, 1 << 14);
    platform.beforeStep = nullptr;
    hart.wakeAlone = false;
    hart.watchSuppressed = false;
    steps += result.steps;
    if (onStop) onStop();

    switch (result.stop) {
    case Platform::Stop::Pass:
    case Platform::Stop::Reset:
        finished = true;
        how = End::Finished;
        return "W00";
    case Platform::Stop::Fail:
        finished = true;
        how = End::Finished;
        return "W" + hexByte(static_cast<u8>(result.failCode ? result.failCode : 1));
    case Platform::Stop::Requested:
        if (closed) {
            finished = true;
            how = End::Disconnected;
            return "";
        }
        if (quit) {
            finished = true;
            how = End::Quit;
            return "X09";  // SIGKILL, as gdb's own kill would leave it
        }
        return "T02";  // SIGINT
    case Platform::Stop::StepLimit:
        return "T05";
    case Platform::Stop::Debug:
        break;
    }
    if (result.watch) {
        watchStopPc = hart.pc;
        const Watchpoint &w = result.watch->watch;
        // gdb matches the address against its watchpoints' ranges, so name
        // a byte inside the one that fired, not the start of a wider access.
        const u64 addr = std::max(result.watch->addr, w.addr);
        const char *kind = w.onRead && w.onWrite ? "awatch" : w.onRead ? "rwatch" : "watch";
        std::string addrHex;
        for (int shift = 60; shift >= 0; shift -= 4) addrHex += HEX[(addr >> shift) & 15];
        return "T05" + std::string(kind) + ":" + addrHex + ";";
    }
    if (why == Why::Breakpoint) return "T05swbreak:;";
    return "T05";
}

// --- Packets -----------------------------------------------------------------

std::string GdbStub::handle(const std::string &packet, bool &resumeOut, bool &stepOut,
                            bool &end, End &how) {
    Hart &hart = platform.hart;
    if (packet.empty()) return "";
    const char cmd = packet[0];
    const std::string args = packet.substr(1);

    switch (cmd) {
    case '?':
        return "T05";
    case 'g': {
        std::string out;
        for (unsigned i = 0; i <= REG_PC; ++i) out += readRegister(i);
        return out;
    }
    case 'G': {
        if (args.size() < 16 * 33) return "E01";
        for (unsigned i = 0; i <= REG_PC; ++i) {
            u64 value;
            if (!parseRegister(args.substr(16 * i, 16), value)) return "E01";
            writeRegister(i, value);
        }
        return "OK";
    }
    case 'p': {
        u64 regnum;
        if (!parseHexAll(args, regnum)) return "E01";
        return readRegister(static_cast<unsigned>(regnum));
    }
    case 'P': {
        const size_t eq = args.find('=');
        u64 regnum, value = 0;
        if (eq == std::string::npos || !parseHexAll(args.substr(0, eq), regnum)) return "E01";
        std::vector<u8> bytes;
        if (!unhex(args.substr(eq + 1), bytes) || bytes.empty() || bytes.size() > 8)
            return "E01";
        for (size_t i = 0; i < bytes.size(); ++i) value |= static_cast<u64>(bytes[i]) << (8 * i);
        return writeRegister(static_cast<unsigned>(regnum), value) ? "OK" : "E01";
    }
    case 'm': {
        size_t pos = 0;
        u64 addr, len;
        if (!parseHex(args, pos, addr) || pos >= args.size() || args[pos++] != ',' ||
            !parseHex(args, pos, len)) {
            return "E01";
        }
        return readMemory(addr, std::min<u64>(len, 0x1000));
    }
    case 'M':
    case 'X': {
        size_t pos = 0;
        u64 addr, len;
        if (!parseHex(args, pos, addr) || pos >= args.size() || args[pos++] != ',' ||
            !parseHex(args, pos, len) || pos >= args.size() || args[pos++] != ':') {
            return "E01";
        }
        std::vector<u8> bytes;
        if (cmd == 'M') {
            if (!unhex(args.substr(pos), bytes)) return "E01";
        } else {
            bytes.assign(args.begin() + static_cast<long>(pos), args.end());
        }
        if (bytes.size() != len) return "E01";
        return hart.debugWrite(addr, bytes.data(), len) ? "OK" : "E14";
    }
    case 'c':
    case 's':
    case 'C':
    case 'S': {
        // An address after the command (after the signal, for C and S)
        // resumes there; the signal itself means nothing to a bare hart.
        std::string rest = args;
        if (cmd == 'C' || cmd == 'S') {
            const size_t semi = rest.find(';');
            rest = semi == std::string::npos ? "" : rest.substr(semi + 1);
        }
        u64 addr;
        if (!rest.empty()) {
            if (!parseHexAll(rest, addr)) return "E01";
            hart.pc = addr;
        }
        resumeOut = true;
        stepOut = cmd == 's' || cmd == 'S';
        return "";
    }
    case 'v':
        if (packet == "vCont?") return "vCont;c;C;s;S";
        if (packet.rfind("vCont;", 0) == 0) {
            // One hart, so the first action is the one that applies to it.
            const char action = packet.size() > 6 ? packet[6] : 'c';
            if (action != 'c' && action != 'C' && action != 's' && action != 'S') return "E01";
            resumeOut = true;
            stepOut = action == 's' || action == 'S';
            return "";
        }
        if (packet.rfind("vKill", 0) == 0) {
            end = true;
            how = End::Killed;
            return "OK";
        }
        return "";
    case 'Z':
    case 'z':
        return insertPoint(args, cmd == 'Z');
    case 'D':
        end = true;
        how = End::Detached;
        return "OK";
    case 'k':
        end = true;
        how = End::Killed;
        return "";
    case 'H':
        return "OK";
    case 'T':
        return "OK";
    case 'q':
        if (packet.rfind("qSupported", 0) == 0) {
            return "PacketSize=4000;qXfer:features:read+;swbreak+;hwbreak+;"
                   "QStartNoAckMode+;vContSupported+";
        }
        if (packet.rfind("qXfer:features:read:", 0) == 0) {
            const std::string rest = packet.substr(20);
            const size_t colon = rest.find(':');
            if (colon == std::string::npos) return "E00";
            size_t pos = colon + 1;
            u64 offset, length;
            if (!parseHex(rest, pos, offset) || pos >= rest.size() || rest[pos++] != ',' ||
                !parseHex(rest, pos, length)) {
                return "E00";
            }
            return features(rest.substr(0, colon), offset, length);
        }
        if (packet == "qAttached") return "1";
        if (packet == "qC") return "QC1";
        if (packet == "qfThreadInfo") return "m1";
        if (packet == "qsThreadInfo") return "l";
        if (packet == "qSymbol::") return "OK";
        if (packet.rfind("qRcmd,", 0) == 0) {
            std::string command;
            for (size_t i = 6; i + 1 < packet.size(); i += 2) {
                const int hi = hexDigit(packet[i]), lo = hexDigit(packet[i + 1]);
                if (hi < 0 || lo < 0) return "E00";
                command += static_cast<char>(hi * 16 + lo);
            }
            std::string out;
            for (const char c : monitor(command)) out += hexByte(static_cast<u8>(c));
            return out.empty() ? "OK" : out;
        }
        return "";
    case 'Q':
        if (packet == "QStartNoAckMode") {
            // This reply is still acknowledged; nothing after it is.
            startNoAck = true;
            return "OK";
        }
        return "";
    default:
        return "";
    }
}

GdbStub::Outcome GdbStub::serve(const std::function<bool()> &hostPoll) {
    Outcome outcome{End::Disconnected, {Platform::Stop::Requested, 0, 0}};
    try {
        std::string packet;
        while (readPacket(packet)) {
            bool resumeNow = false, step = false, end = false;
            End how = End::Disconnected;
            std::string reply = handle(packet, resumeNow, step, end, how);
            if (resumeNow) {
                bool finished = false;
                reply = resume(step, hostPoll, finished, how, outcome.result);
                if (!closed) send(reply);
                if (finished) {
                    outcome.end = how;
                    return outcome;
                }
                continue;
            }
            if (packet != "k") send(reply);  // a kill has no reply
            if (startNoAck) noAck = true;
            if (end) {
                // Detaching leaves nothing of the debugger behind.
                breakpoints.clear();
                platform.hart.watchpoints.clear();
                outcome.end = how;
                return outcome;
            }
        }
    } catch (const std::runtime_error &) {
        // The connection closed.
    }
    breakpoints.clear();
    platform.hart.watchpoints.clear();
    outcome.end = End::Disconnected;
    return outcome;
}

// --- Sockets -----------------------------------------------------------------

int gdbListen(u16 &port) {
    const int fd = ::socket(AF_INET, SOCK_STREAM, 0);
    if (fd < 0) throw std::runtime_error(std::string("socket: ") + std::strerror(errno));
    const int one = 1;
    ::setsockopt(fd, SOL_SOCKET, SO_REUSEADDR, &one, sizeof one);
    sockaddr_in addr{};
    addr.sin_family = AF_INET;
    // Localhost only: the stub can read and write all of the guest.
    addr.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
    addr.sin_port = htons(port);
    if (::bind(fd, reinterpret_cast<sockaddr *>(&addr), sizeof addr) != 0 ||
        ::listen(fd, 1) != 0) {
        const std::string why = std::strerror(errno);
        ::close(fd);
        throw std::runtime_error("cannot listen on port " + std::to_string(port) + ": " + why);
    }
    socklen_t len = sizeof addr;
    ::getsockname(fd, reinterpret_cast<sockaddr *>(&addr), &len);
    port = ntohs(addr.sin_port);
    return fd;
}

int gdbAccept(int listenFd) {
    int fd;
    do {
        fd = ::accept(listenFd, nullptr, nullptr);
    } while (fd < 0 && errno == EINTR);
    if (fd < 0) throw std::runtime_error(std::string("accept: ") + std::strerror(errno));
    const int one = 1;
    // Packets are small and each waits on its answer: Nagle would only add
    // latency.
    ::setsockopt(fd, IPPROTO_TCP, TCP_NODELAY, &one, sizeof one);
    return fd;
}
