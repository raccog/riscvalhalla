#include "uart.h"

#include <poll.h>
#include <unistd.h>

usize Uart16550::rxCapacity() const {
    return fifoEnabled ? UART_FIFO_DEPTH : 1;
}

void Uart16550::receive(u8 byte) {
    if (rx.size() >= rxCapacity()) {
        overrun = true;
    } else {
        rx.push_back(byte);
    }
    updateInterrupt();
}

void Uart16550::updateInterrupt() {
    const bool line = interruptPending();
    if (line != interruptLine) {
        interruptLine = line;
        if (onInterruptChange) onInterruptChange(line);
    }
}

// Sources in the 16550's fixed priority order. A real part only reports
// received data once the FIFO reaches its trigger level, and raises a
// character timeout for anything left below it; reporting it as soon as one
// byte is waiting is what that timeout amounts to with no line timing to
// model, and drivers handle both IIR codes the same way.
u8 Uart16550::identify() const {
    u8 id = UART_IIR_NONE;
    if ((ier & UART_IER_ELSI) && overrun) {
        id = UART_IIR_RLSI;
    } else if ((ier & UART_IER_ERBFI) && !rx.empty()) {
        id = UART_IIR_RDI;
    } else if ((ier & UART_IER_ETBEI) && thrEmptyEvent) {
        id = UART_IIR_THRI;
    }
    // Modem status interrupts never fire: the modem lines below only change
    // when software rewrites MCR in loopback, and the delta bits that would
    // report that are not modelled.
    return id | (fifoEnabled ? UART_IIR_FIFOS : 0);
}

bool Uart16550::interruptPending() const {
    return !(identify() & UART_IIR_NONE);
}

u8 Uart16550::lineStatus() const {
    return (rx.empty() ? 0 : UART_LSR_DR) | (overrun ? UART_LSR_OE : 0) |
           UART_LSR_THRE | UART_LSR_TEMT;
}

// Outside loopback the modem lines read as a connected peer that is ready to
// receive. In loopback the 16550 wires its own MCR outputs back onto them,
// which is what a driver probing for a working UART looks for.
u8 Uart16550::modemStatus() const {
    if (!(mcr & UART_MCR_LOOP)) {
        return UART_MSR_DCD | UART_MSR_DSR | UART_MSR_CTS;
    }
    return ((mcr & UART_MCR_RTS) ? UART_MSR_CTS : 0) |
           ((mcr & UART_MCR_DTR) ? UART_MSR_DSR : 0) |
           ((mcr & UART_MCR_OUT1) ? UART_MSR_RI : 0) |
           ((mcr & UART_MCR_OUT2) ? UART_MSR_DCD : 0);
}

u8 Uart16550::readRegister(u64 reg) {
    const bool dlab = lcr & UART_LCR_DLAB;
    switch (reg) {
    case UART_RBR:
        if (dlab) return dll;
        if (rx.empty()) return 0;
        {
            const u8 byte = rx.front();
            rx.pop_front();
            return byte;
        }
    case UART_IER:
        return dlab ? dlm : ier;
    case UART_IIR: {
        const u8 id = identify();
        // Reading IIR is what acknowledges a THRE interrupt -- but only when
        // it is the one being reported, so a higher-priority source cannot
        // swallow it.
        if ((id & 0x0f) == UART_IIR_THRI) thrEmptyEvent = false;
        return id;
    }
    case UART_LCR:
        return lcr;
    case UART_MCR:
        return mcr;
    case UART_LSR: {
        const u8 status = lineStatus();
        overrun = false;  // the error bits clear on read
        return status;
    }
    case UART_MSR:
        return modemStatus();
    case UART_SCR:
        return scr;
    }
    return 0;
}

void Uart16550::writeRegister(u64 reg, u8 byte) {
    const bool dlab = lcr & UART_LCR_DLAB;
    switch (reg) {
    case UART_THR:
        if (dlab) {
            dll = byte;
        } else {
            if (mcr & UART_MCR_LOOP) {
                receive(byte);
            } else if (onTransmit) {
                onTransmit(byte);
            }
            thrEmptyEvent = true;
        }
        break;
    case UART_IER:
        if (dlab) {
            dlm = byte;
        } else {
            // Enabling ETBEI while THR is empty -- which here is always --
            // raises the interrupt straight away; drivers count on this to
            // start transmitting.
            if ((byte & UART_IER_ETBEI) && !(ier & UART_IER_ETBEI)) {
                thrEmptyEvent = true;
            }
            ier = byte & 0x0f;
        }
        break;
    case UART_FCR: {
        const bool enable = byte & UART_FCR_ENABLE;
        // Switching the FIFOs on or off resets them, as clearing them does.
        if (enable != fifoEnabled || (byte & UART_FCR_CLEAR_RX)) {
            rx.clear();
        }
        fifoEnabled = enable;
        break;
    }
    case UART_LCR:
        lcr = byte;
        break;
    case UART_MCR:
        mcr = byte & 0x1f;
        break;
    case UART_SCR:
        scr = byte;
        break;
    }
    // LSR and MSR are read-only; writes to them are ignored.
}

// Every register is a byte wide, so a wider access would span several
// registers -- and pop RBR or acknowledge IIR as a side effect of touching a
// neighbor. It is refused instead. Past the eight registers the window reads
// as zero, as the plain-memory stub this replaced did.
bool Uart16550::read(u64 offset, u64 len, u64 &value) {
    if (offset >= UART_REGS) {
        value = 0;
        return true;
    }
    if (len != 1) return false;
    value = readRegister(offset);
    updateInterrupt();  // reading RBR, IIR or LSR can each lower the line
    return true;
}

bool Uart16550::write(u64 offset, u64 len, u64 value) {
    if (offset >= UART_REGS) return true;
    if (len != 1) return false;
    writeRegister(offset, static_cast<u8>(value));
    updateInterrupt();
    return true;
}

// Nothing here needs a tick but polling for input: the IRQ line is reported
// as it moves, from receive() and the register accesses.
u64 Uart16550::tick(Hart &) {
    if (!rxSource) return NEVER;
    if (rx.size() < rxCapacity()) {
        if (auto byte = rxSource()) receive(*byte);
    }
    return rxPollSteps;
}

std::optional<u8> readStdinByte() {
    static bool eof = false;
    if (eof) return std::nullopt;
    pollfd fd{STDIN_FILENO, POLLIN, 0};
    if (poll(&fd, 1, 0) <= 0 || !(fd.revents & (POLLIN | POLLHUP))) {
        return std::nullopt;
    }
    u8 byte;
    const ssize_t n = read(STDIN_FILENO, &byte, 1);
    if (n == 1) return byte;
    if (n == 0) eof = true;
    return std::nullopt;
}
