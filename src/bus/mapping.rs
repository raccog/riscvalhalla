use super::*;

impl Bus {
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
        self.extra_tick_devices.retain(|&b| b != base);
    }

    pub(super) fn demote_slot<T: Device + 'static>(&mut self, slot: MappedSlot<T>) {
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
            if let Some(prev) = self.clint.replace(MappedSlot::new(base, size, irq, clint)) {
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
        if device.needs_tick() {
            self.extra_tick_devices.push(base);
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
}
