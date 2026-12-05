// Boots firmware, and optionally a kernel, on the simulated platform with the
// UART wired to this terminal:
//
//   machine --dtb virt.dtb --kernel Image fw_jump.bin
//
// The terminal goes into raw mode while the machine runs, so every key --
// Ctrl-C included -- goes to the guest. Ctrl-A x quits, as in QEMU; Ctrl-A
// Ctrl-A sends a literal Ctrl-A.

#include "commit.h"
#include "gdbstub.h"
#include "platform.h"
#ifdef RVH_COSIM
#include "cosim.h"
#endif

#include <chrono>
#include <csignal>
#include <cstdio>
#include <cstdlib>
#include <deque>
#include <fstream>
#include <memory>
#include <iostream>
#include <string>
#include <termios.h>
#include <thread>
#include <unistd.h>

static void usage(const char *argv0) {
    std::cerr
        << "usage: " << argv0 << " [options] <firmware>\n"
        << "\n"
        << "  <firmware>            ELF (loaded by physical address) or raw binary\n"
        << "                        (loaded at 0x80000000), entered in M-mode\n"
        << "  --kernel FILE         raw kernel Image, loaded at 0x80200000\n"
        << "  --dtb FILE            device tree blob, loaded at the top of RAM;\n"
        << "                        its address is passed in a1\n"
        << "  --ram MIB             RAM size in MiB (default 128)\n"
        << "  --steps-per-tick N    hart steps per mtime tick (default 1); the\n"
        << "                        device tree's timebase-frequency should be\n"
        << "                        the simulator's steps per second over N\n"
        << "  --timebase HZ         the device tree's timebase-frequency (default\n"
        << "                        10000000), used to pace idle time\n"
        << "  --no-idle-sleep       skip idle time as fast as possible instead of\n"
        << "                        letting it pass at wall-clock speed\n"
        << "  --stop-at TEXT        stop (exit 0) once the guest's console has\n"
        << "                        printed TEXT, for timing a boot to its prompt\n"
        << "  --zimt                implement Zimt, the draft memory-tagging\n"
        << "                        extension (U-mode, Svatag's tag table)\n"
        << "  --max-steps N         stop after N steps (counted once no debugger\n"
        << "                        is attached)\n"
        << "  --gdb PORT            wait, stopped at the entry point, for gdb to\n"
        << "                        connect on localhost:PORT (target remote :PORT)\n"
        << "  --commit-log FILE     write a line per step in spike's --log-commits\n"
        << "                        format (debug and cosim builds only)\n"
#ifdef RVH_COSIM
        << "  --cosim               check every step against Spike in lockstep and\n"
        << "                        stop at the first difference (exit status 3)\n"
        << "  --cosim-isa ISA       Spike's ISA string (default: the hart's)\n"
        << "  --cosim-log FILE      Spike's own commit log\n"
#endif
        << "  -v                    print how the run ended and how fast it went\n"
        << "\n"
        << "Ctrl-A x quits. Exit status: 0 when the guest powers off, the guest's\n"
        << "code when it reports failure, 124 at --max-steps, 130 on Ctrl-A x or\n"
        << "a kill from gdb.\n";
}

// Raw mode for the life of the run, restored however the process ends: on
// return, on exit(), and on the signals that would otherwise leave the user's
// shell with echo off.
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
    for (int sig : {SIGTERM, SIGHUP, SIGQUIT, SIGABRT, SIGSEGV}) {
        std::signal(sig, onFatalSignal);
    }
    termios raw = savedTermios;
    // ISIG off is what sends Ctrl-C to the guest instead of killing us. OPOST
    // stays on so the host terminal keeps its own output processing; the
    // guest sends \r\n itself either way.
    raw.c_iflag &= ~(IGNBRK | BRKINT | PARMRK | ISTRIP | INLCR | IGNCR | ICRNL | IXON);
    raw.c_lflag &= ~(ECHO | ECHONL | ICANON | ISIG | IEXTEN);
    raw.c_cflag |= CS8;
    raw.c_cc[VMIN] = 0;
    raw.c_cc[VTIME] = 0;
    tcsetattr(STDIN_FILENO, TCSAFLUSH, &raw);
}

static bool parseNumber(const char *text, u64 &value) {
    char *end = nullptr;
    value = std::strtoull(text, &end, 0);
    return end != text && *end == '\0';
}

int main(int argc, char **argv) {
    std::string firmware, kernel, dtb;
    u64 ramMiB = PLATFORM_DEFAULT_RAM_SIZE >> 20;
    u64 stepsPerTick = 1;
    u64 maxSteps = 0;
    u64 timebaseHz = 10000000;
    bool idleSleep = true;
    bool verbose = false;
    bool zimt = false;
    std::string stopAt;
    long gdbPort = -1;
    std::string commitLogPath;
    bool cosimOn = false;
    std::string cosimIsa, cosimLog;

    for (int i = 1; i < argc; ++i) {
        const std::string arg = argv[i];
        const auto value = [&]() -> const char * {
            if (i + 1 >= argc) {
                std::cerr << arg << " needs a value\n";
                std::exit(2);
            }
            return argv[++i];
        };
        const auto number = [&]() {
            const char *text = value();
            u64 n = 0;
            if (!parseNumber(text, n)) {
                std::cerr << arg << ": not a number: " << text << "\n";
                std::exit(2);
            }
            return n;
        };
        if (arg == "--kernel") kernel = value();
        else if (arg == "--dtb") dtb = value();
        else if (arg == "--ram") ramMiB = number();
        else if (arg == "--steps-per-tick") stepsPerTick = number();
        else if (arg == "--max-steps") maxSteps = number();
        else if (arg == "--timebase") timebaseHz = number();
        else if (arg == "--gdb") {
            const u64 port = number();
            if (port > 65535) {
                std::cerr << "--gdb: not a port: " << port << "\n";
                return 2;
            }
            gdbPort = static_cast<long>(port);
        }
        else if (arg == "--commit-log") commitLogPath = value();
#ifdef RVH_COSIM
        else if (arg == "--cosim") cosimOn = true;
        else if (arg == "--cosim-isa") cosimIsa = value();
        else if (arg == "--cosim-log") cosimLog = value();
#endif
        else if (arg == "--no-idle-sleep") idleSleep = false;
        else if (arg == "--zimt") zimt = true;
        else if (arg == "--stop-at") stopAt = value();
        else if (arg == "-v") verbose = true;
        else if (arg == "-h" || arg == "--help") { usage(argv[0]); return 0; }
        else if (!arg.empty() && arg[0] == '-') {
            std::cerr << "unknown option " << arg << "\n";
            usage(argv[0]);
            return 2;
        } else if (firmware.empty()) firmware = arg;
        else { usage(argv[0]); return 2; }
    }
    if (firmware.empty() || ramMiB == 0 || stepsPerTick == 0 || timebaseHz == 0) {
        usage(argv[0]);
        return 2;
    }

    Platform platform(ramMiB << 20);
    platform.clint->setStepsPerTick(stepsPerTick);
    u64 entry = 0, dtbAddr = 0;
    try {
        entry = platform.loadFirmware(firmware);
        if (!kernel.empty()) platform.loadKernel(kernel);
        if (!dtb.empty()) dtbAddr = platform.loadDtb(dtb);
    } catch (const std::exception &e) {
        std::cerr << "machine: " << e.what() << "\n";
        return 2;
    }
    if (dtb.empty()) {
        std::cerr << "machine: warning: no --dtb; firmware gets a1 = 0\n";
    }
    if (zimt) platform.hart.enableZimt();
    platform.boot(entry, dtbAddr);

    // A commit record per step, for a log or for the lockstep check. The
    // hooks this takes route run() through its hooked loop, which a debugger
    // uses too, so the two do not mix.
    if (!commitLogPath.empty() && !COMMIT_RECORDING) {
        std::cerr << "machine: this build does not record commits; --commit-log needs the\n"
                     "debug build (obj_dir/machine) or the cosim build (make cosim)\n";
        return 2;
    }
    if ((cosimOn || !commitLogPath.empty()) && gdbPort >= 0) {
        std::cerr << "machine: --gdb cannot be combined with --cosim or --commit-log\n";
        return 2;
    }
    CommitBuilder builder(platform.hart);
    HartState hartState(platform.hart);
    Commit commit;
    std::unique_ptr<std::ofstream> commitLog;
    if (!commitLogPath.empty()) {
        commitLog = std::make_unique<std::ofstream>(commitLogPath);
        if (!*commitLog) {
            std::cerr << "machine: cannot write " << commitLogPath << "\n";
            return 2;
        }
    }
    std::string mismatch;
#ifdef RVH_COSIM
    std::unique_ptr<Cosim> cosim;
    if (cosimOn) {
        try {
            cosim = std::make_unique<Cosim>(cosimIsa.empty() ? COSIM_DEFAULT_ISA : cosimIsa, cosimLog);
        } catch (const std::exception &e) {
            std::cerr << "machine: " << e.what() << "\n";
            return 2;
        }
        cosim->addHartMemory(platform.hart.memory);
        const std::string differs = cosim->start(hartState);
        if (!differs.empty() && verbose)
            std::cerr << "machine: how Spike differs from the hart at reset:\n"
                      << differs;
    }
#endif
    if (cosimOn || commitLog) {
        platform.beforeStep = [&] {
            builder.begin();
            return true;
        };
        platform.afterStep = [&] {
            if (!builder.end(commit)) return true;
            if (commitLog) writeCommitLog(*commitLog, commit);
#ifdef RVH_COSIM
            if (cosim) {
                if (auto report = cosim->step(commit, hartState)) {
                    mismatch = *report;
                    const std::string csrs = cosim->compareCsrs(hartState);
                    if (!csrs.empty()) mismatch += "every CSR that differs now:\n" + csrs;
                    return false;
                }
            }
#endif
            return true;
        };
    }

    // Output is buffered and flushed at each poll, a few times a millisecond
    // at typical speeds, rather than a write() per byte.
    static char outBuf[1 << 16];
    std::setvbuf(stdout, outBuf, _IOFBF, sizeof outBuf);
    // --stop-at: the console's last bytes, matched as they come.
    std::string tail;
    bool stopped = false;
    if (stopAt.empty()) {
        platform.uart->onTransmit = [](u8 byte) { std::fputc(byte, stdout); };
    } else {
        platform.uart->onTransmit = [&](u8 byte) {
            std::fputc(byte, stdout);
            tail.push_back(static_cast<char>(byte));
            if (tail.size() > stopAt.size()) tail.erase(0, tail.size() - stopAt.size());
            if (tail == stopAt) stopped = true;
        };
    }

    // Keyboard input is read here, at each poll, rather than by the UART
    // itself: Ctrl-A x has to work even when the guest has stopped reading
    // and the UART's receiver is full.
    std::deque<u8> input;
    bool escape = false;
    bool quit = false;
    platform.uart->rxSource = [&]() -> std::optional<u8> {
        if (input.empty()) return std::nullopt;
        const u8 byte = input.front();
        input.pop_front();
        return byte;
    };
    const auto poll = [&]() {
        std::fflush(stdout);
        while (auto byte = readStdinByte()) {
            if (escape) {
                escape = false;
                if (*byte == 'x' || *byte == 'X') quit = true;
                else if (*byte == 0x01) input.push_back(0x01);
            } else if (*byte == 0x01) {
                escape = true;
            } else {
                input.push_back(*byte);
            }
        }
        return !quit && !stopped;
    };

    // While the guest waits in WFI, Platform::run skips the wait instead of
    // stepping through it, and tells us how many steps it skipped. Sleeping
    // that long in guest time -- steps / stepsPerTick ticks of the timebase --
    // lets an idle guest's clock keep pace with the wall clock, and leaves the
    // host idle too. Sleeps under a millisecond are saved up rather than
    // taken one by one.
    u64 idleSteps = 0;
    double idleOwed = 0, idleSlept = 0;
    platform.onIdle = [&](u64 steps) {
        idleSteps += steps;
        if (!idleSleep) return;
        idleOwed += static_cast<double>(steps) /
                    (static_cast<double>(stepsPerTick) * static_cast<double>(timebaseHz));
        if (idleOwed >= 1e-3) {
            const auto before = std::chrono::steady_clock::now();
            std::this_thread::sleep_for(std::chrono::duration<double>(idleOwed));
            idleSlept += std::chrono::duration<double>(std::chrono::steady_clock::now() - before).count();
            idleOwed = 0;
        }
    };

    // With --gdb, the debugger has the guest until it detaches (or its
    // connection drops), and then the guest runs on as it would have
    // without one. The terminal is raw only while gdb is connected, since
    // accept() waits for it in the user's own terminal.
    int gdbFd = -1, gdbListenFd = -1;
    if (gdbPort >= 0) {
        try {
            u16 port = static_cast<u16>(gdbPort);
            gdbListenFd = gdbListen(port);
            std::cerr << "machine: waiting for gdb on localhost:" << port << "\n";
            gdbFd = gdbAccept(gdbListenFd);
        } catch (const std::exception &e) {
            std::cerr << "machine: " << e.what() << "\n";
            return 2;
        }
    }

    enterRawMode();
    const auto start = std::chrono::steady_clock::now();
    Platform::RunResult result{Platform::Stop::StepLimit, 0, 0};
    try {
        bool runOn = true;
        if (gdbFd >= 0) {
            GdbStub stub(platform, gdbFd);
            stub.onStop = [] { std::fflush(stdout); };
            const GdbStub::Outcome outcome = stub.serve(poll);
            close(gdbFd);
            close(gdbListenFd);
            switch (outcome.end) {
            case GdbStub::End::Finished:
            case GdbStub::End::Quit:
                result = outcome.result;
                runOn = false;
                break;
            case GdbStub::End::Killed:
                result = {Platform::Stop::Debug, 0, 0};
                runOn = false;
                break;
            case GdbStub::End::Detached:
            case GdbStub::End::Disconnected:
                break;
            }
            result.steps = stub.steps;
        }
        if (runOn) {
            const u64 before = result.steps;
            result = platform.run(maxSteps, poll);
            result.steps += before;
        }
    } catch (const std::exception &e) {
        std::fflush(stdout);
        restoreTerminal();
        std::cerr << "\nmachine: " << e.what() << " at pc=0x" << std::hex
                  << platform.hart.pc << "\n";
        return 2;
    }
    const double seconds =
        std::chrono::duration<double>(std::chrono::steady_clock::now() - start).count();
    std::fflush(stdout);
    restoreTerminal();
    if (commitLog) commitLog->flush();

    if (!mismatch.empty()) {
        std::cerr << "\n" << mismatch;
        std::cerr << "machine: stopped after " << result.steps << " steps\n";
        return 3;
    }

    int status = 0;
    const char *how = "";
    switch (result.stop) {
    case Platform::Stop::Pass:
        how = "guest powered off";
        break;
    case Platform::Stop::Fail:
        how = "guest reported failure";
        status = result.failCode ? result.failCode : 1;
        break;
    case Platform::Stop::Reset:
        // Rebooting would mean reloading every image; stopping is the honest
        // answer until something needs it.
        how = "guest asked for a reset, which is not supported; stopping";
        break;
    case Platform::Stop::StepLimit:
        how = "reached --max-steps";
        status = 124;
        break;
    case Platform::Stop::Requested:
        how = stopped ? "stopped at --stop-at's text" : "quit with Ctrl-A x";
        status = stopped ? 0 : 130;
        break;
    case Platform::Stop::Debug:
        how = "killed from gdb";
        status = 130;
        break;
    }
    if (verbose || result.stop == Platform::Stop::Reset) {
        std::cerr << "\nmachine: " << how;
        if (result.stop == Platform::Stop::Fail) std::cerr << " (code " << result.failCode << ")";
        std::cerr << "\n";
    }
    if (verbose) {
        // MIPS counts the steps that ran, over the time they ran in: skipped
        // idle steps and the sleeps that paced them would only dilute it.
        const u64 ran = result.steps - idleSteps;
        const double busy = seconds - idleSlept;
        std::cerr << "machine: " << result.steps << " steps (" << idleSteps
                  << " skipped idle) in " << seconds << " s, " << idleSlept
                  << " s of it asleep; " << (busy > 0 ? ran / busy / 1e6 : 0)
                  << " MIPS, pc=0x" << std::hex << platform.hart.pc << std::dec << "\n";
        if (platform.hart.zimt) std::cerr << platform.hart.tagStatsReport("machine: zimt: ");
    }
    return status;
}
