use std::any::Any;

use crate::bus::{Bus, BusError, Device};

// VirtIO MMIO v2 register offsets (VirtIO 1.1+ spec, section 4.2.2)
pub const VIRTIO_MMIO_MAGIC_VALUE: u64 = 0x000;
pub const VIRTIO_MMIO_VERSION: u64 = 0x004;
pub const VIRTIO_MMIO_DEVICE_ID: u64 = 0x008;
pub const VIRTIO_MMIO_VENDOR_ID: u64 = 0x00c;
pub const VIRTIO_MMIO_DEVICE_FEATURES: u64 = 0x010;
pub const VIRTIO_MMIO_DEVICE_FEATURES_SEL: u64 = 0x014;
pub const VIRTIO_MMIO_DRIVER_FEATURES: u64 = 0x020;
pub const VIRTIO_MMIO_DRIVER_FEATURES_SEL: u64 = 0x024;
pub const VIRTIO_MMIO_QUEUE_SEL: u64 = 0x030;
pub const VIRTIO_MMIO_QUEUE_NUM_MAX: u64 = 0x034;
pub const VIRTIO_MMIO_QUEUE_NUM: u64 = 0x038;
pub const VIRTIO_MMIO_QUEUE_READY: u64 = 0x044;
pub const VIRTIO_MMIO_QUEUE_NOTIFY: u64 = 0x050;
pub const VIRTIO_MMIO_INTERRUPT_STATUS: u64 = 0x060;
pub const VIRTIO_MMIO_INTERRUPT_ACK: u64 = 0x064;
pub const VIRTIO_MMIO_STATUS: u64 = 0x070;
pub const VIRTIO_MMIO_QUEUE_DESC_LOW: u64 = 0x080;
pub const VIRTIO_MMIO_QUEUE_DESC_HIGH: u64 = 0x084;
pub const VIRTIO_MMIO_QUEUE_DRIVER_LOW: u64 = 0x090;
pub const VIRTIO_MMIO_QUEUE_DRIVER_HIGH: u64 = 0x094;
pub const VIRTIO_MMIO_QUEUE_DEVICE_LOW: u64 = 0x0a0;
pub const VIRTIO_MMIO_QUEUE_DEVICE_HIGH: u64 = 0x0a4;
pub const VIRTIO_MMIO_CONFIG_GENERATION: u64 = 0x0fc;
pub const VIRTIO_MMIO_CONFIG: u64 = 0x100;

pub const VIRTIO_MAGIC: u32 = 0x7472_6976; // "virt"
pub const VIRTIO_VERSION_MODERN: u32 = 2;
pub const VIRTIO_DEVICE_ID_BLK: u32 = 2;
// QEMU's vendor ID ("QEMU"), which xv6-riscv explicitly probes in virtio_disk_init.
pub const VIRTIO_VENDOR_ID_QEMU: u32 = 0x554d_4551;

pub const VIRTIO_QUEUE_NUM_MAX: u32 = 128;

// Interrupt status flags
pub const VIRTIO_MMIO_INT_VRING: u32 = 1 << 0;

// Device status bits
pub const VIRTIO_CONFIG_S_ACKNOWLEDGE: u32 = 1;
pub const VIRTIO_CONFIG_S_DRIVER: u32 = 2;
pub const VIRTIO_CONFIG_S_DRIVER_OK: u32 = 4;
pub const VIRTIO_CONFIG_S_FEATURES_OK: u32 = 8;

// Virtqueue descriptor flags
pub const VRING_DESC_F_NEXT: u16 = 1;
pub const VRING_DESC_F_WRITE: u16 = 2;

// VirtIO block request types and status codes
pub const VIRTIO_BLK_T_IN: u32 = 0;
pub const VIRTIO_BLK_T_OUT: u32 = 1;
pub const VIRTIO_BLK_T_FLUSH: u32 = 4;

pub const VIRTIO_BLK_S_OK: u8 = 0;
pub const VIRTIO_BLK_S_IOERR: u8 = 1;
pub const VIRTIO_BLK_S_UNSUPP: u8 = 2;

pub const SECTOR_SIZE: u64 = 512;

#[derive(Debug, Clone, Copy)]
struct Desc {
    addr: u64,
    len: u32,
    flags: u16,
    next: u16,
}

/// Minimal VirtIO 1.1+ MMIO block device (`virtio-blk`) with a single virtqueue
/// backed by an in-memory disk image.
#[derive(Debug, Clone)]
pub struct VirtioBlk {
    disk: Vec<u8>,
    device_features_sel: u32,
    driver_features_sel: u32,
    driver_features: u64,
    queue_sel: u32,
    queue_num: u32,
    queue_ready: u32,
    queue_desc: u64,
    queue_driver: u64,
    queue_device: u64,
    last_avail_idx: u16,
    used_idx: u16,
    interrupt_status: u32,
    status: u32,
    notify_pending: bool,
}

impl VirtioBlk {
    pub fn new(disk: Vec<u8>) -> Self {
        Self {
            disk,
            device_features_sel: 0,
            driver_features_sel: 0,
            driver_features: 0,
            queue_sel: 0,
            queue_num: 0,
            queue_ready: 0,
            queue_desc: 0,
            queue_driver: 0,
            queue_device: 0,
            last_avail_idx: 0,
            used_idx: 0,
            interrupt_status: 0,
            status: 0,
            notify_pending: false,
        }
    }

    pub fn disk(&self) -> &[u8] {
        &self.disk
    }

    pub fn capacity_sectors(&self) -> u64 {
        (self.disk.len() as u64) / SECTOR_SIZE
    }

    pub(crate) fn take_notify(&mut self) -> bool {
        let was_pending = self.notify_pending;
        self.notify_pending = false;
        was_pending
    }

    fn reset_state(&mut self) {
        self.device_features_sel = 0;
        self.driver_features_sel = 0;
        self.driver_features = 0;
        self.queue_sel = 0;
        self.queue_num = 0;
        self.queue_ready = 0;
        self.queue_desc = 0;
        self.queue_driver = 0;
        self.queue_device = 0;
        self.last_avail_idx = 0;
        self.used_idx = 0;
        self.interrupt_status = 0;
        self.status = 0;
        self.notify_pending = false;
    }

    fn read_u16_dma(bus: &Bus, addr: u64) -> Result<u16, BusError> {
        let mut buf = [0u8; 2];
        bus.dma_read_bytes(addr, &mut buf)?;
        Ok(u16::from_le_bytes(buf))
    }

    fn write_u16_dma(bus: &mut Bus, addr: u64, val: u16) -> Result<(), BusError> {
        bus.dma_write_bytes(addr, &val.to_le_bytes())
    }

    fn write_u32_dma(bus: &mut Bus, addr: u64, val: u32) -> Result<(), BusError> {
        bus.dma_write_bytes(addr, &val.to_le_bytes())
    }

    fn read_desc(&self, bus: &Bus, idx: u16) -> Result<Desc, BusError> {
        if (idx as u32) >= self.queue_num {
            return Err(BusError);
        }
        let mut raw = [0u8; 16];
        bus.dma_read_bytes(self.queue_desc + (idx as u64) * 16, &mut raw)?;
        Ok(Desc {
            addr: u64::from_le_bytes(raw[0..8].try_into().unwrap()),
            len: u32::from_le_bytes(raw[8..12].try_into().unwrap()),
            flags: u16::from_le_bytes(raw[12..14].try_into().unwrap()),
            next: u16::from_le_bytes(raw[14..16].try_into().unwrap()),
        })
    }

    fn handle_chain(&mut self, bus: &mut Bus, head_idx: u16) -> Result<u32, BusError> {
        let mut chain = Vec::with_capacity(4);
        let mut idx = head_idx;
        for _ in 0..self.queue_num {
            let desc = self.read_desc(bus, idx)?;
            let has_next = (desc.flags & VRING_DESC_F_NEXT) != 0;
            let next = desc.next;
            chain.push(desc);
            if !has_next {
                break;
            }
            idx = next;
        }

        if chain.len() < 2 {
            return Ok(0);
        }

        let hdr_desc = chain[0];
        let status_desc = *chain.last().unwrap();
        if hdr_desc.len < 16 || status_desc.len < 1 || (status_desc.flags & VRING_DESC_F_WRITE) == 0
        {
            return Ok(0);
        }

        let mut hdr = [0u8; 16];
        bus.dma_read_bytes(hdr_desc.addr, &mut hdr)?;
        let req_type = u32::from_le_bytes(hdr[0..4].try_into().unwrap());
        let sector = u64::from_le_bytes(hdr[8..16].try_into().unwrap());

        let data_descs = &chain[1..chain.len() - 1];
        let mut bytes_written = 0u32;
        let status = match req_type {
            VIRTIO_BLK_T_IN => {
                let mut status = VIRTIO_BLK_S_OK;
                let Some(mut disk_off) = sector.checked_mul(SECTOR_SIZE) else {
                    bus.dma_write_bytes(status_desc.addr, &[VIRTIO_BLK_S_IOERR])?;
                    return Ok(1);
                };
                for d in data_descs {
                    let len = d.len as usize;
                    let end = (disk_off as usize).checked_add(len);
                    if (d.flags & VRING_DESC_F_WRITE) == 0
                        || end.is_none_or(|e| e > self.disk.len())
                    {
                        status = VIRTIO_BLK_S_IOERR;
                        break;
                    }
                    let start = disk_off as usize;
                    bus.dma_write_bytes(d.addr, &self.disk[start..start + len])?;
                    disk_off += d.len as u64;
                    bytes_written = bytes_written.saturating_add(d.len);
                }
                status
            }
            VIRTIO_BLK_T_OUT => {
                let mut status = VIRTIO_BLK_S_OK;
                let Some(mut disk_off) = sector.checked_mul(SECTOR_SIZE) else {
                    bus.dma_write_bytes(status_desc.addr, &[VIRTIO_BLK_S_IOERR])?;
                    return Ok(1);
                };
                for d in data_descs {
                    let len = d.len as usize;
                    let end = (disk_off as usize).checked_add(len);
                    if (d.flags & VRING_DESC_F_WRITE) != 0
                        || end.is_none_or(|e| e > self.disk.len())
                    {
                        status = VIRTIO_BLK_S_IOERR;
                        break;
                    }
                    let start = disk_off as usize;
                    bus.dma_read_bytes(d.addr, &mut self.disk[start..start + len])?;
                    disk_off += d.len as u64;
                }
                status
            }
            VIRTIO_BLK_T_FLUSH => VIRTIO_BLK_S_OK,
            _ => VIRTIO_BLK_S_UNSUPP,
        };

        bus.dma_write_bytes(status_desc.addr, &[status])?;
        Ok(bytes_written.saturating_add(1))
    }

    /// Drain all newly submitted requests from virtqueue 0, performing DMA
    /// directly against guest RAM and updating the used ring + interrupt state.
    pub fn process_queue(&mut self, bus: &mut Bus) {
        if self.queue_ready == 0 || self.queue_num == 0 || self.queue_num > VIRTIO_QUEUE_NUM_MAX {
            return;
        }
        let Ok(avail_idx) = Self::read_u16_dma(bus, self.queue_driver + 2) else {
            return;
        };

        let qnum = self.queue_num as u64;
        let mut processed = false;
        while self.last_avail_idx != avail_idx {
            let ring_slot = (self.last_avail_idx as u64) % qnum;
            let Ok(head_idx) = Self::read_u16_dma(bus, self.queue_driver + 4 + ring_slot * 2)
            else {
                break;
            };
            let bytes_written = self.handle_chain(bus, head_idx).unwrap_or(0);

            let used_slot = (self.used_idx as u64) % qnum;
            let elem_addr = self.queue_device + 4 + used_slot * 8;
            let _ = Self::write_u32_dma(bus, elem_addr, head_idx as u32);
            let _ = Self::write_u32_dma(bus, elem_addr + 4, bytes_written);

            self.used_idx = self.used_idx.wrapping_add(1);
            self.last_avail_idx = self.last_avail_idx.wrapping_add(1);
            processed = true;
        }

        if processed {
            let _ = Self::write_u16_dma(bus, self.queue_device + 2, self.used_idx);
            self.interrupt_status |= VIRTIO_MMIO_INT_VRING;
        }
    }

    fn read_config(&self, offset: u64, len: u64) -> u64 {
        let cap = self.capacity_sectors().to_le_bytes();
        let mut val = 0u64;
        for i in 0..len {
            let byte = cap.get((offset + i) as usize).copied().unwrap_or(0);
            val |= (byte as u64) << (8 * i);
        }
        val
    }
}

impl Device for VirtioBlk {
    fn read(&mut self, offset: u64, len: u64) -> Result<u64, BusError> {
        if len == 0 || len > 8 {
            return Err(BusError);
        }
        if offset >= VIRTIO_MMIO_CONFIG {
            return Ok(self.read_config(offset - VIRTIO_MMIO_CONFIG, len));
        }
        if len != 4 || (offset & 3) != 0 {
            return Err(BusError);
        }
        let val = match offset {
            VIRTIO_MMIO_MAGIC_VALUE => VIRTIO_MAGIC,
            VIRTIO_MMIO_VERSION => VIRTIO_VERSION_MODERN,
            VIRTIO_MMIO_DEVICE_ID => VIRTIO_DEVICE_ID_BLK,
            VIRTIO_MMIO_VENDOR_ID => VIRTIO_VENDOR_ID_QEMU,
            VIRTIO_MMIO_DEVICE_FEATURES => match self.device_features_sel {
                // Bit 32 = VIRTIO_F_VERSION_1 (required for modern MMIO v2 devices).
                1 => 1,
                _ => 0,
            },
            VIRTIO_MMIO_QUEUE_NUM_MAX => {
                if self.queue_sel == 0 {
                    VIRTIO_QUEUE_NUM_MAX
                } else {
                    0
                }
            }
            VIRTIO_MMIO_QUEUE_READY => {
                if self.queue_sel == 0 {
                    self.queue_ready
                } else {
                    0
                }
            }
            VIRTIO_MMIO_INTERRUPT_STATUS => self.interrupt_status,
            VIRTIO_MMIO_STATUS => self.status,
            VIRTIO_MMIO_CONFIG_GENERATION => 0,
            _ => 0,
        };
        Ok(val as u64)
    }

    fn write(&mut self, offset: u64, len: u64, value: u64) -> Result<(), BusError> {
        if len != 4 || (offset & 3) != 0 {
            return Err(BusError);
        }
        let val = value as u32;
        match offset {
            VIRTIO_MMIO_DEVICE_FEATURES_SEL => self.device_features_sel = val,
            VIRTIO_MMIO_DRIVER_FEATURES => match self.driver_features_sel {
                0 => {
                    self.driver_features =
                        (self.driver_features & 0xffff_ffff_0000_0000) | (val as u64);
                }
                1 => {
                    self.driver_features =
                        (self.driver_features & 0x0000_0000_ffff_ffff) | ((val as u64) << 32);
                }
                _ => {}
            },
            VIRTIO_MMIO_DRIVER_FEATURES_SEL => self.driver_features_sel = val,
            VIRTIO_MMIO_QUEUE_SEL => self.queue_sel = val,
            VIRTIO_MMIO_QUEUE_NUM if self.queue_sel == 0 => self.queue_num = val,
            VIRTIO_MMIO_QUEUE_READY if self.queue_sel == 0 => self.queue_ready = val & 1,
            VIRTIO_MMIO_QUEUE_NOTIFY => {
                if val == 0 {
                    self.notify_pending = true;
                }
            }
            VIRTIO_MMIO_INTERRUPT_ACK => self.interrupt_status &= !val,
            VIRTIO_MMIO_STATUS => {
                if val == 0 {
                    self.reset_state();
                } else {
                    self.status = val;
                }
            }
            VIRTIO_MMIO_QUEUE_DESC_LOW if self.queue_sel == 0 => {
                self.queue_desc = (self.queue_desc & 0xffff_ffff_0000_0000) | (val as u64);
            }
            VIRTIO_MMIO_QUEUE_DESC_HIGH if self.queue_sel == 0 => {
                self.queue_desc = (self.queue_desc & 0x0000_0000_ffff_ffff) | ((val as u64) << 32);
            }
            VIRTIO_MMIO_QUEUE_DRIVER_LOW if self.queue_sel == 0 => {
                self.queue_driver = (self.queue_driver & 0xffff_ffff_0000_0000) | (val as u64);
            }
            VIRTIO_MMIO_QUEUE_DRIVER_HIGH if self.queue_sel == 0 => {
                self.queue_driver =
                    (self.queue_driver & 0x0000_0000_ffff_ffff) | ((val as u64) << 32);
            }
            VIRTIO_MMIO_QUEUE_DEVICE_LOW if self.queue_sel == 0 => {
                self.queue_device = (self.queue_device & 0xffff_ffff_0000_0000) | (val as u64);
            }
            VIRTIO_MMIO_QUEUE_DEVICE_HIGH if self.queue_sel == 0 => {
                self.queue_device =
                    (self.queue_device & 0x0000_0000_ffff_ffff) | ((val as u64) << 32);
            }
            _ => {}
        }
        Ok(())
    }

    fn reset(&mut self) {
        self.reset_state();
    }

    #[inline]
    fn irq_pending(&self) -> bool {
        self.interrupt_status != 0
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

#[cfg(test)]
mod tests {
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

        // Configure queue 0 with size 8 (matching xv6).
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
        write_desc(&mut bus, desc_base, 2, status_addr, 1, VRING_DESC_F_WRITE, 0);
        bus.write(avail_base + 4, 2, 0, Access::Store).unwrap();
        bus.write(avail_base + 2, 2, 1, Access::Store).unwrap();
        bus.write(VIRTIO_BASE + VIRTIO_MMIO_QUEUE_NOTIFY, 4, 0, Access::Store)
            .unwrap();

        assert_eq!(bus.read(status_addr, 1, Access::Load).unwrap(), VIRTIO_BLK_S_OK as u64);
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

        assert_eq!(bus.read(status_addr, 1, Access::Load).unwrap(), VIRTIO_BLK_S_OK as u64);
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
}
