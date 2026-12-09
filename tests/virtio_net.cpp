#include "net_backend.h"
#include "virtio_net.h"

#include <cassert>
#include <cstdio>
#include <cstring>
#include <vector>

static void writeLe16(Memory &mem, u64 addr, u16 v) { mem.write(addr, 2, v, Access::Store); }
static void writeLe32(Memory &mem, u64 addr, u32 v) { mem.write(addr, 4, v, Access::Store); }
static void writeLe64(Memory &mem, u64 addr, u64 v) { mem.write(addr, 8, v, Access::Store); }
static u16 readLe16(Memory &mem, u64 addr) { return static_cast<u16>(mem.read(addr, 2, Access::Load)); }
static u32 readLe32(Memory &mem, u64 addr) { return static_cast<u32>(mem.read(addr, 4, Access::Load)); }

static void putDesc(Memory &mem, u64 descBase, u16 idx, u64 addr, u32 len, u16 flags, u16 next) {
    const u64 p = descBase + 16 * u64(idx);
    writeLe64(mem, p + 0, addr);
    writeLe32(mem, p + 8, len);
    writeLe16(mem, p + 12, flags);
    writeLe16(mem, p + 14, next);
}

int main() {
    Memory mem;
    const u64 RAM = 0x80000000ull;
    mem.addRegion(RAM, 0x100000);

    VirtioNet net;
    net.memory = &mem;
    bool irqHigh = false;
    net.onInterruptChange = [&](bool high) { irqHigh = high; };

    // Unattached: DeviceID must read 0.
    u64 v = 0;
    assert(net.read(VIRTIO_REG_MAGIC_VALUE, 4, v) && v == VIRTIO_MAGIC);
    assert(net.read(VIRTIO_REG_VERSION, 4, v) && v == VIRTIO_VERSION_2);
    assert(net.read(VIRTIO_REG_DEVICE_ID, 4, v) && v == 0);

    // Attach built-in user-mode virtual gateway (10.0.2.2).
    net.attach(createNetBackend("user"));
    assert(net.read(VIRTIO_REG_DEVICE_ID, 4, v) && v == VIRTIO_DEV_NET);
    assert(net.read(VIRTIO_REG_CONFIG_BASE + 0, 1, v) && v == 0x02);
    assert(net.read(VIRTIO_REG_CONFIG_BASE + 6, 2, v) && v == VIRTIO_NET_S_LINK_UP);

    // Negotiate VERSION_1 + MAC + STATUS.
    assert(net.write(VIRTIO_REG_DEVICE_FEATURES_SEL, 4, 0));
    assert(net.read(VIRTIO_REG_DEVICE_FEATURES, 4, v) && (v & VIRTIO_NET_F_MAC) && (v & VIRTIO_NET_F_STATUS));
    assert(net.write(VIRTIO_REG_DEVICE_FEATURES_SEL, 4, 1));
    assert(net.read(VIRTIO_REG_DEVICE_FEATURES, 4, v) && (v & VIRTIO_F_VERSION_1_HI));
    assert(net.write(VIRTIO_REG_DRIVER_FEATURES_SEL, 4, 0));
    assert(net.write(VIRTIO_REG_DRIVER_FEATURES, 4, VIRTIO_NET_F_MAC | VIRTIO_NET_F_STATUS));
    assert(net.write(VIRTIO_REG_DRIVER_FEATURES_SEL, 4, 1));
    assert(net.write(VIRTIO_REG_DRIVER_FEATURES, 4, VIRTIO_F_VERSION_1_HI));

    // Set up RX queue (0) and TX queue (1).
    const u64 rxDesc = RAM + 0x1000, rxAvail = RAM + 0x2000, rxUsed = RAM + 0x3000, rxBuf = RAM + 0x4000;
    const u64 txDesc = RAM + 0x5000, txAvail = RAM + 0x6000, txUsed = RAM + 0x7000, txBuf = RAM + 0x8000;

    auto setupQueue = [&](u32 q, u64 desc, u64 avail, u64 used) {
        assert(net.write(VIRTIO_REG_QUEUE_SEL, 4, q));
        assert(net.write(VIRTIO_REG_QUEUE_NUM, 4, 8));
        assert(net.write(VIRTIO_REG_QUEUE_DESC_LOW, 4, desc & 0xffffffffu));
        assert(net.write(VIRTIO_REG_QUEUE_DESC_HIGH, 4, desc >> 32));
        assert(net.write(VIRTIO_REG_QUEUE_DRIVER_LOW, 4, avail & 0xffffffffu));
        assert(net.write(VIRTIO_REG_QUEUE_DRIVER_HIGH, 4, avail >> 32));
        assert(net.write(VIRTIO_REG_QUEUE_DEVICE_LOW, 4, used & 0xffffffffu));
        assert(net.write(VIRTIO_REG_QUEUE_DEVICE_HIGH, 4, used >> 32));
        assert(net.write(VIRTIO_REG_QUEUE_READY, 4, 1));
    };
    setupQueue(0, rxDesc, rxAvail, rxUsed);
    setupQueue(1, txDesc, txAvail, txUsed);

    // Post one RX buffer (2048 bytes).
    putDesc(mem, rxDesc, 0, rxBuf, 2048, VIRTQ_DESC_F_WRITE, 0);
    writeLe16(mem, rxAvail + 4, 0);
    writeLe16(mem, rxAvail + 2, 1);

    // Build an ARP request for 10.0.2.2 with 12-byte virtio_net_hdr_v1 prefix.
    std::vector<u8> pkt(12 + 42, 0);
    // Ethernet header
    std::memset(pkt.data() + 12, 0xff, 6);
    std::memcpy(pkt.data() + 18, net.mac.data(), 6);
    pkt[24] = 0x08; pkt[25] = 0x06;
    // ARP payload (28 bytes)
    u8 *arp = pkt.data() + 26;
    arp[1] = 1; arp[2] = 0x08; arp[3] = 0x00; arp[4] = 6; arp[5] = 4; arp[7] = 1;
    std::memcpy(arp + 8, net.mac.data(), 6);
    arp[14] = 10; arp[15] = 0; arp[16] = 2; arp[17] = 15;
    arp[24] = 10; arp[25] = 0; arp[26] = 2; arp[27] = 2;

    for (size_t i = 0; i < pkt.size(); ++i) mem.write(txBuf + i, 1, pkt[i], Access::Store);
    putDesc(mem, txDesc, 0, txBuf, static_cast<u32>(pkt.size()), 0, 0);
    writeLe16(mem, txAvail + 4, 0);
    writeLe16(mem, txAvail + 2, 1);

    // Notify TX queue -> sends ARP request and delivers ARP reply into RX queue.
    assert(net.write(VIRTIO_REG_QUEUE_NOTIFY, 4, 1));
    assert(irqHigh);
    assert(readLe16(mem, txUsed + 2) == 1);
    assert(readLe16(mem, rxUsed + 2) == 1);
    const u32 rxLen = readLe32(mem, rxUsed + 8);
    assert(rxLen >= 12 + 60);

    // Verify ARP reply from 10.0.2.2 (MAC 52:54:00:12:35:02).
    assert(mem.read(rxBuf + 12 + 12, 1, Access::Load) == 0x08);
    assert(mem.read(rxBuf + 12 + 13, 1, Access::Load) == 0x06);
    assert(mem.read(rxBuf + 12 + 21, 1, Access::Load) == 2);  // ARP reply
    assert(mem.read(rxBuf + 12 + 22, 1, Access::Load) == 0x52);
    assert(mem.read(rxBuf + 12 + 27, 1, Access::Load) == 0x02);

    assert(net.write(VIRTIO_REG_INTERRUPT_ACK, 4, 1));
    assert(!irqHigh);

    std::puts("virtio_net: PASS");
    return 0;
}
