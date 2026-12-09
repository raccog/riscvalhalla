#pragma once

#include <cstdint>
#include <cstring>
#include <deque>
#include <fstream>
#include <stdexcept>
#include <string>
#include <vector>

// Behavioral SDHC v2.0 card in SPI Mode 0 (CPOL=0, CPHA=0) for Verilator
// simulation of rtl/spi.sv with Linux's drivers/mmc/host/mmc_spi.c.
//
// Supports CMD0, CMD8, CMD9 (CSD v2.0), CMD10 (CID), CMD12 (STOP_TRANSMISSION),
// CMD13, CMD16, CMD17/CMD18 (single/multi-block read), CMD24/CMD25 (single/
// multi-block write), CMD55+ACMD41, CMD55+ACMD51 (SCR), CMD58 (OCR), CMD59
// (CRC on/off), with valid CRC-16-CCITT on all data blocks.
class SdSpiCard {
public:
    void attach(const std::string &path) {
        file.close();
        file.open(path, std::ios::binary | std::ios::in | std::ios::out);
        if (!file) throw std::runtime_error("could not open SD image " + path);
        file.seekg(0, std::ios::end);
        const auto sz = file.tellg();
        if (sz < 0) throw std::runtime_error("could not size SD image " + path);
        diskBytes = static_cast<uint64_t>(sz);
        // SDHC CSD v2.0 reports capacity in 512 KiB units (minimum 1 unit).
        totalBlocks = diskBytes / 512;
        if (totalBlocks < 1024) totalBlocks = 1024;
        attached = true;
        idle = true;
        appCmd = false;
        resetBus();
    }

    bool isAttached() const { return attached; }

    // Advance one simulation cycle; returns MISO level.
    bool step(bool sck, bool mosi, bool cs_n) {
        if (!attached) return true;
        if (cs_n) {
            if (!prevCsN) resetBus();
            prevCsN = true;
            prevSck = sck;
            return true;
        }
        if (prevCsN) {
            // CS falling edge: load first byte onto MISO.
            bitIdx = 0;
            curTx = popTx();
            miso = (curTx >> 7) & 1;
            prevCsN = false;
        }
        if (!prevSck && sck) {
            // Rising edge: sample MOSI.
            rxByte = static_cast<uint8_t>((rxByte << 1) | (mosi ? 1 : 0));
            if (++bitIdx == 8) onByte(rxByte);
        } else if (prevSck && !sck) {
            // Falling edge: shift out next MISO bit.
            if (bitIdx == 8) {
                bitIdx = 0;
                curTx = popTx();
            } else {
                curTx = static_cast<uint8_t>((curTx << 1) | 1);
            }
            miso = (curTx >> 7) & 1;
        }
        prevSck = sck;
        return miso;
    }

private:
    enum class WriteState { None, WaitToken, Data, Crc0, Crc1 };

    bool attached = false;
    std::fstream file;
    uint64_t diskBytes = 0;
    uint64_t totalBlocks = 0;

    bool prevCsN = true;
    bool prevSck = false;
    bool miso = true;
    uint8_t curTx = 0xff;
    uint8_t rxByte = 0;
    unsigned bitIdx = 0;

    bool idle = true;
    bool appCmd = false;
    bool multiRead = false;
    uint64_t readBlock = 0;

    WriteState writeState = WriteState::None;
    bool multiWrite = false;
    uint64_t writeBlock = 0;
    uint8_t writeBuf[512] = {};
    unsigned writePos = 0;

    uint8_t cmdBuf[6] = {};
    unsigned cmdPos = 0;
    std::deque<uint8_t> txQueue;

    void resetBus() {
        bitIdx = 0;
        curTx = 0xff;
        miso = true;
        cmdPos = 0;
        multiRead = false;
        writeState = WriteState::None;
        multiWrite = false;
        txQueue.clear();
    }

    static uint16_t crc16(const uint8_t *data, size_t len) {
        uint16_t crc = 0;
        for (size_t i = 0; i < len; ++i) {
            crc ^= static_cast<uint16_t>(data[i]) << 8;
            for (int b = 0; b < 8; ++b)
                crc = (crc & 0x8000) ? static_cast<uint16_t>((crc << 1) ^ 0x1021) : static_cast<uint16_t>(crc << 1);
        }
        return crc;
    }

    static uint8_t crc7(const uint8_t *data, size_t len) {
        uint8_t crc = 0;
        for (size_t i = 0; i < len; ++i) {
            uint8_t d = data[i];
            for (int b = 0; b < 8; ++b) {
                crc <<= 1;
                if (((d ^ crc) & 0x80) != 0) crc ^= 0x09;
                d <<= 1;
            }
        }
        return static_cast<uint8_t>((crc << 1) | 1);
    }

    uint8_t popTx() {
        if (txQueue.empty() && multiRead) enqueueBlock(readBlock++);
        if (txQueue.empty()) return 0xff;
        const uint8_t b = txQueue.front();
        txQueue.pop_front();
        return b;
    }

    void enqueueDataPacket(const uint8_t *data, size_t len) {
        txQueue.push_back(0xff);  // N(AC)/N(CX) byte before start token
        txQueue.push_back(0xfe);
        for (size_t i = 0; i < len; ++i) txQueue.push_back(data[i]);
        const uint16_t c = crc16(data, len);
        txQueue.push_back(static_cast<uint8_t>(c >> 8));
        txQueue.push_back(static_cast<uint8_t>(c & 0xff));
    }

    void enqueueBlock(uint64_t blk) {
        uint8_t buf[512] = {};
        const uint64_t off = blk * 512;
        if (off + 512 <= diskBytes) {
            file.clear();
            file.seekg(static_cast<std::streamoff>(off), std::ios::beg);
            file.read(reinterpret_cast<char *>(buf), 512);
        }
        enqueueDataPacket(buf, 512);
    }

    void flushWriteBlock() {
        const uint64_t off = writeBlock * 512;
        if (off + 512 <= diskBytes) {
            file.clear();
            file.seekp(static_cast<std::streamoff>(off), std::ios::beg);
            file.write(reinterpret_cast<const char *>(writeBuf), 512);
            file.flush();
        }
        ++writeBlock;
    }

    void onByte(uint8_t b) {
        // Active write data reception
        if (writeState != WriteState::None) {
            switch (writeState) {
            case WriteState::WaitToken:
                if ((!multiWrite && b == 0xfe) || (multiWrite && b == 0xfc)) {
                    writePos = 0;
                    writeState = WriteState::Data;
                } else if (multiWrite && b == 0xfd) {
                    // Stop transmission token for CMD25
                    multiWrite = false;
                    writeState = WriteState::None;
                    txQueue.push_back(0xff);
                }
                return;
            case WriteState::Data:
                writeBuf[writePos++] = b;
                if (writePos == 512) writeState = WriteState::Crc0;
                return;
            case WriteState::Crc0:
                writeState = WriteState::Crc1;
                return;
            case WriteState::Crc1:
                flushWriteBlock();
                txQueue.push_back(0x05);  // data accepted
                writeState = multiWrite ? WriteState::WaitToken : WriteState::None;
                return;
            default:
                break;
            }
        }

        // Command framing: 6-byte command starting with 01xxxxxx
        if (cmdPos == 0) {
            if ((b & 0xc0) != 0x40) return;
            cmdBuf[cmdPos++] = b;
            return;
        }
        cmdBuf[cmdPos++] = b;
        if (cmdPos < 6) return;
        cmdPos = 0;

        const uint8_t cmd = cmdBuf[0] & 0x3f;
        const uint32_t arg = (static_cast<uint32_t>(cmdBuf[1]) << 24) |
                             (static_cast<uint32_t>(cmdBuf[2]) << 16) |
                             (static_cast<uint32_t>(cmdBuf[3]) << 8) |
                             static_cast<uint32_t>(cmdBuf[4]);
        handleCommand(cmd, arg);
    }

    void handleCommand(uint8_t cmd, uint32_t arg) {
        const bool isApp = appCmd;
        appCmd = false;
        const uint8_t r1Idle = idle ? 0x01 : 0x00;

        // Every SPI command has at least 1 N(CR) 0xff byte before R1; Linux's
        // mmc_spi_response_get() unconditionally skips that byte (cp += 8).
        if (!isApp && (cmd == 0 || cmd == 12)) {
            multiRead = false;
            txQueue.clear();
        }
        txQueue.push_back(0xff);

        if (isApp) {
            switch (cmd) {
            case 41:  // ACMD41: SD_SEND_OP_COND
                idle = false;
                txQueue.push_back(0x00);
                return;
            case 51: {  // ACMD51: SEND_SCR
                txQueue.push_back(r1Idle);
                const uint8_t scr[8] = {0x02, 0x05, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00};
                enqueueDataPacket(scr, 8);
                return;
            }
            case 13: {  // ACMD13: SD_STATUS (64 bytes of zeros)
                txQueue.push_back(r1Idle);
                txQueue.push_back(0x00);
                const uint8_t sds[64] = {};
                enqueueDataPacket(sds, 64);
                return;
            }
            case 22: {  // ACMD22: SEND_NUM_WR_BLOCKS
                txQueue.push_back(r1Idle);
                const uint8_t n[4] = {0, 0, 0, 1};
                enqueueDataPacket(n, 4);
                return;
            }
            case 23:  // ACMD23: SET_WR_BLK_ERASE_COUNT
                txQueue.push_back(r1Idle);
                return;
            default:
                txQueue.push_back(static_cast<uint8_t>(r1Idle | 0x04));  // illegal command
                return;
            }
        }

        switch (cmd) {
        case 0:  // CMD0: GO_IDLE_STATE
            idle = true;
            txQueue.push_back(0x01);
            break;
        case 8:  // CMD8: SEND_IF_COND (SD v2.0)
            txQueue.push_back(r1Idle);
            txQueue.push_back(0x00);
            txQueue.push_back(0x00);
            txQueue.push_back(static_cast<uint8_t>((arg >> 8) & 0x0f));
            txQueue.push_back(static_cast<uint8_t>(arg & 0xff));
            break;
        case 9: {  // CMD9: SEND_CSD (CSD v2.0)
            txQueue.push_back(r1Idle);
            const uint64_t units = (totalBlocks + 1023) / 1024;
            const uint32_t csize = units > 0 ? static_cast<uint32_t>(units - 1) : 0;
            uint8_t csd[16] = {
                0x40, 0x0e, 0x00, 0x32,
                0x5b, 0x59, 0x00,
                static_cast<uint8_t>((csize >> 16) & 0x3f),
                static_cast<uint8_t>((csize >> 8) & 0xff),
                static_cast<uint8_t>(csize & 0xff),
                0x7f, 0x80, 0x0a, 0x40, 0x00, 0x00
            };
            csd[15] = crc7(csd, 15);
            enqueueDataPacket(csd, 16);
            break;
        }
        case 10: {  // CMD10: SEND_CID
            txQueue.push_back(r1Idle);
            uint8_t cid[16] = {
                0x42, 'R', 'V', 'R', 'V', 'H', 'S', 'D',
                0x10, 0x12, 0x34, 0x56, 0x78, 0x01, 0xa6, 0x00
            };
            cid[15] = crc7(cid, 15);
            enqueueDataPacket(cid, 16);
            break;
        }
        case 12:  // CMD12: STOP_TRANSMISSION (stuff byte already pushed above)
            txQueue.push_back(0x00);  // R1
            break;
        case 13:  // CMD13: SEND_STATUS (R2)
            txQueue.push_back(r1Idle);
            txQueue.push_back(0x00);
            break;
        case 16:  // CMD16: SET_BLOCKLEN
            txQueue.push_back(r1Idle);
            break;
        case 17:  // CMD17: READ_SINGLE_BLOCK
            txQueue.push_back(r1Idle);
            enqueueBlock(arg);
            break;
        case 18:  // CMD18: READ_MULTIPLE_BLOCK
            txQueue.push_back(r1Idle);
            multiRead = true;
            readBlock = arg;
            enqueueBlock(readBlock++);
            break;
        case 24:  // CMD24: WRITE_BLOCK
            txQueue.push_back(r1Idle);
            writeBlock = arg;
            multiWrite = false;
            writeState = WriteState::WaitToken;
            break;
        case 25:  // CMD25: WRITE_MULTIPLE_BLOCK
            txQueue.push_back(r1Idle);
            writeBlock = arg;
            multiWrite = true;
            writeState = WriteState::WaitToken;
            break;
        case 55:  // CMD55: APP_CMD
            appCmd = true;
            txQueue.push_back(r1Idle);
            break;
        case 58:  // CMD58: READ_OCR
            txQueue.push_back(r1Idle);
            txQueue.push_back(idle ? 0x00 : 0xc0);  // bit 31 = power-up ready, bit 30 = CCS (SDHC)
            txQueue.push_back(0xff);
            txQueue.push_back(0x80);
            txQueue.push_back(0x00);
            break;
        case 59:  // CMD59: CRC_ON_OFF
            txQueue.push_back(r1Idle);
            break;
        default:
            txQueue.push_back(static_cast<uint8_t>(r1Idle | 0x04));  // illegal command
            break;
        }
    }
};
