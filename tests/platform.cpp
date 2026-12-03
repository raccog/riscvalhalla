// Tests for the bootable platform: where images land, what is refused, the
// boot registers, and each way a run can end. The guest programs are a few
// hand-encoded instructions, so the test needs no RISC-V toolchain.

#include "platform.h"

#include <cstdio>
#include <filesystem>
#include <fstream>
#include <initializer_list>
#include <string>
#include <unistd.h>

namespace fs = std::filesystem;

static int failures = 0;

#define CHECK(cond)                                                          \
    do {                                                                     \
        if (!(cond)) {                                                       \
            std::fprintf(stderr, "%s:%d: CHECK(%s) failed\n", __FILE__,      \
                         __LINE__, #cond);                                   \
            ++failures;                                                      \
        }                                                                    \
    } while (0)

constexpr u32 T0 = 5, T1 = 6, T2 = 7, T3 = 28, T4 = 29, T5 = 30;

static u32 lui(u32 rd, u32 imm20) { return (imm20 << 12) | (rd << 7) | 0x37; }
static u32 addi(u32 rd, u32 rs1, u32 imm) {
    return ((imm & 0xfff) << 20) | (rs1 << 15) | (rd << 7) | 0x13;
}
static u32 store(u32 funct3, u32 rs2, u32 rs1, u32 imm) {
    return (((imm >> 5) & 0x7f) << 25) | (rs2 << 20) | (rs1 << 15) | (funct3 << 12) |
           ((imm & 0x1f) << 7) | 0x23;
}
static u32 sb(u32 rs2, u32 rs1, u32 imm = 0) { return store(0, rs2, rs1, imm); }
static u32 sw(u32 rs2, u32 rs1, u32 imm = 0) { return store(2, rs2, rs1, imm); }
static u32 load(u32 funct3, u32 rd, u32 rs1, u32 imm) {
    return ((imm & 0xfff) << 20) | (rs1 << 15) | (funct3 << 12) | (rd << 7) | 0x03;
}
static u32 lw(u32 rd, u32 rs1, u32 imm = 0) { return load(2, rd, rs1, imm); }
static u32 lbu(u32 rd, u32 rs1, u32 imm = 0) { return load(4, rd, rs1, imm); }
static u32 auipc(u32 rd, u32 imm20) { return (imm20 << 12) | (rd << 7) | 0x17; }
static u32 csr(u32 funct3, u32 rd, u32 csrAddr, u32 rs1) {
    return (csrAddr << 20) | (rs1 << 15) | (funct3 << 12) | (rd << 7) | 0x73;
}
static u32 csrw(u32 csrAddr, u32 rs1) { return csr(1, 0, csrAddr, rs1); }
static u32 csrs(u32 csrAddr, u32 rs1) { return csr(2, 0, csrAddr, rs1); }
static u32 csrsi(u32 csrAddr, u32 uimm) { return csr(6, 0, csrAddr, uimm); }
constexpr u32 SPIN = 0x0000006f;  // jal x0, 0
constexpr u32 MRET = 0x30200073;
constexpr u32 WFI = 0x10500073;

static std::vector<u8> program(std::initializer_list<u32> words) {
    std::vector<u8> bytes;
    for (u32 w : words) {
        for (int i = 0; i < 4; ++i) bytes.push_back(static_cast<u8>(w >> (8 * i)));
    }
    return bytes;
}

static std::string writeTemp(const std::string &name, const std::vector<u8> &bytes) {
    const fs::path path =
        fs::temp_directory_path() / ("riscvalhalla-" + std::to_string(getpid()) + "-" + name);
    std::ofstream(path, std::ios::binary)
        .write(reinterpret_cast<const char *>(bytes.data()), bytes.size());
    return path.string();
}

template <typename F>
static bool throws(F f) {
    try {
        f();
    } catch (const std::runtime_error &) {
        return true;
    }
    return false;
}

// Prints "OK" on the UART, then writes `finisherWord` to the test finisher.
static std::vector<u8> helloThenFinish(u32 finisherWord) {
    const u32 hi = (finisherWord + 0x800) >> 12;  // lui/addi split, rounding for
    const u32 lo = finisherWord & 0xfff;          // addi's sign extension
    return program({
        lui(T0, PLATFORM_UART_BASE >> 12),
        addi(T1, 0, 'O'), sb(T1, T0),
        addi(T1, 0, 'K'), sb(T1, T0),
        lui(T0, PLATFORM_TEST_BASE >> 12),
        lui(T1, hi), addi(T1, T1, lo), sw(T1, T0),
        SPIN,
    });
}

static void bootAndPowerOff() {
    Platform platform;
    std::string out;
    platform.uart->onTransmit = [&](u8 byte) { out += static_cast<char>(byte); };

    const u64 entry = platform.loadFirmware(writeTemp("fw.bin", helloThenFinish(FINISHER_PASS)));
    CHECK(entry == PLATFORM_RAM_BASE);
    platform.boot(entry, 0x87e00000);
    CHECK(platform.hart.pc == PLATFORM_RAM_BASE);
    CHECK(platform.hart.csrs.privilege == PRIV_M);
    CHECK(platform.hart.regs[10] == 0);
    CHECK(platform.hart.regs[11] == 0x87e00000);

    const auto result = platform.run(1000);
    CHECK(out == "OK");
    CHECK(result.stop == Platform::Stop::Pass);
    CHECK(result.steps == 9);
}

static void failCode() {
    Platform platform;
    platform.boot(platform.loadFirmware(writeTemp("fail.bin",
                      helloThenFinish(FINISHER_FAIL | (7u << 16)))), 0);
    const auto result = platform.run(1000);
    CHECK(result.stop == Platform::Stop::Fail);
    CHECK(result.failCode == 7);
}

static void stoppingWithoutTheGuest() {
    Platform platform;
    platform.boot(platform.loadFirmware(writeTemp("spin.bin", program({SPIN}))), 0);
    auto result = platform.run(100);
    CHECK(result.stop == Platform::Stop::StepLimit);
    CHECK(result.steps == 100);

    int polls = 0;
    result = platform.run(0, [&] { return ++polls < 3; }, 10);
    CHECK(result.stop == Platform::Stop::Requested);
    CHECK(polls == 3);
    CHECK(result.steps == 30);
}

// The whole external-interrupt path in M-mode: a byte arriving at the UART
// raises its line, the PLIC pends source 10 and raises MEIP, and the trap
// handler claims it, echoes the byte and completes it. Once the byte is read
// the UART's line falls, so the completion does not re-trigger.
static void interruptDrivenEcho() {
    constexpr u64 HANDLER = 0x100;
    const auto plic = [](u64 offset) { return static_cast<u32>((PLATFORM_PLIC_BASE + offset) >> 12); };
    const std::vector<u8> main = program({
        auipc(T0, 0), addi(T0, T0, HANDLER), csrw(MTVEC, T0),
        lui(T1, plic(PLIC_PRIORITY)), addi(T2, 0, 1), sw(T2, T1, 4 * PLATFORM_UART_IRQ),
        lui(T1, plic(PLIC_ENABLE)), addi(T2, 0, 1 << PLATFORM_UART_IRQ), sw(T2, T1),
        lui(T1, plic(PLIC_CONTEXT)), sw(0, T1, PLIC_THRESHOLD),
        lui(T1, PLATFORM_UART_BASE >> 12), addi(T2, 0, UART_IER_ERBFI), sb(T2, T1, UART_IER),
        lui(T2, 1), addi(T2, T2, -0x800), csrs(MIE, T2),  // MEIE, bit 11
        csrsi(MSTATUS, 8),                                // MIE
        SPIN,
    });
    const std::vector<u8> handler = program({
        lui(T1, plic(PLIC_CONTEXT)), lw(T3, T1, PLIC_CLAIM),
        lui(T4, PLATFORM_UART_BASE >> 12), lbu(T5, T4, UART_RBR), sb(T5, T4, UART_THR),
        sw(T3, T1, PLIC_CLAIM),
        MRET,
    });

    Platform platform;
    std::string out;
    platform.uart->onTransmit = [&](u8 byte) { out += static_cast<char>(byte); };
    platform.loadBytes(PLATFORM_RAM_BASE, main);
    platform.loadBytes(PLATFORM_RAM_BASE + HANDLER, handler);
    platform.boot(PLATFORM_RAM_BASE, 0);

    platform.run(100);
    CHECK(out.empty());
    platform.uart->receive('x');
    platform.run(100);
    CHECK(out == "x");
    CHECK(platform.hart.csrs.regs[MCAUSE] == ((1ull << 63) | 11));
    platform.uart->receive('y');
    platform.run(100);
    CHECK(out == "xy");
    CHECK(!(platform.hart.csrs.regs[MIP] & MIP_MEIP));
}

// A WFI wait is skipped in bulk, not stepped through, and wakes on the very
// step the timer fires: the program arms mtimecmp = 1000, waits with the
// timer enabled but interrupts globally off, and then powers off.
static void idleSkipsToTheTimer() {
    const auto hi = [](u64 addr) { return static_cast<u32>(addr >> 12); };
    const std::vector<u8> fw = program({
        lui(T0, hi(PLATFORM_CLINT_BASE + CLINT_MTIMECMP)),
        addi(T1, 0, 1000), sw(T1, T0, 0), sw(0, T0, 4),
        addi(T1, 0, 0x80), csrs(MIE, T1),  // MTIE
        WFI,
        lui(T0, PLATFORM_TEST_BASE >> 12),
        lui(T1, 5), addi(T1, T1, 0x555), sw(T1, T0),
        SPIN,
    });
    Platform platform;
    u64 skipped = 0;
    platform.onIdle = [&](u64 steps) { skipped += steps; };
    platform.loadBytes(PLATFORM_RAM_BASE, fw);
    platform.boot(PLATFORM_RAM_BASE, 0);
    const auto result = platform.run(100000);
    CHECK(result.stop == Platform::Stop::Pass);
    // mtime reaches 1000 at the top of step 1000, which wakes the hart; the
    // four instructions after the WFI retire on steps 1000-1003.
    CHECK(result.steps == 1003);
    CHECK(platform.clint->mtime() == 1003);
    CHECK(skipped > 900);

    // With nothing enabled to wake it, a wait runs to the step limit, and
    // is skipped up to each poll rather than stepped through.
    Platform stuck;
    int polls = 0;
    stuck.loadBytes(PLATFORM_RAM_BASE, program({WFI, SPIN}));
    stuck.boot(PLATFORM_RAM_BASE, 0);
    u64 stuckSkipped = 0;
    stuck.onIdle = [&](u64 steps) { stuckSkipped += steps; };
    const auto limit = stuck.run(1000000, [&] { ++polls; return true; }, 1000);
    CHECK(limit.stop == Platform::Stop::StepLimit);
    CHECK(limit.steps == 1000000);
    CHECK(polls == 1000);
    CHECK(stuckSkipped > 990000);
}

// The same skip honors Sstc: with only STIE enabled and STCE set, the wait
// ends on the step time reaches stimecmp, not at the next poll.
static void idleSkipsToStimecmp() {
    const std::vector<u8> fw = program({
        WFI,
        lui(T0, PLATFORM_TEST_BASE >> 12),
        lui(T1, 5), addi(T1, T1, 0x555), sw(T1, T0),
        SPIN,
    });
    Platform platform;
    platform.loadBytes(PLATFORM_RAM_BASE, fw);
    platform.boot(PLATFORM_RAM_BASE, 0);
    platform.hart.csrs.regs[MENVCFG] = MENVCFG_STCE;
    platform.hart.csrs.regs[STIMECMP] = 1000;
    platform.hart.csrs.regs[MIE] = MIP_STIP;
    const auto result = platform.run(1000000, [] { return true; }, 1 << 20);
    CHECK(result.stop == Platform::Stop::Pass);
    CHECK(result.steps == 1003);
}

static void placement() {
    Platform platform;
    const std::vector<u8> image = {1, 2, 3, 4, 5};
    const u64 kernel = platform.loadKernel(writeTemp("Image", image));
    CHECK(kernel == PLATFORM_RAM_BASE + PLATFORM_KERNEL_OFFSET);
    CHECK(platform.hart.memory.read(kernel + 4, 1, Access::Load) == 5);

    std::vector<u8> dtb(100, 0);
    dtb[0] = 0xd0; dtb[1] = 0x0d; dtb[2] = 0xfe; dtb[3] = 0xed;
    const u64 dtbAddr = platform.loadDtb(writeTemp("ok.dtb", dtb));
    CHECK(dtbAddr == platform.ramEnd() - PLATFORM_DTB_ALIGN);
    CHECK(platform.hart.memory.read(dtbAddr, 4, Access::Load) == 0xedfe0dd0);

    // An ELF firmware lands by physical address and is entered at its entry
    // point. riscv-tests ELFs are linked at the start of RAM.
    Platform elfPlatform;
    const Elf elf = loadElf("riscv-tests/isa/rv64ui-p-add");
    CHECK(elfPlatform.loadFirmware("riscv-tests/isa/rv64ui-p-add") == elf.header.entry);
    const Segment *loadable = nullptr;
    for (const auto &segment : elf.segments) {
        if (segment.header.type == PT_LOAD && segment.header.filesz >= 4) {
            loadable = &segment;
            break;
        }
    }
    CHECK(loadable != nullptr);
    if (!loadable) return;
    const Segment &first = *loadable;
    CHECK(elfPlatform.hart.memory.read(first.header.paddr, 4, Access::Load) ==
          (static_cast<u64>(first.data[0]) | (static_cast<u64>(first.data[1]) << 8) |
           (static_cast<u64>(first.data[2]) << 16) | (static_cast<u64>(first.data[3]) << 24)));
}

static void refusals() {
    // A raw firmware running past 2 MiB collides with the kernel.
    {
        Platform platform;
        platform.loadFirmware(writeTemp("big.bin", std::vector<u8>(PLATFORM_KERNEL_OFFSET + 16)));
        CHECK(throws([&] { platform.loadKernel(writeTemp("Image", {1, 2, 3})); }));
    }
    // An image larger than RAM, and a vmlinux in place of an Image.
    {
        Platform platform(4ull << 20);
        CHECK(throws([&] { platform.loadKernel(writeTemp("huge", std::vector<u8>(3ull << 20))); }));
        CHECK(throws([&] { platform.loadKernel(writeTemp("vmlinux", {0x7f, 'E', 'L', 'F', 2})); }));
    }
    // A device tree source, or anything else without the FDT magic.
    {
        Platform platform;
        const std::string dts = "/dts-v1/;";
        CHECK(throws([&] { platform.loadDtb(writeTemp("src.dts", {dts.begin(), dts.end()})); }));
    }
    CHECK(throws([] { Platform().loadFirmware("/nonexistent/fw.bin"); }));
}

int main() {
    bootAndPowerOff();
    failCode();
    stoppingWithoutTheGuest();
    interruptDrivenEcho();
    idleSkipsToTheTimer();
    idleSkipsToStimecmp();
    placement();
    refusals();
    for (const auto &entry : fs::directory_iterator(fs::temp_directory_path())) {
        if (entry.path().filename().string().rfind(
                "riscvalhalla-" + std::to_string(getpid()) + "-", 0) == 0) {
            fs::remove(entry.path());
        }
    }
    if (failures) {
        std::fprintf(stderr, "platform: %d check(s) failed\n", failures);
        return 1;
    }
    std::puts("platform: all checks passed");
    return 0;
}
