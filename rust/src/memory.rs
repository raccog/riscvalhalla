use std::collections::BTreeMap;

use crate::elf::{ET_EXEC, Elf, PT_LOAD};
use crate::trap::{Exception, Trap};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    Fetch,
    Load,
    Store,
}

fn access_fault(access: Access, addr: u64) -> Trap {
    let cause = match access {
        Access::Fetch => Exception::InstrAccess,
        Access::Load => Exception::LoadAccess,
        Access::Store => Exception::StoreAccess,
    };
    Trap::exception(cause, addr)
}

#[derive(Debug, Clone)]
pub struct MemRegion {
    pub base: u64,
    pub size: u64,
    pub data: Vec<u8>,
}

impl MemRegion {
    pub fn new(base: u64, size: u64) -> Self {
        Self {
            base,
            size,
            data: vec![0; size as usize],
        }
    }

    pub fn contains(&self, addr: u64, len: u64) -> bool {
        len != 0 && len <= self.size && addr >= self.base && (addr - self.base) <= (self.size - len)
    }

    pub fn fetch(&self, pc: u64) -> Result<u32, Trap> {
        if !self.contains(pc, 2) {
            return Err(Trap::exception(Exception::InstrAccess, pc));
        }
        // A full instruction is 32 bits, but a compressed one at the end of a
        // region only has 16 bits behind it; let the decoder decide the width.
        let width = 4u64.min(self.base + self.size - pc);
        if width < 2 {
            return Err(Trap::exception(Exception::InstrAccess, pc));
        }
        let off = (pc - self.base) as usize;
        let mut instr = 0u32;
        for i in 0..width as usize {
            instr |= (self.data[off + i] as u32) << (8 * i);
        }
        Ok(instr)
    }

    pub fn read(&self, addr: u64, len: u64, access: Access) -> Result<u64, Trap> {
        if !self.contains(addr, len) {
            return Err(access_fault(access, addr));
        }
        let off = (addr - self.base) as usize;
        let mut value = 0u64;
        for i in 0..len as usize {
            value |= (self.data[off + i] as u64) << (8 * i);
        }
        Ok(value)
    }

    pub fn write(&mut self, addr: u64, len: u64, value: u64, access: Access) -> Result<(), Trap> {
        if !self.contains(addr, len) {
            return Err(access_fault(access, addr));
        }
        let off = (addr - self.base) as usize;
        for i in 0..len as usize {
            self.data[off + i] = (value >> (8 * i)) as u8;
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Default)]
pub struct Memory {
    pub regions: BTreeMap<u64, MemRegion>,
}

impl Memory {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_region(&mut self, base: u64, size: u64) {
        self.insert_region(MemRegion::new(base, size));
    }

    pub fn insert_region(&mut self, region: MemRegion) {
        // Match std::map::insert semantics: do not overwrite an existing base.
        self.regions.entry(region.base).or_insert(region);
    }

    pub fn contains(&self, addr: u64, len: u64) -> bool {
        self.regions.values().any(|r| r.contains(addr, len))
    }

    pub fn fetch(&self, pc: u64) -> Result<u32, Trap> {
        if pc & 1 != 0 {
            return Err(Trap::exception(Exception::InstrMisalign, pc));
        }
        for region in self.regions.values() {
            if region.contains(pc, 2) {
                return region.fetch(pc);
            }
        }
        Err(Trap::exception(Exception::InstrAccess, pc))
    }

    pub fn read(&self, addr: u64, len: u64, access: Access) -> Result<u64, Trap> {
        for region in self.regions.values() {
            if region.contains(addr, len) {
                return region.read(addr, len, access);
            }
        }
        Err(access_fault(access, addr))
    }

    pub fn write(&mut self, addr: u64, len: u64, value: u64, access: Access) -> Result<(), Trap> {
        for region in self.regions.values_mut() {
            if region.contains(addr, len) {
                return region.write(addr, len, value, access);
            }
        }
        Err(access_fault(access, addr))
    }

    pub fn load_elf(&mut self, elf: &Elf) -> Result<(), &'static str> {
        if elf.header.kind != ET_EXEC {
            return Err("tried to load a non-executable ELF file");
        }
        for segment in &elf.segments {
            if segment.header.kind == PT_LOAD {
                let mut region = MemRegion::new(segment.header.paddr, segment.header.memsz);
                region.data = segment.data.clone();
                self.insert_region(region);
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
        let mut mem = Memory::new();
        mem.add_region(0x8000_0000, 0x1000);
        mem.write(0x8000_0008, 8, 0xdead_beef_cafe_babe, Access::Store)
            .unwrap();
        assert_eq!(
            mem.read(0x8000_0008, 8, Access::Load).unwrap(),
            0xdead_beef_cafe_babe
        );
    }

    #[test]
    fn unmapped_access_reports_matching_cause() {
        let mem = Memory::new();
        assert_eq!(
            mem.read(0x1000, 4, Access::Load),
            Err(Trap::exception(Exception::LoadAccess, 0x1000))
        );
        assert_eq!(
            mem.read(0x1000, 4, Access::Store),
            Err(Trap::exception(Exception::StoreAccess, 0x1000))
        );
    }
}
