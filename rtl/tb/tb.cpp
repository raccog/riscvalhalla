// The Verilator testbench for the RTL hart and its devices (rtl/soc.sv,
// around rtl/core.sv or the self-test's rtl/tb/smoke_core.sv; each is built
// as the model Vcore). It loads an ELF
// into the interpreter's Memory, serves the core's two buses from it, and
// turns each RVFI record into the same Commit the interpreter makes, so the
// existing checker (Cosim, against Spike) and commit log work unchanged. The
// port contract it relies on is spelled out at the top of rtl/core.sv.
//
//   sim [options] <elf>...
//     --max-cycles N       budget per ELF before a timeout (default 2000000)
//     --cosim              check every step against Spike (needs make with Spike)
//     --cosim-isa ISA      the extensions Spike is given; while the core has
//                          only part of the ISA, narrow it (default: all the
//                          core's extensions, matching RTL_COSIM_ISA)
//     --cosim-priv MODES   Spike's privilege modes (default MSU)
//     --cosim-log FILE     Spike's own commit log, for a side-by-side
//     --commit-log FILE    ours, in Spike's --log-commits format
//     --wave FILE.fst      a waveform (one ELF at a time)
//     --mem-latency N      cycles from request to response (default 1)
//     --mem-stall P        hold ready low on P percent of cycles, at random
//     --seed N             for --mem-stall
//     --ram MIB            RAM from 0x80000000 (default 4, as riscv-tests want)
//     --rom FILE.bin       boot ROM image for the system model (obj_dir/rtl/bootrom.bin)
//     --profile            at the end, where the cycles went: each gap between
//                          retirements charged to the step that ends it, by kind
//     -v                   more about each run: how Spike differs at reset
//
//   sim --boot FW [--kernel Image] [--dtb FILE.dtb] [options]
//     boots firmware (OpenSBI's fw_jump, raw or ELF) as tools/machine.cpp
//     does on the interpreter: RAM (default 128 MiB) at 0x80000000, the
//     firmware at its base, the kernel at +2 MiB, the device tree at the top
//     (2 MiB-aligned), and the test finisher beside the CLINT, PLIC and UART.
//     A reset stub at 0x1000 (as QEMU's virt has) sets a0 = mhartid and a1 =
//     the device tree and jumps to the firmware (or --rom runs the board's
//     boot ROM in the system model). The UART prints as it goes;
//     the finisher's pass (poweroff) or fail ends the run. --max-cycles is
//     unlimited unless given; --progress N prints a line every N steps.
//
// The result of each ELF comes from HTIF's tohost word, as riscv-tests
// report it: 1 passes, any other odd value fails (test number in the upper
// bits), and a console write (tag 0x0101) prints a character. The write is
// judged when a retired store reaches tohost's upper half, which the
// environment writes last (and once memory has it: a store to RAM retires
// as the bus takes it, and the system model's cache writes memory later).
// Exit status 0 when every ELF passed, 1 otherwise.
//
// The devices are the SoC's own (rtl/clint.sv, rtl/plic.sv, rtl/uart.sv), at
// the platform's addresses; the UART's output goes to the console. mtime
// moves once every two steps (counting the cycles a WFI waits as steps), as
// the interpreter's CLINT counts, so it stands still between a step's
// interrupt decision and its retirement. The core reports in rvfi_irq which
// lines each step sampled, and Spike is handed those, the time, and every
// device access the step made (from the SoC's io_* record). The test
// finisher is the SoC's too, mapped in tests as in a boot; a boot ends on
// its requests.

#include "Vcore.h"
#include "verilated.h"
#include "verilated_fst_c.h"
#include "sd_spi.h"
#include "eth_rmii.h"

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

#include <csignal>
#include <termios.h>
#include <unistd.h>

// Raw mode for a boot's keyboard input, restored however the run ends.
// Ctrl-C still kills the simulator (ISIG stays on), so the terminal is
// restored on SIGINT as well.
static termios savedTermios;
static bool termiosSaved = false;

static void restoreTerminal() {
    if (termiosSaved) {
        tcsetattr(STDIN_FILENO, TCSAFLUSH, &savedTermios);
        termiosSaved = false;
    }
}

static void onFatalSignal(int sig) {
    restoreTerminal();
    std::signal(sig, SIG_DFL);
    std::raise(sig);
}

static void enterRawMode() {
    if (!isatty(STDIN_FILENO) || tcgetattr(STDIN_FILENO, &savedTermios) != 0) return;
    termiosSaved = true;
    std::atexit(restoreTerminal);
    for (int sig : {SIGINT, SIGTERM, SIGHUP, SIGQUIT, SIGABRT, SIGSEGV}) {
        std::signal(sig, onFatalSignal);
    }
    termios raw = savedTermios;
    raw.c_iflag &= ~(IGNBRK | BRKINT | PARMRK | ISTRIP | INLCR | IGNCR | ICRNL | IXON);
    raw.c_lflag &= ~(ECHO | ECHONL | ICANON | IEXTEN);
    raw.c_cflag |= CS8;
    raw.c_cc[VMIN] = 0;
    raw.c_cc[VTIME] = 0;
    tcsetattr(STDIN_FILENO, TCSAFLUSH, &raw);
}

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
    std::string cosimIsa = "rv64imafdcbvh_zicond_zicsr_zifencei_zicntr_zihpm_zicclsm_zca_zcb_zcd_svinval_svnapot_svpbmt_zfa_zfhmin_zvbb_zvkb_zvfhmin_zvkt_zicbom_zicboz_zicbop_zimop_zcmop_zawrs_zihintpause_zihintntl_sstc_sscofpmf_smstateen_ssnpm";
    std::string cosimPriv = "MSU";
    std::string cosimLog;
    std::string commitLog;
    std::string wave;
    unsigned memLatency = 1;
    unsigned memStall = 0;
    unsigned seed = 1;
    u64 ramMiB = 4;
    bool verbose = false;
    std::string boot;       // firmware: boot mode
    std::string kernel;
    std::string dtb;
    std::string rom;        // the system model's boot ROM image
    std::string sd;         // SPI-mode SDHC card image
    std::string net;        // RMII Ethernet backend ('user' or 'tap:IFACE')
    u64 progress = 0;
    bool profile = false;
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

// --profile: the cycles from one retirement to the next (less a WFI's
// sleep), charged to the step that ends the gap, by its kind. A step's own
// stalls (a load's MEM states, a unit's wait for its result) show on its
// row; bubbles behind a redirect show on the step after the jump, so the
// gaps are also summed by the kind of the step before ("after").
enum ProfKind { P_ALU, P_LOAD, P_STORE, P_BRANCH_NT, P_BRANCH_T, P_JAL, P_JALR, P_MUL, P_DIV,
                P_FP, P_FMA, P_FDIV, P_FLOAD, P_FSTORE, P_CSR, P_AMO, P_SYSTEM, P_FENCE,
                P_TRAP, P_INTR, P_KINDS };
const char *const profName[P_KINDS] = {
    "alu", "load", "store", "branch (not taken)", "branch (taken)", "jal", "jalr", "mul", "div",
    "fp", "fp fma", "fp div/sqrt", "fp load", "fp store", "csr", "atomic", "system", "fence",
    "trap", "interrupt"};

ProfKind profKind(u32 insn, bool trap, bool intr, u64 pc, u64 npc) {
    if (intr) return P_INTR;
    if (trap) return P_TRAP;
    const bool comp = (insn & 3) != 3;
    const u64 len = comp ? 2 : 4;
    const bool taken = npc != pc + len;
    if (comp) {
        const unsigned q = insn & 3, f3 = (insn >> 13) & 7;
        if (q == 0) {
            if (f3 == 0) return P_ALU;
            if (f3 == 1) return P_FLOAD;
            if (f3 == 5) return P_FSTORE;
            if (f3 == 4) return (insn >> 11) & 1 ? P_STORE : P_LOAD;   // Zcb
            return f3 < 4 ? P_LOAD : P_STORE;
        }
        if (q == 1) {
            if (f3 == 5) return P_JAL;
            if (f3 >= 6) return taken ? P_BRANCH_T : P_BRANCH_NT;
            if (f3 == 4 && ((insn >> 10) & 7) == 7 && ((insn >> 5) & 3) == 2) return P_MUL;  // c.mul
            return P_ALU;
        }
        if (f3 == 1) return P_FLOAD;
        if (f3 == 5) return P_FSTORE;
        if (f3 == 2 || f3 == 3) return P_LOAD;
        if (f3 >= 6) return P_STORE;
        if (f3 == 4 && ((insn >> 2) & 31) == 0 && ((insn >> 7) & 31) != 0) return P_JALR;
        if (f3 == 4 && insn == 0x9002) return P_SYSTEM;    // c.ebreak
        return P_ALU;
    }
    const unsigned op = insn & 0x7f, f3 = (insn >> 12) & 7, f7 = insn >> 25;
    switch (op) {
    case 0x03: return P_LOAD;
    case 0x07: return P_FLOAD;
    case 0x23: return P_STORE;
    case 0x27: return P_FSTORE;
    case 0x63: return taken ? P_BRANCH_T : P_BRANCH_NT;
    case 0x6f: return P_JAL;
    case 0x67: return P_JALR;
    case 0x2f: return P_AMO;
    case 0x0f: return P_FENCE;
    case 0x73: return f3 && f3 != 4 ? P_CSR : P_SYSTEM;
    case 0x33: case 0x3b: return f7 != 1 ? P_ALU : f3 < 4 ? P_MUL : P_DIV;
    case 0x43: case 0x47: case 0x4b: case 0x4f: return P_FMA;
    case 0x53: return (f7 >> 2) == 3 || (f7 >> 2) == 11 ? P_FDIV : P_FP;
    default: return P_ALU;
    }
}

struct Profile {
    u64 count[P_KINDS] = {}, cycles[P_KINDS] = {}, after[P_KINDS] = {};
    u64 steps = 0, total = 0;
    void print() const {
        std::fprintf(stderr, "%-20s %10s %7s %12s %7s %6s %12s %6s\n", "kind", "steps", "share",
                     "cycles", "share", "CPI", "after", "CPI");
        for (int k = 0; k < P_KINDS; ++k) {
            if (!count[k]) continue;
            std::fprintf(stderr, "%-20s %10" PRIu64 " %6.2f%% %12" PRIu64 " %6.2f%% %6.2f %12" PRIu64 " %6.2f\n",
                         profName[k], count[k], 100.0 * count[k] / steps, cycles[k],
                         100.0 * cycles[k] / total, double(cycles[k]) / count[k], after[k],
                         double(after[k]) / count[k]);
        }
        std::fprintf(stderr, "%-20s %10" PRIu64 " %19" PRIu64 " %15.2f\n", "all", steps, total,
                     steps ? double(total) / steps : 0.0);
    }
};
Profile profile;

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
    void v(unsigned reg, u8 *out) override {
        top.dbg_v_addr = reg;
        top.eval();
        for (unsigned w = 0; w < VLEN_BYTES / 4; ++w) {
            const u32 word = top.dbg_v_data[w];
            std::memcpy(out + 4 * w, &word, 4);
        }
    }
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
    // Translated as the core's loads and stores are (MPRV and MPV applied),
    // by Sv39 walks that only follow the tables (a guest's two-staged, VS
    // by vsatp and G by hgatp's Sv39x4): whether the access would be
    // allowed is not this function's question.
    bool virt() override { return top.dbg_virt; }

    // One stage's walk, from a root table: Sv39, or Sv39x4 (widen) with an
    // 11-bit root index. `fetch` reads a PTE, perhaps itself translated.
    template <typename Fetch>
    static bool walk(u64 root, u64 addr, bool widen, Fetch fetch, u64 &out) {
        u64 table = root;
        for (int level = 2; level >= 0; --level) {
            const u64 mask = level == 2 && widen ? 0x7ff : 0x1ff;
            u64 pte;
            if (!fetch(table + ((addr >> (12 + 9 * level)) & mask) * 8, pte)) return false;
            if (!(pte & 1)) return false;
            const u64 ppn = (pte >> 10) & ((1ull << 44) - 1);
            if (pte & 0xe) {
                const u64 keep = level ? (1ull << (9 * level)) - 1 : (pte >> 63) ? 0xf : 0;
                out = (((ppn & ~keep) | ((addr >> 12) & keep)) << 12) | (addr & 0xfff);
                return true;
            }
            table = ppn << 12;
        }
        return false;
    }

    bool readMemory(u64 vaddr, u8 *out, u64 len, u64 &paddr) override {
        const auto mstatus = csr(MSTATUS);
        u64 mode = priv();
        bool v = virt();
        if (mode == 3 && mstatus && (*mstatus >> 17) & 1) {
            mode = (*mstatus >> 11) & 3;
            v = mode != 3 && ((*mstatus >> 39) & 1);
        }
        return readMemoryIn(vaddr, static_cast<unsigned>(mode), v, out, len, paddr);
    }

    bool readMemoryIn(u64 vaddr, unsigned mode, bool v, u8 *out, u64 len, u64 &paddr) override {
        auto ram = [&](u64 at, u64 &pte) {
            if (!memory.inRam(at, 8)) return false;
            pte = memory.read(at, 8, Access::Load);
            return true;
        };
        const auto root = [](u64 atp) { return (atp & ((1ull << 44) - 1)) << 12; };
        paddr = vaddr;
        if (v) {
            const u64 vsatp = csr(VSATP).value_or(0), hgatp = csr(HGATP).value_or(0);
            const bool g = (hgatp >> 60) == 8;
            auto gpa = [&](u64 a, u64 &pa) { return g ? walk(root(hgatp), a, true, ram, pa) : (pa = a, true); };
            u64 ga = vaddr;
            if ((vsatp >> 60) == 8) {
                auto vsread = [&](u64 at, u64 &pte) { u64 pa; return gpa(at, pa) && ram(pa, pte); };
                if (!walk(root(vsatp), vaddr, false, vsread, ga)) return false;
            }
            if (!gpa(ga, paddr)) return false;
        } else if (const auto satp = csr(SATP); mode != 3 && satp && (*satp >> 60) == 8) {
            if (!walk(root(*satp), vaddr, false, ram, paddr)) return false;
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
    // A hart that never runs, for its memory: the one both buses read.
    Hart shadow;
    Memory &memory = shadow.memory;
    // The SoC's finisher's last request (boot mode ends the run on it).
    TestFinisher::Request finisherRequest = TestFinisher::Request::None;
    u16 failCode = 0;
    std::vector<DeviceAccess> io;   // device accesses since the last RVFI record
    std::vector<MemAccess> vstores; // a vector store's elements, made before its RVFI record
    u64 idle = 0;                   // cycles a WFI has waited, which count as steps
    u64 profCycle = RESET_CYCLES - 1, profIdle = 0;  // --profile: the last retirement
    int profPrev = P_KINDS;
    u64 ticks = 0;                  // mtime_tick pulses given
    bool tickNow = false;           // mtime_tick for the coming cycle
    u64 mtimeNow = 0;               // mtime in the cycle before the edge
    bool boot = false;
    std::deque<u8> rx;              // input waiting for room in the UART: the
                                    // boot ROM's commands, then the keyboard
    std::deque<u8> loaderReply;     // what the boot ROM must answer, unprinted
    bool loaderBad = false;
    // The boot ROM sets the UART up (clearing its FIFOs) before its banner:
    // like the host script, send nothing until the banner is out.
    bool rxHeld = false;
    std::string recent;
    std::unique_ptr<RtlState> state;
#ifdef RVH_COSIM
    std::unique_ptr<Cosim> cosim;
#endif
    std::ofstream commitLog;
    Bus imem, dmem;
    SdSpiCard sdCard;
    EthRmiiPhy ethPhy;
    u64 cycle = 0;
    u64 tohost = 0;
    bool archTest = false;
    u64 busTohostCycle = 0;     // when the bus last saw tohost's upper half stored, or 0
    std::string console;

    void tick();
    void serveRequests();
    void transmit(u8 ch);
    bool stall() { return opt.memStall && std::uniform_int_distribution<unsigned>(0, 99)(rng) < opt.memStall; }
    Commit commitFromRvfi();
    u64 storePaddr = 0;             // where the last RVFI record's store went
    std::optional<Result> checkTohost(const Commit &c);
    std::optional<Result> judgeTohost();
    bool tohostRetired = false;     // a retired store reached tohost's upper half; judged once the bus has it
    void hostWrite(u64 addr, u64 value);
};

// Drives this cycle's inputs, takes the clock edge, and dumps both phases.
void Testbench::tick() {
    const bool rst = cycle < RESET_CYCLES;
    top->rst = rst;
    // In reset nothing is accepted, so no response can be left over for a
    // request the core never saw taken.
#ifdef RTL_SYSTEM
    // The memory port: the cache's doublewords, a response for each request.
    dmem.ready = !rst && !stall();
    top->m_req_ready = dmem.ready;
    top->m_rsp_valid = 0;
    if (!dmem.queue.empty() && dmem.queue.front().due <= cycle) {
        top->m_rsp_valid = 1;
        top->m_rsp_rdata = dmem.queue.front().rdata;
        dmem.queue.pop_front();
    }
#else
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
#endif
    // mtime ticks every 2 steps, as the interpreter's CLINT does in the
    // front ends (sail's instructions_per_tick). Counting steps rather than
    // cycles keeps it still between a step's interrupt decision and its RVFI
    // record, so the time a CSR read sees is the one the commit hands Spike.
    top->mtime_tick = tickNow;
    top->spi_miso = sdCard.step(top->spi_sck, top->spi_mosi, top->spi_cs_n);
    top->eth_rst = rst;
    {
        bool crsdv = false, rxerr = false;
        uint8_t rxd = 0;
        if (!rst) ethPhy.step(top->eth_txen, top->eth_txd, crsdv, rxd, rxerr);
        top->eth_crsdv = crsdv;
        top->eth_rxd = rxd;
        top->eth_rxerr = rxerr;
    }
    // The console takes a byte every cycle; keyboard input waits for room,
    // and is polled only every so often, off the per-cycle path.
    top->uart_tx_ready = !rst;
    top->uart_tx_busy = 0;
    top->uart_rx_valid = 0;
    if (boot && !rst && cycle % 1024 == 0 && rx.empty())
        if (const auto b = readStdinByte()) rx.push_back(*b);
    if (!rx.empty() && !top->uart_rx_full && !rst && !rxHeld) {
        top->uart_rx_valid = 1;
        top->uart_rx_data = rx.front();
        rx.pop_front();
    }

    top->clk = 0;
    top->eth_clk = 0;
    top->eval();
    if (wave) wave->dump(2 * cycle);
    mtimeNow = top->mtime;
    if (!rst && top->uart_tx_valid) transmit(static_cast<u8>(top->uart_tx_data));
    if (top->finisher_valid) {
        const u32 v = top->finisher_value;
        failCode = static_cast<u16>(v >> 16);
        finisherRequest = (v & 0xffff) == FINISHER_PASS ? TestFinisher::Request::Pass
               : (v & 0xffff) == FINISHER_FAIL ? TestFinisher::Request::Fail
                                                 : TestFinisher::Request::Reset;
    }
    if (top->io_valid) {
        const u64 len = top->io_size;
        const u64 mask = len >= 8 ? ~0ull : (1ull << (8 * len)) - 1;
        io.push_back({top->io_addr, len, (top->io_we ? top->io_wdata : top->io_rdata) & mask,
                      static_cast<bool>(top->io_we), !top->io_err});
    }
}

// A boot prints as it goes, flushed at every byte so that a prompt with no
// newline shows; a test's output goes to the console line of its result.
void Testbench::transmit(u8 ch) {
    if (rxHeld) {
        recent = (recent + static_cast<char>(ch)).substr(recent.size() >= 15 ? 1 : 0);
        if (recent.find("boot rom\r\n") != std::string::npos) rxHeld = false;
    } else if (!loaderReply.empty()) {
        if (ch != loaderReply.front()) loaderBad = true;
        loaderReply.pop_front();
        return;
    }
    if (boot) {
        std::cout.put(static_cast<char>(ch));
        std::cout.flush();
    } else {
        console += static_cast<char>(ch);
    }
}

// The requests taken at the coming edge: valid from the core, ready from us.
void Testbench::serveRequests() {
#ifdef RTL_SYSTEM
    // RAM a doubleword at a time, by byte mask. Past the RAM the testbench
    // has, a read gives zero and a write is dropped: the cache fills whole
    // lines, and an ELF's RAM need not end on one.
    if (top->m_req_valid && dmem.ready) {
        const u64 addr = DRAM_BASE + (static_cast<u64>(top->m_req_addr) << 3);
        Bus::Response r{cycle + opt.memLatency, 0, false};
        if (top->m_req_we) {
            const u64 data = top->m_req_wdata;
            for (unsigned b = 0; b < 8; ++b)
                if ((top->m_req_mask >> b) & 1 && memory.inRam(addr + b, 1))
                    memory.write(addr + b, 1, data >> (8 * b), Access::Store);
            if (top->m_req_mask && addr < tohost + 8 && addr + 8 > tohost + 4) busTohostCycle = cycle;
        } else {
            for (unsigned b = 0; b < 8; ++b)
                if (memory.inRam(addr + b, 1)) r.rdata |= memory.read(addr + b, 1, Access::Load) << (8 * b);
        }
        dmem.queue.push_back(r);
    }
#else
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
#endif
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
    c.virt = top->rvfi_virt;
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
    // A unit-stride vector store writes a doubleword's worth of elements in
    // one access (a burst, rtl/vpu.sv); the reference logs each element,
    // at the encoding's width, so split it into those.
    const unsigned vwidth = (insn >> 12) & 7;     // 0, 5, 6, 7: e8 to e64; the rest are FP stores
    const bool vUnit = (insn & 0x7f) == 0x27 && ((insn >> 26) & 3) == 0 && (vwidth == 0 || vwidth >= 5);
    const u64 veew = u64{1} << (vwidth & 3);
    // (A burst's data past its length is whatever the register held.)
    const auto bytes = [](u64 v, u64 n) { return n >= 8 ? v : v & ((u64{1} << (8 * n)) - 1); };
    for (const MemAccess &a : vstores) {
        if (!vUnit || a.len <= veew) {
            c.mem.push_back({a.vaddr, a.len, bytes(a.data, a.len), true});
            continue;
        }
        for (u64 k = 0; k < a.len; k += veew)
            c.mem.push_back({a.vaddr + k, veew, bytes(a.data >> (8 * k), veew), true});
    }
    vstores.clear();
    storePaddr = top->rvfi_mem_store ? top->rvfi_mem_paddr : 0;
    c.irq = top->rvfi_irq & COMMIT_IRQ_MASK;
    c.time = mtimeNow;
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
    tohostRetired = true;
    return judgeTohost();
}

// The core retires a store to RAM as the bus takes it, and the board's
// cache writes memory later still: judge the write once both the RVFI
// record and the memory have it, in either order.
std::optional<Result> Testbench::judgeTohost() {
    if (!tohostRetired || !busTohostCycle) return std::nullopt;
    tohostRetired = false;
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

// Boot mode's images: copied into RAM a doubleword at a time.
void loadBytes(Memory &memory, u64 addr, const std::vector<u8> &bytes) {
    for (u64 i = 0; i < bytes.size(); i += 8) {
        u64 v = 0;
        const u64 n = std::min<u64>(8, bytes.size() - i);
        std::memcpy(&v, bytes.data() + i, n);
        memory.write(addr + i, n == 8 ? 8 : 1, v, Access::Store);
        for (u64 j = 1; j < n && n != 8; ++j) memory.write(addr + i + j, 1, v >> (8 * j), Access::Store);
    }
}

bool isElfFile(const std::vector<u8> &bytes) {
    return bytes.size() >= 4 && bytes[0] == 0x7f && bytes[1] == 'E' && bytes[2] == 'L' && bytes[3] == 'F';
}

// Lays out boot mode's memory (see the top of the file) and returns where
// the core starts: the reset stub. The system model has the boot ROM in its
// place, and the testbench hands it the device tree and the jump over the
// UART (see Testbench::run); for that, `loaderDtb` gets the device tree's
// address and bytes instead of their being loaded.
u64 setUpBoot(const Options &opt, Memory &memory, u64 &entryOut,
              std::pair<u64, std::vector<u8>> *loaderDtb) {
    const u64 ramSize = opt.ramMiB * 0x100000;
    memory.addRegion(DRAM_BASE, ramSize);
    const std::vector<u8> fw = readFile(opt.boot);
    u64 entry = DRAM_BASE;
    if (isElfFile(fw)) {
        const Elf elf = loadElf(opt.boot.c_str());
        for (const auto &segment : elf.segments) {
            if (segment.header.type != PT_LOAD || segment.header.memsz == 0) continue;
            std::vector<u8> image = segment.data;
            image.resize(segment.header.memsz, 0);
            loadBytes(memory, segment.header.paddr, image);
        }
        entry = elf.header.entry;
    } else {
        loadBytes(memory, DRAM_BASE, fw);
    }
    if (!opt.kernel.empty()) loadBytes(memory, DRAM_BASE + PLATFORM_KERNEL_OFFSET, readFile(opt.kernel));
    u64 dtbAddr = 0;
    if (!opt.dtb.empty()) {
        const std::vector<u8> dtb = readFile(opt.dtb);
        dtbAddr = (DRAM_BASE + ramSize - dtb.size()) & ~(PLATFORM_DTB_ALIGN - 1);
        if (loaderDtb) *loaderDtb = {dtbAddr, dtb};
        else loadBytes(memory, dtbAddr, dtb);
    }
    entryOut = entry;
    if (loaderDtb) return 0x1000;
    // The reset stub: auipc t0, 0; csrr a0, mhartid; ld a1, 32(t0);
    // ld t0, 24(t0); jr t0; then the entry and the device tree's address.
    constexpr u64 STUB = 0x1000;
    memory.addRegion(STUB, 0x1000);
    const u32 code[] = {0x00000297, 0xf1402573, 0x0202b583, 0x0182b283, 0x00028067, 0x00000013};
    for (unsigned i = 0; i < 6; ++i) memory.write(STUB + 4 * i, 4, code[i], Access::Store);
    memory.write(STUB + 24, 8, entry, Access::Store);
    memory.write(STUB + 32, 8, dtbAddr, Access::Store);
    return STUB;
}

Result Testbench::run(const std::string &path) {
    Result result;
    Elf elf;
    boot = !opt.boot.empty();
    u64 jumpTo = 0;
    std::pair<u64, std::vector<u8>> loaderDtb{0, {}};
#ifdef RTL_SYSTEM
    std::pair<u64, std::vector<u8>> *viaLoader = &loaderDtb;
#else
    std::pair<u64, std::vector<u8>> *viaLoader = nullptr;
#endif
    if (boot) {
        try {
            elf.header.entry = setUpBoot(opt, memory, jumpTo, viaLoader);
            if (!opt.sd.empty()) sdCard.attach(opt.sd);
            if (!opt.net.empty()) ethPhy.attach(createNetBackend(opt.net));
        } catch (const std::exception &e) {
            result.detail = std::string("could not set up the boot: ") + e.what();
            return result;
        }
    } else {
        try {
            elf = loadElf(path.c_str());
            memory.loadElf(elf);
        } catch (const std::exception &e) {
            result.detail = std::string("could not load ELF: ") + e.what();
            return result;
        }
        bool found = false;
        for (const auto &section : elf.sections) {
            if (section.name == ".tohost") {
                tohost = section.header.addr;
                found = true;
            }
            // riscv-arch-test links its model support here; those tests
            // raise external interrupts through sail's Simple Interrupt
            // Generator (rtl/soc.sv's arch_sig), as tests/simulate.cpp's do.
            if (section.name == ".text.rvmodel") archTest = true;
        }
        if (!found) {
            result.detail = "ELF has no .tohost section";
            return result;
        }
        // RAM around the ELF's segments (and between them), as far as
        // --ram reaches: all of it from DRAM_BASE, with no holes, since the
        // core relies on a store below ram_top not failing.
        const u64 ramEnd = DRAM_BASE + opt.ramMiB * 0x100000;
        std::vector<std::pair<u64, u64>> gaps;
        u64 at = DRAM_BASE;
        for (const auto &[base, region] : memory.regions) {
            if (region.base + region.size <= at) continue;
            if (region.base > at && at < ramEnd) gaps.push_back({at, std::min(region.base, ramEnd) - at});
            at = std::max(at, region.base + region.size);
        }
        if (at < ramEnd) gaps.push_back({at, ramEnd - at});
        for (const auto &[base, size] : gaps) memory.addRegion(base, size);
        jumpTo = elf.header.entry;
    }
#ifdef RTL_SYSTEM
    // The system model starts in its boot ROM (rtl/fpga/bootrom.S), which
    // Spike must have too, and which is told over the UART what the host
    // script would tell it on the board: the device tree as a block ('L',
    // answered with 'K' and the bytes' sum, which is checked), then where
    // to jump. The images are already in RAM: through a byte-wide UART
    // they would take most of an hour.
    if (opt.rom.empty()) {
        result.detail = "the system model needs --rom (obj_dir/rtl/bootrom.bin)";
        return result;
    }
    try {
        memory.addRegion(0x1000, 0x1000);
        loadBytes(memory, 0x1000, readFile(opt.rom));
    } catch (const std::exception &e) {
        result.detail = std::string("could not load the boot ROM: ") + e.what();
        return result;
    }
    const auto put = [&](u64 v, unsigned n) {
        for (unsigned i = 0; i < n; ++i) rx.push_back(static_cast<u8>(v >> (8 * i)));
    };
    if (!loaderDtb.second.empty()) {
        rx.push_back('L');
        put(loaderDtb.first, 8);
        put(loaderDtb.second.size(), 4);
        u32 sum = 0;
        for (u8 b : loaderDtb.second) {
            rx.push_back(b);
            sum += b;
        }
        loaderReply.push_back('K');
        for (unsigned i = 0; i < 4; ++i) loaderReply.push_back(static_cast<u8>(sum >> (8 * i)));
    }
    rxHeld = true;
    rx.push_back('J');
    put(jumpTo, 8);
    put(loaderDtb.first, 8);
    elf.header.entry = 0x1000;
#else
    (void)jumpTo;
#endif

    // A boot reads the keyboard: the guest's shell is usable, slowly. stdin
    // is put in raw mode when it is a terminal.
    if (boot) enterRawMode();
    memory.ioLog = &io;

    top = std::make_unique<Vcore>(&ctx);
    if (!opt.wave.empty()) {
        ctx.traceEverOn(true);
        wave = std::make_unique<VerilatedFstC>();
        top->trace(wave.get(), 99);
        wave->open(opt.wave.c_str());
    }
    if (!opt.commitLog.empty()) commitLog.open(opt.commitLog);
#ifndef RTL_SYSTEM
    top->boot_addr = elf.header.entry;
    top->arch_sig = archTest;
    // Where the RAM from DRAM_BASE stops being contiguous: the core
    // retires a store below it without waiting for the response, so none
    // there may fail.
    u64 ramTop = DRAM_BASE;
    for (bool grew = true; grew;) {
        grew = false;
        for (const auto &[base, region] : memory.regions)
            if (region.base <= ramTop && region.base + region.size > ramTop) {
                ramTop = region.base + region.size;
                grew = true;
            }
    }
    top->ram_top = ramTop & ~u64(0xfff);
#endif
    state = std::make_unique<RtlState>(*top, memory);
    state->nextPc = elf.header.entry;

    // Reset, after which the core's state is what Spike starts from.
    for (cycle = 0; cycle < RESET_CYCLES; ++cycle) {
        tick();
        serveRequests();
        top->clk = 1;
        top->eth_clk = 1;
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
        if (loaderBad) {
            r.status = Status::Error;
            r.detail += (r.detail.empty() ? "" : "\n") + std::string("the boot ROM answered a block with the wrong sum");
        }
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
        top->eth_clk = 1;
        top->eval();
        if (wave) wave->dump(2 * cycle + 1);
        // The step this edge retired, if any, taken at once: the devices
        // then tick before the next step's MEM decides on interrupts, so
        // that it decides on the time (and lines) that step's commit hands
        // Spike, which works out Sstc's STIP from that time itself.
        const bool retired = top->rvfi_valid;
        if (top->rvfi_vst_valid)
            vstores.push_back({top->rvfi_vst_addr, top->rvfi_vst_size, top->rvfi_vst_wdata, true});
        // mtime_tick still holds this cycle's value, which the edge has
        // already counted into the CLINT's register; left high, mtime (and
        // what the hart's state reads of it, such as mip.STIP under Sstc)
        // would run one count ahead of the time the commit hands Spike.
        // tick() drives it again for the next cycle.
        if (top->mtime_tick) {
            top->mtime_tick = 0;
            top->eval();
        }
        Commit c;
        if (retired) c = commitFromRvfi();
        if (sleeping) ++idle;

        if (auto r = judgeTohost()) return finish(*r);
        if (busTohostCycle && cycle - busTohostCycle > TOHOST_RETIRE_WINDOW) {
            Result r;
            r.detail = "the core stored to tohost at cycle " + std::to_string(busTohostCycle)
                     + " but no RVFI record reports that store";
            return finish(r);
        }
        // A tick for every two steps, the next cycle's mtime_tick showing
        // in mtime at once (see rtl/clint.sv); at most one a cycle.
        tickNow = (result.steps + (retired ? 1 : 0) + idle) / 2 > ticks;
        if (tickNow) ++ticks;
        if (!retired) continue;

        if (c.order != result.steps) {
            Result r;
            r.detail = "RVFI order " + std::to_string(c.order) + " where " + std::to_string(result.steps)
                     + " was due";
            return finish(r);
        }
        ++result.steps;
        if (opt.profile) {
            const ProfKind k = profKind(top->rvfi_insn, top->rvfi_trap, top->rvfi_trap && top->rvfi_intr,
                                        top->rvfi_pc_rdata, top->rvfi_pc_wdata);
            const u64 gap = cycle - profCycle - (idle - profIdle);
            profCycle = cycle;
            profIdle = idle;
            ++profile.count[k];
            profile.cycles[k] += gap;
            if (profPrev < P_KINDS) profile.after[profPrev] += gap;
            profPrev = k;
            ++profile.steps;
            profile.total += gap;
        }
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
        if (boot) {
            if (opt.progress && result.steps % opt.progress == 0) {
                std::cerr << "[sim] " << result.steps << " steps, " << cycle << " cycles, pc "
                          << hex(c.pc) << ", mode " << unsigned(c.priv) << "\n";
            }
            if (finisherRequest != TestFinisher::Request::None) {
                Result r;
                r.status = finisherRequest == TestFinisher::Request::Fail ? Status::Fail : Status::Pass;
                r.detail = finisherRequest == TestFinisher::Request::Pass ? "powered off"
                         : finisherRequest == TestFinisher::Request::Reset ? "reset requested"
                         : "failed with code " + std::to_string(failCode);
                std::cout.flush();
                return finish(r);
            }
            continue;
        }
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
                 "           [--mem-stall PERCENT] [--seed N] [--ram MIB] [--profile] [-v] <elf>...\n"
                 "       sim --boot FW [--kernel IMAGE] [--dtb DTB] [--sd FILE] [--net SPEC] [--progress STEPS] [options]\n";
    std::exit(2);
}

Options parse(int argc, char **argv) {
    Options o;
    bool ramGiven = false, cyclesGiven = false;
    for (int i = 1; i < argc; ++i) {
        const std::string a = argv[i];
        auto value = [&]() -> std::string {
            if (i + 1 >= argc) usage((a + " needs a value").c_str());
            return argv[++i];
        };
        if (a == "--max-cycles") { o.maxCycles = std::stoull(value()); cyclesGiven = true; }
        else if (a == "--cosim") o.cosim = true;
        else if (a == "--cosim-isa") o.cosimIsa = value();
        else if (a == "--cosim-log") o.cosimLog = value();
        else if (a == "--cosim-priv") o.cosimPriv = value();
        else if (a == "--commit-log") o.commitLog = value();
        else if (a == "--wave") o.wave = value();
        else if (a == "--mem-latency") o.memLatency = std::stoul(value());
        else if (a == "--mem-stall") o.memStall = std::stoul(value());
        else if (a == "--seed") o.seed = std::stoul(value());
        else if (a == "--ram") { o.ramMiB = std::stoull(value()); ramGiven = true; }
        else if (a == "--boot") o.boot = value();
        else if (a == "--kernel") o.kernel = value();
        else if (a == "--dtb") o.dtb = value();
        else if (a == "--rom") o.rom = value();
        else if (a == "--sd") o.sd = value();
        else if (a == "--net") o.net = value();
        else if (a == "--progress") o.progress = std::stoull(value());
        else if (a == "--profile") o.profile = true;
        else if (a == "-v") o.verbose = true;
        else if (a == "-h" || a == "--help") usage();
        else if (!a.empty() && a[0] == '+') continue;   // Verilator's own +verilator+ args
        else if (!a.empty() && a[0] == '-') usage(("unknown option " + a).c_str());
        else o.elfs.push_back(a);
    }
    if (!o.boot.empty()) {
        if (!o.elfs.empty()) usage("--boot takes no ELFs");
        o.elfs.push_back(o.boot);
        if (!ramGiven) o.ramMiB = 128;
        if (!cyclesGiven) o.maxCycles = ~0ull;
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
    if (opt.profile) profile.print();
    if (opt.elfs.size() > 1) std::cout << passed << "/" << opt.elfs.size() << " passed\n";
    return passed == opt.elfs.size() ? 0 : 1;
}
