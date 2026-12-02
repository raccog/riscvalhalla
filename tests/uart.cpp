// Directed tests for the 16550 UART device. The arch-test suites only ever
// poll LSR.THRE and write THR, so everything a firmware or kernel driver
// leans on beyond that -- receiving, the FIFOs, interrupt identification,
// the divisor latch, loopback -- is pinned down here.

#include "uart.h"
#include "rv64gc.h"

#include <cstdio>
#include <cstring>
#include <memory>
#include <string>

constexpr u64 UART_BASE = 0x10000000;
constexpr u64 UART_SIZE = 0x1000;

static int failures = 0;

#define CHECK(cond)                                                          \
    do {                                                                     \
        if (!(cond)) {                                                       \
            std::fprintf(stderr, "%s:%d: CHECK(%s) failed\n", __FILE__,      \
                         __LINE__, #cond);                                   \
            ++failures;                                                      \
        }                                                                    \
    } while (0)

static u8 rd(Uart16550 &uart, u64 reg) {
    u64 value = 0;
    CHECK(uart.read(reg, 1, value));
    return static_cast<u8>(value);
}

static void wr(Uart16550 &uart, u64 reg, u8 byte) {
    CHECK(uart.write(reg, 1, byte));
}

// Through the hart, so the Memory routing and fault plumbing are covered too.
static void throughMemory() {
    Hart hart;
    auto uart = std::make_shared<Uart16550>();
    std::string out;
    uart->onTransmit = [&](u8 byte) { out += static_cast<char>(byte); };
    hart.memory.addDevice(UART_BASE, UART_SIZE, uart);
    hart.reset(0);

    CHECK(hart.load(UART_BASE + UART_LSR, 1) == (UART_LSR_THRE | UART_LSR_TEMT));
    hart.store(UART_BASE + UART_THR, 1, 'h');
    hart.store(UART_BASE + UART_THR, 1, 'i');
    CHECK(out == "hi");

    // Registers are a byte wide; a wider access is an access fault.
    bool faulted = false;
    try {
        hart.load(UART_BASE + UART_RBR, 4);
    } catch (const Exception &e) {
        faulted = e.code == EXCEPTION_LOAD_ACCESS;
    }
    CHECK(faulted);
    faulted = false;
    try {
        hart.store(UART_BASE + UART_THR, 2, 0x4141);
    } catch (const Exception &e) {
        faulted = e.code == EXCEPTION_STORE_ACCESS;
    }
    CHECK(faulted);
    CHECK(out == "hi");

    // Past the registers the window is inert, at any width.
    CHECK(hart.load(UART_BASE + 0x100, 8) == 0);
}

static void receiving() {
    Uart16550 uart;

    // With the FIFOs off the receiver holds one byte.
    CHECK(!(rd(uart, UART_LSR) & UART_LSR_DR));
    uart.receive('a');
    CHECK(rd(uart, UART_LSR) & UART_LSR_DR);
    uart.receive('b');  // lost
    CHECK(rd(uart, UART_LSR) & UART_LSR_OE);
    CHECK(!(rd(uart, UART_LSR) & UART_LSR_OE));  // cleared by the read
    CHECK(rd(uart, UART_RBR) == 'a');
    CHECK(!(rd(uart, UART_LSR) & UART_LSR_DR));
    CHECK(rd(uart, UART_RBR) == 0);  // empty

    // With them on it holds sixteen, in order.
    wr(uart, UART_FCR, UART_FCR_ENABLE);
    CHECK(rd(uart, UART_IIR) == (UART_IIR_FIFOS | UART_IIR_NONE));
    for (int i = 0; i < 17; ++i) uart.receive(static_cast<u8>('A' + i));
    CHECK(rd(uart, UART_LSR) & UART_LSR_OE);
    for (int i = 0; i < 16; ++i) CHECK(rd(uart, UART_RBR) == 'A' + i);
    CHECK(!(rd(uart, UART_LSR) & UART_LSR_DR));

    // Clearing the receive FIFO drops what is waiting.
    uart.receive('x');
    wr(uart, UART_FCR, UART_FCR_ENABLE | UART_FCR_CLEAR_RX);
    CHECK(!(rd(uart, UART_LSR) & UART_LSR_DR));
}

static void interrupts() {
    Uart16550 uart;
    CHECK(!uart.interruptPending());

    // Received data, while enabled, until it has all been read.
    uart.receive('z');
    CHECK(!uart.interruptPending());
    wr(uart, UART_IER, UART_IER_ERBFI);
    CHECK(uart.interruptPending());
    CHECK(rd(uart, UART_IIR) == UART_IIR_RDI);
    CHECK(rd(uart, UART_RBR) == 'z');
    CHECK(!uart.interruptPending());

    // THRE: enabling it with THR empty raises it, reading IIR acknowledges
    // it, and the next byte transmitted raises it again.
    wr(uart, UART_IER, UART_IER_ETBEI);
    CHECK(uart.interruptPending());
    CHECK(rd(uart, UART_IIR) == UART_IIR_THRI);
    CHECK(!uart.interruptPending());
    CHECK(rd(uart, UART_IIR) == UART_IIR_NONE);
    wr(uart, UART_THR, '!');
    CHECK(rd(uart, UART_IIR) == UART_IIR_THRI);

    // Priority: line status over received data over THRE, and an IIR read
    // that reports a higher source leaves the THRE event standing.
    wr(uart, UART_FCR, UART_FCR_ENABLE);
    wr(uart, UART_IER, 0);
    wr(uart, UART_IER, UART_IER_ERBFI | UART_IER_ETBEI | UART_IER_ELSI);
    for (usize i = 0; i <= UART_FIFO_DEPTH; ++i) uart.receive('.');
    CHECK(rd(uart, UART_IIR) == (UART_IIR_FIFOS | UART_IIR_RLSI));
    rd(uart, UART_LSR);
    CHECK(rd(uart, UART_IIR) == (UART_IIR_FIFOS | UART_IIR_RDI));
    for (usize i = 0; i < UART_FIFO_DEPTH; ++i) rd(uart, UART_RBR);
    CHECK(rd(uart, UART_IIR) == (UART_IIR_FIFOS | UART_IIR_THRI));
    CHECK(rd(uart, UART_IIR) == (UART_IIR_FIFOS | UART_IIR_NONE));
}

// Every edge of the IRQ line is reported, once, as it happens.
static void interruptEdges() {
    Uart16550 uart;
    std::string edges;
    uart.onInterruptChange = [&](bool high) { edges += high ? '+' : '-'; };

    uart.receive('a');                 // not enabled yet: no edge
    wr(uart, UART_IER, UART_IER_ERBFI);
    CHECK(edges == "+");
    uart.receive('b');                 // still high: no edge
    rd(uart, UART_LSR);
    CHECK(edges == "+");
    rd(uart, UART_RBR);                // the receiver holds one byte with FIFOs off
    CHECK(edges == "+-");

    wr(uart, UART_IER, UART_IER_ETBEI);
    CHECK(edges == "+-+");
    rd(uart, UART_IIR);                // acknowledges THRE
    CHECK(edges == "+-+-");
    wr(uart, UART_THR, '!');
    CHECK(edges == "+-+-+");
    wr(uart, UART_IER, 0);
    CHECK(edges == "+-+-+-");
}

static void registers() {
    Uart16550 uart;
    int sent = 0;
    uart.onTransmit = [&](u8) { ++sent; };

    // DLAB turns offsets 0 and 1 into the divisor latch: no transmit, no
    // change to IER, nothing popped from the receiver.
    uart.receive('q');
    wr(uart, UART_LCR, UART_LCR_DLAB | 0x03);
    wr(uart, UART_DLL, 0x12);
    wr(uart, UART_DLM, 0x34);
    CHECK(rd(uart, UART_DLL) == 0x12);
    CHECK(rd(uart, UART_DLM) == 0x34);
    CHECK(sent == 0);
    wr(uart, UART_LCR, 0x03);
    CHECK(rd(uart, UART_LCR) == 0x03);
    CHECK(rd(uart, UART_IER) == 0);
    CHECK(rd(uart, UART_RBR) == 'q');

    wr(uart, UART_SCR, 0xa5);
    CHECK(rd(uart, UART_SCR) == 0xa5);

    // Loopback sends THR to the receiver and MCR's outputs to MSR.
    CHECK(rd(uart, UART_MSR) == (UART_MSR_DCD | UART_MSR_DSR | UART_MSR_CTS));
    wr(uart, UART_MCR, UART_MCR_LOOP | UART_MCR_RTS | UART_MCR_OUT2);
    CHECK(rd(uart, UART_MSR) == (UART_MSR_CTS | UART_MSR_DCD));
    wr(uart, UART_THR, 'L');
    CHECK(sent == 0);
    CHECK(rd(uart, UART_RBR) == 'L');
    wr(uart, UART_MCR, 0);
    wr(uart, UART_THR, 'L');
    CHECK(sent == 1);

    // LSR and MSR ignore writes.
    wr(uart, UART_LSR, 0xff);
    CHECK(rd(uart, UART_LSR) == (UART_LSR_THRE | UART_LSR_TEMT));
}

// Each tick polls the source while the receiver has room, and asks for the
// next one rxPollSteps later; without a source it asks for none.
static void polledInput() {
    Hart hart;
    Uart16550 uart;
    CHECK(uart.tick(hart) == Device::NEVER);

    const std::string input = "ok";
    usize next = 0;
    int polls = 0;
    uart.rxSource = [&]() -> std::optional<u8> {
        ++polls;
        if (next < input.size()) return static_cast<u8>(input[next++]);
        return std::nullopt;
    };
    uart.rxPollSteps = 10;
    CHECK(uart.tick(hart) == 10);
    CHECK(polls == 1);
    CHECK(rd(uart, UART_LSR) & UART_LSR_DR);

    // A full receiver is not polled, so nothing is lost to overrun.
    CHECK(uart.tick(hart) == 10);
    CHECK(polls == 1);
    CHECK(!(rd(uart, UART_LSR) & UART_LSR_OE));
    CHECK(rd(uart, UART_RBR) == 'o');
    uart.tick(hart);
    CHECK(rd(uart, UART_RBR) == 'k');
}

// Memory ticks the UART when it asked to be, and after a register access.
static void pollSchedule() {
    Hart hart;
    MemRegion ram(0x80000000, 0x1000);
    for (u64 i = 0; i < ram.size; i += 4) {
        const u32 nop = 0x00000013;
        std::memcpy(&ram.data[i], &nop, 4);
    }
    hart.memory.addRegion(ram);
    auto uart = std::make_shared<Uart16550>();
    int polls = 0;
    uart->rxSource = [&]() -> std::optional<u8> {
        ++polls;
        return std::nullopt;
    };
    uart->rxPollSteps = 10;
    hart.memory.addDevice(UART_BASE, UART_SIZE, uart);
    hart.reset(0x80000000);

    for (int i = 0; i < 35; ++i) hart.step();
    CHECK(polls == 4);  // steps 1, 11, 21, 31

    hart.load(UART_BASE + UART_LSR, 1);
    hart.step();
    CHECK(polls == 5);
}

int main() {
    throughMemory();
    receiving();
    interrupts();
    interruptEdges();
    registers();
    polledInput();
    pollSchedule();
    if (failures) {
        std::fprintf(stderr, "uart: %d check(s) failed\n", failures);
        return 1;
    }
    std::puts("uart: all checks passed");
    return 0;
}
