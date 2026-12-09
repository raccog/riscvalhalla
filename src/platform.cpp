#include "platform.h"

#include <cstdio>
#include <fstream>
#include <iterator>

bool TestFinisher::read(u64, u64, u64 &value) {
    value = 0;
    return true;
}

// Only a word written at offset 0 is a request, and only one of the three
// codes counts; anything else is ignored, as QEMU's sifive_test does.
bool TestFinisher::write(u64 offset, u64 len, u64 value) {
    if (offset != 0 || len < 4) return true;
    switch (value & 0xffff) {
    case FINISHER_FAIL:
        request = Request::Fail;
        failCode = static_cast<u16>(value >> 16);
        break;
    case FINISHER_PASS:
        request = Request::Pass;
        break;
    case FINISHER_RESET:
        request = Request::Reset;
        break;
    }
    return true;
}

std::vector<u8> readFile(const std::string &path) {
    std::ifstream in(path, std::ios::binary);
    if (!in) throw std::runtime_error("could not open " + path);
    return {std::istreambuf_iterator<char>(in), std::istreambuf_iterator<char>()};
}

static bool isElf(const std::vector<u8> &bytes) {
    return bytes.size() >= 4 && bytes[0] == 0x7f && bytes[1] == 'E' &&
           bytes[2] == 'L' && bytes[3] == 'F';
}

static std::string hex(u64 value) {
    char buf[19];
    std::snprintf(buf, sizeof buf, "0x%llx", static_cast<unsigned long long>(value));
    return buf;
}

Platform::Platform(u64 _ramSize)
    : ramSize{_ramSize},
      clint{std::make_shared<Clint>()},
      plic{std::make_shared<Plic>()},
      uart{std::make_shared<Uart16550>()},
      blk{std::make_shared<VirtioBlk>()},
      net{std::make_shared<VirtioNet>()},
      finisher{std::make_shared<TestFinisher>()} {
    hart.memory.addRegion(PLATFORM_RAM_BASE, ramSize);
    hart.memory.addDevice(PLATFORM_TEST_BASE, PLATFORM_TEST_SIZE, finisher);
    hart.memory.addDevice(PLATFORM_CLINT_BASE, CLINT_SIZE, clint);
    hart.memory.addDevice(PLATFORM_UART_BASE, PLATFORM_UART_SIZE, uart);
    hart.memory.addDevice(PLATFORM_VIRTIO_BASE, VIRTIO_MMIO_SIZE, blk);
    hart.memory.addDevice(PLATFORM_VIRTIO_NET_BASE, VIRTIO_MMIO_SIZE, net);
    hart.memory.addDevice(PLATFORM_PLIC_BASE, PLIC_SIZE, plic);
    blk->memory = &hart.memory;
    net->memory = &hart.memory;
    uart->onInterruptChange = [plic = plic](bool high) {
        plic->setLevel(PLATFORM_UART_IRQ, high);
    };
    blk->onInterruptChange = [plic = plic](bool high) {
        plic->setLevel(PLATFORM_VIRTIO_IRQ, high);
    };
    net->onInterruptChange = [plic = plic](bool high) {
        plic->setLevel(PLATFORM_VIRTIO_NET_IRQ, high);
    };
}

MemRegion &Platform::ram() {
    return hart.memory.regions.at(PLATFORM_RAM_BASE);
}

// Images go straight into the one RAM region rather than through
// Memory::loadElf, which would add each segment as a region of its own --
// and a region at the same base as RAM is silently dropped by the map.
void Platform::loadBytes(u64 addr, const std::vector<u8> &bytes) {
    const u64 end = addr + bytes.size();
    if (addr < PLATFORM_RAM_BASE || end > ramEnd() || end < addr) {
        throw std::runtime_error("image at " + hex(addr) + ".." + hex(end) +
                                 " does not fit in RAM " + hex(PLATFORM_RAM_BASE) +
                                 ".." + hex(ramEnd()));
    }
    for (const auto &[base, top] : loaded) {
        if (addr < top && base < end) {
            throw std::runtime_error("image at " + hex(addr) + ".." + hex(end) +
                                     " overlaps one already at " + hex(base) +
                                     ".." + hex(top));
        }
    }
    loaded.push_back({addr, end});
    std::copy(bytes.begin(), bytes.end(), ram().data.begin() + (addr - PLATFORM_RAM_BASE));
}

u64 Platform::loadFirmware(const std::string &path) {
    std::vector<u8> bytes = readFile(path);
    if (!isElf(bytes)) {
        loadBytes(PLATFORM_RAM_BASE, bytes);
        return PLATFORM_RAM_BASE;
    }
    const Elf elf = loadElf(path.c_str());
    for (const auto &segment : elf.segments) {
        if (segment.header.type != PT_LOAD || segment.header.memsz == 0) continue;
        // The tail past filesz is .bss, which has to read as zero even where
        // the segment lands on memory something else wrote first.
        std::vector<u8> image = segment.data;
        image.resize(segment.header.memsz, 0);
        loadBytes(segment.header.paddr, image);
    }
    return elf.header.entry;
}

u64 Platform::loadKernel(const std::string &path) {
    const std::vector<u8> bytes = readFile(path);
    if (isElf(bytes)) {
        throw std::runtime_error(path + " is an ELF; pass the raw arch/riscv/boot/Image, "
                                        "not vmlinux");
    }
    const u64 addr = PLATFORM_RAM_BASE + PLATFORM_KERNEL_OFFSET;
    loadBytes(addr, bytes);
    return addr;
}

u64 Platform::loadDtb(const std::string &path) {
    const std::vector<u8> bytes = readFile(path);
    // FDT headers are big-endian.
    if (bytes.size() < 4 || bytes[0] != 0xd0 || bytes[1] != 0x0d ||
        bytes[2] != 0xfe || bytes[3] != 0xed) {
        throw std::runtime_error(path + " is not a flattened device tree "
                                        "(compile the .dts with dtc)");
    }
    if (bytes.size() > ramSize) {
        throw std::runtime_error(path + " is larger than RAM");
    }
    const u64 addr = (ramEnd() - bytes.size()) & ~(PLATFORM_DTB_ALIGN - 1);
    loadBytes(addr, bytes);
    return addr;
}

void Platform::boot(u64 entry, u64 dtbAddr) {
    hart.reset(entry);
    hart.regs[10] = 0;        // a0: mhartid of the booting hart
    hart.regs[11] = dtbAddr;  // a1: physical address of the device tree
    finisher->request = TestFinisher::Request::None;
}

Platform::RunResult Platform::run(u64 maxSteps, const std::function<bool()> &poll,
                                  u64 pollSteps) {
    // Two copies of the loop, so that one without a debugger or checker
    // pays nothing for the hooks.
    return (beforeStep || afterStep) ? runLoop<true>(maxSteps, poll, pollSteps)
                      : runLoop<false>(maxSteps, poll, pollSteps);
}

template <bool Hooked>
Platform::RunResult Platform::runLoop(u64 maxSteps, const std::function<bool()> &poll,
                                      u64 pollSteps) {
    RunResult result{Stop::StepLimit, 0, 0};
    u64 untilPoll = pollSteps;
    while (maxSteps == 0 || result.steps < maxSteps) {
        if (hart.waiting) {
            // Skip to the step before the one that raises MTIP (or STIP),
            // so that step runs for real and wakes the hart. A disabled
            // timer cannot wake it, so then only the next poll -- the next
            // chance for input -- or the step limit bounds the skip. One
            // real step always follows, which is where any other wake-up
            // gets noticed.
            const Csrs &csrs = hart.csrs;
            u64 skip = (csrs.regs[MIE] & MIP_MTIP) ? clint->stepsUntilTimer() : UINT64_MAX;
            // Sstc's timer wakes it too, once time reaches stimecmp.
            if ((csrs.regs[MIE] & MIP_STIP) && (csrs.regs[MENVCFG] & MENVCFG_STCE))
                skip = std::min(skip, clint->stepsUntil(csrs.regs[STIMECMP]));
            // So does a cycle counter's overflow, once LCOFI is enabled: a
            // cycle passes each step, waiting or not.
            if (csrs.regs[MIE] & MIP_LCOFIP)
                skip = std::min(skip, csrs.cyclesUntilOverflow(csrs.mode()));
            skip = skip ? skip - 1 : 0;
            skip = std::min(skip, untilPoll - 1);
            if (maxSteps) skip = std::min(skip, maxSteps - result.steps - 1);
            if (skip) {
                if (onIdle) onIdle(skip);
                hart.idle(skip);
                result.steps += skip;
                untilPoll -= skip;
            }
        }
        if constexpr (Hooked) {
            if (beforeStep && !beforeStep()) {
                result.stop = Stop::Debug;
                return result;
            }
            // A watchpoint stops the step before its access, which leaves
            // the instruction unexecuted and the PC on it. The devices have
            // been ticked and the step counted, as for a step that waited.
            try {
                hart.step();
            } catch (const WatchpointHit &hit) {
                ++result.steps;
                result.stop = Stop::Debug;
                result.watch = hit;
                return result;
            }
        } else {
            hart.step();
        }
        ++result.steps;
        if constexpr (Hooked) {
            if (afterStep && !afterStep()) {
                result.stop = Stop::Requested;
                return result;
            }
        }
        if (finisher->request != TestFinisher::Request::None) {
            switch (finisher->request) {
            case TestFinisher::Request::Pass:
                result.stop = Stop::Pass;
                break;
            case TestFinisher::Request::Fail:
                result.stop = Stop::Fail;
                result.failCode = finisher->failCode;
                break;
            default:
                result.stop = Stop::Reset;
                break;
            }
            return result;
        }
        if (--untilPoll == 0) {
            untilPoll = pollSteps;
            if (poll && !poll()) {
                result.stop = Stop::Requested;
                return result;
            }
        }
    }
    return result;
}
