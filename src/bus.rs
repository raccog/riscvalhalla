use std::any::Any;
use std::collections::BTreeMap;

use crate::clint::Clint;
use crate::csr::{MIP_MEIP, MIP_MSIP, MIP_MTIP, MIP_SEIP};
use crate::elf::{ET_EXEC, Elf, PT_LOAD};
use crate::plic::{PLIC_CONTEXT_M, PLIC_CONTEXT_S, Plic};
use crate::trap::{Exception, Trap};
use crate::uart::Uart16550;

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

    fn is_ram(&self) -> bool {
        false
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

    fn in_bounds(&self, offset: u64, len: u64) -> bool {
        let size = self.len();
        len != 0 && len <= 8 && len <= size && offset <= size - len
    }
}

impl Device for Ram {
    fn read(&mut self, offset: u64, len: u64) -> Result<u64, BusError> {
        if !self.in_bounds(offset, len) {
            return Err(BusError);
        }
        let off = offset as usize;
        let mut value = 0u64;
        for i in 0..len as usize {
            value |= (self.data[off + i] as u64) << (8 * i);
        }
        Ok(value)
    }

    fn write(&mut self, offset: u64, len: u64, value: u64) -> Result<(), BusError> {
        if !self.in_bounds(offset, len) {
            return Err(BusError);
        }
        let off = offset as usize;
        for i in 0..len as usize {
            self.data[off + i] = (value >> (8 * i)) as u8;
        }
        Ok(())
    }

    fn fetch(&self, offset: u64) -> Result<u32, BusError> {
        let size = self.len();
        if size < 2 || offset > size - 2 {
            return Err(BusError);
        }
        // A full instruction is 32 bits, but a compressed one at the end of a
        // region only has 16 bits behind it; let the decoder decide the width.
        let width = 4u64.min(size - offset);
        let off = offset as usize;
        let mut instr = 0u32;
        for i in 0..width as usize {
            instr |= (self.data[off + i] as u32) << (8 * i);
        }
        Ok(instr)
    }

    fn is_ram(&self) -> bool {
        true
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
    irq: Option<u32>,
    device: Box<dyn Device>,
}

impl MappedDevice {
    fn contains(&self, addr: u64, len: u64) -> bool {
        len != 0 && len <= self.size && addr >= self.base && (addr - self.base) <= (self.size - len)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BusIrqState {
    pub mip: u64,
    pub mtime: Option<u64>,
}

#[derive(Default)]
pub struct Bus {
    devices: BTreeMap<u64, MappedDevice>,
    clint_base: Option<u64>,
    plic_base: Option<u64>,
    uart_base: Option<u64>,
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
        self.devices.entry(base).or_insert_with(|| MappedDevice {
            base,
            size,
            irq: None,
            device: Box::new(Ram::from_bytes(data)),
        });
    }

    pub fn attach(&mut self, base: u64, size: u64, device: Box<dyn Device>) {
        self.attach_entry(base, size, None, device);
    }

    pub fn attach_with_irq(&mut self, base: u64, size: u64, irq: u32, device: Box<dyn Device>) {
        self.attach_entry(base, size, Some(irq), device);
    }

    fn attach_entry(&mut self, base: u64, size: u64, irq: Option<u32>, device: Box<dyn Device>) {
        if device.as_any().is::<Clint>() {
            self.clint_base = Some(base);
        }
        if device.as_any().is::<Plic>() {
            self.plic_base = Some(base);
        }
        if device.as_any().is::<Uart16550>() {
            self.uart_base = Some(base);
        }
        self.devices.insert(
            base,
            MappedDevice {
                base,
                size,
                irq,
                device,
            },
        );
    }

    pub fn ram_ranges(&self) -> Vec<(u64, u64)> {
        self.devices
            .values()
            .filter(|m| m.device.is_ram())
            .map(|m| (m.base, m.size))
            .collect()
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
        self.find(addr, len).is_some()
    }

    pub fn is_mmio(&self, addr: u64) -> bool {
        self.find(addr, 1).is_some_and(|m| !m.device.is_ram())
    }

    /// Fetches a single 16-bit instruction parcel without touching `pc + 2`.
    pub fn fetch_half(&self, pc: u64) -> Result<u16, Trap> {
        if pc & 1 != 0 {
            return Err(Trap::exception(Exception::InstrMisalign, pc));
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

    pub fn fetch(&self, pc: u64) -> Result<u32, Trap> {
        if pc & 1 != 0 {
            return Err(Trap::exception(Exception::InstrMisalign, pc));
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

    pub fn read(&mut self, addr: u64, len: u64, access: Access) -> Result<u64, Trap> {
        let Some(entry) = self.find_mut(addr, len) else {
            return Err(access_fault(access, addr));
        };
        let off = addr - entry.base;
        entry
            .device
            .read(off, len)
            .map_err(|_| access_fault(access, addr))
    }

    pub fn write(&mut self, addr: u64, len: u64, value: u64, access: Access) -> Result<(), Trap> {
        let Some(entry) = self.find_mut(addr, len) else {
            return Err(access_fault(access, addr));
        };
        let off = addr - entry.base;
        entry
            .device
            .write(off, len, value)
            .map_err(|_| access_fault(access, addr))
    }

    pub fn tick(&mut self) {
        for entry in self.devices.values_mut() {
            entry.device.tick();
        }
    }

    pub fn reset_devices(&mut self) {
        for entry in self.devices.values_mut() {
            if !entry.device.is_ram() {
                entry.device.reset();
            }
        }
    }

    /// Propagate external device interrupt lines into the PLIC and sample the
    /// hardware-driven `mip` bits (`MSIP`, `MTIP`, `SEIP`, `MEIP`) and `mtime`.
    pub fn poll_irqs(&mut self) -> BusIrqState {
        let mut mip = 0u64;
        let mut mtime = None;

        if let Some(plic_base) = self.plic_base {
            let irq_lines: Vec<(u32, bool)> = self
                .devices
                .values()
                .filter_map(|m| m.irq.map(|id| (id, m.device.irq_pending())))
                .collect();
            if let Some(plic) = self.device_mut::<Plic>(plic_base) {
                for (id, asserted) in irq_lines {
                    plic.set_irq(id, asserted);
                }
                if plic.context_irq(PLIC_CONTEXT_M) {
                    mip |= MIP_MEIP;
                }
                if plic.context_irq(PLIC_CONTEXT_S) {
                    mip |= MIP_SEIP;
                }
            }
        }

        if let Some(clint_base) = self.clint_base
            && let Some(clint) = self.device::<Clint>(clint_base)
        {
            if clint.msip() {
                mip |= MIP_MSIP;
            }
            if clint.mtip() {
                mip |= MIP_MTIP;
            }
            mtime = Some(clint.mtime());
        }

        BusIrqState { mip, mtime }
    }

    pub fn device<T: Device + 'static>(&self, base: u64) -> Option<&T> {
        self.devices
            .get(&base)
            .and_then(|m| m.device.as_any().downcast_ref::<T>())
    }

    pub fn device_mut<T: Device + 'static>(&mut self, base: u64) -> Option<&mut T> {
        self.devices
            .get_mut(&base)
            .and_then(|m| m.device.as_any_mut().downcast_mut::<T>())
    }

    pub fn clint(&self) -> Option<&Clint> {
        self.clint_base.and_then(|b| self.device::<Clint>(b))
    }

    pub fn clint_mut(&mut self) -> Option<&mut Clint> {
        self.clint_base
            .and_then(|b| self.device_mut::<Clint>(b))
    }

    pub fn plic(&self) -> Option<&Plic> {
        self.plic_base.and_then(|b| self.device::<Plic>(b))
    }

    pub fn plic_mut(&mut self) -> Option<&mut Plic> {
        self.plic_base.and_then(|b| self.device_mut::<Plic>(b))
    }

    pub fn uart(&self) -> Option<&Uart16550> {
        self.uart_base.and_then(|b| self.device::<Uart16550>(b))
    }

    pub fn uart_mut(&mut self) -> Option<&mut Uart16550> {
        self.uart_base
            .and_then(|b| self.device_mut::<Uart16550>(b))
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
}
