use super::*;

impl Hart {
    pub(crate) fn access_fault(access: Access, vaddr: u64) -> Trap {
        let cause = match access {
            Access::Fetch => Exception::InstrAccess,
            Access::Load => Exception::LoadAccess,
            Access::Store => Exception::StoreAccess,
        };
        Trap::exception(cause, vaddr)
    }

    pub(crate) fn page_fault(&self, vaddr: u64, access: Access) -> Trap {
        match access {
            Access::Fetch => Trap::exception(Exception::InstrPage, vaddr),
            Access::Load => Trap::exception(Exception::LoadPage, vaddr),
            Access::Store => Trap::exception(Exception::StorePage, vaddr),
        }
    }

    /// Return the masked address and effective privilege for an explicit data
    /// access. MPRV selects the privilege for both masking and translation.
    pub fn data_address(&self, addr: u64) -> (u64, Privilege) {
        let mstatus = self.csrs.regs[MSTATUS as usize];
        let privilege = if self.csrs.privilege == Privilege::Machine && mstatus & MSTATUS_MPRV != 0
        {
            Privilege::from_bits(mstatus >> MSTATUS_MPP_SHIFT).unwrap_or(Privilege::User)
        } else {
            self.csrs.privilege
        };

        // Ssnpm controls only U-mode data accesses. MXR suppresses masking
        // even in Bare mode, where it has no effect on page permissions.
        if privilege != Privilege::User || mstatus & MSTATUS_MXR != 0 {
            return (addr, privilege);
        }
        (self.mask_user_address(addr), privilege)
    }

    /// Clears or replaces the bits of a U-mode address that `senvcfg.PMM` says to ignore.
    pub(crate) fn mask_user_address(&self, addr: u64) -> u64 {
        let pmlen = match self.csrs.regs[SENVCFG as usize] & SENVCFG_PMM_MASK {
            SENVCFG_PMM_7 => 7,
            SENVCFG_PMM_16 => 16,
            _ => return addr,
        };
        if self.csrs.regs[SATP as usize] >> SATP_MODE_SHIFT == SATP_MODE_BARE {
            addr & (u64::MAX >> pmlen)
        } else {
            // Only the tag bits are replaced. Sv39 still checks the remaining
            // high bits for a canonical address before consulting the TLB.
            sext(addr, 64 - pmlen) as u64
        }
    }

    pub fn translate(&mut self, bus: &mut Bus, addr: u64, access: Access) -> Result<u64, Trap> {
        self.translate_access(bus, addr, access)
            .map(|(_, paddr)| paddr)
    }

    /// The physical address of `vaddr`, which no pointer masking is applied to, with the
    /// flags of its page.
    pub(crate) fn translate_flags(
        &mut self,
        bus: &mut Bus,
        vaddr: u64,
        access: Access,
    ) -> Result<(u64, u16), Trap> {
        let privilege = if access == Access::Fetch {
            self.csrs.privilege
        } else {
            self.data_address(vaddr).1
        };
        let mstatus = self.csrs.regs[MSTATUS as usize];
        self.translate_as(bus, vaddr, access, privilege, mstatus)
    }

    /// Return the address reported in `mtval`/`stval` on a fault, and the physical
    /// address. Instruction fetches bypass MPRV and pointer masking.
    pub(super) fn translate_access(
        &mut self,
        bus: &mut Bus,
        addr: u64,
        access: Access,
    ) -> Result<(u64, u64), Trap> {
        let (vaddr, privilege) = if access == Access::Fetch {
            (addr, self.csrs.privilege)
        } else {
            self.data_address(addr)
        };
        let mstatus = self.csrs.regs[MSTATUS as usize];
        self.translate_as(bus, vaddr, access, privilege, mstatus)
            .map(|(paddr, _)| (vaddr, paddr))
    }

    /// Translates for `privilege`, as `mstatus` has SUM and MXR. With the physical address
    /// come the flags of the page, as the TLB keeps them, or 0 without paging.
    #[inline]
    pub(crate) fn translate_as(
        &mut self,
        bus: &mut Bus,
        vaddr: u64,
        access: Access,
        privilege: Privilege,
        mstatus: u64,
    ) -> Result<(u64, u16), Trap> {
        let satp = self.csrs.regs[SATP as usize];
        let mode = satp >> SATP_MODE_SHIFT;
        if privilege == Privilege::Machine || mode == SATP_MODE_BARE {
            return Ok((vaddr, 0));
        }

        if sext(vaddr, 39) != (vaddr as i64) {
            return Err(self.page_fault(vaddr, access));
        }

        let asid = ((satp & SATP_ASID_MASK) >> SATP_ASID_SHIFT) as u16;
        let satp_ppn = satp & SATP_PPN_MASK;
        if let Some(hit) = self
            .tlb
            .lookup_leaf(vaddr, asid, satp_ppn, access, privilege, mstatus)
        {
            return Ok(hit);
        }
        if let Some(pinned) = self.pinned.iter().find(|p| p.is_for(vaddr, access)) {
            return pinned
                .result
                .map(|(page, flags)| (page | vaddr & (PAGE_SIZE - 1), flags))
                .map_err(|trap| Trap { val: vaddr, ..trap });
        }

        let mut root = satp_ppn << PAGE_SHIFT;
        let menvcfg = self.csrs.regs[MENVCFG as usize];
        let pbmte = (menvcfg & MENVCFG_PBMTE) != 0;
        let reserved = if self.csrs.zimt {
            PTE_RESERVED_MASK & !PTE_MTAG
        } else {
            PTE_RESERVED_MASK
        };
        for i in (0..PAGE_LEVELS).rev() {
            let vpn = (vaddr >> (PAGE_VPN_BITS * i + PAGE_SHIFT as u64)) & PAGE_VPN_MASK;
            let pte_addr = root + vpn * PTE_SIZE;
            let pte = bus.read(pte_addr, PTE_SIZE, access).map_err(|mut trap| {
                // A fault reading a PTE reports the virtual address that
                // started the walk, not the PTE's physical address.
                trap.val = vaddr;
                trap
            })?;

            let readable = (pte & PTE_R) != 0;
            let writeable = (pte & PTE_W) != 0;
            // Write-without-read is reserved
            if (pte & PTE_V) == 0 || (!readable && writeable) || (pte & reserved) != 0 {
                return Err(self.page_fault(vaddr, access));
            }
            if pte & PTE_N != 0 && self.csrs.isa.is_some_and(|isa| !isa.b) {
                return Err(self.page_fault(vaddr, access));
            }

            // Neither R nor X means this PTE points to the next level
            if !readable && (pte & PTE_X) == 0 {
                // N, PBMT and MTAG are reserved on non-leaves even with their extensions
                // enabled.
                if (pte & (PTE_D | PTE_A | PTE_U | PTE_PBMT_MASK | PTE_N | PTE_MTAG)) != 0 {
                    return Err(self.page_fault(vaddr, access));
                }
                root = ((pte >> PTE_PPN_SHIFT) & PTE_PPN_MASK) << PAGE_SHIFT;
                continue;
            }

            // Svpbmt: leaf PTE PBMT bits are reserved (must be 0) while menvcfg.PBMTE=0,
            // and encoding 0b11 is always reserved.
            let pbmt = (pte & PTE_PBMT_MASK) >> PTE_PBMT_SHIFT;
            if pbmt != PTE_PBMT_PMA && (!pbmte || pbmt == PTE_PBMT_RESERVED) {
                return Err(self.page_fault(vaddr, access));
            }

            let mut ppn = (pte >> PTE_PPN_SHIFT) & PTE_PPN_MASK;
            if pte & PTE_N != 0 {
                // Svnapot 1.0 defines only 64 KiB regions at level 0.
                if i != 0 || ppn & NAPOT_64K_PPN_MASK != NAPOT_64K_PPN_ENCODING {
                    return Err(self.page_fault(vaddr, access));
                }
                // Cache just this 4 KiB translation.
                ppn = (ppn & !NAPOT_64K_PPN_MASK) | (vpn & NAPOT_64K_PPN_MASK);
            }
            let low = (1 << (PAGE_VPN_BITS * i)) - 1;
            if (ppn & low) != 0 {
                return Err(self.page_fault(vaddr, access));
            }

            let mut flags = (pte & 0xff) as u16;
            if pte & PTE_MTAG != 0 {
                flags |= LEAF_MTAG;
            }
            if pbmt == PTE_PBMT_IO {
                flags |= LEAF_IO;
            }
            if !pte_permits(flags, access, privilege, mstatus) {
                return Err(self.page_fault(vaddr, access));
            }

            let pa_base = ppn << PAGE_SHIFT;
            self.tlb
                .insert(i as u8, vaddr, pa_base, satp_ppn, asid, flags);

            let offset_mask = (1u64 << (PAGE_SHIFT as u64 + PAGE_VPN_BITS * i)) - 1;
            return Ok((pa_base | (vaddr & offset_mask), flags));
        }

        Err(self.page_fault(vaddr, access))
    }

    pub fn fetch_instr(&mut self, bus: &mut Bus, vaddr: u64) -> Result<u32, Trap> {
        if (vaddr & 0b1) != 0 {
            return Err(Trap::exception(Exception::InstrMisalign, vaddr));
        }
        let offset = vaddr & (PAGE_SIZE - 1);
        if offset <= PAGE_SIZE - 4 {
            let paddr = self.translate(bus, vaddr, Access::Fetch)?;
            if (paddr & 0b11) == 0 {
                return bus.fetch(paddr).map_err(|mut trap| {
                    trap.val = vaddr.wrapping_add(trap.val.wrapping_sub(paddr));
                    trap
                });
            }
            // Never fetch the upper half for a compressed instruction.
            let low = bus.fetch_half(paddr).map_err(|mut trap| {
                trap.val = vaddr;
                trap
            })?;
            if (low & 0b11) != 0b11 {
                return Ok(low as u32);
            }
            let high_va = vaddr.wrapping_add(2);
            let high_pa = paddr.wrapping_add(2);
            let high = bus.fetch_half(high_pa).map_err(|mut trap| {
                trap.val = high_va;
                trap
            })?;
            return Ok((low as u32) | ((high as u32) << 16));
        }

        let low_pa = self.translate(bus, vaddr, Access::Fetch)?;
        let low = bus.fetch_half(low_pa).map_err(|mut trap| {
            trap.val = vaddr;
            trap
        })?;
        // A 16-bit compressed instruction at the last two bytes of a page must
        // not translate or fetch the following page.
        if (low & 0b11) != 0b11 {
            return Ok(low as u32);
        }

        let high_va = vaddr.wrapping_add(2);
        let high_pa = self.translate(bus, high_va, Access::Fetch)?;
        let high = bus.fetch_half(high_pa).map_err(|mut trap| {
            trap.val = high_va;
            trap
        })?;

        Ok((low as u32) | ((high as u32) << 16))
    }

    /// AMOs pass `Access::Store` for their read half so faults report a store/AMO cause.
    pub fn load(
        &mut self,
        bus: &mut Bus,
        addr: u64,
        len: u64,
        access: Access,
    ) -> Result<u64, Trap> {
        if self.csrs.user_tags() {
            self.check_tags(bus, addr, len, access)?;
        }
        let (vaddr, paddr) = self.translate_access(bus, addr, access)?;
        let offset = vaddr & (PAGE_SIZE - 1);
        if offset + len <= PAGE_SIZE {
            let val = bus.read(paddr, len, access).map_err(|mut trap| {
                trap.val = vaddr;
                trap
            })?;
            if bus.is_mmio(paddr) {
                self.sync_bus_state(bus);
            }
            return Ok(val);
        }

        // Each half is masked independently, including a carry into the tag.
        let low_len = PAGE_SIZE - offset;
        let (high_va, high_pa) = self.translate_access(bus, addr.wrapping_add(low_len), access)?;
        if !bus.contains(paddr, low_len) {
            return Err(Self::access_fault(access, vaddr));
        }
        if !bus.contains(high_pa, len - low_len) {
            return Err(Self::access_fault(access, high_va));
        }
        let low = bus.read(paddr, low_len, access).map_err(|mut trap| {
            trap.val = vaddr;
            trap
        })?;
        let high = bus
            .read(high_pa, len - low_len, access)
            .map_err(|mut trap| {
                trap.val = high_va;
                trap
            })?;
        if bus.is_mmio(paddr) || bus.is_mmio(high_pa) {
            self.sync_bus_state(bus);
        }

        Ok(low | (high << (8 * low_len)))
    }
}
