// Testbench: runs the riscv-tests and riscv-arch-test ISA suites against the
// simulated Hart.
//
// Both suites report their result through the HTIF "tohost" word, which the
// test linker script places at the start of the .tohost section:
//
//   tohost == 0                    still running
//   tohost == 1                    passed
//   tohost odd, > 1                failed
//   tohost's top 16 bits 0x0101    HTIF console write (see HTIF_CONSOLE_TAG)
//   tohost even, a RAM address     proxy-kernel syscall (see SYS_WRITE)
//   tohost even, non-zero, other   unsupported HTIF request
//
// riscv-tests puts the number of the self-test that failed in the upper bits,
// so a failure comes back as (testnum << 1) | 1. The riscv-arch-test tests are
// self-checking against a reference signature compiled into the ELF: they halt
// with a plain 3 and say what went wrong over the UART (self-check builds) or
// over this HTIF console write (.sig.elf builds, which route it through tohost
// instead -- see riscv-arch-test/tests/env/sail_macros.h), either of which the
// Console below picks up.
//
// Usage:
//   simulate                  run every test found in both suites
//   simulate <elf>            run a single ELF file and report it in detail
//   simulate --isa-dir DIR    take riscv-tests from somewhere else
//   simulate --arch-dir DIR   take riscv-arch-test from somewhere else
//   simulate --max-steps N    step budget before a test counts as a timeout
//   simulate --ram MIB        RAM for a riscv-test-style ELF (default 4)
//   simulate --trace          with an ELF, print every instruction as it runs
//   simulate -v               print a line for every test, not just failures
//   simulate --commit-log F   with an ELF, write spike's --log-commits format
//   simulate --cosim          check every step against Spike (make cosim)

#include "clint.h"
#include "commit.h"
#include "elf.h"
#include "rv64gc.h"
#include "uart.h"
#ifdef RVH_COSIM
#include "cosim.h"
#endif

#include <algorithm>
#include <cstdlib>
#include <filesystem>
#include <fstream>
#include <iomanip>
#include <iostream>
#include <map>
#include <memory>
#include <sstream>
#include <string>
#include <vector>

namespace fs = std::filesystem;

constexpr const char *DEFAULT_ISA_DIR = "riscv-tests/isa";
// The root of the work tree's ELFs, holding one directory per suite.
constexpr const char *DEFAULT_ARCH_DIR =
    "riscv-arch-test/work/riscvalhalla-rv64gc/elfs";
// A -p- riscv-test finishes well inside 20000 steps, but its -v- twin runs the
// same body under env/v, which faults every page it touches in one at a time
// and then memcmp/memcpys all 63 of them back out through evict() on the way to
// its ecall. That costs a little over 21000 steps for the worst of them
// (rv64ui-v-ma_data). rv64uziccid-v-ziccid wants more: it jumps across
// 8 KiB-aligned stretches to force I$ evictions, and under env/v each one is
// a fresh page fault, about 89000 steps in all. The budget leaves room above
// that.
constexpr u64 DEFAULT_MAX_STEPS = 200000;
// An arch test walks a long table of operand pairs, so it needs a budget an
// order of magnitude past what a riscv-test wants -- and the interrupt tests
// need far more. InterruptsSstc waits out RVTEST_IDLE_FOR_TIMER_INTERRUPT's
// 10000-iteration countdown (RVMODEL_TIMER_INT_SOON_DELAY ticks at
// RVMODEL_MAX_CYCLES_PER_TIMER_TICK steps each) in every case where the timer
// rightly never fires, about 660000 steps in all.
constexpr u64 DEFAULT_ARCH_MAX_STEPS = 2000000;
constexpr u64 TOHOST_PASS = 1;

// The .sig.elf build (riscv-arch-test/tests/env/sail_macros.h, which overrides
// the DUT's UART-based RVMODEL_IO_WRITE_STR for signature-only builds) prints
// its diagnostics over HTIF instead: each character is a device=1 (terminal),
// cmd=1 (output) request, packed into tohost's top 16 bits with the character
// in its low byte.
constexpr u64 HTIF_CONSOLE_TAG = 0x0101000000000000ull;
constexpr u64 HTIF_TAG_MASK = 0xffff000000000000ull;

// Bare-metal suites built on the old proxy-kernel stubs (riscv-hyp-tests'
// platform/spike/syscalls.c among them) print by pointing tohost at a 64-byte
// block {which, arg0, arg1, arg2} and spinning until fromhost goes non-zero;
// the host leaves the syscall's return value in the block's first word.
// write(fd, buf, len) is the only call they make. fromhost is the next
// 64-byte-aligned word after tohost, as in every riscv-test environment.
constexpr u64 SYS_WRITE = 64;
constexpr u64 FROMHOST_OFFSET = 64;

// The test groups to run, named by their directory rather than by an extension:
// riscv-arch-test lays out elfs/<suite>/<group>, where the suite is the tests/
// subtree the group came from. That is why "Sv" and "ExceptionsSv" appear here
// beside extension names like "Zba", and why Svinval belongs under priv.
// Keep both lists in step with ARCH_TEST_EXTENSIONS in the Makefile.
constexpr const char *ARCH_UNPRIV_GROUPS[] = {"I", "M", "Zicsr", "Zmmul",
    "Zicntr", "Zifencei", "Zalrsc", "Zaamo", "Zba", "Zbb", "Zbs", "Zicond",
    "Zicbom", "Zicbop", "Zicboz", "Zimop", "Zihintntl", "Zihintpause", "Zihpm", "Zca", "Zcb", "ZcbM",
    "ZcbZba", "ZcbZbb", "Zcmop", "F", "D", "Zcd", "ZfaF", "ZfaD", "Zfhmin", "ZfhminD",
    "Vls8", "Vls16", "Vls32", "Vls64", "Vx8", "Vx16", "Vx32", "Vx64",
    "Zvbb8", "Zvbb16", "Zvbb32", "Zvbb64", "Zvkb8", "Zvkb16", "Zvkb32", "Zvkb64", "Zvfhmin",
    "Misalign", "MisalignD", "MisalignF", "MisalignZca", "ZihintntlZca"};

constexpr const char *ARCH_PRIV_GROUPS[] = {"Sv", "Svbare", "Svade", "Svinval",
    "Svpbmt", "Svnapot", "ExceptionsSv", "Za64rs", "Ssccptr", "Sstvala", "Sstvecd", "Ssu64xl", "Sscounterenw",
    "ZawrsS", "ZawrsSm", "ZawrsU", "ExceptionsF", "SmF", "UF", "ZicsrF", "ExceptionsZc",
    "InterruptsSstc", "ExceptionsZicboS", "ExceptionsZicboSm", "ExceptionsZicboU",
    "SvZicbo", "Zic64bZicboz", "Smstateen", "Ssstateen", "PMPS", "PMPSm", "PMPU",
    "PMPF", "PMPZaamo", "PMPZalrsc", "PMPZca", "PMPZicbo", "SvPMP", "SvPMPZicbo",
    "SmV", "SmVF", "Sm", "S", "U", "ExceptionsS", "ExceptionsSm", "ExceptionsU",
    "ExceptionsZaamo", "ExceptionsZalrsc", "ExceptionsSvZaamo", "ExceptionsSvZalrsc",
    "InterruptsS", "InterruptsSSm", "InterruptsSm", "InterruptsU", "ZicntrS", "ZicntrU", "UV"};

// The riscv-arch-test model header (config/riscvalhalla-rv64gc/rvmodel_macros.h)
// expects a spike-shaped platform beside the RAM the test is linked into: a
// 16550 UART that the test writes its diagnostics to, and a CLINT holding the
// timer and software-interrupt registers.
constexpr u64 UART_BASE = 0x10000000;
constexpr u64 UART_SIZE = 0x1000;
constexpr u64 CLINT_BASE = 0x02000000;
// sail.json's simple_interrupt_generator base, which the model header names.
constexpr u64 SIG_BASE = 0x0C000000;
constexpr u64 SAIL_STEPS_PER_TICK = 2;

// Both suites link into RAM at DRAM_BASE. Most riscv-tests stay inside the
// megapage their virtual-memory environment maps for its kernel, but
// rv64ssvnapot-p-napot puts its data on a 1 MiB boundary past a 1 MiB page
// table, at 2 MiB, and touches pages up to 64 KiB beyond that. 4 MiB covers it.
constexpr u64 DRAM_BASE = 0x80000000;
constexpr u64 DRAM_SIZE = 0x400000;
// --ram widens it for a bare-metal suite that wants more, as riscv-hyp-tests
// (256 MiB) does.
static u64 dramSize = DRAM_SIZE;

// Diverged: the lockstep check against Spike found the hart and the
// reference disagreeing, whatever the test itself went on to report.
enum class Status { Pass, Fail, Timeout, Error, Diverged };
constexpr int STATUS_COUNT = 5;

struct Result {
    Status status = Status::Error;
    std::string detail;
    std::string report;     // the whole cosim report, for a divergence
    std::string output;     // what the program wrote through proxy syscalls
    u64 steps = 0;
    bool started = false;   // false when the ELF never made it into the hart
};

static const char *REG_NAMES[NUM_REGS] = {
    "zero", "ra", "sp",  "gp",  "tp", "t0", "t1", "t2",
    "s0",   "s1", "a0",  "a1",  "a2", "a3", "a4", "a5",
    "a6",   "a7", "s2",  "s3",  "s4", "s5", "s6", "s7",
    "s8",   "s9", "s10", "s11", "t3", "t4", "t5", "t6",
};

static const char *statusText(Status status) {
    switch (status) {
    case Status::Pass:    return "PASS";
    case Status::Fail:    return "FAIL";
    case Status::Timeout: return "TIMEOUT";
    case Status::Error:   return "ERROR";
    case Status::Diverged: return "DIVERGED";
    }
    return "?";
}

static const char *exceptionName(u64 code) {
    switch (code) {
    case EXCEPTION_INSTR_MISALIGN: return "instruction address misaligned";
    case EXCEPTION_INSTR_ACCESS:   return "instruction access fault";
    case EXCEPTION_ILLEGAL_INSTR:  return "illegal instruction";
    case EXCEPTION_BREAKPOINT:     return "breakpoint";
    case EXCEPTION_LOAD_MISALIGN:  return "load address misaligned";
    case EXCEPTION_LOAD_ACCESS:    return "load access fault";
    case EXCEPTION_STORE_MISALIGN: return "store address misaligned";
    case EXCEPTION_STORE_ACCESS:   return "store access fault";
    case EXCEPTION_U_ECALL:        return "environment call from U-mode";
    case EXCEPTION_S_ECALL:        return "environment call from S-mode";
    case EXCEPTION_M_ECALL:        return "environment call from M-mode";
    case EXCEPTION_INSTR_PAGE:     return "instruction page fault";
    case EXCEPTION_LOAD_PAGE:      return "load page fault";
    case EXCEPTION_STORE_PAGE:     return "store page fault";
    case EXCEPTION_DOUBLE_TRAP:    return "double trap";
    }
    return "unknown exception";
}

static std::string hex(u64 value) {
    std::ostringstream os;
    os << "0x" << std::hex << value;
    return os.str();
}

// Width of the disassembly column in a trace line.
constexpr int DISASM_WIDTH = 34;

// --trace prints one line per instruction as the hart retires it:
//
//   step  pc                instr     disassembly                        effect
//     78  00000000800001b4  00c58733  add     a4,a1,a2                   a4=0x2
//
// The disassembly column is lifted from the objdump listing that both suites
// write next to every test binary -- riscv-tests calls it .dump, riscv-arch-test
// calls it .objdump. Without one beside the ELF the column is dropped and the
// encoding is all there is to go on.
struct Tracer {
    std::map<u64, std::string> disasm;

    void load(const fs::path &path);
    void header() const;

    // Prints the instruction that just ran: `pc` and `before` hold the hart
    // state from before the step, `hart` holds it from after.
    void line(const Hart &hart, u64 step, u64 pc, u32 raw, const u64 *before) const;
};

void Tracer::load(const fs::path &path) {
    std::ifstream dump(path.string() + ".dump");
    if (!dump) dump.open(path.string() + ".objdump");
    if (!dump) return;

    std::string line;
    while (std::getline(dump, line)) {
        // Instruction lines look like
        //   "    80000000:\t0500006f          \tj\t80000050 <reset_vector>"
        // so an address followed by a colon is what marks one out.
        const usize colon = line.find(':');
        if (colon == std::string::npos) continue;
        const usize start = line.find_first_not_of(" \t");
        if (start == std::string::npos || start >= colon) continue;

        const std::string addr = line.substr(start, colon - start);
        if (addr.find_first_not_of("0123456789abcdef") != std::string::npos) continue;

        // Past the colon come the encoding and then the instruction, a tab
        // apart, with the mnemonic split from its operands by another tab.
        usize field = line.find('\t', colon);
        if (field == std::string::npos) continue;
        field = line.find('\t', field + 1);
        if (field == std::string::npos) continue;

        std::string text = line.substr(field + 1);
        const usize tab = text.find('\t');
        if (tab != std::string::npos) {
            std::ostringstream os;
            os << std::setw(7) << std::left << text.substr(0, tab) << " "
               << text.substr(tab + 1);
            text = os.str();
        }
        std::replace(text.begin(), text.end(), '\t', ' ');
        disasm[std::strtoull(addr.c_str(), nullptr, 16)] = text;
    }
}

void Tracer::header() const {
    std::ostringstream os;
    os << "  step  pc                instr     ";
    if (!disasm.empty()) {
        os << std::setw(DISASM_WIDTH) << std::left << "disassembly" << " ";
    }
    os << "effect\n";
    std::cout << os.str();
}

void Tracer::line(const Hart &hart, u64 step, u64 pc, u32 raw,
                  const u64 *before) const {
    // `raw` is the whole word the fetch returned, so for a 16-bit instruction
    // its upper half belongs to whatever follows. Printing that half would
    // invent a 32-bit encoding that is not there, and would leave the column
    // impossible to line up against another simulator's trace.
    const Instr instr{raw};
    std::ostringstream enc;
    enc << std::hex << std::setfill('0');
    if (instr.isCompressed()) {
        enc << std::setw(4) << (raw & 0xffff);
    } else {
        enc << std::setw(8) << raw;
    }

    std::ostringstream os;
    os << std::dec << std::setw(6) << std::right << step << "  " << std::hex
       << std::setfill('0') << std::setw(16) << pc << "  " << std::setfill(' ')
       << std::setw(8) << std::right << enc.str() << "  ";

    if (!disasm.empty()) {
        // The trailing space keeps a disassembly wider than its column from
        // running into the effects.
        const auto it = disasm.find(pc);
        os << std::setw(DISASM_WIDTH) << std::left
           << (it == disasm.end() ? std::string("?") : it->second) << " ";
    }

    // An instruction writes at most one register, but a trap changes several
    // things at once, so the effects are collected rather than picked from.
    std::string effect;
    for (usize i = 1; i < NUM_REGS; ++i) {
        if (hart.regs[i] != before[i]) {
            effect += REG_NAMES[i] + std::string("=") + hex(hart.regs[i]) + " ";
        }
    }

    // Stores leave no trace in the register file, so decode the address and
    // the value out of the instruction that just ran.
    if (!hart.trapped && instr.opcode() == OPCODE_STORE) {
        const u64 addr = before[instr.rs1()] + instr.immS();
        const u32 width = instr.funct3() & 3;
        u64 value = before[instr.rs2()];
        if (width < 3) value &= (1ull << (8 << width)) - 1;
        effect += "mem[" + hex(addr) + "]=" + hex(value) + " ";
    }

    if (hart.trapped) {
        effect += "-> trap: " + std::string(exceptionName(hart.lastTrap.code))
                + " (mtval=" + hex(hart.lastTrap.val) + ") pc=" + hex(hart.pc);
    } else if (hart.pc != pc + 4) {
        effect += "-> pc=" + hex(hart.pc);
    }
    os << effect;

    std::string text = os.str();
    while (!text.empty() && text.back() == ' ') text.pop_back();
    std::cout << text << "\n";
}

// The riscv-arch-test model header writes its diagnostics a byte at a time to
// the UART's transmit register. Memory here is plain storage with no hook to
// call on a write, so the bytes are picked off the store stream instead: the
// caller hands over each store as it retires and the text accumulates.
struct Console {
    std::string text;

    // The test opens its report with a summary line and, when it can say more,
    // follows it with the field that did not match. Either is a better one-line
    // account of the failure than the halt code.
    std::string summary() const;
};

std::string Console::summary() const {
    constexpr const char *SUMMARY = "RVCP-SUMMARY: ";
    constexpr const char *INFO = "RVCP: Test Info: ";

    std::string best;
    std::istringstream lines(text);
    std::string line;
    while (std::getline(lines, line)) {
        while (!line.empty() && (line.back() == '\r' || line.back() == ' ')) {
            line.pop_back();
        }
        if (line.rfind(INFO, 0) == 0) return line.substr(std::strlen(INFO));
        if (best.empty() && line.rfind(SUMMARY, 0) == 0) {
            best = line.substr(std::strlen(SUMMARY));
        }
    }
    return best;
}

// Backs the RAM above the ELF's last segment, up to the end of the DRAM window.
//
// A riscv-test linked against env/p is self-contained, but env/v boots a kernel
// that uses memory its ELF never carries: a stack four pages above _end, and
// the pool of physical pages vm_boot's freelist hands out to back user pages as
// they fault in, which runs to DRAM_BASE + 2 * MAX_TEST_PAGES * PGSIZE. Both
// live inside the megapage vm_boot maps for the kernel, so back that whole
// window.
//
// The region starts where the ELF's segments end rather than at DRAM_BASE
// because Memory::read serves an address from the first region that contains
// it: one overlapping the ELF would shadow the test's own code and data with
// zeroes. Memory::addRegion is a std::map insert, so an overlapping region
// sharing a base would not even be added.
static void addDram(Hart &hart) {
    u64 end = DRAM_BASE;
    for (const auto &[base, region] : hart.memory.regions) {
        end = std::max(end, region.base + region.size);
    }
    if (end < DRAM_BASE + dramSize) {
        hart.memory.addRegion(end, DRAM_BASE + dramSize - end);
    }
}

// sail's Simple Interrupt Generator (its doc/SimpleInterruptGenerator.md,
// v1.1), which the model header's RVMODEL_SET/CLR_*_INT macros write: the
// only way an arch test can raise an external interrupt or have a platform
// set SSIP. `platform` (offset 4) takes bit 31 = set or clear and a mask of
// SSI, MSI, SEI and MEI; any other bit faults. MEI drives mip.MEIP, there
// being no PLIC here to share it; SEI is the line beside software's SEIP bit
// (Csrs::seipLine), ORed on read and not by CSRRS/CSRRC. SSI has no line of
// its own, so the write lands on mip.SSIP itself, once, and so does MSI: the
// CLINT's msip drives that bit too, and a level held here would overwrite
// the CLINT's on every tick. `guest` (offset 8)
// sets hgeip bits, and with GEILEN 0 there is no valid file to name, so every
// write faults. Only aligned words reach it, and 12-31 are reserved.
struct SimpleInterruptGenerator : Device {
    static constexpr u64 SIZE = 0x20;
    static constexpr u32 VERSION = 0x00010001;
    static constexpr u32 SET = 1u << 31;
    static constexpr u32 LINES = MIP_SSIP | MIP_MSIP | MIP_SEIP | MIP_MEIP;

    static constexpr u32 EDGES = MIP_SSIP | MIP_MSIP;

    u32 levels = 0;       // MEI and SEI as last written
    u32 edgeSet = 0;      // SSI/MSI writes waiting for the next tick
    u32 edgeClear = 0;

    bool read(u64 offset, u64 len, u64 &value) override {
        if (len != 4 || offset >= 12 || offset % 4) return false;
        value = offset == 0 ? VERSION : 0;
        return true;
    }

    bool write(u64 offset, u64 len, u64 value) override {
        if (len != 4 || offset >= 12 || offset % 4) return false;
        const u32 word = static_cast<u32>(value);
        if (offset == 0) return true;
        if (offset == 8) return false;
        if (word & ~(SET | LINES)) return false;
        const u32 bits = word & LINES;
        if (word & SET) {
            levels |= bits & ~EDGES;
            edgeSet |= bits & EDGES;
            edgeClear &= ~bits;
        } else {
            levels &= ~bits;
            edgeClear |= bits & EDGES;
            edgeSet &= ~bits;
        }
        return true;
    }

    u64 tick(Hart &hart) override {
        u64 &mip = hart.csrs.regs[MIP];
        mip = (levels & MIP_MEIP) ? (mip | MIP_MEIP) : (mip & ~MIP_MEIP);
        hart.csrs.seipLine = levels & MIP_SEIP;
        mip = (mip | edgeSet) & ~static_cast<u64>(edgeClear);
        edgeSet = edgeClear = 0;
        return NEVER;
    }
};

// Puts the rest of the platform an arch test expects around the ELF it was
// handed. An ELF only carries the parts of RAM that hold something, but the
// linker script gave the test the whole window: its stack sits in a hole
// between two PT_LOAD segments, so back every hole with RAM. Then add the two
// devices the model header goes looking for, with the UART's output going to
// `console` when there is one.
static void addPlatform(Hart &hart, Console *console) {
    std::vector<std::pair<u64, u64>> loaded;
    for (const auto &[base, region] : hart.memory.regions) {
        loaded.push_back({region.base, region.size});
    }
    for (usize i = 0; i + 1 < loaded.size(); ++i) {
        const u64 end = loaded[i].first + loaded[i].second;
        if (loaded[i + 1].first > end) {
            hart.memory.addRegion(end, loaded[i + 1].first - end);
        }
    }

    // The model header waits on LSR.THRE, which the device always reports,
    // and writes THR a byte at a time.
    auto uart = std::make_shared<Uart16550>();
    if (console) {
        uart->onTransmit = [console](u8 byte) { console->text += static_cast<char>(byte); };
    }
    hart.memory.addDevice(UART_BASE, UART_SIZE, uart);

    // mtime has to move for a test that arms mtimecmp and then waits on MTIP
    // (the Zawrs resume tests spin on WRS.NTO until it fires). The hart ticks
    // the CLINT itself at the top of every step, so nothing here drives it.
    // mtime ticks every 2 steps, as sail.json's instructions_per_tick has it:
    // a test that arms a timer and then runs on must see it fire where sail
    // did, or the interrupt lands in the middle of the wrong code.
    auto clint = std::make_shared<Clint>();
    clint->setStepsPerTick(SAIL_STEPS_PER_TICK);
    hart.memory.addDevice(CLINT_BASE, CLINT_SIZE, clint);
    hart.memory.addDevice(SIG_BASE, SimpleInterruptGenerator::SIZE,
                          std::make_shared<SimpleInterruptGenerator>());
}

// riscv-arch-test links a model-support section into every test it builds, and
// riscv-tests has nothing like it. Its presence is what tells the two suites
// apart: an arch test needs a longer step budget and reports its failures over
// the UART rather than in the halt code.
static bool isArchTest(const Elf &elf) {
    for (const auto &section : elf.sections) {
        if (section.name == ".text.rvmodel") return true;
    }
    return false;
}

// The tohost word lives at the start of the .tohost section.
static bool findTohost(const Elf &elf, u64 &addr) {
    for (const auto &section : elf.sections) {
        if (section.name == ".tohost") {
            addr = section.header.addr;
            return true;
        }
    }
    return false;
}

// Serves a proxy-kernel syscall whose block sits at `block` (see SYS_WRITE),
// appending what it writes to `out`. False when `block` is not one.
static bool proxySyscall(Hart &hart, u64 tohostAddr, u64 block, std::string &out) {
    if (block & 7) return false;
    try {
        const u64 which = hart.memory.read(block, 8, Access::Load);
        if (which != SYS_WRITE) return false;
        const u64 buf = hart.memory.read(block + 16, 8, Access::Load);
        const u64 len = hart.memory.read(block + 24, 8, Access::Load);
        for (u64 i = 0; i < len; ++i)
            out += static_cast<char>(hart.memory.read(buf + i, 1, Access::Load));
        hart.memory.write(block, 8, len, Access::Store);
        hart.memory.write(tohostAddr, 8, 0, Access::Store);
        hart.memory.write(tohostAddr + FROMHOST_OFFSET, 8, 1, Access::Store);
    } catch (const Exception &) {
        return false;
    }
    return true;
}

// Loads `path` into `hart` and runs it until it reports through tohost, faults,
// or burns through its step budget. A `maxSteps` of zero takes the default for
// whichever suite the ELF turns out to belong to. A non-null `tracer` gets a
// line per step; a non-null `console` collects the UART traffic of an arch
// test, and is left alone for a riscv-test, which has none.
// What to do with a commit record of each step: write it to a log, check it
// against Spike, both or neither.
struct Checks {
    std::ostream *commitLog = nullptr;
    bool cosim = false;
    std::string cosimIsa;
    std::string cosimLog;
    bool verbose = false;
    // Zimt (the draft memory-tagging extension), off unless --zimt.
    bool zimt = false;
};

static Result runElf(const fs::path &path, u64 maxSteps, Hart &hart,
                     Console *console = nullptr, const Tracer *tracer = nullptr,
                     const Checks &checks = {}) {
    Result result;

    Elf elf;
    try {
        elf = loadElf(path.c_str());
    } catch (const std::runtime_error &e) {
        result.detail = std::string("could not load ELF: ") + e.what();
        return result;
    }

    u64 tohostAddr = 0;
    if (!findTohost(elf, tohostAddr)) {
        result.detail = "ELF has no .tohost section";
        return result;
    }

    const bool arch = isArchTest(elf);
    if (!arch) {
        console = nullptr;
    }
    if (maxSteps == 0) {
        maxSteps = arch ? DEFAULT_ARCH_MAX_STEPS : DEFAULT_MAX_STEPS;
    }

    try {
        hart.loadElf(elf);
    } catch (const std::runtime_error &e) {
        result.detail = std::string("could not map ELF: ") + e.what();
        return result;
    }
    // An arch test wants a whole platform around it; a riscv-test wants only
    // the RAM its environment boots on beyond what the ELF carries.
    if (arch) addPlatform(hart, console);
    else addDram(hart);
    if (checks.zimt) hart.enableZimt();
    hart.reset(elf.header.entry);
    result.started = true;

    std::unique_ptr<CommitBuilder> builder;
    HartState hartState(hart);
    Commit commit;
#ifdef RVH_COSIM
    std::unique_ptr<Cosim> cosim;
    if (checks.cosim) {
        cosim = std::make_unique<Cosim>(checks.cosimIsa.empty() ? COSIM_DEFAULT_ISA : checks.cosimIsa,
                                        checks.cosimLog);
        cosim->addHartMemory(hart.memory);
        const std::string differs = cosim->start(hartState);
        if (checks.verbose && !differs.empty())
            std::cout << "how Spike differs from the hart at reset:\n" << differs;
    }
    if (cosim || checks.commitLog) builder = std::make_unique<CommitBuilder>(hart);
#else
    if (checks.commitLog) builder = std::make_unique<CommitBuilder>(hart);
#endif

    // Both the pass/fail halt and the HTIF console write land tohost in two
    // 32-bit stores (the low word, then a high word that says what the low
    // word means). Seen between those two stores, tohost holds only the low
    // half -- indistinguishable from a genuine one-word result -- so once the
    // low half lands, judgment waits for the high half rather than risk
    // reading a character mid-write as a verdict.
    bool tohostPending = false;

    for (result.steps = 0; result.steps < maxSteps; ++result.steps) {
        if (hart.halted) {
            // No CSRs or traps yet, so an ecall never reaches the test's
            // trap_vector and tohost stays zero. Read the exit code straight
            // out of a0, which RVTEST_PASS/RVTEST_FAIL set to 0 on success and
            // to (testnum << 1) | 1 on failure.
            const u64 code = hart.regs[10];
            if (code == 0) {
                result.status = Status::Pass;
            } else if (code & 1) {
                result.status = Status::Fail;
                result.detail = "test " + std::to_string(code >> 1) + " failed";
            } else {
                result.detail = "halted with unexpected a0=" + hex(code);
            }
            return result;
        }
        if (!tohostPending) {
            u64 tohost = 0;
            try {
                tohost = hart.memory.read(tohostAddr, 8, Access::Load);
            } catch (const Exception &) {
                result.detail = "tohost at " + hex(tohostAddr) + " is not mapped";
                return result;
            }

            if (tohost != 0) {
                if (tohost == TOHOST_PASS) {
                    result.status = Status::Pass;
                    return result;
                } else if ((tohost & HTIF_TAG_MASK) == HTIF_CONSOLE_TAG) {
                    if (console) console->text += static_cast<char>(tohost & 0xff);
                    hart.memory.write(tohostAddr, 8, 0, Access::Store);
#ifdef RVH_COSIM
                    // The acknowledgement goes behind the hart's back, so
                    // the reference has to be told of it.
                    if (cosim) {
                        const u64 zero = 0;
                        cosim->writeMemory(tohostAddr, reinterpret_cast<const u8 *>(&zero), 8);
                    }
#endif
                } else if (tohost & 1) {
                    result.status = Status::Fail;
                    // riscv-tests puts the number of the self-test that failed in
                    // the halt code. An arch test always halts with a plain 3 and
                    // has already said what went wrong over the UART.
                    const std::string reported = console ? console->summary() : "";
                    result.detail = reported.empty()
                            ? "test " + std::to_string(tohost >> 1) + " failed"
                            : reported;
                    return result;
                } else if (!proxySyscall(hart, tohostAddr, tohost, result.output)) {
                    result.detail = "unsupported HTIF request (tohost=" + hex(tohost) + ")";
                    return result;
                } else {
#ifdef RVH_COSIM
                    // As with the console acknowledgement: the reference has
                    // to see what the host wrote behind the hart's back.
                    if (cosim) {
                        const u64 words[3] = {hart.memory.read(tohost, 8, Access::Load), 0, 1};
                        cosim->writeMemory(tohost, reinterpret_cast<const u8 *>(&words[0]), 8);
                        cosim->writeMemory(tohostAddr, reinterpret_cast<const u8 *>(&words[1]), 8);
                        cosim->writeMemory(tohostAddr + FROMHOST_OFFSET,
                                           reinterpret_cast<const u8 *>(&words[2]), 8);
                    }
#endif
                }
            }
        }

        // The trace reports what the step changed, so the state it starts
        // from has to be captured before taking it. Following the two halves
        // of a tohost write needs the same look ahead, since a store's
        // operands are gone once it has retired.
        u64 before[NUM_REGS];
        const u64 tracePc = hart.pc;
        u32 traceRaw = 0;
        if (tracer || console) {
            try {
                traceRaw = hart.memory.fetch(tracePc);
            } catch (const Exception &) {
                // The step is about to trap on this same fetch, and the trace
                // line will say so.
            }
        }
        if (tracer) {
            for (usize i = 0; i < NUM_REGS; ++i) before[i] = hart.regs[i];
        }
        const Instr instr{traceRaw};
        const bool store = console && instr.opcode() == OPCODE_STORE;
        u64 storeAddr = 0;
        if (store) {
            storeAddr = hart.regs[instr.rs1()] + instr.immS();
        }

        if (builder) builder->begin();
        try {
            hart.step();
        } catch (const Exception &e) {
            result.detail = std::string(exceptionName(e.code)) + " at pc=" + hex(hart.pc);
            return result;
        }
        if (builder && builder->end(commit)) {
            if (checks.commitLog) writeCommitLog(*checks.commitLog, commit);
#ifdef RVH_COSIM
            if (cosim) {
                if (auto report = cosim->step(commit, hartState)) {
                    result.status = Status::Diverged;
                    result.report = *report;
                    const std::string csrs = cosim->compareCsrs(hartState);
                    if (!csrs.empty()) result.report += "every CSR that differs now:\n" + csrs;
                    result.detail = report->substr(0, report->find('\n'));
                    if (result.detail.rfind("cosim: ", 0) == 0) result.detail.erase(0, 7);
                    return result;
                }
            }
#endif
        }

        if (store && !hart.trapped) {
            if (storeAddr == tohostAddr) {
                tohostPending = true;
            } else if (storeAddr == tohostAddr + 4) {
                tohostPending = false;
            }
        }
        if (tracer) {
            tracer->line(hart, result.steps, tracePc, traceRaw, before);
        }
    }

    result.status = Status::Timeout;
    result.detail = "no result after " + std::to_string(maxSteps) + " steps";
    return result;
}

// A test and the suite its tally belongs in.
struct TestCase {
    fs::path path;
    std::string suite;
};

// "rv64ui-p-add" belongs to the "rv64ui-p" suite.
static std::string suiteName(const std::string &name) {
    size_t p = name.find("-p-");
    size_t v = name.find("-v-");
    size_t end = std::min(p == std::string::npos ? name.size() : p + 2,
                          v == std::string::npos ? name.size() : v + 2);
    return name.substr(0, end);
}

// riscv-tests binaries sit alongside their .dump disassembly in the isa
// directory. This is an RV64GC hart, so the rv32 suites (wrong ELF class) and
// the hypervisor suites (they need the H extension) are left out.
static std::vector<TestCase> discoverTests(const fs::path &dir) {
    std::vector<TestCase> tests;
    for (const auto &entry : fs::directory_iterator(dir)) {
        if (!entry.is_regular_file()) continue;

        const fs::path &path = entry.path();
        if (path.has_extension()) continue;

        const std::string name = path.filename().string();
        if (name.rfind("rv64", 0) != 0) continue;
        if (name.find("-p-") == std::string::npos
                && name.find("-v-") == std::string::npos) {
            continue;
        }
        tests.push_back({path, suiteName(name)});
    }
    std::sort(tests.begin(), tests.end(),
              [](const TestCase &a, const TestCase &b) { return a.path < b.path; });
    return tests;
}

// Takes the ELFs of one suite directory, one group at a time, so that
// "rv64i/I/I-add-00.elf" is reported as the add test of the arch-I group. A
// group that was never built is skipped rather than being an error: which
// groups exist depends on what the config claims.
template <usize N>
static void collectArchGroups(std::vector<TestCase> &tests, const fs::path &dir,
                              const char *const (&groups)[N]) {
    for (const char *group : groups) {
        const fs::path subdir = dir / group;
        if (!fs::is_directory(subdir)) continue;

        for (const auto &entry : fs::directory_iterator(subdir)) {
            if (!entry.is_regular_file()) continue;
            if (entry.path().extension() != ".elf") continue;
            tests.push_back({entry.path(), std::string("arch-") + group});
        }
    }
}

// The unprivileged and privileged groups live in sibling suite directories, so
// both trees are walked from the work tree's elfs root.
static std::vector<TestCase> discoverArchTests(const fs::path &dir) {
    std::vector<TestCase> tests;
    collectArchGroups(tests, dir / "rv64i", ARCH_UNPRIV_GROUPS);
    collectArchGroups(tests, dir / "priv", ARCH_PRIV_GROUPS);
    std::sort(tests.begin(), tests.end(),
              [](const TestCase &a, const TestCase &b) { return a.path < b.path; });
    return tests;
}

static void dumpRegs(const Hart &hart) {
    std::cout << "  registers:\n";
    for (usize i = 0; i < NUM_REGS; i += 4) {
        std::cout << "   ";
        for (usize j = i; j < i + 4; ++j) {
            std::cout << " " << std::setw(4) << std::right << REG_NAMES[j] << "="
                      << std::setw(16) << std::setfill('0') << std::right
                      << std::hex << hart.regs[j] << std::setfill(' ');
        }
        std::cout << std::dec << "\n";
    }
}

static int runSingle(const fs::path &path, u64 maxSteps, bool trace, const Checks &checks) {
    Hart hart;
    Tracer tracer;
    if (trace) {
        tracer.load(path);
        tracer.header();
    }

    Console console;
    Result result = runElf(path, maxSteps, hart, &console,
                           trace ? &tracer : nullptr, checks);
    if (trace) std::cout << "\n";
    std::cout << result.output;

    std::cout << path.string() << ": " << statusText(result.status);
    if (!result.detail.empty()) {
        std::cout << " (" << result.detail << ")";
    }
    std::cout << "\n";
    if (result.started) {
        std::cout << "  steps: " << std::dec << result.steps << "\n";
        std::cout << "  pc:    " << hex(hart.pc) << "\n";
        if (hart.zimt) {
            std::cout << "  zimt:  " << hart.tagStats.checkedAccesses << " checked accesses, "
                      << hart.tagStats.tagLoads << " tag loads, " << hart.tagStats.tagStores
                      << " tag stores, " << hart.tagStats.mismatches << " mismatches\n";
        }
        if (!result.report.empty()) std::cout << result.report;
        if (result.status != Status::Pass) {
            dumpRegs(hart);
        }
    }
    // An arch test writes its own account of the failure, which says a good
    // deal more than the registers do.
    if (!console.text.empty() && result.status != Status::Pass) {
        std::cout << "  console:\n";
        std::istringstream lines(console.text);
        std::string line;
        while (std::getline(lines, line)) {
            std::cout << "    " << line << "\n";
        }
    }
    return result.status == Status::Pass ? 0 : 1;
}

struct Tally {
    u64 passed = 0;
    u64 total = 0;
};

// Collects the tests of one suite, saying so and carrying on if that suite has
// not been built -- there is no reason a missing arch-test work tree should
// stop the riscv-tests from running.
static void collect(std::vector<TestCase> &tests, const fs::path &dir,
                    std::vector<TestCase> (*discover)(const fs::path &),
                    const char *buildWith) {
    std::vector<TestCase> found;
    try {
        found = discover(dir);
    } catch (const fs::filesystem_error &e) {
        std::cerr << "Could not read " << dir << ": " << e.what() << "\n";
    }
    if (found.empty()) {
        std::cerr << "No tests found in " << dir << "\n"
                  << "Build the suite first with: make " << buildWith << "\n\n";
        return;
    }
    std::cout << "Running " << found.size() << " tests from " << dir.string()
              << "\n";
    tests.insert(tests.end(), found.begin(), found.end());
}

static int runAll(const fs::path &isaDir, const fs::path &archDir, u64 maxSteps,
                  bool verbose, const Checks &checks) {
    std::vector<TestCase> tests;
    collect(tests, isaDir, discoverTests, "riscv-tests");
    collect(tests, archDir, discoverArchTests, "riscv-arch-test");
    if (tests.empty()) return 2;
    std::cout << "\n";

    std::map<std::string, Tally> suites;
    u64 counts[STATUS_COUNT] = {};
    usize width = 0;
    for (const auto &test : tests) {
        width = std::max(width, test.path.filename().string().size());
    }

    for (const auto &test : tests) {
        Hart hart;
        Console console;
        Result result = runElf(test.path, maxSteps, hart, &console, nullptr, checks);

        Tally &tally = suites[test.suite];
        tally.total += 1;
        if (result.status == Status::Pass) tally.passed += 1;
        counts[static_cast<int>(result.status)] += 1;

        if (verbose || result.status != Status::Pass) {
            std::cout << "  " << std::setw(static_cast<int>(width)) << std::left
                      << test.path.filename().string() << "  " << std::setw(7)
                      << std::left << statusText(result.status);
            if (!result.detail.empty()) {
                std::cout << "  " << result.detail;
            }
            std::cout << "\n";
        }
    }

    std::cout << "\n";
    for (const auto &[suite, tally] : suites) {
        std::cout << "  " << std::setw(24) << std::left << suite
                  << tally.passed << "/" << tally.total << "\n";
    }

    const u64 passed = counts[static_cast<int>(Status::Pass)];
    std::cout << "\n  " << passed << "/" << tests.size() << " passed"
              << "   " << counts[static_cast<int>(Status::Fail)] << " failed"
              << "   " << counts[static_cast<int>(Status::Timeout)] << " timed out"
              << "   " << counts[static_cast<int>(Status::Error)] << " errored";
    if (checks.cosim)
        std::cout << "   " << counts[static_cast<int>(Status::Diverged)] << " diverged from Spike";
    std::cout << "\n";

    return passed == tests.size() ? 0 : 1;
}

static void usage(const char *program) {
    std::cout
        << "Usage: " << program << " [options] [elf]\n\n"
        << "Runs the riscv-tests and riscv-arch-test ISA suites on the simulated\n"
        << "Hart. With an ELF path, runs just that file and reports it in detail.\n\n"
        << "Options:\n"
        << "  --isa-dir DIR    directory holding riscv-tests (default "
        << DEFAULT_ISA_DIR << ")\n"
        << "  --arch-dir DIR   directory holding riscv-arch-test (default\n"
        << "                   " << DEFAULT_ARCH_DIR << ")\n"
        << "  --max-steps N    steps before a test times out (default "
        << DEFAULT_MAX_STEPS << "\n"
        << "                   for a riscv-test, " << DEFAULT_ARCH_MAX_STEPS
        << " for an arch test)\n"
        << "  --ram MIB        RAM a riscv-test-style ELF gets at 0x80000000\n"
        << "                   (default " << (DRAM_SIZE >> 20) << ")\n"
        << "  --trace          print every instruction as it runs (needs an ELF)\n"
        << "  --commit-log F   write each step to F in spike's --log-commits format\n"
        << "                   (needs an ELF)\n"
#ifdef RVH_COSIM
        << "  --cosim          check every step against Spike in lockstep; a test\n"
        << "                   whose run differs is DIVERGED, with a report\n"
        << "  --cosim-isa ISA  Spike's ISA string (default: the hart's)\n"
        << "  --cosim-log F    Spike's own commit log (needs an ELF)\n"
#endif
        << "  --zimt           implement Zimt, the draft memory-tagging extension\n"
        << "  -v, --verbose    print a line for every test, not just failures\n"
        << "  -h, --help       show this message\n";
}

int main(int argc, char **argv) {
    fs::path isaDir = DEFAULT_ISA_DIR;
    fs::path archDir = DEFAULT_ARCH_DIR;
    // Zero leaves the budget to runElf, which knows which suite the ELF is
    // from; --max-steps overrides it for every test.
    u64 maxSteps = 0;
    bool verbose = false;
    bool trace = false;
    fs::path single;
    Checks checks;
    std::string commitLogPath;

    for (int i = 1; i < argc; ++i) {
        const std::string arg = argv[i];
        if (arg == "-h" || arg == "--help") {
            usage(argv[0]);
            return 0;
        } else if (arg == "-v" || arg == "--verbose") {
            verbose = true;
        } else if (arg == "--trace") {
            trace = true;
        } else if (arg == "--zimt") {
            checks.zimt = true;
#ifdef RVH_COSIM
        } else if (arg == "--cosim") {
            checks.cosim = true;
#endif
        } else if (arg == "--commit-log" || arg == "--cosim-isa" || arg == "--cosim-log") {
            if (i + 1 >= argc) {
                std::cerr << arg << " needs an argument\n";
                return 2;
            }
            const std::string value = argv[++i];
            if (arg == "--commit-log") commitLogPath = value;
            else if (arg == "--cosim-isa") checks.cosimIsa = value;
            else checks.cosimLog = value;
        } else if (arg == "--isa-dir" || arg == "--arch-dir"
                || arg == "--max-steps" || arg == "--ram") {
            if (i + 1 >= argc) {
                std::cerr << arg << " needs an argument\n";
                return 2;
            }
            if (arg == "--isa-dir") {
                isaDir = argv[++i];
            } else if (arg == "--arch-dir") {
                archDir = argv[++i];
            } else if (arg == "--ram") {
                dramSize = std::strtoull(argv[++i], nullptr, 0) << 20;
            } else {
                maxSteps = std::strtoull(argv[++i], nullptr, 0);
            }
        } else if (arg.size() > 1 && arg[0] == '-') {
            std::cerr << "Unknown option " << arg << "\n";
            usage(argv[0]);
            return 2;
        } else if (single.empty()) {
            single = arg;
        } else {
            std::cerr << "Only one ELF file may be given\n";
            return 2;
        }
    }

    checks.verbose = verbose;
    if (!single.empty()) {
        std::ofstream commitLog;
        if (!commitLogPath.empty()) {
            commitLog.open(commitLogPath);
            if (!commitLog) {
                std::cerr << "cannot write " << commitLogPath << "\n";
                return 2;
            }
            checks.commitLog = &commitLog;
        }
        return runSingle(single, maxSteps, trace, checks);
    }
    if (trace || !commitLogPath.empty() || !checks.cosimLog.empty()) {
        std::cerr << "--trace, --commit-log and --cosim-log need a single ELF file to run\n";
        return 2;
    }
    return runAll(isaDir, archDir, maxSteps, verbose, checks);
}
