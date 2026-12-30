use super::*;
use crate::bus::Access;

const VIRTIO_BASE: u64 = 0x1000_1000;
const RAM_BASE: u64 = 0x8000_0000;

fn setup_bus_with_disk(disk: Vec<u8>) -> Bus {
    let mut bus = Bus::new();
    bus.add_ram(RAM_BASE, 0x1_0000);
    bus.attach_with_irq(VIRTIO_BASE, 0x1000, 1, Box::new(VirtioBlk::new(disk)));
    bus
}

fn write_desc(bus: &mut Bus, desc_base: u64, idx: u64, addr: u64, len: u32, flags: u16, next: u16) {
    let off = desc_base + idx * 16;
    bus.write(off, 8, addr, Access::Store).unwrap();
    bus.write(off + 8, 4, len as u64, Access::Store).unwrap();
    bus.write(off + 12, 2, flags as u64, Access::Store).unwrap();
    bus.write(off + 14, 2, next as u64, Access::Store).unwrap();
}

#[test]
fn identification_config_and_status_reset() {
    let disk = vec![0u8; 4096]; // 8 sectors
    let mut bus = setup_bus_with_disk(disk);

    assert_eq!(
        bus.read(VIRTIO_BASE + VIRTIO_MMIO_MAGIC_VALUE, 4, Access::Load)
            .unwrap(),
        VIRTIO_MAGIC as u64
    );
    assert_eq!(
        bus.read(VIRTIO_BASE + VIRTIO_MMIO_VERSION, 4, Access::Load)
            .unwrap(),
        VIRTIO_VERSION_MODERN as u64
    );
    assert_eq!(
        bus.read(VIRTIO_BASE + VIRTIO_MMIO_DEVICE_ID, 4, Access::Load)
            .unwrap(),
        VIRTIO_DEVICE_ID_BLK as u64
    );
    assert_eq!(
        bus.read(VIRTIO_BASE + VIRTIO_MMIO_VENDOR_ID, 4, Access::Load)
            .unwrap(),
        VIRTIO_VENDOR_ID_QEMU as u64
    );
    assert_eq!(
        bus.read(VIRTIO_BASE + VIRTIO_MMIO_CONFIG, 8, Access::Load)
            .unwrap(),
        8
    );

    // Status round-trip and reset on writing 0.
    let status = (VIRTIO_CONFIG_S_ACKNOWLEDGE | VIRTIO_CONFIG_S_DRIVER) as u64;
    bus.write(VIRTIO_BASE + VIRTIO_MMIO_STATUS, 4, status, Access::Store)
        .unwrap();
    assert_eq!(
        bus.read(VIRTIO_BASE + VIRTIO_MMIO_STATUS, 4, Access::Load)
            .unwrap(),
        status
    );
    bus.write(VIRTIO_BASE + VIRTIO_MMIO_QUEUE_READY, 4, 1, Access::Store)
        .unwrap();
    bus.write(VIRTIO_BASE + VIRTIO_MMIO_STATUS, 4, 0, Access::Store)
        .unwrap();
    assert_eq!(
        bus.read(VIRTIO_BASE + VIRTIO_MMIO_STATUS, 4, Access::Load)
            .unwrap(),
        0
    );
    assert_eq!(
        bus.read(VIRTIO_BASE + VIRTIO_MMIO_QUEUE_READY, 4, Access::Load)
            .unwrap(),
        0
    );
}

#[test]
fn block_read_write_flush_and_ioerr_over_dma() {
    let mut disk = vec![0u8; 4096];
    // Populate sector 2 (byte offset 1024) with a known pattern.
    for i in 0..1024usize {
        disk[1024 + i] = (i & 0xff) as u8;
    }
    let mut bus = setup_bus_with_disk(disk);

    let desc_base = RAM_BASE + 0x1000;
    let avail_base = RAM_BASE + 0x2000;
    let used_base = RAM_BASE + 0x3000;
    let req_addr = RAM_BASE + 0x4000;
    let data_addr = RAM_BASE + 0x5000;
    let status_addr = RAM_BASE + 0x6000;

    // Configure queue 0 with size 8.
    bus.write(VIRTIO_BASE + VIRTIO_MMIO_QUEUE_SEL, 4, 0, Access::Store)
        .unwrap();
    bus.write(VIRTIO_BASE + VIRTIO_MMIO_QUEUE_NUM, 4, 8, Access::Store)
        .unwrap();
    bus.write(
        VIRTIO_BASE + VIRTIO_MMIO_QUEUE_DESC_LOW,
        4,
        desc_base & 0xffff_ffff,
        Access::Store,
    )
    .unwrap();
    bus.write(
        VIRTIO_BASE + VIRTIO_MMIO_QUEUE_DESC_HIGH,
        4,
        desc_base >> 32,
        Access::Store,
    )
    .unwrap();
    bus.write(
        VIRTIO_BASE + VIRTIO_MMIO_QUEUE_DRIVER_LOW,
        4,
        avail_base & 0xffff_ffff,
        Access::Store,
    )
    .unwrap();
    bus.write(
        VIRTIO_BASE + VIRTIO_MMIO_QUEUE_DRIVER_HIGH,
        4,
        avail_base >> 32,
        Access::Store,
    )
    .unwrap();
    bus.write(
        VIRTIO_BASE + VIRTIO_MMIO_QUEUE_DEVICE_LOW,
        4,
        used_base & 0xffff_ffff,
        Access::Store,
    )
    .unwrap();
    bus.write(
        VIRTIO_BASE + VIRTIO_MMIO_QUEUE_DEVICE_HIGH,
        4,
        used_base >> 32,
        Access::Store,
    )
    .unwrap();
    bus.write(VIRTIO_BASE + VIRTIO_MMIO_QUEUE_READY, 4, 1, Access::Store)
        .unwrap();
    bus.write(
        VIRTIO_BASE + VIRTIO_MMIO_STATUS,
        4,
        (VIRTIO_CONFIG_S_ACKNOWLEDGE
            | VIRTIO_CONFIG_S_DRIVER
            | VIRTIO_CONFIG_S_FEATURES_OK
            | VIRTIO_CONFIG_S_DRIVER_OK) as u64,
        Access::Store,
    )
    .unwrap();

    // 1. Read 1024 bytes starting at sector 2.
    bus.write(req_addr, 4, VIRTIO_BLK_T_IN as u64, Access::Store)
        .unwrap();
    bus.write(req_addr + 8, 8, 2, Access::Store).unwrap();
    bus.write(status_addr, 1, 0xff, Access::Store).unwrap();
    write_desc(&mut bus, desc_base, 0, req_addr, 16, VRING_DESC_F_NEXT, 1);
    write_desc(
        &mut bus,
        desc_base,
        1,
        data_addr,
        1024,
        VRING_DESC_F_NEXT | VRING_DESC_F_WRITE,
        2,
    );
    write_desc(
        &mut bus,
        desc_base,
        2,
        status_addr,
        1,
        VRING_DESC_F_WRITE,
        0,
    );
    bus.write(avail_base + 4, 2, 0, Access::Store).unwrap();
    bus.write(avail_base + 2, 2, 1, Access::Store).unwrap();
    bus.write(VIRTIO_BASE + VIRTIO_MMIO_QUEUE_NOTIFY, 4, 0, Access::Store)
        .unwrap();

    assert_eq!(
        bus.read(status_addr, 1, Access::Load).unwrap(),
        VIRTIO_BLK_S_OK as u64
    );
    assert_eq!(bus.read(used_base + 2, 2, Access::Load).unwrap(), 1);
    assert_eq!(bus.read(used_base + 4, 4, Access::Load).unwrap(), 0);
    assert_eq!(bus.read(used_base + 8, 4, Access::Load).unwrap(), 1025);
    assert_eq!(bus.read(data_addr + 0x5a, 1, Access::Load).unwrap(), 0x5a);
    assert_eq!(
        bus.read(VIRTIO_BASE + VIRTIO_MMIO_INTERRUPT_STATUS, 4, Access::Load)
            .unwrap(),
        VIRTIO_MMIO_INT_VRING as u64
    );
    assert!(bus.virtio().unwrap().irq_pending());

    // Ack clears interrupt status and IRQ line.
    bus.write(
        VIRTIO_BASE + VIRTIO_MMIO_INTERRUPT_ACK,
        4,
        VIRTIO_MMIO_INT_VRING as u64,
        Access::Store,
    )
    .unwrap();
    assert!(!bus.virtio().unwrap().irq_pending());

    // 2. Write modified data to sector 0.
    bus.write(data_addr, 8, 0xdead_beef_cafe_babe, Access::Store)
        .unwrap();
    bus.write(req_addr, 4, VIRTIO_BLK_T_OUT as u64, Access::Store)
        .unwrap();
    bus.write(req_addr + 8, 8, 0, Access::Store).unwrap();
    bus.write(status_addr, 1, 0xff, Access::Store).unwrap();
    write_desc(&mut bus, desc_base, 1, data_addr, 512, VRING_DESC_F_NEXT, 2);
    bus.write(avail_base + 6, 2, 0, Access::Store).unwrap();
    bus.write(avail_base + 2, 2, 2, Access::Store).unwrap();
    bus.write(VIRTIO_BASE + VIRTIO_MMIO_QUEUE_NOTIFY, 4, 0, Access::Store)
        .unwrap();

    assert_eq!(
        bus.read(status_addr, 1, Access::Load).unwrap(),
        VIRTIO_BLK_S_OK as u64
    );
    assert_eq!(bus.read(used_base + 2, 2, Access::Load).unwrap(), 2);
    assert_eq!(
        u64::from_le_bytes(bus.virtio().unwrap().disk()[0..8].try_into().unwrap()),
        0xdead_beef_cafe_babe
    );

    // 3. Out-of-bounds sector returns IOERR.
    bus.write(req_addr, 4, VIRTIO_BLK_T_IN as u64, Access::Store)
        .unwrap();
    bus.write(req_addr + 8, 8, 100, Access::Store).unwrap();
    bus.write(status_addr, 1, 0xff, Access::Store).unwrap();
    write_desc(
        &mut bus,
        desc_base,
        1,
        data_addr,
        512,
        VRING_DESC_F_NEXT | VRING_DESC_F_WRITE,
        2,
    );
    bus.write(avail_base + 8, 2, 0, Access::Store).unwrap();
    bus.write(avail_base + 2, 2, 3, Access::Store).unwrap();
    bus.write(VIRTIO_BASE + VIRTIO_MMIO_QUEUE_NOTIFY, 4, 0, Access::Store)
        .unwrap();
    assert_eq!(
        bus.read(status_addr, 1, Access::Load).unwrap(),
        VIRTIO_BLK_S_IOERR as u64
    );
}
