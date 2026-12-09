#pragma once

#include "net_backend.h"

#include <cstdint>
#include <deque>
#include <memory>
#include <vector>

// Behavioral RMII 100BASE-TX PHY model for Verilator simulation of rtl/eth.sv.
// Bridges the 2-bit RMII signals (eth_txen/eth_txd <-> eth_crsdv/eth_rxd) to
// any NetBackend (built-in 'user' gateway or Linux 'tap:IFACE').
class EthRmiiPhy {
public:
    void attach(std::unique_ptr<NetBackend> net) {
        backend = std::move(net);
        reset();
    }

    bool isAttached() const { return backend != nullptr; }

    void reset() {
        txState = TxState::Idle;
        txDibit = 0;
        txShift = 0;
        txCrc = 0xffffffffu;
        txBuf.clear();
        rxDibits.clear();
        rxIfg = 0;
        pollCnt = 0;
    }

    // Advance one RMII clock cycle. Reads MAC's TX signals and drives PHY's RX signals.
    void step(bool txen, uint8_t txd, bool &crsdv, uint8_t &rxd, bool &rxerr) {
        rxerr = false;
        if (!backend) {
            crsdv = false;
            rxd = 0;
            return;
        }

        // ---- Capture MAC -> PHY TX frame ------------------------------------
        const uint8_t d = txd & 3;
        switch (txState) {
        case TxState::Idle:
            if (txen && d == 1) txState = TxState::Preamble;
            break;
        case TxState::Preamble:
            if (!txen) {
                txState = TxState::Idle;
            } else if (d == 3) {
                txState = TxState::Data;
                txDibit = 0;
                txShift = 0;
                txCrc = 0xffffffffu;
                txBuf.clear();
            } else if (d != 1) {
                txState = TxState::Drop;
            }
            break;
        case TxState::Data:
            if (!txen) {
                if (txDibit == 0 && txBuf.size() >= 64 && txCrc == 0xdebb20e3u) {
                    txBuf.resize(txBuf.size() - 4);  // strip valid 4-byte FCS
                    backend->sendFrame(txBuf);
                    pollCnt = 0;  // check for synchronous gateway reply on next cycle
                }
                txState = TxState::Idle;
            } else {
                txShift = uint8_t((d << 6) | (txShift >> 2));
                txCrc = crc32Dibit(txCrc, d);
                if (++txDibit == 4) {
                    txDibit = 0;
                    if (txBuf.size() < 2048) txBuf.push_back(txShift);
                }
            }
            break;
        case TxState::Drop:
            if (!txen) txState = TxState::Idle;
            break;
        }

        // ---- Drive PHY -> MAC RX frame --------------------------------------
        if (!rxDibits.empty()) {
            crsdv = true;
            rxd = rxDibits.front();
            rxDibits.pop_front();
            if (rxDibits.empty()) rxIfg = 48;  // 96-bit IEEE 802.3 IFG
            return;
        }

        crsdv = false;
        rxd = 0;
        if (rxIfg > 0) {
            --rxIfg;
            return;
        }
        if (pollCnt > 0) {
            --pollCnt;
            return;
        }
        pollCnt = 64;

        std::vector<uint8_t> frame;
        if (!backend->recvFrame(frame) || frame.empty()) return;
        enqueueRxFrame(frame);
    }

private:
    enum class TxState { Idle, Preamble, Data, Drop };

    std::unique_ptr<NetBackend> backend;
    TxState txState = TxState::Idle;
    unsigned txDibit = 0;
    uint8_t txShift = 0;
    uint32_t txCrc = 0xffffffffu;
    std::vector<uint8_t> txBuf;

    std::deque<uint8_t> rxDibits;
    unsigned rxIfg = 0;
    unsigned pollCnt = 0;

    static uint32_t crc32Dibit(uint32_t c, uint8_t d) {
        for (int i = 0; i < 2; ++i) {
            const uint32_t b = (d >> i) & 1u;
            c = ((c ^ b) & 1u) ? ((c >> 1) ^ 0xedb88320u) : (c >> 1);
        }
        return c;
    }

    void pushByte(uint8_t b) {
        for (int s = 0; s < 8; s += 2) rxDibits.push_back((b >> s) & 3);
    }

    void enqueueRxFrame(std::vector<uint8_t> frame) {
        if (frame.size() < 60) frame.resize(60, 0);
        // 7-byte preamble (0x55) + 1-byte SFD (0xD5)
        for (int i = 0; i < 7; ++i) pushByte(0x55);
        pushByte(0xd5);
        uint32_t crc = 0xffffffffu;
        for (uint8_t b : frame) {
            pushByte(b);
            for (int s = 0; s < 8; s += 2) crc = crc32Dibit(crc, (b >> s) & 3);
        }
        const uint32_t fcs = ~crc;
        for (int s = 0; s < 32; s += 8) pushByte(uint8_t((fcs >> s) & 0xff));
    }
};
