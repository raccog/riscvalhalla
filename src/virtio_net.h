#pragma once

#include "net_backend.h"
#include "virtio_blk.h"

#include <array>
#include <functional>
#include <memory>
#include <vector>

// VirtIO-MMIO v2 network device (DeviceID = 1, 0x10002000, PLIC source 2).
// Reports DeviceID = 0 when no NetBackend is attached so Linux skips it cleanly.
constexpr u32 VIRTIO_DEV_NET        = 1;
constexpr u32 VIRTIO_NET_F_MAC      = 1u << 5;
constexpr u32 VIRTIO_NET_F_STATUS   = 1u << 16;
constexpr u16 VIRTIO_NET_S_LINK_UP  = 1;
constexpr u32 VIRTIO_NET_QUEUE_MAX  = 128;
constexpr u32 VIRTIO_NET_HDR_V1_LEN = 12;

struct VirtioNet : Device {
    Memory *memory = nullptr;
    std::function<void(bool)> onInterruptChange;
    u64 rxPollSteps = 4096;

    std::array<u8, 6> mac = {0x02, 0x52, 0x56, 0x48, 0x00, 0x02};

    void attach(std::unique_ptr<NetBackend> net);
    bool attached() const { return backend != nullptr; }
    bool interruptPending() const { return interruptStatus != 0; }

    bool read(u64 offset, u64 len, u64 &value) override;
    bool write(u64 offset, u64 len, u64 value) override;
    u64 tick(Hart &hart) override;

private:
    struct Queue {
        u32 num = 0;
        u32 ready = 0;
        u64 desc = 0;
        u64 driver = 0;
        u64 device = 0;
        u16 lastAvailIdx = 0;
        void reset() { *this = Queue{}; }
    };

    std::unique_ptr<NetBackend> backend;
    u32 deviceFeaturesSel = 0;
    u32 driverFeaturesSel = 0;
    u32 driverFeatures[2] = {0, 0};
    u32 status = 0;
    u32 interruptStatus = 0;
    bool interruptLine = false;
    u32 queueSel = 0;
    Queue queues[2];  // 0 = RX, 1 = TX

    void reset();
    void updateInterrupt();
    u32 hdrLen() const { return (driverFeatures[1] & VIRTIO_F_VERSION_1_HI) ? VIRTIO_NET_HDR_V1_LEN : 10; }
    void processTx();
    void drainRx();

    bool readGuest(u64 paddr, u8 *dst, u64 len);
    bool writeGuest(u64 paddr, const u8 *src, u64 len);
    u8 readConfigByte(u64 cfgOffset) const;
};
