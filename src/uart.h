#pragma once

#include "rv64gc.h"

#include <deque>
#include <functional>
#include <optional>

// The register offsets of a 16550 with reg-shift 0 and reg-io-width 1, which
// is how QEMU's virt board, OpenSBI's uart8250 driver and Linux's of_serial
// expect to find an "ns16550a" by default. Several offsets name two registers,
// one seen on read and one on write, and LCR.DLAB swaps the first two for the
// baud-rate divisor latch.
constexpr u64 UART_RBR = 0;  // receive buffer (read, DLAB=0)
constexpr u64 UART_THR = 0;  // transmit holding (write, DLAB=0)
constexpr u64 UART_DLL = 0;  // divisor latch low (DLAB=1)
constexpr u64 UART_IER = 1;  // interrupt enable (DLAB=0)
constexpr u64 UART_DLM = 1;  // divisor latch high (DLAB=1)
constexpr u64 UART_IIR = 2;  // interrupt identification (read)
constexpr u64 UART_FCR = 2;  // FIFO control (write)
constexpr u64 UART_LCR = 3;  // line control
constexpr u64 UART_MCR = 4;  // modem control
constexpr u64 UART_LSR = 5;  // line status
constexpr u64 UART_MSR = 6;  // modem status
constexpr u64 UART_SCR = 7;  // scratch
constexpr u64 UART_REGS = 8;

constexpr u8 UART_IER_ERBFI = 1 << 0;  // received data available
constexpr u8 UART_IER_ETBEI = 1 << 1;  // transmit holding register empty
constexpr u8 UART_IER_ELSI = 1 << 2;   // receiver line status
constexpr u8 UART_IER_EDSSI = 1 << 3;  // modem status

constexpr u8 UART_IIR_NONE = 0x01;     // bit 0 set: nothing pending
constexpr u8 UART_IIR_MSI = 0x00;
constexpr u8 UART_IIR_THRI = 0x02;
constexpr u8 UART_IIR_RDI = 0x04;
constexpr u8 UART_IIR_RLSI = 0x06;
constexpr u8 UART_IIR_FIFOS = 0xc0;    // both bits set: FIFOs enabled

constexpr u8 UART_FCR_ENABLE = 1 << 0;
constexpr u8 UART_FCR_CLEAR_RX = 1 << 1;

constexpr u8 UART_LCR_DLAB = 1 << 7;

constexpr u8 UART_MCR_DTR = 1 << 0;
constexpr u8 UART_MCR_RTS = 1 << 1;
constexpr u8 UART_MCR_OUT1 = 1 << 2;
constexpr u8 UART_MCR_OUT2 = 1 << 3;
constexpr u8 UART_MCR_LOOP = 1 << 4;

constexpr u8 UART_LSR_DR = 1 << 0;     // data ready
constexpr u8 UART_LSR_OE = 1 << 1;     // overrun error
constexpr u8 UART_LSR_THRE = 1 << 5;   // transmit holding register empty
constexpr u8 UART_LSR_TEMT = 1 << 6;   // transmitter empty

constexpr u8 UART_MSR_CTS = 1 << 4;
constexpr u8 UART_MSR_DSR = 1 << 5;
constexpr u8 UART_MSR_RI = 1 << 6;
constexpr u8 UART_MSR_DCD = 1 << 7;

constexpr usize UART_FIFO_DEPTH = 16;

// A 16550A that transmits instantly: a byte written to THR is handed to
// `onTransmit` within the same store, so THR and the transmitter are always
// empty and software never waits on LSR. Receiving is the host's side: bytes
// arrive through receive(), or through `rxSource`, which tick() polls.
//
// interruptPending() is the device's IRQ line, and `onInterruptChange` hears
// every edge of it: wire that to a PLIC source. The line only moves when the
// UART is accessed or receives a byte, so announcing edges spares the PLIC
// from asking on every step.
struct Uart16550 : Device {
    std::function<void(u8)> onTransmit;
    std::function<void(bool)> onInterruptChange;

    // Asked for one byte of input whenever the receiver has room, once every
    // `rxPollSteps` steps. Polling only while there is room means a burst of
    // host input (a paste) waits in the host's buffer instead of overrunning
    // the FIFO; spacing the polls keeps a syscall-backed source off the
    // per-step path.
    std::function<std::optional<u8>()> rxSource;
    u64 rxPollSteps = 1024;

    // Delivers a byte to the receiver as if it had just come off the line.
    // One arriving at a full receiver is lost and sets LSR.OE.
    void receive(u8 byte);

    bool interruptPending() const;

    bool read(u64 offset, u64 len, u64 &value) override;
    bool write(u64 offset, u64 len, u64 value) override;
    void tick(Hart &hart) override;
    // Skipped steps count toward the next poll, so input reaches a waiting
    // hart as soon as the hart's next real step.
    void skip(u64 steps) override;

private:
    std::deque<u8> rx;
    u8 ier = 0;
    u8 lcr = 0;
    u8 mcr = 0;
    u8 scr = 0;
    u8 dll = 0;
    u8 dlm = 0;
    bool fifoEnabled = false;
    bool overrun = false;
    // The THRE interrupt is an event, not a level: THR emptying raises it, and
    // reading IIR while it is the reported source clears it, even though THR
    // is still empty. Here THR empties the moment it is written.
    bool thrEmptyEvent = false;
    u64 stepsSincePoll = 0;
    bool interruptLine = false;

    // Recomputes the IRQ line after anything that could move it, and reports
    // an edge to onInterruptChange.
    void updateInterrupt();

    usize rxCapacity() const;
    u8 identify() const;
    u8 lineStatus() const;
    u8 modemStatus() const;
    u8 readRegister(u64 reg);
    void writeRegister(u64 reg, u8 byte);
};

// A non-blocking read of one byte from the host's stdin, for use as an
// rxSource. Returns nothing when no input is waiting, and nothing ever again
// once stdin reaches end of file. Putting a terminal in raw mode, so that
// keystrokes arrive one at a time and unechoed, is up to the caller.
std::optional<u8> readStdinByte();
