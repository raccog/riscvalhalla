// Tests for the GDB remote stub: a client in this process speaks the remote
// protocol to a GdbStub serving a platform over a socket pair, the way gdb
// would over TCP. The guest is a few hand-encoded instructions, so no
// toolchain (or gdb) is needed.

#include "gdbstub.h"

#include <cstdio>
#include <initializer_list>
#include <string>
#include <sys/socket.h>
#include <sys/time.h>
#include <thread>
#include <unistd.h>

static int failures = 0;

#define CHECK(cond)                                                          \
    do {                                                                     \
        if (!(cond)) {                                                       \
            std::fprintf(stderr, "%s:%d: CHECK(%s) failed\n", __FILE__,      \
                         __LINE__, #cond);                                   \
            ++failures;                                                      \
        }                                                                    \
    } while (0)

#define CHECK_EQ(a, b)                                                       \
    do {                                                                     \
        const auto &a_ = (a);                                                \
        const auto &b_ = (b);                                                \
        if (!(a_ == b_)) {                                                   \
            std::fprintf(stderr, "%s:%d: %s == %s failed: \"%s\" vs \"%s\"\n", \
                         __FILE__, __LINE__, #a, #b, std::string(a_).c_str(), \
                         std::string(b_).c_str());                           \
            ++failures;                                                      \
        }                                                                    \
    } while (0)

constexpr u32 T0 = 5, T1 = 6, T2 = 7;

static u32 lui(u32 rd, u32 imm20) { return (imm20 << 12) | (rd << 7) | 0x37; }
static u32 auipc(u32 rd, u32 imm20) { return (imm20 << 12) | (rd << 7) | 0x17; }
static u32 addi(u32 rd, u32 rs1, u32 imm) {
    return ((imm & 0xfff) << 20) | (rs1 << 15) | (rd << 7) | 0x13;
}
static u32 sw(u32 rs2, u32 rs1, u32 imm = 0) {
    return (((imm >> 5) & 0x7f) << 25) | (rs2 << 20) | (rs1 << 15) | (2 << 12) |
           ((imm & 0x1f) << 7) | 0x23;
}
static u32 lw(u32 rd, u32 rs1, u32 imm = 0) {
    return ((imm & 0xfff) << 20) | (rs1 << 15) | (2 << 12) | (rd << 7) | 0x03;
}
static u32 sd(u32 rs2, u32 rs1, u32 imm = 0) { return sw(rs2, rs1, imm) | (1 << 12); }
static u32 csrw(u32 csrAddr, u32 rs1) { return (csrAddr << 20) | (rs1 << 15) | (1 << 12) | 0x73; }
constexpr u32 WFI = 0x10500073;
// jal x0 back over one instruction.
constexpr u32 JAL_BACK_4 = 0xffdff06f;
constexpr u32 SPIN = 0x0000006f;

constexpr u64 BASE = PLATFORM_RAM_BASE;
constexpr u64 DATA = BASE + 0x1000;

// The guest. It stores 42 to DATA, loads it back and then counts in t1
// forever; from 0x18 on, a second entry powers the platform off, and from
// 0x2c a third waits in WFI for the timer.
static void loadProgram(Platform &platform) {
    std::vector<u8> bytes;
    for (u32 w : {
             auipc(T0, 1),        // 0x00: t0 = DATA
             addi(T1, 0, 42),     // 0x04
             sw(T1, T0),          // 0x08
             lw(T2, T0),          // 0x0c
             addi(T1, T1, 1),     // 0x10
             JAL_BACK_4,          // 0x14: back to 0x10
             lui(T0, 0x100),      // 0x18: t0 = the test finisher
             lui(T1, 5),          // 0x1c
             addi(T1, T1, 0x555), // 0x20: t1 = FINISHER_PASS
             sw(T1, T0),          // 0x24
             SPIN,                // 0x28
             lui(T0, 0x2004),     // 0x2c: t0 = the CLINT's mtimecmp
             addi(T1, 0, 0x7ff),  // 0x30
             sd(T1, T0),          // 0x34: the timer fires at 2047
             addi(T0, 0, 0x80),   // 0x38
             csrw(MIE, T0),       // 0x3c: MTIE, with mstatus.MIE still clear
             WFI,                 // 0x40: so the timer wakes it, no trap
             addi(T2, 0, 7),      // 0x44
             SPIN,                // 0x48
         }) {
        for (int i = 0; i < 4; ++i) bytes.push_back(static_cast<u8>(w >> (8 * i)));
    }
    platform.loadBytes(BASE, bytes);
    platform.boot(BASE, 0);
}

// The gdb end of the connection.
struct Client {
    int fd;
    bool ack = true;

    void raw(const std::string &bytes) {
        CHECK(::send(fd, bytes.data(), bytes.size(), 0) == static_cast<ssize_t>(bytes.size()));
    }
    char byte() {
        char c = 0;
        if (::recv(fd, &c, 1, 0) != 1) {
            std::fprintf(stderr, "gdbstub: no answer from the stub\n");
            ++failures;
            throw std::runtime_error("timeout");
        }
        return c;
    }
    void sendPacket(const std::string &payload) {
        u8 sum = 0;
        for (char c : payload) sum = static_cast<u8>(sum + static_cast<u8>(c));
        char tail[4];
        std::snprintf(tail, sizeof tail, "#%02x", sum);
        raw("$" + payload + tail);
        if (ack) CHECK_EQ(std::string(1, byte()), std::string("+"));
    }
    std::string reply() {
        while (byte() != '$') {
        }
        std::string payload;
        u8 sum = 0;
        for (char c; (c = byte()) != '#';) {
            payload += c;
            sum = static_cast<u8>(sum + static_cast<u8>(c));
        }
        const std::string check = {byte(), byte()};
        char expect[3];
        std::snprintf(expect, sizeof expect, "%02x", sum);
        CHECK_EQ(check, std::string(expect));
        if (ack) raw("+");
        return payload;
    }
    std::string ask(const std::string &payload) {
        if (getenv("GDBSTUB_TRACE")) std::fprintf(stderr, "-> %s\n", payload.c_str());
        sendPacket(payload);
        return reply();
    }
};

static std::string le64(u64 value) {
    char buf[17];
    for (int i = 0; i < 8; ++i) std::snprintf(buf + 2 * i, 3, "%02x", (unsigned)((value >> (8 * i)) & 0xff));
    return buf;
}

static std::string hexNum(u64 value) {
    char buf[20];
    std::snprintf(buf, sizeof buf, "%llx", static_cast<unsigned long long>(value));
    return buf;
}

static std::string reg(Client &gdb, unsigned regnum) {
    return gdb.ask("p" + hexNum(regnum));
}

static std::string setReg(Client &gdb, unsigned regnum, u64 value) {
    return gdb.ask("P" + hexNum(regnum) + "=" + le64(value));
}

struct Session {
    Platform platform{1 << 20};  // small: a debug build zeroes it slowly
    int fds[2];
    GdbStub::Outcome outcome{GdbStub::End::Disconnected, {Platform::Stop::Requested, 0, 0}};
    std::thread server;
    Client gdb{};

    explicit Session(bool zimt = false) {
        if (zimt) platform.hart.enableZimt();
        loadProgram(platform);
        CHECK(::socketpair(AF_UNIX, SOCK_STREAM, 0, fds) == 0);
        // A stub that stops answering fails the test rather than hanging it.
        timeval timeout{10, 0};
        ::setsockopt(fds[0], SOL_SOCKET, SO_RCVTIMEO, &timeout, sizeof timeout);
        gdb.fd = fds[0];
        server = std::thread([this] {
            GdbStub stub(platform, fds[1]);
            outcome = stub.serve();
        });
    }
    // After a failed check, hangs up so the stub (even with the guest
    // running) notices and returns.
    ~Session() {
        if (server.joinable()) finish(true);
    }
    // Waits for serve() to return, closing gdb's end first if `hangUp`.
    void finish(bool hangUp = false) {
        if (hangUp) ::shutdown(fds[0], SHUT_RDWR);
        server.join();
        ::close(fds[0]);
        ::close(fds[1]);
    }
};

static void describesTheTarget() {
    Session s;
    Client &gdb = s.gdb;
    const std::string supported = gdb.ask("qSupported:multiprocess+;swbreak+;hwbreak+");
    CHECK(supported.find("qXfer:features:read+") != std::string::npos);
    CHECK(supported.find("swbreak+") != std::string::npos);
    CHECK_EQ(gdb.ask("vMustReplyEmpty"), std::string(""));
    CHECK_EQ(gdb.ask("?"), std::string("T05"));
    CHECK_EQ(gdb.ask("qAttached"), std::string("1"));

    // The description, read in small pieces as gdb might: 'm' until the
    // last, which is 'l'.
    std::string xml;
    for (u64 offset = 0;; offset += 0x100) {
        const std::string part =
            gdb.ask("qXfer:features:read:target.xml:" + hexNum(offset) + ",100");
        CHECK(!part.empty() && (part[0] == 'm' || part[0] == 'l'));
        if (part.empty()) break;
        xml += part.substr(1);
        if (part[0] == 'l') break;
    }
    CHECK(xml.find("<architecture>riscv:rv64</architecture>") != std::string::npos);
    CHECK(xml.find("org.gnu.gdb.riscv.cpu") != std::string::npos);
    CHECK(xml.find("org.gnu.gdb.riscv.fpu") != std::string::npos);
    CHECK(xml.find("org.gnu.gdb.riscv.csr") != std::string::npos);
    // Every CSR by its gdb number: 65 + its address.
    CHECK(xml.find("name=\"mstatus\" bitsize=\"64\" regnum=\"833\"") != std::string::npos);
    CHECK(xml.find("name=\"satp\" bitsize=\"64\" regnum=\"449\"") != std::string::npos);
    CHECK(xml.find("name=\"mhpmcounter31\"") != std::string::npos);
    CHECK(xml.find("name=\"fcsr\" bitsize=\"32\" regnum=\"68\"") != std::string::npos);
    CHECK(xml.find("name=\"priv\" bitsize=\"64\" regnum=\"4161\"") != std::string::npos);
    CHECK(xml.find("name=\"ft0\" bitsize=\"64\" regnum=\"33\"") != std::string::npos);
    // An unknown annex is an error, not a description.
    CHECK(gdb.ask("qXfer:features:read:other.xml:0,100")[0] == 'E');

    CHECK_EQ(gdb.ask("D"), std::string("OK"));
    s.finish();
    CHECK(s.outcome.end == GdbStub::End::Detached);
}

static void registersAndMemory() {
    Session s;
    Client &gdb = s.gdb;
    CHECK_EQ(reg(gdb, GdbStub::REG_PC), le64(BASE));
    CHECK_EQ(gdb.ask("s"), std::string("T05"));
    CHECK_EQ(reg(gdb, GdbStub::REG_PC), le64(BASE + 4));

    // g: x0..x31 then the pc.
    const std::string all = gdb.ask("g");
    CHECK(all.size() == 33 * 16);
    CHECK_EQ(all.substr(16 * T0, 16), le64(DATA));
    CHECK_EQ(all.substr(16 * 32, 16), le64(BASE + 4));

    // G writes them all back; x0 stays zero whatever is sent for it.
    std::string modified = all;
    modified.replace(0, 16, le64(0x1234));
    modified.replace(16 * T2, 16, le64(0xfeedface));
    CHECK_EQ(gdb.ask("G" + modified), std::string("OK"));
    CHECK_EQ(reg(gdb, 0), le64(0));
    CHECK_EQ(reg(gdb, T2), le64(0xfeedface));

    // P and p on an x, an f, a CSR and the privilege.
    CHECK_EQ(setReg(gdb, T1, 100), std::string("OK"));
    CHECK_EQ(reg(gdb, T1), le64(100));
    CHECK_EQ(setReg(gdb, GdbStub::REG_F0 + 3, 0x400921fb54442d18ull), std::string("OK"));
    CHECK_EQ(reg(gdb, GdbStub::REG_F0 + 3), le64(0x400921fb54442d18ull));
    CHECK(s.platform.hart.fregs[3] == 0x400921fb54442d18ull);
    CHECK_EQ(setReg(gdb, GdbStub::REG_CSR0 + MSCRATCH, 0xabcdef), std::string("OK"));
    CHECK_EQ(reg(gdb, GdbStub::REG_CSR0 + MSCRATCH), le64(0xabcdef));
    CHECK_EQ(reg(gdb, GdbStub::REG_CSR0 + MHARTID), le64(0));
    CHECK_EQ(reg(gdb, GdbStub::REG_PRIV), le64(PRIV_M));
    // misa says RV64 and has C.
    const std::string misa = reg(gdb, GdbStub::REG_CSR0 + MISA);
    CHECK_EQ(misa.substr(14, 2), std::string("80"));
    // A read-only CSR refuses a write; a missing one is an error.
    CHECK(setReg(gdb, GdbStub::REG_CSR0 + MHARTID, 1)[0] == 'E');
    CHECK(reg(gdb, GdbStub::REG_CSR0 + 0x5c0)[0] == 'E');
    // fflags, frm and fcsr are reachable with mstatus.FS Off, and a debugger
    // write to them leaves FS Off: it is not the guest touching FP state.
    const u64 mstatus = s.platform.hart.csrs.regs[MSTATUS];
    CHECK(((mstatus >> MSTATUS_FS_SHIFT) & MSTATUS_FS_MASK) == MSTATUS_FS_OFF);
    CHECK_EQ(gdb.ask("P" + hexNum(GdbStub::REG_CSR0 + FRM) + "=02000000"), std::string("OK"));
    CHECK_EQ(reg(gdb, GdbStub::REG_CSR0 + FRM), std::string("02000000"));
    CHECK_EQ(reg(gdb, GdbStub::REG_CSR0 + FCSR), std::string("40000000"));
    CHECK(s.platform.hart.csrs.regs[MSTATUS] == mstatus);
    // The privilege takes only modes that exist.
    CHECK(setReg(gdb, GdbStub::REG_PRIV, 2)[0] == 'E');

    // Memory: hex writes, binary writes with gdb's escapes, reads, and an
    // error where there is no RAM.
    CHECK_EQ(gdb.ask("M" + hexNum(DATA + 0x10) + ",4:deadbeef"), std::string("OK"));
    CHECK_EQ(gdb.ask("m" + hexNum(DATA + 0x10) + ",4"), std::string("deadbeef"));
    // 0x23 ('#'), 0x7d ('}') and 0x24 ('$') all travel escaped.
    CHECK_EQ(gdb.ask("X" + hexNum(DATA + 0x20) + ",3:}\x03}]}\x04"), std::string("OK"));
    CHECK_EQ(gdb.ask("m" + hexNum(DATA + 0x20) + ",3"), std::string("237d24"));
    CHECK(gdb.ask("m0,4")[0] == 'E');
    // A read running off the end of RAM gives what there is.
    CHECK(gdb.ask("m" + hexNum(s.platform.ramEnd() - 2) + ",4").size() == 4);
    // The device windows are refused: a read could pop the UART's FIFO.
    CHECK(gdb.ask("m" + hexNum(PLATFORM_UART_BASE) + ",1")[0] == 'E');

    gdb.sendPacket("k");
    s.finish();
    CHECK(s.outcome.end == GdbStub::End::Killed);
}

static void breakpointsAndWatchpoints() {
    Session s;
    Client &gdb = s.gdb;

    // A write watchpoint stops before the store: the PC is on it and the
    // memory still holds what it did.
    CHECK_EQ(gdb.ask("Z2," + hexNum(DATA) + ",4"), std::string("OK"));
    CHECK_EQ(gdb.ask("c"), "T05watch:" + std::string(16 - hexNum(DATA).size(), '0') +
                               hexNum(DATA) + ";");
    CHECK_EQ(reg(gdb, GdbStub::REG_PC), le64(BASE + 8));
    CHECK_EQ(gdb.ask("m" + hexNum(DATA) + ",4"), std::string("00000000"));
    // Resuming makes the access it stopped on, the watchpoint still in
    // place, rather than stopping on it again without moving.
    CHECK_EQ(gdb.ask("s"), std::string("T05"));
    CHECK_EQ(reg(gdb, GdbStub::REG_PC), le64(BASE + 0xc));
    CHECK_EQ(gdb.ask("m" + hexNum(DATA) + ",4"), std::string("2a000000"));
    CHECK_EQ(gdb.ask("z2," + hexNum(DATA) + ",4"), std::string("OK"));

    // A read watchpoint on a byte inside the word the load reads names that
    // byte, so gdb finds it in its own range.
    CHECK_EQ(gdb.ask("Z3," + hexNum(DATA + 2) + ",1"), std::string("OK"));
    CHECK_EQ(gdb.ask("c"), "T05rwatch:" + std::string(16 - hexNum(DATA).size(), '0') +
                               hexNum(DATA + 2) + ";");
    CHECK_EQ(reg(gdb, GdbStub::REG_PC), le64(BASE + 0xc));
    CHECK_EQ(gdb.ask("m" + hexNum(DATA) + ",4"), std::string("2a000000"));
    CHECK_EQ(gdb.ask("z3," + hexNum(DATA + 2) + ",1"), std::string("OK"));

    // A breakpoint, with the load it stopped before now done.
    CHECK_EQ(gdb.ask("Z0," + hexNum(BASE + 0x10) + ",4"), std::string("OK"));
    CHECK_EQ(gdb.ask("c"), std::string("T05swbreak:;"));
    CHECK_EQ(reg(gdb, GdbStub::REG_PC), le64(BASE + 0x10));
    CHECK_EQ(reg(gdb, T2), le64(42));
    // Continuing from it goes once around the loop and stops there again.
    CHECK_EQ(gdb.ask("c"), std::string("T05swbreak:;"));
    CHECK_EQ(reg(gdb, T1), le64(43));
    // Guest memory never held an EBREAK.
    CHECK_EQ(gdb.ask("m" + hexNum(BASE + 0x10) + ",4"), std::string("13031300"));
    CHECK_EQ(gdb.ask("z0," + hexNum(BASE + 0x10) + ",4"), std::string("OK"));

    // vCont, as gdb sends it.
    CHECK_EQ(gdb.ask("vCont?"), std::string("vCont;c;C;s;S"));
    CHECK_EQ(gdb.ask("vCont;s:1"), std::string("T05"));
    CHECK_EQ(reg(gdb, GdbStub::REG_PC), le64(BASE + 0x14));

    // Nothing stops the loop now but gdb's interrupt.
    gdb.sendPacket("c");
    usleep(20000);
    gdb.raw("\x03");
    CHECK_EQ(gdb.reply(), std::string("T02"));
    const std::string pc = reg(gdb, GdbStub::REG_PC);
    CHECK(pc == le64(BASE + 0x10) || pc == le64(BASE + 0x14));

    // c with an address resumes there: the finisher's sequence powers off,
    // and the session ends with the guest.
    CHECK_EQ(gdb.ask("c" + hexNum(BASE + 0x18)), std::string("W00"));
    s.finish();
    CHECK(s.outcome.end == GdbStub::End::Finished);
    CHECK(s.outcome.result.stop == Platform::Stop::Pass);
}

// A breakpoint on the instruction after a WFI stops it before it runs, though
// the step that wakes the hart would otherwise run it too.
static void breakpointAfterWfi() {
    Session s;
    Client &gdb = s.gdb;
    CHECK_EQ(gdb.ask("Z0," + hexNum(BASE + 0x44) + ",4"), std::string("OK"));
    CHECK_EQ(gdb.ask("c" + hexNum(BASE + 0x2c)), std::string("T05swbreak:;"));
    CHECK_EQ(reg(gdb, GdbStub::REG_PC), le64(BASE + 0x44));
    CHECK_EQ(reg(gdb, T2), le64(0));
    CHECK(s.platform.hart.stepCount >= 2047);
    CHECK_EQ(gdb.ask("s"), std::string("T05"));
    CHECK_EQ(reg(gdb, T2), le64(7));

    // Stepping the WFI itself waits for the wake-up and stops after it,
    // the next instruction not yet run.
    CHECK_EQ(setReg(gdb, T2, 0), std::string("OK"));
    CHECK_EQ(gdb.ask("z0," + hexNum(BASE + 0x44) + ",4"), std::string("OK"));
    CHECK_EQ(setReg(gdb, GdbStub::REG_PC, BASE + 0x2c), std::string("OK"));
    // The timer has fired already: set it again, past now (time counts
    // steps here), on the way through.
    for (int i = 0; i < 5; ++i) {
        CHECK_EQ(gdb.ask("s"), std::string("T05"));
        if (i == 1) CHECK_EQ(setReg(gdb, T1, s.platform.hart.stepCount + 5000), std::string("OK"));
    }
    CHECK_EQ(reg(gdb, GdbStub::REG_PC), le64(BASE + 0x40));
    const u64 before = s.platform.hart.stepCount;
    CHECK_EQ(gdb.ask("s"), std::string("T05"));
    CHECK_EQ(reg(gdb, GdbStub::REG_PC), le64(BASE + 0x44));
    CHECK(s.platform.hart.stepCount >= before + 2000);
    CHECK_EQ(reg(gdb, T2), le64(0));
    gdb.sendPacket("k");
    s.finish();
}

// Memory as the current mode sees it: with satp set and the hart in S, a
// virtual address goes through the page table. The table is built and the
// mode switched entirely through the debugger.
static void translatedMemory() {
    Session s;
    Client &gdb = s.gdb;
    const u64 root = BASE + 0x2000;
    // Two gigapages onto RAM: 0x80000000 by identity and 0x40000000 aliased
    // to it. Only V, R, W and X: the debugger's walk does not check A or D,
    // or the permissions.
    const u64 leaf = ((BASE >> 12) << 10) | 0xf;
    CHECK_EQ(gdb.ask("M" + hexNum(root + 8) + ",8:" + le64(leaf)), std::string("OK"));
    CHECK_EQ(gdb.ask("M" + hexNum(root + 16) + ",8:" + le64(leaf)), std::string("OK"));
    CHECK_EQ(gdb.ask("M" + hexNum(DATA) + ",4:cafef00d"), std::string("OK"));
    CHECK_EQ(setReg(gdb, GdbStub::REG_CSR0 + SATP, (8ull << 60) | (root >> 12)),
             std::string("OK"));
    // M ignores satp.
    CHECK(gdb.ask("m" + hexNum(DATA - BASE + 0x40000000) + ",4")[0] == 'E');
    CHECK_EQ(setReg(gdb, GdbStub::REG_PRIV, PRIV_S), std::string("OK"));
    CHECK_EQ(gdb.ask("m" + hexNum(DATA - BASE + 0x40000000) + ",4"), std::string("cafef00d"));
    CHECK_EQ(gdb.ask("M" + hexNum(DATA - BASE + 0x40000004) + ",2:1234"), std::string("OK"));
    CHECK_EQ(gdb.ask("m" + hexNum(DATA + 4) + ",2"), std::string("1234"));
    // Nothing mapped at 0.
    CHECK(gdb.ask("m0,4")[0] == 'E');
    // A non-canonical address is not translated at all.
    CHECK(gdb.ask("m4000000000,4")[0] == 'E');
    s.finish(true);
    CHECK(s.outcome.end == GdbStub::End::Disconnected);
}

static std::string monitor(Client &gdb, const std::string &command) {
    std::string packet = "qRcmd,";
    for (const char c : command) {
        char hex[3];
        std::snprintf(hex, sizeof hex, "%02x", static_cast<unsigned char>(c));
        packet += hex;
    }
    const std::string reply = gdb.ask(packet);
    std::string text;
    for (size_t i = 0; i + 1 < reply.size(); i += 2)
        text += static_cast<char>(std::stoi(reply.substr(i, 2), nullptr, 16));
    return text;
}

// Zimt's tags through `monitor`: the table read where svittu says, two
// tags a byte, the pointer's own tag bits ignored.
static void zimtMonitor() {
    {
        Session s;
        CHECK(monitor(s.gdb, "zimt").find("not implemented") != std::string::npos);
        s.finish(true);
    }
    Session s(true);
    Client &gdb = s.gdb;
    const u64 svittu = BASE + 0x80000 - (BASE >> 5);   // 4 KiB aligned
    const u64 table = svittu + (DATA >> 5);
    CHECK_EQ(setReg(gdb, GdbStub::REG_CSR0 + SVITTU, svittu), std::string("OK"));
    CHECK_EQ(gdb.ask("M" + hexNum(table) + ",1:a5"), std::string("OK"));
    const std::string tags = monitor(gdb, "tags 0x" + hexNum(DATA | (7ull << 60)) + " 48");
    CHECK(tags.find(hexNum(DATA) + ": 5\n") != std::string::npos);
    CHECK(tags.find(hexNum(DATA + 16) + ": a\n") != std::string::npos);
    CHECK(tags.find(hexNum(DATA + 32) + ": 0\n") != std::string::npos);
    CHECK(monitor(gdb, "zimt").find("U-mode tagging off") != std::string::npos);
    CHECK(monitor(gdb, "frobnicate").find("monitor commands") != std::string::npos);
    s.finish(true);
}

static void noAckMode() {
    Session s;
    Client &gdb = s.gdb;
    CHECK_EQ(gdb.ask("QStartNoAckMode"), std::string("OK"));
    gdb.ack = false;
    CHECK_EQ(gdb.ask("?"), std::string("T05"));
    CHECK_EQ(reg(gdb, GdbStub::REG_PC), le64(BASE));
    // A bad checksum is not answered with '-' any more: the packet is taken.
    gdb.raw("$?#00");
    CHECK_EQ(gdb.reply(), std::string("T05"));
    CHECK_EQ(gdb.ask("D"), std::string("OK"));
    s.finish();
    CHECK(s.outcome.end == GdbStub::End::Detached);
    // Detaching leaves no watchpoint behind to slow the guest.
    CHECK(s.platform.hart.watchpoints.empty());
}

static void badChecksumIsRefused() {
    Session s;
    Client &gdb = s.gdb;
    gdb.raw("$?#00");
    CHECK_EQ(std::string(1, gdb.byte()), std::string("-"));
    CHECK_EQ(gdb.ask("?"), std::string("T05"));
    s.finish(true);
}

int main() {
    try {
        describesTheTarget();
        registersAndMemory();
        breakpointsAndWatchpoints();
        breakpointAfterWfi();
        translatedMemory();
        zimtMonitor();
        noAckMode();
        badChecksumIsRefused();
    } catch (const std::exception &e) {
        std::fprintf(stderr, "gdbstub: %s\n", e.what());
        ++failures;
    }
    if (failures) {
        std::fprintf(stderr, "gdbstub: %d check(s) failed\n", failures);
        return 1;
    }
    std::puts("gdbstub: all checks passed");
    return 0;
}
