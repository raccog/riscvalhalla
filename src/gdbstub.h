#pragma once

// A GDB Remote Serial Protocol stub over a Platform, so that a riscv64 gdb
// can debug whatever runs on it:
//
//   machine --gdb 1234 --dtb virt.dtb fw_jump.bin
//   riscv64-elf-gdb -ex 'target remote :1234' fw_jump.elf
//
// It describes the hart with target XML (the x and f registers, the pc,
// every CSR the hart implements and the privilege mode), reads and writes
// memory at virtual addresses as the current mode translates them, and runs
// the platform with breakpoints, watchpoints and single steps. Breakpoints
// are matched on the PC before each step rather than written into memory as
// EBREAKs, so they work in pages that are not writable, cost the guest
// nothing it can see, and leave its own EBREAKs to trap as they always
// would. Watchpoints stop before the access is made, the instruction not yet
// executed, which is what a RISC-V gdb expects.

#include "platform.h"

#include <functional>
#include <set>
#include <string>

class GdbStub {
public:
    // Serves the connection on `fd`, which it does not own.
    GdbStub(Platform &platform, int fd);

    enum class End {
        Finished,      // the guest stopped the platform: see `result`
        Detached,      // gdb detached; the guest should run on
        Disconnected,  // the connection closed without a detach
        Killed,        // gdb killed the target
        Quit,          // hostPoll returned false while the guest ran
    };
    struct Outcome {
        End end;
        Platform::RunResult result;  // for Finished: how the guest stopped
    };

    // Answers gdb until one of the ends above. The hart starts stopped.
    // `hostPoll` is passed to Platform::run while the guest runs, beside the
    // stub's own check for gdb's interrupt (Ctrl-C); returning false ends
    // the session as Quit. `onStop` runs whenever the guest stops, before gdb
    // is told, to flush output the guest has made.
    Outcome serve(const std::function<bool()> &hostPoll = nullptr);
    std::function<void()> onStop;

    // Steps the guest has taken under the stub.
    u64 steps = 0;

    // The target description gdb reads (qXfer:features:read:target.xml).
    std::string targetXml() const;

    // gdb's register numbers for this target.
    static constexpr unsigned REG_PC = 32;
    static constexpr unsigned REG_F0 = 33;
    static constexpr unsigned REG_CSR0 = 65;          // + the CSR's address
    static constexpr unsigned REG_PRIV = REG_CSR0 + 4096;

private:
    Platform &platform;
    int fd;
    bool noAck = false;
    std::string input;  // bytes read but not yet consumed
    bool startNoAck = false;
    bool interruptRequested = false;
    bool closed = false;
    std::set<u64> breakpoints;
    std::optional<u64> watchStopPc;  // where a watchpoint last stopped the hart
    std::string lastSent;

    bool drainSocket();
    void readByte(char &c);
    bool readPacket(std::string &packet);
    void send(const std::string &payload);

    // Answers one packet. A resume (c, s, vCont) sets `resume` and `step`
    // and leaves the reply to resume(); a detach or kill sets `end` and `how`.
    std::string handle(const std::string &packet, bool &resume, bool &step, bool &end,
                       End &how);
    std::string readRegister(unsigned regnum);
    bool writeRegister(unsigned regnum, u64 value);
    std::string readMemory(u64 addr, u64 len);
    std::string insertPoint(const std::string &args, bool insert);
    std::string features(const std::string &annex, u64 offset, u64 length);
    // gdb's `monitor` commands (qRcmd), whose text output comes back
    // whole: `monitor tags ADDR [LEN]` and `monitor zimt` (see there).
    std::string monitor(const std::string &command);

    // Runs the guest until it stops, and the stop reply that says why.
    std::string resume(bool step, const std::function<bool()> &hostPoll, bool &finished,
                       End &how, Platform::RunResult &result);
};

// A TCP socket listening on localhost:`port` (0 picks a free port; `port`
// then holds the one picked). Throws std::runtime_error on failure.
int gdbListen(u16 &port);
// Waits for one connection on a socket from gdbListen and returns it.
int gdbAccept(int listenFd);
