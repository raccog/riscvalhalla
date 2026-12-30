use super::*;

impl Hart {
    pub fn store(&mut self, addr: u64, len: u64, value: u64) -> Result<(), Trap> {
        if self.csrs.user_tags() {
            self.check_tags(addr, len, Access::Store)?;
        }
        let (vaddr, paddr) = self.translate_access(addr, Access::Store)?;
        let offset = vaddr & (PAGE_SIZE - 1);
        if offset + len <= PAGE_SIZE {
            self.bus
                .write(paddr, len, value, Access::Store)
                .map_err(|mut trap| {
                    trap.val = vaddr;
                    trap
                })?;
            if self.bus.is_mmio(paddr) {
                self.sync_bus_state();
            }
            self.log_store(vaddr, len, value);
            return Ok(());
        }

        let low_len = PAGE_SIZE - offset;
        let (high_va, high_pa) =
            self.translate_access(addr.wrapping_add(low_len), Access::Store)?;
        // Check that memory backs both physical halves before writing
        // either so a fault on the second page never leaves a partial store.
        if !self.bus.contains(paddr, low_len) {
            return Err(Trap::exception(Exception::StoreAccess, vaddr));
        }
        if !self.bus.contains(high_pa, len - low_len) {
            return Err(Trap::exception(Exception::StoreAccess, high_va));
        }
        self.bus
            .write(paddr, low_len, value, Access::Store)
            .map_err(|mut trap| {
                trap.val = vaddr;
                trap
            })?;
        self.bus
            .write(
                high_pa,
                len - low_len,
                value >> (low_len * 8),
                Access::Store,
            )
            .map_err(|mut trap| {
                trap.val = high_va;
                trap
            })?;
        if self.bus.is_mmio(paddr) || self.bus.is_mmio(high_pa) {
            self.sync_bus_state();
        }
        self.log_store(vaddr, low_len, value);
        self.log_store(high_va, len - low_len, value >> (low_len * 8));

        Ok(())
    }

    #[inline]
    pub(crate) fn log_store(&mut self, vaddr: u64, len: u64, data: u64) {
        if let Some(log) = &mut self.store_log {
            log.push(Store::new(vaddr, len, data));
        }
    }

    /// Validates store translation and backing memory for a naturally
    /// aligned access without writing, returning the translated physical
    /// address. Used by SC so a failing store-conditional still raises
    /// page/access faults.
    pub fn check_store(&mut self, addr: u64, len: u64) -> Result<u64, Trap> {
        if self.csrs.user_tags() {
            self.check_tags(addr, len, Access::Store)?;
        }
        let (vaddr, paddr) = self.translate_access(addr, Access::Store)?;
        if !self.bus.contains(paddr, len) {
            return Err(Trap::exception(Exception::StoreAccess, vaddr));
        }
        Ok(paddr)
    }

    /// Checks whether the current privilege mode is allowed to execute a CBO
    /// instruction gated by `mask` in `menvcfg`/`senvcfg`.
    pub(super) fn cbo_permitted(&self, mask: u64) -> bool {
        match self.csrs.privilege {
            Privilege::Machine => true,
            Privilege::Supervisor => (self.csrs.regs[MENVCFG as usize] & mask) != 0,
            Privilege::User => {
                (self.csrs.regs[MENVCFG as usize] & mask) != 0
                    && (self.csrs.regs[SENVCFG as usize] & mask) != 0
            }
        }
    }

    /// Translates and validates physical backing for Zicbom (`cbo.inval`,
    /// `cbo.clean`, `cbo.flush`). Per CMO spec, management ops are permitted
    /// whenever load or store is permitted (checking A but not D), and any
    /// fault reports a Store/AMO cause with the masked address before block alignment.
    pub(super) fn exec_cbo_manage(&mut self, addr: u64) -> Result<(), Trap> {
        self.check_block_is_no_tag(addr)?;
        let (vaddr, paddr) = self
            .translate_access(addr, Access::Load)
            .map_err(|mut trap| {
                trap.code = match trap.code {
                    c if c == Exception::LoadPage as u64 => Exception::StorePage as u64,
                    c if c == Exception::LoadAccess as u64 => Exception::StoreAccess as u64,
                    other => other,
                };
                trap
            })?;
        let block_paddr = paddr & !(CACHE_BLOCK_SIZE - 1);
        if !self.bus.contains_range(block_paddr, CACHE_BLOCK_SIZE) {
            return Err(Trap::exception(Exception::StoreAccess, vaddr));
        }
        Ok(())
    }

    /// Translates and zeroes the cache block containing `addr` for Zicboz
    /// (`cbo.zero`). Requires store permission (W, A, D)
    /// and writable RAM backing across the whole block (matching
    /// `supports_cbo_zero` in sail.json).
    pub(super) fn exec_cbo_zero(&mut self, addr: u64) -> Result<(), Trap> {
        self.check_block_is_no_tag(addr)?;
        let (vaddr, paddr) = self.translate_access(addr, Access::Store)?;
        if self.csrs.user_tags() {
            self.check_tags(addr, CACHE_BLOCK_SIZE, Access::Store)?;
        }
        let block_paddr = paddr & !(CACHE_BLOCK_SIZE - 1);
        self.bus
            .zero_ram(block_paddr, CACHE_BLOCK_SIZE)
            .map_err(|_| Trap::exception(Exception::StoreAccess, vaddr))?;
        if self.store_log.is_some() {
            let block = vaddr & !(CACHE_BLOCK_SIZE - 1);
            for offset in (0..CACHE_BLOCK_SIZE).step_by(8) {
                self.log_store(block + offset, 8, 0);
            }
        }
        Ok(())
    }
}
