use std::any::Any;
use std::collections::BTreeMap;

use crate::clint::Clint;
use crate::commit::{DeviceAccess, DmaWrite};
use crate::csr::{MIP_MEIP, MIP_MSIP, MIP_MTIP, MIP_SEIP};
use crate::elf::{ET_EXEC, Elf, PT_LOAD};
#[cfg(feature = "probe")]
use crate::platform::SPI_BASE;
use crate::plic::{PLIC_CONTEXT_M, PLIC_CONTEXT_S, PLIC_HART_CONTEXTS, PLIC_NUM_SOURCES, Plic};
#[cfg(feature = "probe")]
use crate::spi::Spi;
use crate::trap::{Exception, Trap};
use crate::uart::Uart16550;
use crate::virtio::VirtioBlk;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    Fetch,
    Load,
    Store,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BusError;

fn access_fault(access: Access, addr: u64) -> Trap {
    let cause = match access {
        Access::Fetch => Exception::InstrAccess,
        Access::Load => Exception::LoadAccess,
        Access::Store => Exception::StoreAccess,
    };
    Trap::exception(cause, addr)
}

/// Memory-mapped bus device. Offsets passed to `read`/`write`/`fetch` are
/// relative to the device's base address on the bus.
pub trait Device {
    fn read(&mut self, offset: u64, len: u64) -> Result<u64, BusError>;
    fn write(&mut self, offset: u64, len: u64, value: u64) -> Result<(), BusError>;

    /// Instruction fetch from this device. MMIO peripherals are non-executable
    /// by default and raise an instruction access fault.
    fn fetch(&self, _offset: u64) -> Result<u32, BusError> {
        Err(BusError)
    }

    fn tick(&mut self) {}
    fn reset(&mut self) {}

    fn irq_pending(&self) -> bool {
        false
    }

    /// Whether that can only change when it is read or written, so that it need not be asked before
    /// each instruction.
    fn irq_changes_by_access_only(&self) -> bool {
        false
    }

    fn is_ram(&self) -> bool {
        false
    }

    /// Another in the same state, or None if there can only be one: it may be a file.
    fn copy(&self) -> Option<Box<dyn Device>> {
        None
    }

    fn as_any(&self) -> &dyn Any;
    fn as_any_mut(&mut self) -> &mut dyn Any;
}

#[derive(Debug, Clone)]
pub struct Ram {
    pub data: Vec<u8>,
}

impl Ram {
    pub fn new(size: u64) -> Self {
        Self {
            data: vec![0; size as usize],
        }
    }

    pub fn from_bytes(data: Vec<u8>) -> Self {
        Self { data }
    }

    pub fn len(&self) -> u64 {
        self.data.len() as u64
    }

    pub fn is_empty(&self) -> bool {
        self.data.is_empty()
    }

    /// Leaves out the pages that are all zero, which take up no memory then.
    fn copy_used(&self) -> Self {
        const PAGE: usize = 4096;
        let mut data = vec![0; self.data.len()];
        for (new, old) in data.chunks_mut(PAGE).zip(self.data.chunks(PAGE)) {
            if old != &[0; PAGE][..old.len()] {
                new.copy_from_slice(old);
            }
        }
        Self { data }
    }

    fn in_bounds(&self, offset: u64, len: u64) -> bool {
        let size = self.len();
        len != 0 && len <= 8 && len <= size && offset <= size - len
    }
    #[inline]
    fn read_fast(&self, offset: u64, len: u64) -> Result<u64, BusError> {
        if !self.in_bounds(offset, len) {
            return Err(BusError);
        }
        let off = offset as usize;
        let val = match len {
            1 => self.data[off] as u64,
            2 => u16::from_le_bytes(self.data[off..off + 2].try_into().unwrap()) as u64,
            4 => u32::from_le_bytes(self.data[off..off + 4].try_into().unwrap()) as u64,
            8 => u64::from_le_bytes(self.data[off..off + 8].try_into().unwrap()),
            _ => {
                let mut value = 0u64;
                for i in 0..len as usize {
                    value |= (self.data[off + i] as u64) << (8 * i);
                }
                value
            }
        };
        Ok(val)
    }

    #[inline]
    fn write_fast(&mut self, offset: u64, len: u64, value: u64) -> Result<(), BusError> {
        if !self.in_bounds(offset, len) {
            return Err(BusError);
        }
        let off = offset as usize;
        match len {
            1 => self.data[off] = value as u8,
            2 => self.data[off..off + 2].copy_from_slice(&(value as u16).to_le_bytes()),
            4 => self.data[off..off + 4].copy_from_slice(&(value as u32).to_le_bytes()),
            8 => self.data[off..off + 8].copy_from_slice(&value.to_le_bytes()),
            _ => {
                for i in 0..len as usize {
                    self.data[off + i] = (value >> (8 * i)) as u8;
                }
            }
        }
        Ok(())
    }

    #[inline]
    fn fetch_fast(&self, offset: u64) -> Result<u32, BusError> {
        let size = self.len();
        if size < 2 || offset > size - 2 {
            return Err(BusError);
        }
        let off = offset as usize;
        if size >= 4 && offset <= size - 4 {
            return Ok(u32::from_le_bytes(
                self.data[off..off + 4].try_into().unwrap(),
            ));
        }
        Ok(u16::from_le_bytes(self.data[off..off + 2].try_into().unwrap()) as u32)
    }
}

impl Device for Ram {
    fn read(&mut self, offset: u64, len: u64) -> Result<u64, BusError> {
        self.read_fast(offset, len)
    }

    fn write(&mut self, offset: u64, len: u64, value: u64) -> Result<(), BusError> {
        self.write_fast(offset, len, value)
    }

    fn fetch(&self, offset: u64) -> Result<u32, BusError> {
        self.fetch_fast(offset)
    }

    fn is_ram(&self) -> bool {
        true
    }

    fn copy(&self) -> Option<Box<dyn Device>> {
        Some(Box::new(self.copy_used()))
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

struct MappedDevice {
    base: u64,
    size: u64,
    is_ram: bool,
    device: Box<dyn Device>,
}

impl MappedDevice {
    fn contains(&self, addr: u64, len: u64) -> bool {
        len != 0 && len <= self.size && addr >= self.base && (addr - self.base) <= (self.size - len)
    }
}

struct MappedSlot<T> {
    base: u64,
    size: u64,
    irq: Option<u32>,
    /// Precomputed `1u64 << irq` for valid PLIC sources `1..64`, or `0` if none.
    irq_bit: u64,
    device: T,
}

impl<T: Clone> MappedSlot<T> {
    fn copy(&self) -> Self {
        Self {
            device: self.device.clone(),
            ..*self
        }
    }
}

impl<T> MappedSlot<T> {
    fn new(base: u64, size: u64, irq: Option<u32>, device: T) -> Self {
        let irq_bit = match irq {
            Some(id) if id > 0 && (id as usize) < PLIC_NUM_SOURCES => 1u64 << id,
            _ => 0,
        };
        Self {
            base,
            size,
            irq,
            irq_bit,
            device,
        }
    }

    #[inline]
    fn contains(&self, addr: u64, len: u64) -> bool {
        len != 0 && len <= self.size && addr >= self.base && (addr - self.base) <= (self.size - len)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BusIrqState {
    pub mip: u64,
    pub mtime: Option<u64>,
}

/// What a step exchanged with the devices, which a lockstep reference has to
/// be told because it has no devices of its own.
#[derive(Default)]
pub(crate) struct DeviceLog {
    pub io: Vec<DeviceAccess>,
    pub dma: Vec<DmaWrite>,
}

/// The devices that `setup_linux_platform` attaches, as they were at some time. The power
/// control has nothing to keep, and a disk is not kept.
#[cfg(feature = "probe")]
pub(crate) struct SavedDevices {
    clint: Option<Clint>,
    plic: Option<Plic>,
    uart: Option<Uart16550>,
    spi: Option<Spi>,
    irq_state: BusIrqState,
    irq_dirty: bool,
}

#[derive(Default)]
pub struct Bus {
    /// Dedicated fast-path contiguous DRAM window (populated by
    /// `load_elf_into_ram`) so normal instruction fetches and loads/stores
    /// bypass `BTreeMap` lookup and dynamic dispatch.
    dram: Option<(u64, Ram)>,
    /// Cached result of `poll_irqs`, reused across steps while no MMIO,
    /// mutable host access, or custom IRQ device can invalidate it.
    cached_irq_state: BusIrqState,
    irq_dirty: bool,
    /// Direct slots for the built-in peripherals so `poll_irqs`, `tick`, and
    /// hot accessors bypass `BTreeMap` lookups and dynamic dispatch.
    clint: Option<MappedSlot<Clint>>,
    plic: Option<MappedSlot<Plic>>,
    uart: Option<MappedSlot<Uart16550>>,
    virtio: Option<MappedSlot<VirtioBlk>>,
    devices: BTreeMap<u64, MappedDevice>,
    extra_irq_devices: Vec<(u64, u32)>,
    /// Filled only while a `Recorder` watches a step. RAM accesses never look
    /// at it.
    pub(crate) device_log: Option<Box<DeviceLog>>,
}

impl Bus {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_ram(&mut self, base: u64, size: u64) {
        self.insert_ram(base, vec![0; size as usize]);
    }

    pub fn insert_ram(&mut self, base: u64, data: Vec<u8>) {
        let size = data.len() as u64;
        // Preserve any already-mapped region at the same base address.
        if self.has_slot_at(base) {
            return;
        }
        self.devices.entry(base).or_insert_with(|| MappedDevice {
            base,
            size,
            is_ram: true,
            device: Box::new(Ram::from_bytes(data)),
        });
    }

    pub fn attach(&mut self, base: u64, size: u64, device: Box<dyn Device>) {
        self.attach_entry(base, size, None, device);
    }

    pub fn attach_with_irq(&mut self, base: u64, size: u64, irq: u32, device: Box<dyn Device>) {
        self.attach_entry(base, size, Some(irq), device);
    }

    fn has_slot_at(&self, base: u64) -> bool {
        self.clint.as_ref().is_some_and(|s| s.base == base)
            || self.plic.as_ref().is_some_and(|s| s.base == base)
            || self.uart.as_ref().is_some_and(|s| s.base == base)
            || self.virtio.as_ref().is_some_and(|s| s.base == base)
    }

    fn remove_at(&mut self, base: u64) {
        if self.clint.as_ref().is_some_and(|s| s.base == base) {
            self.clint = None;
        }
        if self.plic.as_ref().is_some_and(|s| s.base == base) {
            self.plic = None;
        }
        if self.uart.as_ref().is_some_and(|s| s.base == base) {
            self.uart = None;
        }
        if self.virtio.as_ref().is_some_and(|s| s.base == base) {
            self.virtio = None;
        }
        self.devices.remove(&base);
        self.extra_irq_devices.retain(|&(b, _)| b != base);
    }

    fn demote_slot<T: Device + 'static>(&mut self, slot: MappedSlot<T>) {
        if let Some(id) = slot.irq {
            self.extra_irq_devices.push((slot.base, id));
        }
        let is_ram = slot.device.is_ram();
        self.devices.insert(
            slot.base,
            MappedDevice {
                base: slot.base,
                size: slot.size,
                is_ram,
                device: Box::new(slot.device),
            },
        );
    }

    fn attach_entry(
        &mut self,
        base: u64,
        size: u64,
        irq: Option<u32>,
        mut device: Box<dyn Device>,
    ) {
        self.irq_dirty = true;
        self.remove_at(base);

        if let Some(clint) = device.as_any_mut().downcast_mut::<Clint>() {
            let clint = std::mem::take(clint);
            if let Some(prev) = self
                .clint
                .replace(MappedSlot::new(base, size, irq, clint))
            {
                self.demote_slot(prev);
            }
            return;
        }
        if let Some(plic) = device.as_any_mut().downcast_mut::<Plic>() {
            let plic = std::mem::take(plic);
            if let Some(prev) = self.plic.replace(MappedSlot::new(base, size, irq, plic)) {
                self.demote_slot(prev);
            }
            return;
        }
        if let Some(uart) = device.as_any_mut().downcast_mut::<Uart16550>() {
            let uart = std::mem::take(uart);
            if let Some(prev) = self.uart.replace(MappedSlot::new(base, size, irq, uart)) {
                self.demote_slot(prev);
            }
            return;
        }
        if let Some(virtio) = device.as_any_mut().downcast_mut::<VirtioBlk>() {
            let virtio = std::mem::replace(virtio, VirtioBlk::new(Vec::new()));
            if let Some(prev) = self
                .virtio
                .replace(MappedSlot::new(base, size, irq, virtio))
            {
                self.demote_slot(prev);
            }
            return;
        }

        if let Some(id) = irq {
            self.extra_irq_devices.push((base, id));
        }
        let is_ram = device.is_ram();
        self.devices.insert(
            base,
            MappedDevice {
                base,
                size,
                is_ram,
                device,
            },
        );
    }

    pub fn ram_ranges(&self) -> Vec<(u64, u64)> {
        let mut ranges: Vec<(u64, u64)> = self
            .devices
            .values()
            .filter(|m| m.is_ram)
            .map(|m| (m.base, m.size))
            .collect();
        if let Some((base, ref ram)) = self.dram {
            ranges.push((base, ram.len()));
            ranges.sort_by_key(|&(b, _)| b);
        }
        ranges
    }

    /// Another with the same in memory and in the devices, which goes its own way from here.
    /// None if it has a device that cannot be copied, such as a disk.
    pub fn copy(&self) -> Option<Self> {
        // With all fields, so that a new one is not forgotten.
        let Self {
            dram,
            cached_irq_state: _,
            irq_dirty: _,
            clint,
            plic,
            uart,
            virtio,
            devices,
            extra_irq_devices,
            device_log: _,
        } = self;
        if virtio.is_some() {
            return None;
        }
        let devices = devices.iter().map(|(&at, mapped)| {
            let device = mapped.device.copy()?;
            Some((at, MappedDevice { device, ..*mapped }))
        });
        Some(Self {
            dram: dram.as_ref().map(|(base, ram)| (*base, ram.copy_used())),
            cached_irq_state: BusIrqState::default(),
            irq_dirty: true,
            clint: clint.as_ref().map(MappedSlot::copy),
            plic: plic.as_ref().map(MappedSlot::copy),
            uart: uart.as_ref().map(MappedSlot::copy),
            virtio: None,
            devices: devices.collect::<Option<_>>()?,
            extra_irq_devices: extra_irq_devices.clone(),
            device_log: None,
        })
    }

    /// The windows of everything on the bus that is not RAM.
    pub fn device_ranges(&self) -> Vec<(u64, u64)> {
        let mut ranges: Vec<(u64, u64)> = self
            .devices
            .values()
            .filter(|m| !m.is_ram)
            .map(|m| (m.base, m.size))
            .collect();
        ranges.extend(self.clint.as_ref().map(|s| (s.base, s.size)));
        ranges.extend(self.plic.as_ref().map(|s| (s.base, s.size)));
        ranges.extend(self.uart.as_ref().map(|s| (s.base, s.size)));
        ranges.extend(self.virtio.as_ref().map(|s| (s.base, s.size)));
        ranges.sort_unstable();
        ranges
    }

    /// Sets the interrupt lines and `mtime` for the next step, for a hart whose
    /// devices are modelled elsewhere.
    pub(crate) fn drive_irqs(&mut self, state: BusIrqState) {
        self.cached_irq_state = state;
        self.irq_dirty = false;
    }

    fn log_device_access(&mut self, paddr: u64, len: u64, data: u64, store: bool) {
        if let Some(log) = &mut self.device_log {
            log.io.push(DeviceAccess::new(paddr, len, data, store));
        }
    }

    #[inline]
    fn dram_contains(&self, addr: u64, len: u64) -> bool {
        if let Some((base, ref ram)) = self.dram {
            let size = ram.len();
            return len != 0 && len <= size && addr >= base && (addr - base) <= (size - len);
        }
        false
    }

    #[inline]
    fn mmio_contains(&self, addr: u64, len: u64) -> bool {
        self.uart.as_ref().is_some_and(|s| s.contains(addr, len))
            || self.virtio.as_ref().is_some_and(|s| s.contains(addr, len))
            || self.plic.as_ref().is_some_and(|s| s.contains(addr, len))
            || self.clint.as_ref().is_some_and(|s| s.contains(addr, len))
    }

    fn mmio_avail(&self, addr: u64) -> Option<u64> {
        if let Some(ref s) = self.uart
            && s.contains(addr, 1)
        {
            return Some(s.size - (addr - s.base));
        }
        if let Some(ref s) = self.virtio
            && s.contains(addr, 1)
        {
            return Some(s.size - (addr - s.base));
        }
        if let Some(ref s) = self.plic
            && s.contains(addr, 1)
        {
            return Some(s.size - (addr - s.base));
        }
        if let Some(ref s) = self.clint
            && s.contains(addr, 1)
        {
            return Some(s.size - (addr - s.base));
        }
        None
    }

    fn find(&self, addr: u64, len: u64) -> Option<&MappedDevice> {
        self.devices
            .range(..=addr)
            .rev()
            .map(|(_, m)| m)
            .find(|m| m.contains(addr, len))
    }

    fn find_mut(&mut self, addr: u64, len: u64) -> Option<&mut MappedDevice> {
        self.devices
            .range_mut(..=addr)
            .rev()
            .map(|(_, m)| m)
            .find(|m| m.contains(addr, len))
    }

    pub fn contains(&self, addr: u64, len: u64) -> bool {
        self.dram_contains(addr, len)
            || self.mmio_contains(addr, len)
            || self.find(addr, len).is_some()
    }

    /// Returns true if every byte in `[addr, addr + len)` is backed by mapped
    /// bus devices (possibly spanning adjacent segments).
    pub fn contains_range(&self, addr: u64, len: u64) -> bool {
        if len == 0 {
            return false;
        }
        if self.dram_contains(addr, len) {
            return true;
        }
        let mut cur = addr;
        let mut remaining = len;
        while remaining > 0 {
            let avail = if let Some((base, ref ram)) = self.dram
                && cur >= base
                && (cur - base) < ram.len()
            {
                ram.len() - (cur - base)
            } else if let Some(avail) = self.mmio_avail(cur) {
                avail
            } else if let Some(entry) = self.find(cur, 1) {
                entry.size - (cur - entry.base)
            } else {
                return false;
            };
            let chunk = remaining.min(avail);
            remaining -= chunk;
            if remaining > 0 {
                let Some(next) = cur.checked_add(chunk) else {
                    return false;
                };
                cur = next;
            }
        }
        true
    }

    /// Returns true if every byte in `[addr, addr + len)` is backed by writable
    /// RAM (not MMIO or unmapped), even across adjacent RAM segments.
    pub fn is_ram_range(&self, addr: u64, len: u64) -> bool {
        if len == 0 {
            return false;
        }
        if self.dram_contains(addr, len) {
            return true;
        }
        let mut cur = addr;
        let mut remaining = len;
        while remaining > 0 {
            let avail = if let Some((base, ref ram)) = self.dram
                && cur >= base
                && (cur - base) < ram.len()
            {
                ram.len() - (cur - base)
            } else if let Some(entry) = self.find(cur, 1)
                && entry.is_ram
            {
                entry.size - (cur - entry.base)
            } else {
                return false;
            };
            let chunk = remaining.min(avail);
            remaining -= chunk;
            if remaining > 0 {
                let Some(next) = cur.checked_add(chunk) else {
                    return false;
                };
                cur = next;
            }
        }
        true
    }

    /// Zeroes `[addr, addr + len)` in RAM atomically: checks the full range
    /// first so an unmapped or MMIO byte never leaves a partial zero.
    pub fn zero_ram(&mut self, addr: u64, len: u64) -> Result<(), BusError> {
        if !self.is_ram_range(addr, len) {
            return Err(BusError);
        }
        if let Some((base, ref mut ram)) = self.dram
            && len <= ram.len()
            && addr >= base
            && (addr - base) <= (ram.len() - len)
        {
            let off = (addr - base) as usize;
            ram.data[off..off + len as usize].fill(0);
            return Ok(());
        }
        let mut cur = addr;
        let mut remaining = len;
        while remaining > 0 {
            let chunk = if let Some((base, ref mut ram)) = self.dram
                && cur >= base
                && (cur - base) < ram.len()
            {
                let off = (cur - base) as usize;
                let chunk = remaining.min(ram.len() - (cur - base));
                ram.data[off..off + chunk as usize].fill(0);
                chunk
            } else {
                let entry = self.find_mut(cur, 1).ok_or(BusError)?;
                let base = entry.base;
                let size = entry.size;
                let ram = entry
                    .device
                    .as_any_mut()
                    .downcast_mut::<Ram>()
                    .ok_or(BusError)?;
                let off = (cur - base) as usize;
                let chunk = remaining.min(size - (cur - base));
                ram.data[off..off + chunk as usize].fill(0);
                chunk
            };
            remaining -= chunk;
            if remaining > 0 {
                cur = cur.checked_add(chunk).ok_or(BusError)?;
            }
        }
        Ok(())
    }

    #[inline]
    pub fn is_mmio(&self, addr: u64) -> bool {
        if self.dram_contains(addr, 1) {
            return false;
        }
        if self.mmio_contains(addr, 1) {
            return true;
        }
        self.find(addr, 1).is_some_and(|m| !m.is_ram)
    }

    /// Fetches a single 16-bit instruction parcel without touching `pc + 2`.
    #[inline]
    pub fn fetch_half(&self, pc: u64) -> Result<u16, Trap> {
        if pc & 1 != 0 {
            return Err(Trap::exception(Exception::InstrMisalign, pc));
        }
        if let Some((base, ref ram)) = self.dram
            && pc >= base
            && ram.len() >= 2
            && (pc - base) <= (ram.len() - 2)
        {
            let off = (pc - base) as usize;
            return Ok(u16::from_le_bytes(
                ram.data[off..off + 2].try_into().unwrap(),
            ));
        }
        let Some(entry) = self.find(pc, 2) else {
            return Err(Trap::exception(Exception::InstrAccess, pc));
        };
        let raw = entry
            .device
            .fetch(pc - entry.base)
            .map_err(|_| Trap::exception(Exception::InstrAccess, pc))?;
        Ok((raw & 0xffff) as u16)
    }

    #[inline]
    pub fn fetch(&self, pc: u64) -> Result<u32, Trap> {
        if pc & 1 != 0 {
            return Err(Trap::exception(Exception::InstrMisalign, pc));
        }
        if let Some((base, ref ram)) = self.dram
            && pc >= base
            && ram.len() >= 2
            && (pc - base) <= (ram.len() - 2)
        {
            let off = pc - base;
            let raw = ram
                .fetch_fast(off)
                .map_err(|_| Trap::exception(Exception::InstrAccess, pc))?;
            if (ram.len() >= 4 && off <= ram.len() - 4) || (raw & 0b11) != 0b11 {
                return Ok(raw);
            }
            let high = self.fetch_half(pc.wrapping_add(2))?;
            return Ok((raw & 0xffff) | ((high as u32) << 16));
        }
        let Some(entry) = self.find(pc, 2) else {
            return Err(Trap::exception(Exception::InstrAccess, pc));
        };
        let raw = entry
            .device
            .fetch(pc - entry.base)
            .map_err(|_| Trap::exception(Exception::InstrAccess, pc))?;
        // Fast path: all 4 bytes live in this device, or it is a 16-bit compressed
        // instruction whose second halfword does not exist.
        if entry.contains(pc, 4) || (raw & 0b11) != 0b11 {
            return Ok(raw);
        }
        // A 32-bit instruction starting in the last two bytes of a region must
        // fetch its upper parcel from pc + 2 (faulting there if unmapped/MMIO).
        let high = self.fetch_half(pc.wrapping_add(2))?;
        Ok((raw & 0xffff) | ((high as u32) << 16))
    }

    #[inline]
    pub fn read(&mut self, addr: u64, len: u64, access: Access) -> Result<u64, Trap> {
        if let Some((base, ref ram)) = self.dram
            && len != 0
            && len <= ram.len()
            && addr >= base
            && (addr - base) <= (ram.len() - len)
        {
            return ram
                .read_fast(addr - base, len)
                .map_err(|_| access_fault(access, addr));
        }
        let value = self.read_slow(addr, len, access)?;
        if self.device_log.is_some() && self.is_mmio(addr) {
            self.log_device_access(addr, len, value, false);
        }
        Ok(value)
    }

    fn read_slow(&mut self, addr: u64, len: u64, access: Access) -> Result<u64, Trap> {
        if let Some(ref mut slot) = self.uart
            && slot.contains(addr, len)
        {
            self.irq_dirty = true;
            let off = addr - slot.base;
            return slot
                .device
                .read(off, len)
                .map_err(|_| access_fault(access, addr));
        }
        if let Some(ref mut slot) = self.plic
            && slot.contains(addr, len)
        {
            self.irq_dirty = true;
            let off = addr - slot.base;
            return slot
                .device
                .read(off, len)
                .map_err(|_| access_fault(access, addr));
        }
        if let Some(ref mut slot) = self.clint
            && slot.contains(addr, len)
        {
            self.irq_dirty = true;
            let off = addr - slot.base;
            return slot
                .device
                .read(off, len)
                .map_err(|_| access_fault(access, addr));
        }
        if let Some(ref mut slot) = self.virtio
            && slot.contains(addr, len)
        {
            self.irq_dirty = true;
            let off = addr - slot.base;
            return slot
                .device
                .read(off, len)
                .map_err(|_| access_fault(access, addr));
        }
        let Some(entry) = self.find_mut(addr, len) else {
            return Err(access_fault(access, addr));
        };
        let is_ram = entry.is_ram;
        let off = addr - entry.base;
        let res = entry
            .device
            .read(off, len)
            .map_err(|_| access_fault(access, addr));
        if !is_ram {
            self.irq_dirty = true;
        }
        res
    }

    #[inline]
    pub fn write(&mut self, addr: u64, len: u64, value: u64, access: Access) -> Result<(), Trap> {
        if let Some((base, ref mut ram)) = self.dram
            && len != 0
            && len <= ram.len()
            && addr >= base
            && (addr - base) <= (ram.len() - len)
        {
            return ram
                .write_fast(addr - base, len, value)
                .map_err(|_| access_fault(access, addr));
        }
        self.write_slow(addr, len, value, access)?;
        if self.device_log.is_some() && self.is_mmio(addr) {
            self.log_device_access(addr, len, value, true);
        }
        Ok(())
    }

    fn write_slow(&mut self, addr: u64, len: u64, value: u64, access: Access) -> Result<(), Trap> {
        if let Some(ref mut slot) = self.uart
            && slot.contains(addr, len)
        {
            self.irq_dirty = true;
            let off = addr - slot.base;
            return slot
                .device
                .write(off, len, value)
                .map_err(|_| access_fault(access, addr));
        }
        if let Some(ref mut slot) = self.virtio
            && slot.contains(addr, len)
        {
            self.irq_dirty = true;
            let off = addr - slot.base;
            slot.device
                .write(off, len, value)
                .map_err(|_| access_fault(access, addr))?;
            if slot.device.take_notify() {
                self.service_virtio_slot();
            }
            return Ok(());
        }
        if let Some(ref mut slot) = self.plic
            && slot.contains(addr, len)
        {
            self.irq_dirty = true;
            let off = addr - slot.base;
            return slot
                .device
                .write(off, len, value)
                .map_err(|_| access_fault(access, addr));
        }
        if let Some(ref mut slot) = self.clint
            && slot.contains(addr, len)
        {
            self.irq_dirty = true;
            let off = addr - slot.base;
            return slot
                .device
                .write(off, len, value)
                .map_err(|_| access_fault(access, addr));
        }
        let Some(entry) = self.find_mut(addr, len) else {
            return Err(access_fault(access, addr));
        };
        let entry_base = entry.base;
        let is_ram = entry.is_ram;
        let off = addr - entry_base;
        entry
            .device
            .write(off, len, value)
            .map_err(|_| access_fault(access, addr))?;
        if !is_ram {
            let needs_dma = entry
                .device
                .as_any_mut()
                .downcast_mut::<VirtioBlk>()
                .is_some_and(|v| v.take_notify());
            self.irq_dirty = true;
            if needs_dma {
                self.service_virtio(entry_base);
            }
        }
        Ok(())
    }

    fn service_virtio_slot(&mut self) {
        let Some(mut slot) = self.virtio.take() else {
            return;
        };
        slot.device.process_queue(self);
        self.virtio = Some(slot);
    }

    fn service_virtio(&mut self, base: u64) {
        let Some(mut mapped) = self.devices.remove(&base) else {
            return;
        };
        if let Some(virtio) = mapped.device.as_any_mut().downcast_mut::<VirtioBlk>() {
            virtio.process_queue(self);
        }
        self.devices.insert(base, mapped);
    }

    pub fn dma_read_bytes(&self, paddr: u64, buf: &mut [u8]) -> Result<(), BusError> {
        if buf.is_empty() {
            return Ok(());
        }
        let len = buf.len() as u64;
        if let Some((base, ref ram)) = self.dram
            && len <= ram.len()
            && paddr >= base
            && (paddr - base) <= (ram.len() - len)
        {
            let off = (paddr - base) as usize;
            buf.copy_from_slice(&ram.data[off..off + buf.len()]);
            return Ok(());
        }
        let entry = self.find(paddr, len).ok_or(BusError)?;
        let ram = entry.device.as_any().downcast_ref::<Ram>().ok_or(BusError)?;
        let off = (paddr - entry.base) as usize;
        buf.copy_from_slice(&ram.data[off..off + buf.len()]);
        Ok(())
    }

    pub fn dma_write_bytes(&mut self, paddr: u64, buf: &[u8]) -> Result<(), BusError> {
        if buf.is_empty() {
            return Ok(());
        }
        if let Some(log) = &mut self.device_log {
            log.dma.push(DmaWrite {
                paddr,
                data: buf.to_vec(),
            });
        }
        let len = buf.len() as u64;
        if let Some((base, ref mut ram)) = self.dram
            && len <= ram.len()
            && paddr >= base
            && (paddr - base) <= (ram.len() - len)
        {
            let off = (paddr - base) as usize;
            ram.data[off..off + buf.len()].copy_from_slice(buf);
            return Ok(());
        }
        let entry = self.find_mut(paddr, len).ok_or(BusError)?;
        let base = entry.base;
        let ram = entry
            .device
            .as_any_mut()
            .downcast_mut::<Ram>()
            .ok_or(BusError)?;
        let off = (paddr - base) as usize;
        ram.data[off..off + buf.len()].copy_from_slice(buf);
        Ok(())
    }

    #[inline]
    pub fn tick(&mut self) {
        if let Some(ref mut clint_slot) = self.clint {
            let clint = &mut clint_slot.device;
            clint.tick();
            // `tick` only advances `mtime`, so when external IRQ state is
            // already clean we can update `mtime` and `MTIP` in place and keep
            // `poll_irqs` on its cached fast path.
            if !self.irq_dirty {
                self.cached_irq_state.mtime = Some(clint.mtime());
                if clint.mtip(0) {
                    self.cached_irq_state.mip |= MIP_MTIP;
                } else {
                    self.cached_irq_state.mip &= !MIP_MTIP;
                }
            }
        }
    }

    #[cfg(feature = "probe")]
    pub(crate) fn save_devices(&self) -> SavedDevices {
        assert!(self.virtio.is_none(), "a disk cannot be saved");
        SavedDevices {
            clint: self.clint.as_ref().map(|slot| slot.device.clone()),
            plic: self.plic.as_ref().map(|slot| slot.device.clone()),
            uart: self.uart.as_ref().map(|slot| slot.device.clone()),
            spi: self.device::<Spi>(SPI_BASE).cloned(),
            irq_state: self.cached_irq_state,
            irq_dirty: self.irq_dirty,
        }
    }

    /// Puts back what `save_devices` returned, for the same devices.
    #[cfg(feature = "probe")]
    pub(crate) fn restore_devices(&mut self, saved: &SavedDevices) {
        fn put<T: Clone>(slot: &mut Option<MappedSlot<T>>, saved: &Option<T>) {
            if let (Some(slot), Some(saved)) = (slot, saved) {
                slot.device.clone_from(saved);
            }
        }
        put(&mut self.clint, &saved.clint);
        put(&mut self.plic, &saved.plic);
        put(&mut self.uart, &saved.uart);
        if let (Some(spi), Some(saved)) = (self.device_mut::<Spi>(SPI_BASE), &saved.spi) {
            spi.clone_from(saved);
        }
        self.cached_irq_state = saved.irq_state;
        self.irq_dirty = saved.irq_dirty;
    }

    pub fn reset_devices(&mut self) {
        if let Some(ref mut slot) = self.clint {
            slot.device.reset();
        }
        if let Some(ref mut slot) = self.plic {
            slot.device.reset();
        }
        if let Some(ref mut slot) = self.uart {
            slot.device.reset();
        }
        if let Some(ref mut slot) = self.virtio {
            slot.device.reset();
        }
        for entry in self.devices.values_mut() {
            if !entry.is_ram {
                entry.device.reset();
            }
        }
        self.irq_dirty = true;
    }

    /// Propagate external device interrupt lines into the PLIC and sample the
    /// hardware-driven `mip` bits (`MSIP`, `MTIP`, `SEIP`, `MEIP`) of hart 0, and
    /// `mtime`. `hart_lines` has the others' bits.
    #[inline]
    pub fn poll_irqs(&mut self) -> BusIrqState {
        if !self.irq_dirty {
            return self.cached_irq_state;
        }
        self.poll_irqs_slow()
    }

    #[inline(never)]
    fn poll_irqs_slow(&mut self) -> BusIrqState {
        let mut keep_polling = false;
        if let Some(ref mut plic_slot) = self.plic {
            let plic = &mut plic_slot.device;
            if let Some(ref uart_slot) = self.uart
                && uart_slot.irq_bit != 0
            {
                plic.set_irq_bit(uart_slot.irq_bit, uart_slot.device.irq_pending());
            }
            if let Some(ref virtio_slot) = self.virtio
                && virtio_slot.irq_bit != 0
            {
                plic.set_irq_bit(virtio_slot.irq_bit, virtio_slot.device.irq_pending());
            }
            if let Some(ref clint_slot) = self.clint
                && clint_slot.irq_bit != 0
            {
                plic.set_irq_bit(clint_slot.irq_bit, false);
            }
            if plic_slot.irq_bit != 0 {
                plic.set_irq_bit(plic_slot.irq_bit, false);
            }
            if !self.extra_irq_devices.is_empty() {
                for &(dev_base, id) in &self.extra_irq_devices {
                    if let Some(m) = self.devices.get(&dev_base) {
                        plic.set_irq(id, m.device.irq_pending());
                        keep_polling |= !m.device.irq_changes_by_access_only();
                    }
                }
            }
        }

        let state = BusIrqState {
            mip: self.hart_lines(0),
            mtime: self.clint.as_ref().map(|slot| slot.device.mtime()),
        };
        self.cached_irq_state = state;
        // Custom/extra devices could change `irq_pending()` via interior
        // mutability, so keep polling whenever any that does not say otherwise is attached.
        self.irq_dirty = keep_polling;
        state
    }

    /// The `mip` bits that the CLINT and PLIC drive for a hart, as of the last
    /// `poll_irqs`.
    pub fn hart_lines(&self, hart: usize) -> u64 {
        let mut mip = 0;
        if let Some(plic) = self.plic()
            && plic.has_pending()
        {
            if plic.context_irq(PLIC_HART_CONTEXTS * hart + PLIC_CONTEXT_M) {
                mip |= MIP_MEIP;
            }
            if plic.context_irq(PLIC_HART_CONTEXTS * hart + PLIC_CONTEXT_S) {
                mip |= MIP_SEIP;
            }
        }
        if let Some(clint) = self.clint() {
            if clint.msip(hart) {
                mip |= MIP_MSIP;
            }
            if clint.mtip(hart) {
                mip |= MIP_MTIP;
            }
        }
        mip
    }

    pub fn device<T: Device + 'static>(&self, base: u64) -> Option<&T> {
        if let Some(ref s) = self.clint
            && s.base == base
        {
            return s.device.as_any().downcast_ref::<T>();
        }
        if let Some(ref s) = self.plic
            && s.base == base
        {
            return s.device.as_any().downcast_ref::<T>();
        }
        if let Some(ref s) = self.uart
            && s.base == base
        {
            return s.device.as_any().downcast_ref::<T>();
        }
        if let Some(ref s) = self.virtio
            && s.base == base
        {
            return s.device.as_any().downcast_ref::<T>();
        }
        self.devices
            .get(&base)
            .and_then(|m| m.device.as_any().downcast_ref::<T>())
    }

    pub fn device_mut<T: Device + 'static>(&mut self, base: u64) -> Option<&mut T> {
        if let Some(ref mut s) = self.clint
            && s.base == base
        {
            self.irq_dirty = true;
            return s.device.as_any_mut().downcast_mut::<T>();
        }
        if let Some(ref mut s) = self.plic
            && s.base == base
        {
            self.irq_dirty = true;
            return s.device.as_any_mut().downcast_mut::<T>();
        }
        if let Some(ref mut s) = self.uart
            && s.base == base
        {
            self.irq_dirty = true;
            return s.device.as_any_mut().downcast_mut::<T>();
        }
        if let Some(ref mut s) = self.virtio
            && s.base == base
        {
            self.irq_dirty = true;
            return s.device.as_any_mut().downcast_mut::<T>();
        }
        let m = self.devices.get_mut(&base)?;
        if !m.is_ram {
            self.irq_dirty = true;
        }
        m.device.as_any_mut().downcast_mut::<T>()
    }

    #[inline]
    pub fn clint(&self) -> Option<&Clint> {
        self.clint.as_ref().map(|s| &s.device)
    }

    #[inline]
    pub fn clint_mut(&mut self) -> Option<&mut Clint> {
        let slot = self.clint.as_mut()?;
        self.irq_dirty = true;
        Some(&mut slot.device)
    }

    #[inline]
    pub fn plic(&self) -> Option<&Plic> {
        self.plic.as_ref().map(|s| &s.device)
    }

    #[inline]
    pub fn plic_mut(&mut self) -> Option<&mut Plic> {
        let slot = self.plic.as_mut()?;
        self.irq_dirty = true;
        Some(&mut slot.device)
    }

    #[inline]
    pub fn uart(&self) -> Option<&Uart16550> {
        self.uart.as_ref().map(|s| &s.device)
    }

    #[inline]
    pub fn uart_mut(&mut self) -> Option<&mut Uart16550> {
        let slot = self.uart.as_mut()?;
        self.irq_dirty = true;
        Some(&mut slot.device)
    }

    #[inline]
    pub fn virtio(&self) -> Option<&VirtioBlk> {
        self.virtio.as_ref().map(|s| &s.device)
    }

    #[inline]
    pub fn virtio_mut(&mut self) -> Option<&mut VirtioBlk> {
        let slot = self.virtio.as_mut()?;
        self.irq_dirty = true;
        Some(&mut slot.device)
    }

    pub fn load_elf(&mut self, elf: &Elf) -> Result<(), &'static str> {
        if elf.header.kind != ET_EXEC {
            return Err("tried to load a non-executable ELF file");
        }
        for segment in &elf.segments {
            if segment.header.kind == PT_LOAD {
                let mut data = segment.data.clone();
                data.resize(segment.header.memsz as usize, 0);
                self.insert_ram(segment.header.paddr, data);
            }
        }
        Ok(())
    }

    /// Allocates a contiguous zero-initialized DRAM window `[base, base + size)`
    /// on the fast-path DRAM slot.
    pub fn init_dram(&mut self, base: u64, size: u64) {
        self.dram = Some((base, Ram::new(size)));
    }

    /// Copies a flat binary image into the contiguous DRAM window at `paddr`.
    pub fn load_bytes_into_dram(&mut self, paddr: u64, data: &[u8]) -> Result<(), &'static str> {
        let Some((base, ref mut ram)) = self.dram else {
            return Err("DRAM not initialized");
        };
        let len = data.len() as u64;
        let end = paddr.checked_add(len).ok_or("image range overflow")?;
        let dram_end = base.checked_add(ram.len()).ok_or("DRAM range overflow")?;
        if paddr < base || end > dram_end {
            return Err("image outside DRAM range");
        }
        let off = (paddr - base) as usize;
        ram.data[off..off + data.len()].copy_from_slice(data);
        Ok(())
    }

    /// Loads an ELF's `PT_LOAD` segments into a single contiguous DRAM window
    /// `[dram_base, dram_base + dram_size)` so accesses spanning segment ends
    /// or DMA buffers never cross separate `Ram` regions.
    pub fn load_elf_into_ram(
        &mut self,
        elf: &Elf,
        dram_base: u64,
        dram_size: u64,
    ) -> Result<(), &'static str> {
        if elf.header.kind != ET_EXEC {
            return Err("tried to load a non-executable ELF file");
        }
        let mut ram = vec![0u8; dram_size as usize];
        let dram_end = dram_base
            .checked_add(dram_size)
            .ok_or("DRAM range overflow")?;
        for segment in &elf.segments {
            if segment.header.kind != PT_LOAD {
                continue;
            }
            let paddr = segment.header.paddr;
            let memsz = segment.header.memsz;
            let seg_end = paddr.checked_add(memsz).ok_or("ELF segment overflow")?;
            if paddr < dram_base || seg_end > dram_end {
                return Err("ELF segment outside DRAM range");
            }
            let off = (paddr - dram_base) as usize;
            let copy_len = (segment.header.filesz as usize).min(segment.data.len());
            ram[off..off + copy_len].copy_from_slice(&segment.data[..copy_len]);
        }
        self.dram = Some((dram_base, Ram::from_bytes(ram)));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_write_roundtrip() {
        let mut bus = Bus::new();
        bus.add_ram(0x8000_0000, 0x1000);
        bus.write(0x8000_0008, 8, 0xdead_beef_cafe_babe, Access::Store)
            .unwrap();
        assert_eq!(
            bus.read(0x8000_0008, 8, Access::Load).unwrap(),
            0xdead_beef_cafe_babe
        );
    }

    #[test]
    fn unmapped_access_reports_matching_cause() {
        let mut bus = Bus::new();
        assert_eq!(
            bus.read(0x1000, 4, Access::Load),
            Err(Trap::exception(Exception::LoadAccess, 0x1000))
        );
        assert_eq!(
            bus.read(0x1000, 4, Access::Store),
            Err(Trap::exception(Exception::StoreAccess, 0x1000))
        );
        assert_eq!(
            bus.fetch(0x1000),
            Err(Trap::exception(Exception::InstrAccess, 0x1000))
        );
    }

    #[test]
    fn mmio_device_rejects_instruction_fetch() {
        let mut bus = Bus::new();
        bus.attach(0x1000_0000, 0x1000, Box::new(Uart16550::new()));
        assert_eq!(
            bus.fetch(0x1000_0000),
            Err(Trap::exception(Exception::InstrAccess, 0x1000_0000))
        );
        assert_eq!(
            bus.fetch_half(0x1000_0000),
            Err(Trap::exception(Exception::InstrAccess, 0x1000_0000))
        );
    }

    #[test]
    fn fetch_boundary_compressed_vs_32bit_and_alignment() {
        let mut bus = Bus::new();
        bus.add_ram(0x8000_0000, 16);

        // Odd PC always raises InstrMisalign before consulting devices.
        assert_eq!(
            bus.fetch(0x8000_0001),
            Err(Trap::exception(Exception::InstrMisalign, 0x8000_0001))
        );

        // Compressed instruction (c.nop = 0x0001) at last 2 bytes of RAM succeeds.
        bus.write(0x8000_000e, 2, 0x0001, Access::Store).unwrap();
        assert_eq!(bus.fetch(0x8000_000e), Ok(0x0001));

        // 32-bit instruction (low bits 0b11) at last 2 bytes of RAM faults on pc + 2.
        bus.write(0x8000_000e, 2, 0x0013, Access::Store).unwrap();
        assert_eq!(
            bus.fetch(0x8000_000e),
            Err(Trap::exception(Exception::InstrAccess, 0x8000_0010))
        );

        // Mapping contiguous RAM at 0x8000_0010 allows the 32-bit fetch to assemble.
        bus.add_ram(0x8000_0010, 16);
        bus.write(0x8000_0010, 2, 0x0020, Access::Store).unwrap();
        assert_eq!(bus.fetch(0x8000_000e), Ok(0x0020_0013));

        // Out-of-bounds, zero-length, >8-byte, and u64::MAX-wrapping accesses fault.
        assert_eq!(
            bus.read(0x8000_001c, 8, Access::Load),
            Err(Trap::exception(Exception::LoadAccess, 0x8000_001c))
        );
        assert_eq!(
            bus.read(0x8000_0000, 0, Access::Load),
            Err(Trap::exception(Exception::LoadAccess, 0x8000_0000))
        );
        assert_eq!(
            bus.write(0x8000_0000, 9, 0, Access::Store),
            Err(Trap::exception(Exception::StoreAccess, 0x8000_0000))
        );
        assert_eq!(
            bus.read(u64::MAX, 4, Access::Load),
            Err(Trap::exception(Exception::LoadAccess, u64::MAX))
        );
    }

    #[test]
    fn range_checks_and_atomic_zero_ram_across_segments() {
        let mut bus = Bus::new();
        bus.insert_ram(0x8000_0000, vec![0xaa; 32]);
        bus.insert_ram(0x8000_0020, vec![0xbb; 64]);
        bus.attach(0x8000_0060, 0x100, Box::new(Uart16550::new()));

        assert!(!bus.contains_range(0x8000_0000, 0));
        assert!(!bus.is_ram_range(0x8000_0000, 0));
        assert!(!bus.contains_range(u64::MAX - 4, 64));

        // 64-byte block spanning two adjacent RAM segments succeeds.
        assert!(bus.contains_range(0x8000_0000, 64));
        assert!(bus.is_ram_range(0x8000_0000, 64));
        bus.zero_ram(0x8000_0000, 64).unwrap();
        for addr in 0x8000_0000..0x8000_0040 {
            assert_eq!(bus.read(addr, 1, Access::Load).unwrap(), 0);
        }
        // Bytes past the zeroed block remain intact.
        for addr in 0x8000_0040..0x8000_0060 {
            assert_eq!(bus.read(addr, 1, Access::Load).unwrap(), 0xbb);
        }

        // Range crossing from RAM into MMIO passes contains_range but fails is_ram_range/zero_ram
        // atomically without clobbering the RAM prefix.
        assert!(bus.contains_range(0x8000_0040, 64));
        assert!(!bus.is_ram_range(0x8000_0040, 64));
        assert_eq!(bus.zero_ram(0x8000_0040, 64), Err(BusError));
        for addr in 0x8000_0040..0x8000_0060 {
            assert_eq!(bus.read(addr, 1, Access::Load).unwrap(), 0xbb);
        }

        // Range extending past mapped devices into unmapped space fails both checks.
        assert!(!bus.contains_range(0x8000_0140, 64));
        assert!(!bus.is_ram_range(0x8000_0140, 64));
    }

    #[test]
    fn poll_irqs_caches_and_invalidates_across_tick_mmio_and_mut_access() {
        use crate::clint::{CLINT_MSIP_OFFSET, CLINT_MTIMECMP_OFFSET, CLINT_MTIME_OFFSET};
        use crate::uart::{IER_ERBFI, UART_REG_IER_DLM, UART_REG_RBR_THR_DLL};

        const CLINT_BASE: u64 = 0x0200_0000;
        const PLIC_BASE: u64 = 0x0C00_0000;
        const UART_BASE: u64 = 0x1000_0000;
        const UART_IRQ: u32 = 10;

        let mut bus = Bus::new();
        assert_eq!(bus.poll_irqs(), BusIrqState { mip: 0, mtime: None });

        bus.attach(CLINT_BASE, 0x1_0000, Box::new(Clint::new()));
        bus.attach(PLIC_BASE, 0x40_0000, Box::new(Plic::new()));
        bus.attach_with_irq(UART_BASE, 0x1000, UART_IRQ, Box::new(Uart16550::new()));
        assert_eq!(
            bus.poll_irqs(),
            BusIrqState {
                mip: 0,
                mtime: Some(0)
            }
        );
        // Clean fast-path poll returns the same state.
        assert_eq!(
            bus.poll_irqs(),
            BusIrqState {
                mip: 0,
                mtime: Some(0)
            }
        );

        // Arm mtimecmp = 3 and advance via tick() without touching MMIO.
        bus.write(CLINT_BASE + CLINT_MTIMECMP_OFFSET, 8, 3, Access::Store)
            .unwrap();
        assert_eq!(
            bus.poll_irqs(),
            BusIrqState {
                mip: 0,
                mtime: Some(0)
            }
        );
        bus.tick();
        assert_eq!(
            bus.poll_irqs(),
            BusIrqState {
                mip: 0,
                mtime: Some(1)
            }
        );
        bus.tick();
        assert_eq!(
            bus.poll_irqs(),
            BusIrqState {
                mip: 0,
                mtime: Some(2)
            }
        );
        bus.tick();
        assert_eq!(
            bus.poll_irqs(),
            BusIrqState {
                mip: MIP_MTIP,
                mtime: Some(3)
            }
        );

        // Wraparound from u64::MAX to 0 clears MTIP in place on tick().
        bus.write(
            CLINT_BASE + CLINT_MTIMECMP_OFFSET,
            8,
            u64::MAX,
            Access::Store,
        )
        .unwrap();
        bus.write(CLINT_BASE + CLINT_MTIME_OFFSET, 8, u64::MAX, Access::Store)
            .unwrap();
        assert_eq!(
            bus.poll_irqs(),
            BusIrqState {
                mip: MIP_MTIP,
                mtime: Some(u64::MAX)
            }
        );
        bus.tick();
        assert_eq!(
            bus.poll_irqs(),
            BusIrqState {
                mip: 0,
                mtime: Some(0)
            }
        );

        // MSIP and PLIC SEIP stay preserved across tick() updates.
        bus.write(CLINT_BASE + CLINT_MSIP_OFFSET, 4, 1, Access::Store)
            .unwrap();
        bus.write(PLIC_BASE + 4 * (UART_IRQ as u64), 4, 5, Access::Store)
            .unwrap();
        bus.write(PLIC_BASE + 0x2080, 4, 1 << UART_IRQ, Access::Store)
            .unwrap();
        bus.write(
            UART_BASE + UART_REG_IER_DLM,
            1,
            IER_ERBFI as u64,
            Access::Store,
        )
        .unwrap();
        assert_eq!(
            bus.poll_irqs(),
            BusIrqState {
                mip: MIP_MSIP,
                mtime: Some(0)
            }
        );

        // Host RX push via uart_mut() invalidates cache and raises SEIP.
        bus.uart_mut().unwrap().push_rx(b'A');
        assert_eq!(
            bus.poll_irqs(),
            BusIrqState {
                mip: MIP_MSIP | MIP_SEIP,
                mtime: Some(0)
            }
        );
        bus.tick();
        assert_eq!(
            bus.poll_irqs(),
            BusIrqState {
                mip: MIP_MSIP | MIP_SEIP,
                mtime: Some(1)
            }
        );

        // Claiming clears SEIP; draining RBR + polling + completing keeps it clear.
        assert_eq!(
            bus.read(PLIC_BASE + 0x20_1004, 4, Access::Load).unwrap(),
            UART_IRQ as u64
        );
        assert_eq!(
            bus.poll_irqs(),
            BusIrqState {
                mip: MIP_MSIP,
                mtime: Some(1)
            }
        );
        assert_eq!(
            bus.read(UART_BASE + UART_REG_RBR_THR_DLL, 1, Access::Load)
                .unwrap(),
            b'A' as u64
        );
        bus.poll_irqs();
        bus.write(PLIC_BASE + 0x20_1004, 4, UART_IRQ as u64, Access::Store)
            .unwrap();
        assert_eq!(
            bus.poll_irqs(),
            BusIrqState {
                mip: MIP_MSIP,
                mtime: Some(1)
            }
        );

        // Reset clears devices and invalidates cached IRQ state.
        bus.reset_devices();
        assert_eq!(
            bus.poll_irqs(),
            BusIrqState {
                mip: 0,
                mtime: Some(0)
            }
        );
    }

    #[test]
    fn poll_irqs_handles_custom_interior_mutable_and_duplicate_devices() {
        use std::cell::Cell;
        use std::rc::Rc;

        struct CellIrqDevice(Rc<Cell<bool>>);
        impl Device for CellIrqDevice {
            fn read(&mut self, _offset: u64, _len: u64) -> Result<u64, BusError> {
                Ok(self.0.get() as u64)
            }
            fn write(&mut self, _offset: u64, _len: u64, value: u64) -> Result<(), BusError> {
                self.0.set(value != 0);
                Ok(())
            }
            fn irq_pending(&self) -> bool {
                self.0.get()
            }
            fn as_any(&self) -> &dyn Any {
                self
            }
            fn as_any_mut(&mut self) -> &mut dyn Any {
                self
            }
        }

        const PLIC_BASE: u64 = 0x0C00_0000;
        const CLINT_BASE: u64 = 0x0200_0000;
        const UART1_BASE: u64 = 0x1000_0000;
        const UART2_BASE: u64 = 0x1000_2000;
        const CUSTOM_BASE: u64 = 0x1000_3000;

        let flag = Rc::new(Cell::new(false));
        let mut bus = Bus::new();
        bus.attach(CLINT_BASE, 0x1_0000, Box::new(Clint::new()));
        bus.attach(PLIC_BASE, 0x40_0000, Box::new(Plic::new()));
        bus.attach_with_irq(UART1_BASE, 0x1000, 10, Box::new(Uart16550::new()));
        bus.attach_with_irq(UART2_BASE, 0x1000, 11, Box::new(Uart16550::new()));
        bus.attach_with_irq(
            CUSTOM_BASE,
            0x1000,
            12,
            Box::new(CellIrqDevice(Rc::clone(&flag))),
        );

        // Both UARTs remain addressable via `device()` while `uart()` tracks the latest.
        assert!(bus.device::<Uart16550>(UART1_BASE).is_some());
        assert!(bus.device::<Uart16550>(UART2_BASE).is_some());
        assert!(bus.uart().is_some());

        // `insert_ram` at an already-slotted base preserves the slotted device.
        bus.insert_ram(UART2_BASE, vec![0; 0x1000]);
        assert!(bus.is_mmio(UART2_BASE));

        // Enable IRQs 10 and 12 on M-context.
        bus.write(PLIC_BASE + 4 * 10, 4, 3, Access::Store).unwrap();
        bus.write(PLIC_BASE + 4 * 12, 4, 3, Access::Store).unwrap();
        bus.write(PLIC_BASE + 0x2000, 4, (1 << 10) | (1 << 12), Access::Store)
            .unwrap();
        assert_eq!(bus.poll_irqs().mip, 0);

        // Interior-mutable custom device asserts without any &mut Bus call.
        flag.set(true);
        assert_eq!(bus.poll_irqs().mip, MIP_MEIP);
        assert_eq!(
            bus.read(PLIC_BASE + 0x20_0004, 4, Access::Load).unwrap(),
            12
        );
        flag.set(false);
        assert_eq!(bus.poll_irqs().mip, 0);

        // Demoted first UART still drives its PLIC IRQ line.
        bus.device_mut::<Uart16550>(UART1_BASE)
            .unwrap()
            .write(crate::uart::UART_REG_IER_DLM, 1, crate::uart::IER_ETBEI as u64)
            .unwrap();
        assert_eq!(bus.poll_irqs().mip, MIP_MEIP);
        assert_eq!(
            bus.read(PLIC_BASE + 0x20_0004, 4, Access::Load).unwrap(),
            10
        );

        // Overwriting CLINT_BASE with another device clears the CLINT slot.
        bus.attach(CLINT_BASE, 0x1000, Box::new(Ram::new(0x1000)));
        assert!(bus.clint().is_none());
        assert_eq!(bus.poll_irqs().mtime, None);
    }
}
