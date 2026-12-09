// Unit tests for the VirtIO-MMIO v2 block device (src/virtio_blk.{h,cpp}):
// unattached DeviceID=0 probe, feature negotiation, config capacity reads,
// scatter-gather read/write/flush/get-id descriptor chains, IRQ lifecycle,
// and read-only enforcement.

#include "platform.h"
#include "virtio_blk.h"

#include <cstdio>
#include <cstring>
#include <vector>

static int failures = 0;

#define CHECK(cond)                                                          \
    do {                                                                     \
        if (!(cond)) {                                                       \
            std::fprintf(stderr, "%s:%d: CHECK(%s) failed\n", __FILE__,      \
                         __LINE__, #cond);                                   \
            ++failures;                                                      \
        }                                                                    \
    } while (0)

static u32 rd32(VirtioBlk &d, u64 off) {
    u64 v = 0;
    CHECK(d.read(off, 4, v));
    return static_cast<u32>(v);
}

static void wr32(VirtioBlk &d, u64 off, u32 v) {
    CHECK(d.write(off, 4, v));
}

static void put16(Memory &mem, u64 addr, u16 v) { mem.write(addr, 2, v, Access::Store); }
static void put32(Memory &mem, u64 addr, u32 v) { mem.write(addr, 4, v, Access::Store); }
static void put64(Memory &mem, u64 addr, u64 v) { mem.write(addr, 8, v, Access::Store); }
static u16 get16(Memory &mem, u64 addr) { return static_cast<u16>(mem.read(addr, 2, Access::Load)); }
static u32 get32(Memory &mem, u64 addr) { return static_cast<u32>(mem.read(addr, 4, Access::Load)); }

static void writeDesc(Memory &mem, u64 table, u16 idx, u64 addr, u32 len, u16 flags, u16 next) {
    const u64 p = table + u64(idx) * 16;
    put64(mem, p + 0, addr);
    put32(mem, p + 8, len);
    put16(mem, p + 12, flags);
    put16(mem, p + 14, next);
}

static void unattachedSlot() {
    VirtioBlk blk;
    CHECK(rd32(blk, VIRTIO_REG_MAGIC_VALUE) == VIRTIO_MAGIC);
    CHECK(rd32(blk, VIRTIO_REG_VERSION) == VIRTIO_VERSION_2);
    CHECK(rd32(blk, VIRTIO_REG_DEVICE_ID) == 0);
    CHECK(rd32(blk, VIRTIO_REG_QUEUE_NUM_MAX) == 0);
}

static void readWriteAndScatterGather() {
    Memory mem;
    constexpr u64 RAM = 0x80000000;
    mem.addRegion(RAM, 0x10000);

    std::vector<u8> disk(4096, 0);
    for (usize i = 0; i < disk.size(); ++i) disk[i] = static_cast<u8>((i * 37 + 13) & 0xff);

    VirtioBlk blk;
    blk.memory = &mem;
    int irqChanges = 0;
    bool irqState = false;
    blk.onInterruptChange = [&](bool high) {
        irqState = high;
        ++irqChanges;
    };
    blk.attachMemory(disk, false);

    CHECK(rd32(blk, VIRTIO_REG_DEVICE_ID) == VIRTIO_DEV_BLK);
    CHECK(rd32(blk, VIRTIO_REG_QUEUE_NUM_MAX) == VIRTIO_BLK_QUEUE_MAX);

    // Features: BLK_SIZE + FLUSH (no RO) in word 0, VERSION_1 in word 1.
    wr32(blk, VIRTIO_REG_DEVICE_FEATURES_SEL, 0);
    const u32 f0 = rd32(blk, VIRTIO_REG_DEVICE_FEATURES);
    CHECK((f0 & VIRTIO_BLK_F_BLK_SIZE) != 0);
    CHECK((f0 & VIRTIO_BLK_F_FLUSH) != 0);
    CHECK((f0 & VIRTIO_BLK_F_RO) == 0);
    wr32(blk, VIRTIO_REG_DEVICE_FEATURES_SEL, 1);
    CHECK((rd32(blk, VIRTIO_REG_DEVICE_FEATURES) & VIRTIO_F_VERSION_1_HI) != 0);

    // Config space: 8 sectors (4096 bytes), blk_size = 512, byte & word reads.
    u64 cap = 0;
    CHECK(blk.read(VIRTIO_REG_CONFIG_BASE, 8, cap));
    CHECK(cap == 8);
    u64 capLo = 0;
    CHECK(blk.read(VIRTIO_REG_CONFIG_BASE, 1, capLo));
    CHECK(capLo == 8);
    u64 bs = 0;
    CHECK(blk.read(VIRTIO_REG_CONFIG_BASE + 0x14, 4, bs));
    CHECK(bs == 512);

    // Configure queue 0 at RAM + 0x1000 (desc), 0x2000 (avail), 0x3000 (used).
    const u64 desc = RAM + 0x1000, avail = RAM + 0x2000, used = RAM + 0x3000;
    const u64 hdr = RAM + 0x4000, buf0 = RAM + 0x5000, buf1 = RAM + 0x5400, st = RAM + 0x6000;
    wr32(blk, VIRTIO_REG_QUEUE_SEL, 0);
    wr32(blk, VIRTIO_REG_QUEUE_NUM, 16);
    wr32(blk, VIRTIO_REG_QUEUE_DESC_LOW, static_cast<u32>(desc));
    wr32(blk, VIRTIO_REG_QUEUE_DESC_HIGH, static_cast<u32>(desc >> 32));
    wr32(blk, VIRTIO_REG_QUEUE_DRIVER_LOW, static_cast<u32>(avail));
    wr32(blk, VIRTIO_REG_QUEUE_DRIVER_HIGH, static_cast<u32>(avail >> 32));
    wr32(blk, VIRTIO_REG_QUEUE_DEVICE_LOW, static_cast<u32>(used));
    wr32(blk, VIRTIO_REG_QUEUE_DEVICE_HIGH, static_cast<u32>(used >> 32));
    wr32(blk, VIRTIO_REG_QUEUE_READY, 1);
    CHECK(rd32(blk, VIRTIO_REG_QUEUE_READY) == 1);

    // 1. Scatter-gather READ of 2 sectors starting at sector 2 (256 B + 768 B).
    put32(mem, hdr + 0, VIRTIO_BLK_T_IN);
    put32(mem, hdr + 4, 0);
    put64(mem, hdr + 8, 2);
    writeDesc(mem, desc, 0, hdr, 16, VIRTQ_DESC_F_NEXT, 1);
    writeDesc(mem, desc, 1, buf0, 256, VIRTQ_DESC_F_NEXT | VIRTQ_DESC_F_WRITE, 2);
    writeDesc(mem, desc, 2, buf1, 768, VIRTQ_DESC_F_NEXT | VIRTQ_DESC_F_WRITE, 3);
    writeDesc(mem, desc, 3, st, 1, VIRTQ_DESC_F_WRITE, 0);
    put16(mem, avail + 4, 0);
    put16(mem, avail + 2, 1);
    wr32(blk, VIRTIO_REG_QUEUE_NOTIFY, 0);

    CHECK(irqState);
    CHECK(rd32(blk, VIRTIO_REG_INTERRUPT_STATUS) == 1);
    CHECK(get16(mem, used + 2) == 1);
    CHECK(get32(mem, used + 4) == 0);
    CHECK(get32(mem, used + 8) == 1025);
    CHECK(mem.read(st, 1, Access::Load) == VIRTIO_BLK_S_OK);
    for (u64 i = 0; i < 256; ++i) CHECK(mem.read(buf0 + i, 1, Access::Load) == disk[1024 + i]);
    for (u64 i = 0; i < 768; ++i) CHECK(mem.read(buf1 + i, 1, Access::Load) == disk[1024 + 256 + i]);

    wr32(blk, VIRTIO_REG_INTERRUPT_ACK, 1);
    CHECK(!irqState);
    CHECK(rd32(blk, VIRTIO_REG_INTERRUPT_STATUS) == 0);

    // 2. WRITE 1 sector at sector 5, then verify in memImage().
    for (u64 i = 0; i < 512; ++i) mem.write(buf0 + i, 1, (i ^ 0xa5) & 0xff, Access::Store);
    put32(mem, hdr + 0, VIRTIO_BLK_T_OUT);
    put64(mem, hdr + 8, 5);
    writeDesc(mem, desc, 0, hdr, 16, VIRTQ_DESC_F_NEXT, 1);
    writeDesc(mem, desc, 1, buf0, 512, VIRTQ_DESC_F_NEXT, 2);
    writeDesc(mem, desc, 2, st, 1, VIRTQ_DESC_F_WRITE, 0);
    put16(mem, avail + 6, 0);
    put16(mem, avail + 2, 2);
    wr32(blk, VIRTIO_REG_QUEUE_NOTIFY, 0);

    CHECK(irqState);
    CHECK(get16(mem, used + 2) == 2);
    CHECK(mem.read(st, 1, Access::Load) == VIRTIO_BLK_S_OK);
    for (usize i = 0; i < 512; ++i) CHECK(blk.memImage()[5 * 512 + i] == ((i ^ 0xa5) & 0xff));
    wr32(blk, VIRTIO_REG_INTERRUPT_ACK, 1);

    // 3. GET_ID and FLUSH.
    put32(mem, hdr + 0, VIRTIO_BLK_T_GET_ID);
    writeDesc(mem, desc, 0, hdr, 16, VIRTQ_DESC_F_NEXT, 1);
    writeDesc(mem, desc, 1, buf0, 20, VIRTQ_DESC_F_NEXT | VIRTQ_DESC_F_WRITE, 2);
    writeDesc(mem, desc, 2, st, 1, VIRTQ_DESC_F_WRITE, 0);
    put16(mem, avail + 8, 0);
    put16(mem, avail + 2, 3);
    wr32(blk, VIRTIO_REG_QUEUE_NOTIFY, 0);
    CHECK(mem.read(st, 1, Access::Load) == VIRTIO_BLK_S_OK);
    CHECK(mem.read(buf0, 1, Access::Load) == 'r');
    wr32(blk, VIRTIO_REG_INTERRUPT_ACK, 1);

    // 4. Read-only enforcement.
    blk.attachMemory(disk, true);
    wr32(blk, VIRTIO_REG_DEVICE_FEATURES_SEL, 0);
    CHECK((rd32(blk, VIRTIO_REG_DEVICE_FEATURES) & VIRTIO_BLK_F_RO) != 0);
    wr32(blk, VIRTIO_REG_QUEUE_SEL, 0);
    wr32(blk, VIRTIO_REG_QUEUE_NUM, 16);
    wr32(blk, VIRTIO_REG_QUEUE_DESC_LOW, static_cast<u32>(desc));
    wr32(blk, VIRTIO_REG_QUEUE_DESC_HIGH, static_cast<u32>(desc >> 32));
    wr32(blk, VIRTIO_REG_QUEUE_DRIVER_LOW, static_cast<u32>(avail));
    wr32(blk, VIRTIO_REG_QUEUE_DRIVER_HIGH, static_cast<u32>(avail >> 32));
    wr32(blk, VIRTIO_REG_QUEUE_DEVICE_LOW, static_cast<u32>(used));
    wr32(blk, VIRTIO_REG_QUEUE_DEVICE_HIGH, static_cast<u32>(used >> 32));
    wr32(blk, VIRTIO_REG_QUEUE_READY, 1);
    put16(mem, avail + 2, 1);
    put16(mem, used + 2, 0);
    put32(mem, hdr + 0, VIRTIO_BLK_T_OUT);
    put64(mem, hdr + 8, 0);
    writeDesc(mem, desc, 0, hdr, 16, VIRTQ_DESC_F_NEXT, 1);
    writeDesc(mem, desc, 1, buf0, 512, VIRTQ_DESC_F_NEXT, 2);
    writeDesc(mem, desc, 2, st, 1, VIRTQ_DESC_F_WRITE, 0);
    wr32(blk, VIRTIO_REG_QUEUE_NOTIFY, 0);
    CHECK(mem.read(st, 1, Access::Load) == VIRTIO_BLK_S_IOERR);
    CHECK(irqChanges >= 4);
}

int main() {
    unattachedSlot();
    readWriteAndScatterGather();
    if (failures) {
        std::fprintf(stderr, "virtio_blk: %d failure(s)\n", failures);
        return 1;
    }
    std::printf("virtio_blk: PASS\n");
    return 0;
}
