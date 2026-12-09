#pragma once

#include "rv64gc.h"

#include <fstream>
#include <functional>
#include <string>
#include <vector>

// VirtIO-MMIO v2 (modern) register offsets, matching QEMU's virt board layout
// (0x10001000, size 0x1000, PLIC source 1). When no disk image is attached,
// DeviceID reads 0 so Linux's virtio-mmio driver skips the slot harmlessly.
constexpr u64 VIRTIO_MMIO_SIZE = 0x1000;

constexpr u64 VIRTIO_REG_MAGIC_VALUE         = 0x000;
constexpr u64 VIRTIO_REG_VERSION             = 0x004;
constexpr u64 VIRTIO_REG_DEVICE_ID           = 0x008;
constexpr u64 VIRTIO_REG_VENDOR_ID           = 0x00c;
constexpr u64 VIRTIO_REG_DEVICE_FEATURES     = 0x010;
constexpr u64 VIRTIO_REG_DEVICE_FEATURES_SEL = 0x014;
constexpr u64 VIRTIO_REG_DRIVER_FEATURES     = 0x020;
constexpr u64 VIRTIO_REG_DRIVER_FEATURES_SEL = 0x024;
constexpr u64 VIRTIO_REG_QUEUE_SEL           = 0x030;
constexpr u64 VIRTIO_REG_QUEUE_NUM_MAX       = 0x034;
constexpr u64 VIRTIO_REG_QUEUE_NUM           = 0x038;
constexpr u64 VIRTIO_REG_QUEUE_READY         = 0x044;
constexpr u64 VIRTIO_REG_QUEUE_NOTIFY        = 0x050;
constexpr u64 VIRTIO_REG_INTERRUPT_STATUS    = 0x060;
constexpr u64 VIRTIO_REG_INTERRUPT_ACK       = 0x064;
constexpr u64 VIRTIO_REG_STATUS              = 0x070;
constexpr u64 VIRTIO_REG_QUEUE_DESC_LOW      = 0x080;
constexpr u64 VIRTIO_REG_QUEUE_DESC_HIGH     = 0x084;
constexpr u64 VIRTIO_REG_QUEUE_DRIVER_LOW    = 0x090;
constexpr u64 VIRTIO_REG_QUEUE_DRIVER_HIGH   = 0x094;
constexpr u64 VIRTIO_REG_QUEUE_DEVICE_LOW    = 0x0a0;
constexpr u64 VIRTIO_REG_QUEUE_DEVICE_HIGH   = 0x0a4;
constexpr u64 VIRTIO_REG_CONFIG_GENERATION   = 0x0fc;
constexpr u64 VIRTIO_REG_CONFIG_BASE         = 0x100;

constexpr u32 VIRTIO_MAGIC     = 0x74726976u;  // "virt"
constexpr u32 VIRTIO_VERSION_2 = 2;
constexpr u32 VIRTIO_DEV_BLK   = 2;
constexpr u32 VIRTIO_VENDOR    = 0x554d4551u;  // "QEMU"

constexpr u32 VIRTIO_BLK_F_RO       = 1u << 5;
constexpr u32 VIRTIO_BLK_F_BLK_SIZE = 1u << 6;
constexpr u32 VIRTIO_BLK_F_FLUSH    = 1u << 9;
constexpr u32 VIRTIO_F_VERSION_1_HI = 1u << 0; // feature bit 32

constexpr u32 VIRTIO_BLK_T_IN     = 0;
constexpr u32 VIRTIO_BLK_T_OUT    = 1;
constexpr u32 VIRTIO_BLK_T_FLUSH  = 4;
constexpr u32 VIRTIO_BLK_T_GET_ID = 8;

constexpr u8 VIRTIO_BLK_S_OK     = 0;
constexpr u8 VIRTIO_BLK_S_IOERR  = 1;
constexpr u8 VIRTIO_BLK_S_UNSUPP = 2;

constexpr u16 VIRTQ_DESC_F_NEXT  = 1;
constexpr u16 VIRTQ_DESC_F_WRITE = 2;

constexpr u32 VIRTIO_BLK_QUEUE_MAX = 128;
constexpr u64 VIRTIO_BLK_SECTOR_SIZE = 512;

// A VirtIO-MMIO v2 block device backed by a host file or in-memory buffer.
// Requests are completed synchronously on QueueNotify, updating the used ring
// and asserting the PLIC IRQ line via onInterruptChange.
struct VirtioBlk : Device {
    Memory *memory = nullptr;
    std::function<void(bool)> onInterruptChange;

    // Attach a host disk image file (read-write unless readOnly is set).
    // Throws std::runtime_error if the file cannot be opened.
    void attachFile(const std::string &path, bool readOnly = false);

    // Attach an in-memory image (for unit tests).
    void attachMemory(std::vector<u8> image, bool readOnly = false);

    bool attached() const { return hasDisk; }
    u64 capacitySectors() const { return diskBytes / VIRTIO_BLK_SECTOR_SIZE; }
    bool interruptPending() const { return interruptStatus != 0; }
    const std::vector<u8> &memImage() const { return memBuf; }

    bool read(u64 offset, u64 len, u64 &value) override;
    bool write(u64 offset, u64 len, u64 value) override;
    u64 tick(Hart &hart) override;

private:
    bool hasDisk = false;
    bool readOnly = false;
    bool useFile = false;
    u64 diskBytes = 0;
    std::fstream file;
    std::vector<u8> memBuf;

    u32 deviceFeaturesSel = 0;
    u32 driverFeaturesSel = 0;
    u32 driverFeatures[2] = {0, 0};
    u32 status = 0;
    u32 interruptStatus = 0;
    bool interruptLine = false;

    u32 queueSel = 0;
    u32 queueNum = 0;
    u32 queueReady = 0;
    u64 queueDesc = 0;
    u64 queueDriver = 0;
    u64 queueDevice = 0;
    u16 lastAvailIdx = 0;

    void reset();
    void updateInterrupt();
    void processQueue();
    u32 handleChain(u16 headIdx);

    bool readGuest(u64 paddr, u8 *dst, u64 len);
    bool writeGuest(u64 paddr, const u8 *src, u64 len);
    bool readDisk(u64 byteOffset, u8 *dst, u64 len);
    bool writeDisk(u64 byteOffset, const u8 *src, u64 len);
    void flushDisk();
    u8 readConfigByte(u64 cfgOffset) const;
};
