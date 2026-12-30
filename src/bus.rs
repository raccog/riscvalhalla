mod access;
mod devices;
mod mapping;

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
    fn needs_tick(&self) -> bool {
        false
    }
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
    extra_tick_devices: Vec<u64>,
    /// Filled only while a `Recorder` watches a step. RAM accesses never look
    /// at it.
    pub(crate) device_log: Option<Box<DeviceLog>>,
}

impl Bus {
    pub fn new() -> Self {
        Self::default()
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
            extra_tick_devices,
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
            extra_tick_devices: extra_tick_devices.clone(),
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
mod tests;
