#include "virtio_blk.h"

#include <algorithm>
#include <cstring>
#include <stdexcept>

static u16 getLe16(const u8 *p) {
    return static_cast<u16>(p[0]) | (static_cast<u16>(p[1]) << 8);
}

static u32 getLe32(const u8 *p) {
    return static_cast<u32>(p[0]) | (static_cast<u32>(p[1]) << 8) |
           (static_cast<u32>(p[2]) << 16) | (static_cast<u32>(p[3]) << 24);
}

static u64 getLe64(const u8 *p) {
    return static_cast<u64>(getLe32(p)) | (static_cast<u64>(getLe32(p + 4)) << 32);
}

static void putLe16(u8 *p, u16 v) {
    p[0] = static_cast<u8>(v);
    p[1] = static_cast<u8>(v >> 8);
}

static void putLe32(u8 *p, u32 v) {
    p[0] = static_cast<u8>(v);
    p[1] = static_cast<u8>(v >> 8);
    p[2] = static_cast<u8>(v >> 16);
    p[3] = static_cast<u8>(v >> 24);
}

void VirtioBlk::attachFile(const std::string &path, bool ro) {
    file.close();
    memBuf.clear();
    const std::ios::openmode mode =
        std::ios::binary | std::ios::in | (ro ? std::ios::openmode(0) : std::ios::out);
    file.open(path, mode);
    if (!file) throw std::runtime_error("could not open disk image " + path);
    file.seekg(0, std::ios::end);
    const auto endPos = file.tellg();
    if (endPos < 0) throw std::runtime_error("could not determine size of " + path);
    diskBytes = static_cast<u64>(endPos);
    useFile = true;
    readOnly = ro;
    hasDisk = true;
    reset();
}

void VirtioBlk::attachMemory(std::vector<u8> image, bool ro) {
    file.close();
    memBuf = std::move(image);
    diskBytes = memBuf.size();
    useFile = false;
    readOnly = ro;
    hasDisk = true;
    reset();
}

void VirtioBlk::reset() {
    deviceFeaturesSel = 0;
    driverFeaturesSel = 0;
    driverFeatures[0] = driverFeatures[1] = 0;
    status = 0;
    interruptStatus = 0;
    queueSel = 0;
    queueNum = 0;
    queueReady = 0;
    queueDesc = 0;
    queueDriver = 0;
    queueDevice = 0;
    lastAvailIdx = 0;
    updateInterrupt();
}

void VirtioBlk::updateInterrupt() {
    const bool line = interruptStatus != 0;
    if (line != interruptLine) {
        interruptLine = line;
        if (onInterruptChange) onInterruptChange(line);
    }
}

bool VirtioBlk::readGuest(u64 paddr, u8 *dst, u64 len) {
    if (!memory || !memory->inRam(paddr, len)) return false;
    for (u64 i = 0; i < len; ++i)
        dst[i] = static_cast<u8>(memory->read(paddr + i, 1, Access::Load));
    return true;
}

bool VirtioBlk::writeGuest(u64 paddr, const u8 *src, u64 len) {
    if (!memory || !memory->inRam(paddr, len)) return false;
    for (u64 i = 0; i < len; ++i)
        memory->write(paddr + i, 1, src[i], Access::Store);
    return true;
}

bool VirtioBlk::readDisk(u64 byteOffset, u8 *dst, u64 len) {
    if (byteOffset + len < byteOffset || byteOffset + len > diskBytes) return false;
    if (useFile) {
        file.clear();
        file.seekg(static_cast<std::streamoff>(byteOffset), std::ios::beg);
        file.read(reinterpret_cast<char *>(dst), static_cast<std::streamsize>(len));
        return static_cast<u64>(file.gcount()) == len;
    }
    std::memcpy(dst, memBuf.data() + byteOffset, len);
    return true;
}

bool VirtioBlk::writeDisk(u64 byteOffset, const u8 *src, u64 len) {
    if (readOnly || byteOffset + len < byteOffset || byteOffset + len > diskBytes) return false;
    if (useFile) {
        file.clear();
        file.seekp(static_cast<std::streamoff>(byteOffset), std::ios::beg);
        file.write(reinterpret_cast<const char *>(src), static_cast<std::streamsize>(len));
        return static_cast<bool>(file);
    }
    std::memcpy(memBuf.data() + byteOffset, src, len);
    return true;
}

void VirtioBlk::flushDisk() {
    if (useFile && !readOnly) file.flush();
}

u8 VirtioBlk::readConfigByte(u64 cfgOffset) const {
    // virtio_blk_config:
    //   0x00..0x07: u64 capacity (in 512-byte sectors)
    //   0x14..0x17: u32 blk_size (512)
    if (cfgOffset < 8) {
        const u64 cap = capacitySectors();
        return static_cast<u8>((cap >> (8 * cfgOffset)) & 0xff);
    }
    if (cfgOffset >= 0x14 && cfgOffset < 0x18) {
        const u32 bs = static_cast<u32>(VIRTIO_BLK_SECTOR_SIZE);
        return static_cast<u8>((bs >> (8 * (cfgOffset - 0x14))) & 0xff);
    }
    return 0;
}

u32 VirtioBlk::handleChain(u16 headIdx) {
    struct Desc {
        u64 addr;
        u32 len;
        u16 flags;
        u16 next;
    };
    std::vector<Desc> chain;
    u16 idx = headIdx;
    for (u32 step = 0; step < queueNum; ++step) {
        u8 raw[16];
        if (idx >= queueNum || !readGuest(queueDesc + u64(idx) * 16, raw, 16)) return 0;
        Desc d{getLe64(raw), getLe32(raw + 8), getLe16(raw + 12), getLe16(raw + 14)};
        chain.push_back(d);
        if (!(d.flags & VIRTQ_DESC_F_NEXT)) break;
        idx = d.next;
    }
    if (chain.size() < 2) return 0;

    // Header (16 bytes, readable) and trailing status byte (1 byte, writable).
    const Desc &hdrDesc = chain.front();
    const Desc &stDesc = chain.back();
    if ((hdrDesc.flags & VIRTQ_DESC_F_WRITE) || hdrDesc.len < 16) return 0;
    if (!(stDesc.flags & VIRTQ_DESC_F_WRITE) || stDesc.len < 1) return 0;

    u8 hdr[16];
    if (!readGuest(hdrDesc.addr, hdr, 16)) return 0;
    const u32 type = getLe32(hdr);
    const u64 sector = getLe64(hdr + 8);

    u8 st = VIRTIO_BLK_S_OK;
    u32 bytesWrittenToGuest = 0;

    if (type == VIRTIO_BLK_T_IN) {
        u64 off = sector * VIRTIO_BLK_SECTOR_SIZE;
        std::vector<u8> buf;
        for (usize i = 1; i + 1 < chain.size(); ++i) {
            const Desc &d = chain[i];
            if (!(d.flags & VIRTQ_DESC_F_WRITE)) { st = VIRTIO_BLK_S_IOERR; break; }
            buf.resize(d.len);
            if (!readDisk(off, buf.data(), d.len) || !writeGuest(d.addr, buf.data(), d.len)) {
                st = VIRTIO_BLK_S_IOERR;
                break;
            }
            off += d.len;
            bytesWrittenToGuest += d.len;
        }
    } else if (type == VIRTIO_BLK_T_OUT) {
        if (readOnly) {
            st = VIRTIO_BLK_S_IOERR;
        } else {
            u64 off = sector * VIRTIO_BLK_SECTOR_SIZE;
            std::vector<u8> buf;
            for (usize i = 1; i + 1 < chain.size(); ++i) {
                const Desc &d = chain[i];
                if (d.flags & VIRTQ_DESC_F_WRITE) { st = VIRTIO_BLK_S_IOERR; break; }
                buf.resize(d.len);
                if (!readGuest(d.addr, buf.data(), d.len) || !writeDisk(off, buf.data(), d.len)) {
                    st = VIRTIO_BLK_S_IOERR;
                    break;
                }
                off += d.len;
            }
        }
    } else if (type == VIRTIO_BLK_T_FLUSH) {
        flushDisk();
    } else if (type == VIRTIO_BLK_T_GET_ID) {
        static constexpr char ID[] = "riscvalhalla-blk0";
        if (chain.size() >= 3 && (chain[1].flags & VIRTQ_DESC_F_WRITE)) {
            const u32 n = std::min<u32>(chain[1].len, sizeof(ID) - 1);
            if (writeGuest(chain[1].addr, reinterpret_cast<const u8 *>(ID), n))
                bytesWrittenToGuest += n;
            else
                st = VIRTIO_BLK_S_IOERR;
        }
    } else {
        st = VIRTIO_BLK_S_UNSUPP;
    }

    if (writeGuest(stDesc.addr, &st, 1)) bytesWrittenToGuest += 1;
    return bytesWrittenToGuest;
}

void VirtioBlk::processQueue() {
    if (!hasDisk || !queueReady || queueNum == 0 || queueNum > VIRTIO_BLK_QUEUE_MAX) return;
    u8 availHdr[4];
    if (!readGuest(queueDriver, availHdr, 4)) return;
    const u16 availIdx = getLe16(availHdr + 2);

    u8 usedHdr[4];
    if (!readGuest(queueDevice, usedHdr, 4)) return;
    u16 usedIdx = getLe16(usedHdr + 2);

    bool any = false;
    while (lastAvailIdx != availIdx) {
        const u16 ringSlot = lastAvailIdx % static_cast<u16>(queueNum);
        u8 descIdxRaw[2];
        if (!readGuest(queueDriver + 4 + u64(ringSlot) * 2, descIdxRaw, 2)) break;
        const u16 headIdx = getLe16(descIdxRaw);
        const u32 written = handleChain(headIdx);

        const u16 usedSlot = usedIdx % static_cast<u16>(queueNum);
        u8 elem[8];
        putLe32(elem, headIdx);
        putLe32(elem + 4, written);
        writeGuest(queueDevice + 4 + u64(usedSlot) * 8, elem, 8);
        ++usedIdx;
        ++lastAvailIdx;
        any = true;
    }

    if (any) {
        u8 idxRaw[2];
        putLe16(idxRaw, usedIdx);
        writeGuest(queueDevice + 2, idxRaw, 2);
        interruptStatus |= 1;
        updateInterrupt();
    }
}

bool VirtioBlk::read(u64 offset, u64 len, u64 &value) {
    if (offset >= VIRTIO_REG_CONFIG_BASE) {
        if (len != 1 && len != 2 && len != 4 && len != 8) return false;
        if (offset + len > VIRTIO_MMIO_SIZE) return false;
        u64 v = 0;
        for (u64 i = 0; i < len; ++i)
            v |= u64(readConfigByte(offset - VIRTIO_REG_CONFIG_BASE + i)) << (8 * i);
        value = v;
        return true;
    }
    if (len != 4 || (offset & 3) != 0) return false;
    u32 r = 0;
    switch (offset) {
    case VIRTIO_REG_MAGIC_VALUE: r = VIRTIO_MAGIC; break;
    case VIRTIO_REG_VERSION: r = VIRTIO_VERSION_2; break;
    case VIRTIO_REG_DEVICE_ID: r = hasDisk ? VIRTIO_DEV_BLK : 0; break;
    case VIRTIO_REG_VENDOR_ID: r = VIRTIO_VENDOR; break;
    case VIRTIO_REG_DEVICE_FEATURES:
        if (!hasDisk) r = 0;
        else if (deviceFeaturesSel == 0)
            r = VIRTIO_BLK_F_BLK_SIZE | VIRTIO_BLK_F_FLUSH | (readOnly ? VIRTIO_BLK_F_RO : 0);
        else if (deviceFeaturesSel == 1)
            r = VIRTIO_F_VERSION_1_HI;
        break;
    case VIRTIO_REG_QUEUE_NUM_MAX: r = (hasDisk && queueSel == 0) ? VIRTIO_BLK_QUEUE_MAX : 0; break;
    case VIRTIO_REG_QUEUE_READY: r = (queueSel == 0) ? queueReady : 0; break;
    case VIRTIO_REG_INTERRUPT_STATUS: r = interruptStatus; break;
    case VIRTIO_REG_STATUS: r = status; break;
    case VIRTIO_REG_CONFIG_GENERATION: r = 0; break;
    default: r = 0; break;
    }
    value = r;
    return true;
}

bool VirtioBlk::write(u64 offset, u64 len, u64 value) {
    if (offset >= VIRTIO_REG_CONFIG_BASE) return true;  // config space is read-only
    if (len != 4 || (offset & 3) != 0) return false;
    const u32 w = static_cast<u32>(value);
    switch (offset) {
    case VIRTIO_REG_DEVICE_FEATURES_SEL: deviceFeaturesSel = w; break;
    case VIRTIO_REG_DRIVER_FEATURES:
        if (driverFeaturesSel < 2) driverFeatures[driverFeaturesSel] = w;
        break;
    case VIRTIO_REG_DRIVER_FEATURES_SEL: driverFeaturesSel = w; break;
    case VIRTIO_REG_QUEUE_SEL: queueSel = w; break;
    case VIRTIO_REG_QUEUE_NUM:
        if (queueSel == 0) queueNum = std::min(w, VIRTIO_BLK_QUEUE_MAX);
        break;
    case VIRTIO_REG_QUEUE_READY:
        if (queueSel == 0) {
            queueReady = w & 1;
            if (!queueReady) lastAvailIdx = 0;
        }
        break;
    case VIRTIO_REG_QUEUE_NOTIFY:
        if (w == 0) processQueue();
        break;
    case VIRTIO_REG_INTERRUPT_ACK:
        interruptStatus &= ~w;
        updateInterrupt();
        break;
    case VIRTIO_REG_STATUS:
        if (w == 0) reset();
        else status = w;
        break;
    case VIRTIO_REG_QUEUE_DESC_LOW:
        if (queueSel == 0) queueDesc = (queueDesc & 0xffffffff00000000ull) | w;
        break;
    case VIRTIO_REG_QUEUE_DESC_HIGH:
        if (queueSel == 0) queueDesc = (queueDesc & 0x00000000ffffffffull) | (u64(w) << 32);
        break;
    case VIRTIO_REG_QUEUE_DRIVER_LOW:
        if (queueSel == 0) queueDriver = (queueDriver & 0xffffffff00000000ull) | w;
        break;
    case VIRTIO_REG_QUEUE_DRIVER_HIGH:
        if (queueSel == 0) queueDriver = (queueDriver & 0x00000000ffffffffull) | (u64(w) << 32);
        break;
    case VIRTIO_REG_QUEUE_DEVICE_LOW:
        if (queueSel == 0) queueDevice = (queueDevice & 0xffffffff00000000ull) | w;
        break;
    case VIRTIO_REG_QUEUE_DEVICE_HIGH:
        if (queueSel == 0) queueDevice = (queueDevice & 0x00000000ffffffffull) | (u64(w) << 32);
        break;
    default: break;
    }
    return true;
}

u64 VirtioBlk::tick(Hart &) {
    return Device::NEVER;
}
