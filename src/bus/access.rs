use super::*;

impl Bus {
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

    pub(super) fn find(&self, addr: u64, len: u64) -> Option<&MappedDevice> {
        self.devices
            .range(..=addr)
            .rev()
            .map(|(_, m)| m)
            .find(|m| m.contains(addr, len))
    }

    pub(super) fn find_mut(&mut self, addr: u64, len: u64) -> Option<&mut MappedDevice> {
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
}
