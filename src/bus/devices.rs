use super::*;

impl Bus {
    pub(super) fn service_virtio_slot(&mut self) {
        let Some(mut slot) = self.virtio.take() else {
            return;
        };
        slot.device.process_queue(self);
        self.virtio = Some(slot);
    }

    pub(super) fn service_virtio(&mut self, base: u64) {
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
        let ram = entry
            .device
            .as_any()
            .downcast_ref::<Ram>()
            .ok_or(BusError)?;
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
        if !self.extra_tick_devices.is_empty() {
            for &base in &self.extra_tick_devices {
                if let Some(m) = self.devices.get_mut(&base) {
                    m.device.tick();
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
}
