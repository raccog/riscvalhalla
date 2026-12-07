// The Verilator testbench for the RTL hart (rtl/core.sv, or the self-test's
// rtl/tb/smoke_core.sv; both are built as the model Vcore). It loads an ELF
// into the interpreter's Memory, serves the core's two buses from it, and
// turns each RVFI record into the same Commit the interpreter makes, so the
// existing checker (Cosim, against Spike) and commit log work unchanged. The
// port contract it relies on is spelled out at the top of rtl/core.sv.
//
//   sim [options] <elf>...
//     --max-cycles N       budget per ELF before a timeout (default 2000000)
//     --cosim              check every step against Spike (needs make with Spike)
//     --cosim-isa ISA      the extensions Spike is given; while the core has
//                          only part of the ISA, narrow it (default rv64imacb_zicond_zicsr_zifencei_zicntr_zihpm_zicclsm_zca_zcb)
//     --cosim-priv MODES   Spike's privilege modes, MU until the core has S
//     --cosim-log FILE     Spike's own commit log, for a side-by-side
//     --commit-log FILE    ours, in Spike's --log-commits format
//     --wave FILE.fst      a waveform (one ELF at a time)
//     --mem-latency N      cycles from request to response (default 1)
//     --mem-stall P        hold ready low on P percent of cycles, at random
//     --seed N             for --mem-stall
//     --ram MIB            RAM from 0x80000000 (default 4, as riscv-tests want)
//     -v                   more about each run: how Spike differs at reset
//
// The result of each ELF comes from HTIF's tohost word, as riscv-tests
// report it: 1 passes, any other odd value fails (test number in the upper
// bits), and a console write (tag 0x0101) prints a character. The write is
// judged when a retired store reaches tohost's upper half, which the
// environment writes last. Exit status 0 when every ELF passed, 1 otherwise.
//
// The devices are the interpreter's own, at the platform's addresses: a
// CLINT, a PLIC and a 16550 UART on PLIC source 10, whose output goes to the
// console. They sit on the data bus beside RAM, and the interrupt lines they
// raise drive irq_*, as they drive mip in the interpreter. They tick, and
// mtime moves, only when a step retires, as they would between the
// interpreter's steps; the core reports in rvfi_irq which lines each step
// sampled, and Spike is handed those and every device access the step made.

#include "Vcore.h"
#include "verilated.h"
#include "verilated_fst_c.h"

#include "commit.h"
#include "elf.h"
#include "platform.h"
#include "rv64gc.h"
#ifdef RVH_COSIM
#include "cosim.h"
#endif

#include <cinttypes>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <deque>
#include <fstream>
#include <iostream>
#include <memory>
#include <optional>
#include <random>
#include <string>
#include <vector>

// Simulation time lives in the VerilatedContext (ctx.timeInc). libverilated
// still refers to the legacy sc_time_stamp() as a weak symbol, which Apple's
// linker will not leave undefined in a static link, so define it.
double sc_time_stamp() { return 0; }

namespace {

constexpr u64 DRAM_BASE = 0x80000000;
constexpr u64 TOHOST_PASS = 1;
constexpr u64 HTIF_CONSOLE_TAG = 0x0101000000000000ull;
constexpr u64 HTIF_TAG_MASK = 0xffff000000000000ull;
constexpr u64 FROMHOST_OFFSET = 64;
constexpr unsigned RESET_CYCLES = 5;
// After the bus sees a store to tohost, the core has this long to retire it.
constexpr u64 TOHOST_RETIRE_WINDOW = 1000;

struct Options {
    u64 maxCycles = 2000000;
    bool cosim = false;
    std::string cosimIsa = "rv64imafdcb_zicond_zicsr_zifencei_zicntr_zihpm_zicclsm_zca_zcb_zcd_svinval_svnapot_svpbmt_zfa_zfhmin_zicbom_zicboz_zicbop_zimop_zcmop_zawrs_zihintpause_zihintntl_sstc_sscofpmf_smstateen_ssnpm";
    std::string cosimPriv = "MSU";
    std::string cosimLog;
    std::string commitLog;
    std::string wave;
    unsigned memLatency = 1;
    unsigned memStall = 0;
    unsigned seed = 1;
    u64 ramMiB = 4;
    bool verbose = false;
    std::vector<std::string> elfs;
};

std::string hex(u64 value) {
    char buf[24];
    std::snprintf(buf, sizeof buf, "0x%016" PRIx64, value);
    return buf;
}

// The fetch faults, which, like an interrupt, leave no instruction behind.
bool fetchFault(u64 cause) {
    return cause == EXCEPTION_INSTR_ACCESS || cause == EXCEPTION_INSTR_PAGE
        || cause == EXCEPTION_INSTR_GUEST_PAGE;
}

// One bus: requests taken at a clock edge, each answered `latency` cycles
// later, in order. The access itself happens when the request is taken.
struct Bus {
    struct Response {
        u64 due;
        u64 rdata;
        bool err;
    };
    std::deque<Response> queue;
    bool ready = false;
};

// The model's architectural state, read through the core's debug ports.
// Each read sets an address and evaluates without a clock edge.
struct RtlState : ArchState {
    Vcore &top;
    Memory &memory;
    u64 nextPc = 0;     // the last step's pc_wdata: where the core is now

    RtlState(Vcore &top, Memory &memory) : top(top), memory(memory) {}

    u64 pc() override { return nextPc; }
    u64 priv() override { return top.dbg_priv; }
    u64 x(unsigned reg) override {
        if (reg == 0) return 0;
        top.dbg_x_addr = reg;
        top.eval();
        return top.dbg_x_data;
    }
    u64 f(unsigned reg) override {
        top.dbg_f_addr = reg;
        top.eval();
        return top.dbg_f_data;
    }
    // No V yet: add a dbg_v port with it.
    void v(unsigned, u8 *out) override { std::memset(out, 0, VLEN_BYTES); }
    std::optional<u64> csr(unsigned addr) override {
        top.dbg_csr_addr = addr;
        top.eval();
        if (!top.dbg_csr_exists) return std::nullopt;
        return top.dbg_csr_data;
    }
    std::vector<u16> csrs() override {
        std::vector<u16> out;
        for (unsigned a = 0; a < CSR_REGS; ++a)
            if (csr(a)) out.push_back(static_cast<u16>(a));
        return out;
    }
    // Physical addresses only, until the core translates: then this needs
    // the core's view of satp (a debug read of the walk, or a walk here).
    // Translated as the core's loads and stores are (MPRV applied), by an
    // Sv39 walk that only follows the tables: whether the access would be
    // allowed is not this function's question.
    bool readMemory(u64 vaddr, u8 *out, u64 len, u64 &paddr) override {
        const auto mstatus = csr(MSTATUS), satp = csr(SATP);
        u64 mode = priv();
        if (mode == 3 && mstatus && (*mstatus >> 17) & 1) mode = (*mstatus >> 11) & 3;
        paddr = vaddr;
        if (mode != 3 && satp && (*satp >> 60) == 8) {
            u64 table = (*satp & ((1ull << 44) - 1)) << 12;
            bool found = false;
            for (int level = 2; level >= 0; --level) {
                const u64 at = table + ((vaddr >> (12 + 9 * level)) & 0x1ff) * 8;
                if (!memory.inRam(at, 8)) return false;
                const u64 pte = memory.read(at, 8, Access::Load);
                if (!(pte & 1)) return false;
                const u64 ppn = (pte >> 10) & ((1ull << 44) - 1);
                if (pte & 0xe) {
                    const u64 keep = level ? (1ull << (9 * level)) - 1 : (pte >> 63) ? 0xf : 0;
                    paddr = (((ppn & ~keep) | ((vaddr >> 12) & keep)) << 12) | (vaddr & 0xfff);
                    found = true;
                    break;
                }
                table = ppn << 12;
            }
            if (!found) return false;
        }
        if (!memory.inRam(paddr, len)) return false;
        for (u64 i = 0; i < len; ++i) out[i] = static_cast<u8>(memory.read(paddr + i, 1, Access::Load));
        return true;
    }
};

enum class Status { Pass, Fail, Diverged, Timeout, Error };

const char *statusName(Status s) {
    switch (s) {
    case Status::Pass: return "PASS";
    case Status::Fail: return "FAIL";
    case Status::Diverged: return "DIVERGED";
    case Status::Timeout: return "TIMEOUT";
    case Status::Error: return "ERROR";
    }
    return "?";
}

struct Result {
    Status status = Status::Error;
    std::string detail;
    u64 cycles = 0;
    u64 steps = 0;
};

class Testbench {
public:
    Testbench(const Options &opt, VerilatedContext &ctx) : opt(opt), ctx(ctx), rng(opt.seed) {}

    Result run(const std::string &path);

private:
    const Options &opt;
    VerilatedContext &ctx;
    std::mt19937 rng;

    std::unique_ptr<Vcore> top;
    std::unique_ptr<VerilatedFstC> wave;
    // A hart that never runs: the devices drive its mip and count time by its
    // stepCount, and its memory is the one both buses read.
    Hart shadow;
    Memory &memory = shadow.memory;
    std::shared_ptr<Clint> clint = std::make_shared<Clint>();
    std::shared_ptr<Plic> plic = std::make_shared<Plic>();
    std::shared_ptr<Uart16550> uart = std::make_shared<Uart16550>();
    std::vector<DeviceAccess> io;   // device accesses since the last RVFI record
    u64 idle = 0;                   // cycles a WFI has waited, which count as steps
    std::unique_ptr<RtlState> state;
#ifdef RVH_COSIM
    std::unique_ptr<Cosim> cosim;
#endif
    std::ofstream commitLog;
    Bus imem, dmem;
    u64 cycle = 0;
    u64 tohost = 0;
    u64 busTohostCycle = 0;     // when the bus last saw tohost's upper half stored, or 0
    std::string console;

    void tick();
    void serveRequests();
    bool stall() { return opt.memStall && std::uniform_int_distribution<unsigned>(0, 99)(rng) < opt.memStall; }
    Commit commitFromRvfi();
    u64 storePaddr = 0;             // where the last RVFI record's store went
    std::optional<Result> checkTohost(const Commit &c);
    void hostWrite(u64 addr, u64 value);
};

// Drives this cycle's inputs, takes the clock edge, and dumps both phases.
void Testbench::tick() {
    const bool rst = cycle < RESET_CYCLES;
    top->rst = rst;
    // In reset nothing is accepted, so no response can be left over for a
    // request the core never saw taken.
    imem.ready = !rst && !stall();
    dmem.ready = !rst && !stall();
    top->imem_req_ready = imem.ready;
    top->dmem_req_ready = dmem.ready;
    top->imem_rsp_valid = 0;
    top->dmem_rsp_valid = 0;
    if (!imem.queue.empty() && imem.queue.front().due <= cycle) {
        top->imem_rsp_valid = 1;
        top->imem_rsp_rdata = static_cast<u32>(imem.queue.front().rdata);
        top->imem_rsp_err = imem.queue.front().err;
        imem.queue.pop_front();
    }
    if (!dmem.queue.empty() && dmem.queue.front().due <= cycle) {
        top->dmem_rsp_valid = 1;
        top->dmem_rsp_rdata = dmem.queue.front().rdata;
        top->dmem_rsp_err = dmem.queue.front().err;
        dmem.queue.pop_front();
    }
    const u64 mip = shadow.csrs.regs[MIP];
    top->irq_mei = (mip & MIP_MEIP) != 0;
    top->irq_mti = (mip & MIP_MTIP) != 0;
    top->irq_msi = (mip & MIP_MSIP) != 0;
    top->irq_sei = shadow.csrs.seipLine;
    // mtime ticks every 2 steps, as the interpreter's CLINT does in the
    // front ends (sail's instructions_per_tick). Counting steps rather than
    // cycles keeps it still between a step's EXEC and its RVFI record, so the
    // time a CSR read sees is the one the commit hands Spike.
    top->mtime = clint->mtime();

    top->clk = 0;
    top->eval();
    if (wave) wave->dump(2 * cycle);
}

// The requests taken at the coming edge: valid from the core, ready from us.
void Testbench::serveRequests() {
    if (top->imem_req_valid && imem.ready) {
        const u64 addr = top->imem_req_addr;
        Bus::Response r{cycle + opt.memLatency, 0, false};
        try {
            r.rdata = memory.fetch(addr);
        } catch (const Exception &) {
            r.err = true;
        }
        imem.queue.push_back(r);
    }
    if (top->dmem_req_valid && dmem.ready) {
        const u64 addr = top->dmem_req_addr;
        const u64 size = top->dmem_req_size;
        Bus::Response r{cycle + opt.memLatency, 0, false};
        if (size < 1 || size > 8) {
            r.err = true;
        } else {
            try {
                if (top->dmem_req_we) {
                    memory.write(addr, size, top->dmem_req_wdata, Access::Store);
                    if (addr < tohost + 8 && addr + size > tohost + 4) busTohostCycle = cycle;
                } else {
                    r.rdata = memory.read(addr, size, Access::Load);
                }
            } catch (const Exception &) {
                r.err = true;
            }
        }
        dmem.queue.push_back(r);
    }
}

Commit Testbench::commitFromRvfi() {
    Commit c;
    c.order = top->rvfi_order;
    c.pc = top->rvfi_pc_rdata;
    c.nextPc = top->rvfi_pc_wdata;
    c.trap = top->rvfi_trap;
    c.interrupt = top->rvfi_trap && top->rvfi_intr;
    c.cause = top->rvfi_cause;
    c.tval = top->rvfi_tval;
    c.priv = top->rvfi_mode;
    const u32 insn = top->rvfi_insn;
    if (c.interrupt || (c.trap && fetchFault(c.cause))) {
        c.insn = 0;
        c.insnLen = 0;
    } else if ((insn & 3) == 3) {
        c.insn = insn;
        c.insnLen = 4;
    } else {
        c.insn = insn & 0xffff;
        c.insnLen = 2;
    }
    if (top->rvfi_rd_addr) c.xWrites.push_back({static_cast<u8>(top->rvfi_rd_addr), top->rvfi_rd_wdata});
    if (top->rvfi_frd_we) c.fWrites.push_back({static_cast<u8>(top->rvfi_frd_addr), top->rvfi_frd_wdata});
    if (top->rvfi_csr_we) c.csrWrites.push_back({static_cast<u16>(top->rvfi_csr_addr), top->rvfi_csr_wdata});
    // An AMO reads, then writes: the load first, as the interpreter logs it.
    if (top->rvfi_mem_load)
        c.mem.push_back({top->rvfi_mem_addr, top->rvfi_mem_size, top->rvfi_mem_rdata, false});
    if (top->rvfi_mem_store)
        c.mem.push_back({top->rvfi_mem_addr, top->rvfi_mem_size, top->rvfi_mem_wdata, true});
    storePaddr = top->rvfi_mem_store ? top->rvfi_mem_paddr : 0;
    c.irq = top->rvfi_irq & COMMIT_IRQ_MASK;
    c.time = top->mtime;
    c.io = std::move(io);
    io.clear();
    return c;
}

// A write the host makes behind the core's back, which Spike must see too.
void Testbench::hostWrite(u64 addr, u64 value) {
    memory.write(addr, 8, value, Access::Store);
#ifdef RVH_COSIM
    if (cosim) cosim->writeMemory(addr, reinterpret_cast<const u8 *>(&value), 8);
#endif
}

// Judges tohost once a retired store has written its upper half.
std::optional<Result> Testbench::checkTohost(const Commit &c) {
    // By physical address: code under translation stores to tohost through
    // a virtual one.
    bool upper = false;
    for (const MemAccess &a : c.mem)
        if (a.store && storePaddr < tohost + 8 && storePaddr + a.len > tohost + 4) upper = true;
    if (!upper) return std::nullopt;
    busTohostCycle = 0;
    const u64 value = memory.read(tohost, 8, Access::Load);
    Result r;
    if (value == TOHOST_PASS) {
        r.status = Status::Pass;
        return r;
    }
    if ((value & HTIF_TAG_MASK) == HTIF_CONSOLE_TAG) {
        console += static_cast<char>(value & 0xff);
        hostWrite(tohost, 0);
        hostWrite(tohost + FROMHOST_OFFSET, 1);
        return std::nullopt;
    }
    if (value & 1) {
        r.status = Status::Fail;
        r.detail = "test " + std::to_string(value >> 1) + " failed";
        return r;
    }
    r.detail = "unsupported HTIF request (tohost=" + hex(value) + ")";
    return r;
}

Result Testbench::run(const std::string &path) {
    Result result;
    Elf elf;
    try {
        elf = loadElf(path.c_str());
        memory.loadElf(elf);
    } catch (const std::exception &e) {
        result.detail = std::string("could not load ELF: ") + e.what();
        return result;
    }
    bool found = false;
    for (const auto &section : elf.sections)
        if (section.name == ".tohost") {
            tohost = section.header.addr;
            found = true;
        }
    if (!found) {
        result.detail = "ELF has no .tohost section";
        return result;
    }
    // RAM around the ELF's segments, as far as --ram reaches.
    u64 end = DRAM_BASE;
    for (const auto &[base, region] : memory.regions) end = std::max(end, region.base + region.size);
    if (end < DRAM_BASE + opt.ramMiB * 0x100000) memory.addRegion(end, DRAM_BASE + opt.ramMiB * 0x100000 - end);

    memory.addDevice(PLATFORM_CLINT_BASE, CLINT_SIZE, clint);
    memory.addDevice(PLATFORM_PLIC_BASE, PLIC_SIZE, plic);
    memory.addDevice(PLATFORM_UART_BASE, PLATFORM_UART_SIZE, uart);
    uart->onInterruptChange = [plic = plic](bool high) { plic->setLevel(PLATFORM_UART_IRQ, high); };
    uart->onTransmit = [this](u8 ch) { console += static_cast<char>(ch); };
    clint->setStepsPerTick(2);
    memory.ioLog = &io;
    memory.tickDevices(shadow, 0);

    top = std::make_unique<Vcore>(&ctx);
    if (!opt.wave.empty()) {
        ctx.traceEverOn(true);
        wave = std::make_unique<VerilatedFstC>();
        top->trace(wave.get(), 99);
        wave->open(opt.wave.c_str());
    }
    if (!opt.commitLog.empty()) commitLog.open(opt.commitLog);
    top->boot_addr = elf.header.entry;
    state = std::make_unique<RtlState>(*top, memory);
    state->nextPc = elf.header.entry;

    // Reset, after which the core's state is what Spike starts from.
    for (cycle = 0; cycle < RESET_CYCLES; ++cycle) {
        tick();
        serveRequests();
        top->clk = 1;
        top->eval();
        if (wave) wave->dump(2 * cycle + 1);
    }
#ifdef RVH_COSIM
    if (opt.cosim) {
        cosim = std::make_unique<Cosim>(opt.cosimIsa, opt.cosimLog, opt.cosimPriv);
        cosim->addHartMemory(memory);
        const std::string differs = cosim->start(*state);
        if (opt.verbose && !differs.empty()) std::cout << "how Spike differs from the core at reset:\n" << differs;
    }
#endif

    auto finish = [&](Result r) {
        if (!console.empty()) r.detail = "console: " + console + (r.detail.empty() ? "" : "\n" + r.detail);
        r.cycles = cycle;
        r.steps = result.steps;
        if (wave) wave->close();
        top->final();
        return r;
    };

    for (; cycle < opt.maxCycles; ++cycle) {
        tick();
        serveRequests();
        const bool sleeping = top->sleeping;
        top->clk = 1;
        top->eval();
        if (wave) wave->dump(2 * cycle + 1);
        // The step this edge retired, if any, taken at once: the devices
        // then tick before the next step's FETCH decides on interrupts, so
        // that it decides on the time (and lines) that step's commit hands
        // Spike, which works out Sstc's STIP from that time itself.
        const bool retired = top->rvfi_valid;
        Commit c;
        if (retired) c = commitFromRvfi();
        if (sleeping) {
            ++idle;
            shadow.stepCount = result.steps + idle;
            memory.tickDevices(shadow, shadow.stepCount);
        }

        if (busTohostCycle && cycle - busTohostCycle > TOHOST_RETIRE_WINDOW) {
            Result r;
            r.detail = "the core stored to tohost at cycle " + std::to_string(busTohostCycle)
                     + " but no RVFI record reports that store";
            return finish(r);
        }
        if (!retired) continue;

        if (c.order != result.steps) {
            Result r;
            r.detail = "RVFI order " + std::to_string(c.order) + " where " + std::to_string(result.steps)
                     + " was due";
            return finish(r);
        }
        ++result.steps;
        shadow.stepCount = result.steps + idle;
        memory.tickDevices(shadow, shadow.stepCount);
        c.nextPriv = static_cast<u8>(top->dbg_priv);
        state->nextPc = c.nextPc;
        if (commitLog.is_open()) writeCommitLog(commitLog, c);
#ifdef RVH_COSIM
        if (cosim) {
            if (const auto report = cosim->step(c, *state)) {
                Result r;
                r.status = Status::Diverged;
                r.detail = *report;
                return finish(r);
            }
        }
#endif
        if (auto r = checkTohost(c)) return finish(*r);
    }
    Result r;
    r.status = Status::Timeout;
    r.detail = "no result after " + std::to_string(opt.maxCycles) + " cycles; last pc "
             + hex(state->nextPc);
    return finish(r);
}

[[noreturn]] void usage(const char *msg = nullptr) {
    if (msg) std::cerr << "sim: " << msg << "\n";
    std::cerr << "usage: sim [--max-cycles N] [--cosim] [--cosim-isa ISA] [--cosim-priv MODES]\n"
                 "           [--cosim-log FILE]\n"
                 "           [--commit-log FILE] [--wave FILE.fst] [--mem-latency N]\n"
                 "           [--mem-stall PERCENT] [--seed N] [--ram MIB] [-v] <elf>...\n";
    std::exit(2);
}

Options parse(int argc, char **argv) {
    Options o;
    for (int i = 1; i < argc; ++i) {
        const std::string a = argv[i];
        auto value = [&]() -> std::string {
            if (i + 1 >= argc) usage((a + " needs a value").c_str());
            return argv[++i];
        };
        if (a == "--max-cycles") o.maxCycles = std::stoull(value());
        else if (a == "--cosim") o.cosim = true;
        else if (a == "--cosim-isa") o.cosimIsa = value();
        else if (a == "--cosim-log") o.cosimLog = value();
        else if (a == "--cosim-priv") o.cosimPriv = value();
        else if (a == "--commit-log") o.commitLog = value();
        else if (a == "--wave") o.wave = value();
        else if (a == "--mem-latency") o.memLatency = std::stoul(value());
        else if (a == "--mem-stall") o.memStall = std::stoul(value());
        else if (a == "--seed") o.seed = std::stoul(value());
        else if (a == "--ram") o.ramMiB = std::stoull(value());
        else if (a == "-v") o.verbose = true;
        else if (a == "-h" || a == "--help") usage();
        else if (!a.empty() && a[0] == '+') continue;   // Verilator's own +verilator+ args
        else if (!a.empty() && a[0] == '-') usage(("unknown option " + a).c_str());
        else o.elfs.push_back(a);
    }
    if (o.elfs.empty()) usage("no ELF given");
    if (o.memLatency < 1) usage("--mem-latency must be at least 1");
    if (o.memStall > 90) usage("--mem-stall is a percentage, at most 90");
    if (!o.wave.empty() && o.elfs.size() > 1) usage("--wave takes one ELF");
    if (!o.commitLog.empty() && o.elfs.size() > 1) usage("--commit-log takes one ELF");
#ifndef RVH_COSIM
    if (o.cosim) usage("--cosim: this sim was built without Spike (see SPIKE in the Makefile)");
#endif
    return o;
}

}   // namespace

int main(int argc, char **argv) {
    const Options opt = parse(argc, argv);
    unsigned passed = 0;
    for (const std::string &path : opt.elfs) {
        VerilatedContext ctx;
        ctx.commandArgs(argc, argv);
        Testbench tb(opt, ctx);
        const Result r = tb.run(path);
        if (r.status == Status::Pass) ++passed;
        std::cout << path << ": " << statusName(r.status);
        if (r.steps) {
            char cpi[32];
            std::snprintf(cpi, sizeof cpi, "%.2f", static_cast<double>(r.cycles) / r.steps);
            std::cout << " (" << r.steps << " steps, " << r.cycles << " cycles, CPI " << cpi << ")";
        }
        std::cout << "\n";
        if (!r.detail.empty() && (r.status != Status::Pass || opt.verbose)) std::cout << r.detail << "\n";
    }
    if (opt.elfs.size() > 1) std::cout << passed << "/" << opt.elfs.size() << " passed\n";
    return passed == opt.elfs.size() ? 0 : 1;
}
