#pragma once

#include "clint.h"
#include "plic.h"
#include "rv64gc.h"
#include "uart.h"
#include "virtio_blk.h"
#include "virtio_net.h"

#include <functional>
#include <memory>
#include <optional>
#include <string>
#include <vector>

// The memory map follows QEMU's virt board, so that a device tree written for
// it and OpenSBI's "generic" build -- which finds every device through the
// device tree -- need nothing changed to run here.
constexpr u64 PLATFORM_TEST_BASE = 0x00100000;
constexpr u64 PLATFORM_TEST_SIZE = 0x1000;
constexpr u64 PLATFORM_CLINT_BASE = 0x02000000;
constexpr u64 PLATFORM_PLIC_BASE = 0x0c000000;
constexpr u64 PLATFORM_UART_BASE = 0x10000000;
constexpr u64 PLATFORM_UART_SIZE = 0x100;
constexpr u64 PLATFORM_VIRTIO_BASE = 0x10001000;
constexpr u64 PLATFORM_VIRTIO_NET_BASE = 0x10002000;
// The UART's and VirtIO devices' PLIC sources, as on QEMU's virt board.
constexpr u32 PLATFORM_VIRTIO_IRQ = 1;
constexpr u32 PLATFORM_VIRTIO_NET_IRQ = 2;
constexpr u32 PLATFORM_UART_IRQ = 10;
constexpr u64 PLATFORM_RAM_BASE = 0x80000000;
constexpr u64 PLATFORM_DEFAULT_RAM_SIZE = 128ull << 20;

// fw_jump's generic build jumps to its own base plus 2 MiB, which is also the
// alignment an RV64 kernel Image has to sit at.
constexpr u64 PLATFORM_KERNEL_OFFSET = 0x200000;
// QEMU puts the device tree at the top of RAM, rounded down to 2 MiB.
constexpr u64 PLATFORM_DTB_ALIGN = 0x200000;

// The SiFive test finisher ("sifive,test0"): a 32-bit write to offset 0 asks
// the platform to stop. OpenSBI's generic platform uses it for SBI system
// reset, which is how Linux's poweroff and reboot reach it.
constexpr u32 FINISHER_FAIL = 0x3333;   // upper 16 bits carry an exit code
constexpr u32 FINISHER_PASS = 0x5555;
constexpr u32 FINISHER_RESET = 0x7777;

struct TestFinisher : Device {
    enum class Request { None, Pass, Fail, Reset };
    Request request = Request::None;
    u16 failCode = 0;

    bool read(u64 offset, u64 len, u64 &value) override;
    bool write(u64 offset, u64 len, u64 value) override;
};

// A single-hart machine to boot firmware and a kernel on: RAM, a CLINT, a
// PLIC, a 16550 UART on PLIC source 10 and a test finisher, with images loaded into RAM the way QEMU's
// -bios/-kernel/-dtb would place them.
struct Platform {
    Hart hart;
    u64 ramSize;
    std::shared_ptr<Clint> clint;
    std::shared_ptr<Plic> plic;
    std::shared_ptr<Uart16550> uart;
    std::shared_ptr<VirtioBlk> blk;
    std::shared_ptr<VirtioNet> net;
    std::shared_ptr<TestFinisher> finisher;

    explicit Platform(u64 ramSize = PLATFORM_DEFAULT_RAM_SIZE);
    // The devices hold pointers into the hart (see Hart), so neither copies
    // nor moves.
    Platform(const Platform &) = delete;
    Platform &operator=(const Platform &) = delete;

    u64 ramEnd() const { return PLATFORM_RAM_BASE + ramSize; }

    // Each loader copies an image into RAM and returns the address software
    // should be handed. All of them throw std::runtime_error for an image that
    // does not fit in RAM or overlaps one loaded before it.
    //
    // Firmware may be an ELF, loaded by each PT_LOAD segment's physical
    // address and entered at its entry point, or a raw binary, loaded at and
    // entered at the start of RAM.
    u64 loadFirmware(const std::string &path);
    // A raw kernel Image (arch/riscv/boot/Image), 2 MiB into RAM. An ELF
    // vmlinux is refused: its addresses are virtual.
    u64 loadKernel(const std::string &path);
    // A flattened device tree blob, at the top of RAM.
    u64 loadDtb(const std::string &path);
    void loadBytes(u64 addr, const std::vector<u8> &bytes);

    // Resets the hart into M-mode at `entry` with the boot protocol every
    // RISC-V firmware expects: a0 = hart ID, a1 = device tree address.
    void boot(u64 entry, u64 dtbAddr);

    // Debug: beforeStep refused a step, or a watchpoint caught an access
    // (RunResult::watch says which).
    enum class Stop { Pass, Fail, Reset, StepLimit, Requested, Debug };
    struct RunResult {
        Stop stop;
        u64 steps;
        u16 failCode;
        std::optional<WatchpointHit> watch = std::nullopt;
    };

    // For a debugger: called before every step run() takes (after any idle
    // skip, so with the hart still waiting if the skip did not wake it),
    // and returning false stops run() there with Stop::Debug, the step not
    // taken. Unset, run() takes a loop without the call.
    std::function<bool()> beforeStep;
    // Called after every step run() takes (not after idle skips, which run
    // nothing), for a checker such as the lockstep co-simulation: returning
    // false stops run() with Stop::Requested. Takes the same loop as
    // beforeStep.
    std::function<bool()> afterStep;

    // Called with the number of steps run() is about to skip while the hart
    // waits in WFI, before it skips them -- for a front end that wants to
    // pace idle time against the wall clock.
    std::function<void(u64)> onIdle;

    // Runs until the finisher is written, `maxSteps` steps have run (zero
    // means no limit), or `poll` returns false. `poll` is called every
    // `pollSteps` steps, for host-side work such as reading the keyboard
    // and flushing output that has no business on the per-step path.
    //
    // While the hart waits in WFI, run() does not step through the wait one
    // step at a time: it skips straight to the step before the CLINT's next
    // timer interrupt (or Sstc's, once time reaches stimecmp), if the hart
    // has that interrupt enabled, but never
    // past the next poll or `maxSteps`. Skipped steps count as steps, so an
    // idle guest's clock still moves at one tick per stepsPerTick steps.
    RunResult run(u64 maxSteps = 0, const std::function<bool()> &poll = nullptr,
                  u64 pollSteps = 1 << 16);

private:
    template <bool Hooked>
    RunResult runLoop(u64 maxSteps, const std::function<bool()> &poll, u64 pollSteps);
    std::vector<std::pair<u64, u64>> loaded;  // [base, end) of each image
    MemRegion &ram();
};

std::vector<u8> readFile(const std::string &path);
