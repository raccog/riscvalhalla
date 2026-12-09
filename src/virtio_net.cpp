#include "virtio_net.h"

#include <algorithm>
#include <cstring>

namespace {

u16 readLe16(const u8 *p) { return u16(p[0]) | (u16(p[1]) << 8); }
u32 readLe32(const u8 *p) {
    return u32(p[0]) | (u32(p[1]) << 8) | (u32(p[2]) << 16) | (u32(p[3]) << 24);
}
u64 readLe64(const u8 *p) { return u64(readLe32(p)) | (u64(readLe32(p + 4)) << 32); }
void writeLe16(u8 *p, u16 v) {
    p[0] = u8(v & 0xff);
    p[1] = u8(v >> 8);
}
void writeLe32(u8 *p, u32 v) {
    p[0] = u8(v & 0xff);
    p[1] = u8((v >> 8) & 0xff);
    p[2] = u8((v >> 16) & 0xff);
    p[3] = u8((v >> 24) & 0xff);
}

}  // namespace

void VirtioNet::attach(std::unique_ptr<NetBackend> net) {
    backend = std::move(net);
    reset();
    requestTick();
}

void VirtioNet::reset() {
    deviceFeaturesSel = 0;
    driverFeaturesSel = 0;
    driverFeatures[0] = driverFeatures[1] = 0;
    status = 0;
    interruptStatus = 0;
    queueSel = 0;
    queues[0].reset();
    queues[1].reset();
    updateInterrupt();
}

void VirtioNet::updateInterrupt() {
    const bool line = (interruptStatus != 0);
    if (line != interruptLine) {
        interruptLine = line;
        if (onInterruptChange) onInterruptChange(line);
    }
}

bool VirtioNet::readGuest(u64 paddr, u8 *dst, u64 len) {
    if (!memory) return false;
    try {
        for (u64 i = 0; i < len; ++i) dst[i] = static_cast<u8>(memory->read(paddr + i, 1, Access::Load));
        return true;
    } catch (const Exception &) {
        return false;
    }
}

bool VirtioNet::writeGuest(u64 paddr, const u8 *src, u64 len) {
    if (!memory) return false;
    try {
        for (u64 i = 0; i < len; ++i) memory->write(paddr + i, 1, src[i], Access::Store);
        return true;
    } catch (const Exception &) {
        return false;
    }
}

u8 VirtioNet::readConfigByte(u64 cfgOffset) const {
    if (cfgOffset < 6) return mac[cfgOffset];
    if (cfgOffset == 6) return u8(VIRTIO_NET_S_LINK_UP & 0xff);
    if (cfgOffset == 7) return u8(VIRTIO_NET_S_LINK_UP >> 8);
    return 0;
}

bool VirtioNet::read(u64 offset, u64 len, u64 &value) {
    if (offset >= VIRTIO_REG_CONFIG_BASE) {
        if (len != 1 && len != 2 && len != 4 && len != 8) return false;
        u64 out = 0;
        for (u64 i = 0; i < len; ++i) out |= u64(readConfigByte(offset - VIRTIO_REG_CONFIG_BASE + i)) << (8 * i);
        value = out;
        return true;
    }
    if (len != 4 || (offset & 3) != 0) return false;

    u32 r = 0;
    switch (offset) {
    case VIRTIO_REG_MAGIC_VALUE: r = VIRTIO_MAGIC; break;
    case VIRTIO_REG_VERSION:     r = VIRTIO_VERSION_2; break;
    case VIRTIO_REG_DEVICE_ID:   r = backend ? VIRTIO_DEV_NET : 0; break;
    case VIRTIO_REG_VENDOR_ID:   r = VIRTIO_VENDOR; break;
    case VIRTIO_REG_DEVICE_FEATURES:
        if (!backend) {
            r = 0;
        } else if (deviceFeaturesSel == 0) {
            r = VIRTIO_NET_F_MAC | VIRTIO_NET_F_STATUS;
        } else if (deviceFeaturesSel == 1) {
            r = VIRTIO_F_VERSION_1_HI;
        }
        break;
    case VIRTIO_REG_QUEUE_NUM_MAX:
        r = (backend && queueSel < 2) ? VIRTIO_NET_QUEUE_MAX : 0;
        break;
    case VIRTIO_REG_QUEUE_READY:
        r = (queueSel < 2) ? queues[queueSel].ready : 0;
        break;
    case VIRTIO_REG_INTERRUPT_STATUS: r = interruptStatus; break;
    case VIRTIO_REG_STATUS:           r = status; break;
    case VIRTIO_REG_CONFIG_GENERATION: r = 0; break;
    default: r = 0; break;
    }
    value = r;
    return true;
}

bool VirtioNet::write(u64 offset, u64 len, u64 value) {
    if (offset >= VIRTIO_REG_CONFIG_BASE) return (len == 1 || len == 2 || len == 4 || len == 8);
    if (len != 4 || (offset & 3) != 0) return false;

    const u32 v = static_cast<u32>(value);
    switch (offset) {
    case VIRTIO_REG_DEVICE_FEATURES_SEL: deviceFeaturesSel = v; break;
    case VIRTIO_REG_DRIVER_FEATURES_SEL: driverFeaturesSel = v; break;
    case VIRTIO_REG_DRIVER_FEATURES:
        if (driverFeaturesSel < 2) driverFeatures[driverFeaturesSel] = v;
        break;
    case VIRTIO_REG_QUEUE_SEL: queueSel = v; break;
    case VIRTIO_REG_QUEUE_NUM:
        if (queueSel < 2) queues[queueSel].num = v;
        break;
    case VIRTIO_REG_QUEUE_READY:
        if (queueSel < 2) {
            queues[queueSel].ready = v & 1;
            if (queues[queueSel].ready) {
                queues[queueSel].lastAvailIdx = 0;
                if (queueSel == 0) drainRx();
            }
        }
        break;
    case VIRTIO_REG_QUEUE_DESC_LOW:
        if (queueSel < 2) queues[queueSel].desc = (queues[queueSel].desc & 0xffffffff00000000ull) | v;
        break;
    case VIRTIO_REG_QUEUE_DESC_HIGH:
        if (queueSel < 2) queues[queueSel].desc = (queues[queueSel].desc & 0x00000000ffffffffull) | (u64(v) << 32);
        break;
    case VIRTIO_REG_QUEUE_DRIVER_LOW:
        if (queueSel < 2) queues[queueSel].driver = (queues[queueSel].driver & 0xffffffff00000000ull) | v;
        break;
    case VIRTIO_REG_QUEUE_DRIVER_HIGH:
        if (queueSel < 2) queues[queueSel].driver = (queues[queueSel].driver & 0x00000000ffffffffull) | (u64(v) << 32);
        break;
    case VIRTIO_REG_QUEUE_DEVICE_LOW:
        if (queueSel < 2) queues[queueSel].device = (queues[queueSel].device & 0xffffffff00000000ull) | v;
        break;
    case VIRTIO_REG_QUEUE_DEVICE_HIGH:
        if (queueSel < 2) queues[queueSel].device = (queues[queueSel].device & 0x00000000ffffffffull) | (u64(v) << 32);
        break;
    case VIRTIO_REG_QUEUE_NOTIFY:
        if (v == 0) drainRx();
        else if (v == 1) {
            processTx();
            drainRx();
        }
        break;
    case VIRTIO_REG_INTERRUPT_ACK:
        interruptStatus &= ~v;
        updateInterrupt();
        break;
    case VIRTIO_REG_STATUS:
        if (v == 0) reset();
        else status = v;
        break;
    default:
        break;
    }
    return true;
}

void VirtioNet::processTx() {
    Queue &q = queues[1];
    if (!backend || !q.ready || q.num == 0 || q.num > VIRTIO_NET_QUEUE_MAX) return;

    u8 hdrBuf[4];
    if (!readGuest(q.driver, hdrBuf, 4)) return;
    const u16 availIdx = readLe16(hdrBuf + 2);
    const u32 hlen = hdrLen();
    bool completed = false;

    while (q.lastAvailIdx != availIdx) {
        const u16 ringSlot = static_cast<u16>(q.lastAvailIdx % q.num);
        u8 idxBuf[2];
        if (!readGuest(q.driver + 4 + 2 * ringSlot, idxBuf, 2)) break;
        const u16 headIdx = readLe16(idxBuf);

        std::vector<u8> raw;
        u16 cur = headIdx;
        for (u32 steps = 0; steps < q.num; ++steps) {
            u8 dbuf[16];
            if (cur >= q.num || !readGuest(q.desc + 16 * u64(cur), dbuf, 16)) break;
            const u64 addr = readLe64(dbuf + 0);
            const u32 dlen = readLe32(dbuf + 8);
            const u16 flags = readLe16(dbuf + 12);
            const u16 next = readLe16(dbuf + 14);
            if (!(flags & VIRTQ_DESC_F_WRITE) && dlen > 0) {
                const size_t off = raw.size();
                raw.resize(off + dlen);
                if (!readGuest(addr, raw.data() + off, dlen)) break;
            }
            if (!(flags & VIRTQ_DESC_F_NEXT)) break;
            cur = next;
        }
        if (raw.size() > hlen) {
            std::vector<u8> frame(raw.begin() + hlen, raw.end());
            backend->sendFrame(frame);
        }

        u8 usedHdr[4];
        if (!readGuest(q.device, usedHdr, 4)) break;
        const u16 usedIdx = readLe16(usedHdr + 2);
        const u16 usedSlot = static_cast<u16>(usedIdx % q.num);
        u8 elem[8];
        writeLe32(elem + 0, headIdx);
        writeLe32(elem + 4, 0);
        writeGuest(q.device + 4 + 8 * u64(usedSlot), elem, 8);
        u8 newIdx[2];
        writeLe16(newIdx, static_cast<u16>(usedIdx + 1));
        writeGuest(q.device + 2, newIdx, 2);

        ++q.lastAvailIdx;
        completed = true;
    }

    if (completed) {
        interruptStatus |= 1;
        updateInterrupt();
    }
}

void VirtioNet::drainRx() {
    Queue &q = queues[0];
    if (!backend || !q.ready || q.num == 0 || q.num > VIRTIO_NET_QUEUE_MAX) return;
    if (!backend->hasRx()) return;

    u8 hdrBuf[4];
    if (!readGuest(q.driver, hdrBuf, 4)) return;
    const u16 availIdx = readLe16(hdrBuf + 2);
    const u32 hlen = hdrLen();
    bool delivered = false;

    while (q.lastAvailIdx != availIdx && backend->hasRx()) {
        std::vector<u8> frame;
        if (!backend->recvFrame(frame)) break;

        const u16 ringSlot = static_cast<u16>(q.lastAvailIdx % q.num);
        u8 idxBuf[2];
        if (!readGuest(q.driver + 4 + 2 * ringSlot, idxBuf, 2)) break;
        const u16 headIdx = readLe16(idxBuf);

        std::vector<u8> pkt(hlen + frame.size(), 0);
        std::memcpy(pkt.data() + hlen, frame.data(), frame.size());

        size_t pos = 0;
        u16 cur = headIdx;
        for (u32 steps = 0; steps < q.num && pos < pkt.size(); ++steps) {
            u8 dbuf[16];
            if (cur >= q.num || !readGuest(q.desc + 16 * u64(cur), dbuf, 16)) break;
            const u64 addr = readLe64(dbuf + 0);
            const u32 dlen = readLe32(dbuf + 8);
            const u16 flags = readLe16(dbuf + 12);
            const u16 next = readLe16(dbuf + 14);
            if ((flags & VIRTQ_DESC_F_WRITE) && dlen > 0) {
                const size_t n = std::min<size_t>(dlen, pkt.size() - pos);
                if (!writeGuest(addr, pkt.data() + pos, n)) break;
                pos += n;
            }
            if (!(flags & VIRTQ_DESC_F_NEXT)) break;
            cur = next;
        }

        u8 usedHdr[4];
        if (!readGuest(q.device, usedHdr, 4)) break;
        const u16 usedIdx = readLe16(usedHdr + 2);
        const u16 usedSlot = static_cast<u16>(usedIdx % q.num);
        u8 elem[8];
        writeLe32(elem + 0, headIdx);
        writeLe32(elem + 4, static_cast<u32>(pos));
        writeGuest(q.device + 4 + 8 * u64(usedSlot), elem, 8);
        u8 newIdx[2];
        writeLe16(newIdx, static_cast<u16>(usedIdx + 1));
        writeGuest(q.device + 2, newIdx, 2);

        ++q.lastAvailIdx;
        delivered = true;
    }

    if (delivered) {
        interruptStatus |= 1;
        updateInterrupt();
    }
}

u64 VirtioNet::tick(Hart &) {
    if (!backend) return Device::NEVER;
    drainRx();
    return rxPollSteps;
}
