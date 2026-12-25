use crate::bus::{Access, Bus};
use crate::commit::Store;
use crate::csr::*;
use crate::decode::*;
use crate::elf::Elf;
use crate::float::*;
use crate::regs::{FloatRegisters, Registers, VectorRegisters};
use crate::tlb::{GTlb, Tlb, VsTlb, g_pte_permits_rwx, pte_permits_rwx, vs_pte_permits_rwx};
use crate::trap::{Exception, Interrupt, Trap};

/// Upper bound on cycles spent stalled inside WFI or WRS.NTO before retiring
/// so a stray wait with no armed interrupt cannot deadlock the simulator.
const WFI_MAX_WAIT: u64 = 2000;

/// Upper bound on cycles spent stalled inside WRS.STO (short timeout) before
/// retiring.
const WRS_STO_MAX_WAIT: u64 = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WaitKind {
    Wfi,
    WrsNto,
    WrsSto,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct WaitState {
    kind: WaitKind,
    waited: u64,
}

#[derive(Debug, Clone, Copy)]
struct PmpCtx {
    access: PmpAccess,
    fault: Access,
    privilege: Privilege,
    gva: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MemMode {
    Normal,
    Hlv,
    Hlvx,
    Hsv,
}

/// Architectural cache block size for Zic64b/Zicbom/Zicboz (matches
/// `CACHE_BLOCK_SIZE` in `riscvalhalla-rv64gc.yaml` and `cache_block_size_exp: 6`
/// in `sail.json`).
pub const CACHE_BLOCK_SIZE: u64 = 64;

/// The page that an address is on, or the fault that it gives.
#[derive(Clone, Copy, Debug)]
pub struct Pinned {
    pub vaddr: u64,
    pub access: Access,
    pub result: Result<u64, Trap>,
}

impl Pinned {
    fn is_for(&self, vaddr: u64, access: Access) -> bool {
        (self.vaddr ^ vaddr) & !(PAGE_SIZE - 1) == 0 && self.access == access
    }
}

pub struct Hart {
    pub bus: Bus,
    /// Whose interrupt lines of the CLINT and PLIC it looks at.
    pub id: usize,
    pub pc: u64,
    pub regs: Registers,
    pub fregs: FloatRegisters,
    pub vregs: VectorRegisters,
    pub csrs: Csrs,
    pub tlb: Tlb,
    /// Translations to use instead of a page-table walk, for a lockstep reference whose
    /// hart goes by PTEs that are no longer in memory. Not looked at on a TLB hit.
    pub pinned: Vec<Pinned>,
    pub vs_tlb: VsTlb,
    pub g_tlb: GTlb,
    pub halted: bool,

    pub reserve_valid: bool,
    pub reserve_addr: u64,
    pub reserve_size: u64,

    pub trapped: bool,
    pub last_trap: Option<Trap>,
    /// When true, Sv39 page-table walks atomically set PTE A (and D on store)
    /// bits in memory instead of raising Svade page faults (required by xv6-riscv).
    pub hw_ad_update: bool,

    /// The last instruction fetched, 16 or 32 bits wide.
    pub(crate) last_insn: u32,
    /// Where stores are logged while a `Recorder` watches a step.
    pub(crate) store_log: Option<Vec<Store>>,

    wait: Option<WaitState>,
}

impl Default for Hart {
    fn default() -> Self {
        Self::new()
    }
}

impl Hart {
    pub fn new() -> Self {
        Self {
            bus: Bus::new(),
            id: 0,
            pc: 0,
            regs: Registers::default(),
            fregs: FloatRegisters::default(),
            vregs: VectorRegisters::default(),
            csrs: Csrs::new(),
            tlb: Tlb::new(),
            vs_tlb: VsTlb::new(),
            pinned: Vec::new(),
            g_tlb: GTlb::new(),
            halted: false,
            reserve_valid: false,
            reserve_addr: 0,
            reserve_size: 0,
            trapped: false,
            last_trap: None,
            hw_ad_update: false,
            last_insn: 0,
            store_log: None,
            wait: None,
        }
    }

    pub fn load_elf(&mut self, elf: &Elf) -> Result<(), &'static str> {
        self.bus.load_elf(elf)?;
        self.tlb.flush_all();
        self.vs_tlb.flush_all();
        self.g_tlb.flush_all();
        self.pc = elf.header.entry;
        Ok(())
    }

    pub fn load_elf_into_ram(
        &mut self,
        elf: &Elf,
        dram_base: u64,
        dram_size: u64,
    ) -> Result<(), &'static str> {
        self.bus.load_elf_into_ram(elf, dram_base, dram_size)?;
        self.tlb.flush_all();
        self.vs_tlb.flush_all();
        self.g_tlb.flush_all();
        self.pc = elf.header.entry;
        Ok(())
    }

    pub fn is_wfi(&self) -> bool {
        matches!(self.wait, Some(WaitState { kind: WaitKind::Wfi, .. }))
    }

    pub fn is_waiting(&self) -> bool {
        self.wait.is_some()
    }

    /// Retires a stalled WFI or WRS now. A lockstep reference sees only that
    /// the instruction retired, not how long it waited.
    pub(crate) fn finish_wait(&mut self) {
        if self.wait.take().is_some() {
            self.pc = self.pc.wrapping_add(4);
            self.csrs.tick_counters(true, false);
        }
    }

    pub fn reset(&mut self, entry: u64) {
        self.pc = entry;
        self.regs.clear();
        self.fregs.clear();
        self.vregs.clear();
        self.csrs.reset();
        self.tlb.reset();
        self.vs_tlb.reset();
        self.g_tlb.reset();
        self.bus.reset_devices();
        self.halted = false;
        self.reserve_valid = false;
        self.reserve_addr = 0;
        self.reserve_size = 0;
        self.trapped = false;
        self.last_trap = None;
        self.wait = None;
        self.sync_bus_state();
    }

    #[inline]
    pub fn sync_bus_state(&mut self) {
        let state = self.bus.poll_irqs();
        self.csrs.set_hw_mip(match self.id {
            0 => state.mip,
            id => self.bus.hart_lines(id),
        });
        if let Some(mtime) = state.mtime {
            self.csrs.regs[TIME as usize] = mtime;
        }
    }

    fn access_fault(access: Access, vaddr: u64, gva: bool) -> Trap {
        let cause = match access {
            Access::Fetch => Exception::InstrAccess,
            Access::Load => Exception::LoadAccess,
            Access::Store => Exception::StoreAccess,
        };
        Trap::guest_exception(cause, vaddr, gva)
    }

    #[inline]
    fn check_pmp_aligned(&self, paddr: u64, len: u64, vaddr: u64, ctx: PmpCtx) -> Result<(), Trap> {
        if !self.csrs.pmp_check(paddr, len, ctx.access, ctx.privilege) {
            return Err(Self::access_fault(ctx.fault, vaddr, ctx.gva));
        }
        Ok(())
    }

    #[inline]
    fn check_pmp_data(&self, paddr: u64, len: u64, vaddr: u64, ctx: PmpCtx) -> Result<(), Trap> {
        if len.is_power_of_two() && (paddr & (len - 1)) == 0 {
            return self.check_pmp_aligned(paddr, len, vaddr, ctx);
        }
        // Misaligned accesses split into the largest naturally-aligned chunks
        // (matching Sail's `default_allowed_within_exp = 0, byte_by_byte = false`).
        let mut off = 0u64;
        while off < len {
            let cur_pa = paddr.wrapping_add(off);
            let rem = len - off;
            let mut chunk = 1u64 << cur_pa.trailing_zeros().min(3);
            while chunk > rem {
                chunk >>= 1;
            }
            self.check_pmp_aligned(cur_pa, chunk, vaddr.wrapping_add(off), ctx)?;
            off += chunk;
        }
        Ok(())
    }

    fn page_fault(&self, vaddr: u64, access: Access, gva: bool) -> Trap {
        let cause = match access {
            Access::Fetch => Exception::InstrPage,
            Access::Load => Exception::LoadPage,
            Access::Store => Exception::StorePage,
        };
        Trap::guest_exception(cause, vaddr, gva)
    }

    fn guest_page_fault(&self, gva: u64, gpa: u64, access: Access, inst: u64) -> Trap {
        let cause = match access {
            Access::Fetch => Exception::InstrGuestPage,
            Access::Load => Exception::LoadGuestPage,
            Access::Store => Exception::StoreGuestPage,
        };
        Trap::guest_page_fault(cause, gva, gpa, inst)
    }

    fn effective_vmid(&self) -> u16 {
        let hgatp = self.csrs.regs[HGATP as usize];
        if hgatp >> HGATP_MODE_SHIFT == HGATP_MODE_BARE {
            0
        } else {
            ((hgatp & HGATP_VMID_MASK) >> HGATP_VMID_SHIFT) as u16
        }
    }

    fn data_address_mode(&self, addr: u64, mode: MemMode) -> (u64, Privilege, bool) {
        let mstatus = self.csrs.regs[MSTATUS as usize];
        let (privilege, virt) = match mode {
            MemMode::Hlv | MemMode::Hlvx | MemMode::Hsv => {
                let priv_eff = if (self.csrs.regs[HSTATUS as usize] & HSTATUS_SPVP) != 0 {
                    Privilege::Supervisor
                } else {
                    Privilege::User
                };
                (priv_eff, true)
            }
            MemMode::Normal => {
                if self.csrs.privilege == Privilege::Machine && (mstatus & MSTATUS_MPRV) != 0 {
                    let priv_eff = Privilege::from_bits(mstatus >> MSTATUS_MPP_SHIFT)
                        .unwrap_or(Privilege::User);
                    let v_eff = priv_eff != Privilege::Machine && (mstatus & MSTATUS_MPV) != 0;
                    (priv_eff, v_eff)
                } else {
                    (self.csrs.privilege, self.csrs.v)
                }
            }
        };

        // HLVX is an execute-like read and bypasses pointer masking; M-mode has no Smmpm.
        if mode == MemMode::Hlvx || privilege == Privilege::Machine {
            return (addr, privilege, virt);
        }
        let vsstatus = self.csrs.regs[VSSTATUS as usize];
        let mxr = (mstatus & MSTATUS_MXR) != 0 || (virt && (vsstatus & MSTATUS_MXR) != 0);
        if mxr {
            return (addr, privilege, virt);
        }
        // Ssnpm + Supm + H: henvcfg.PMM governs VS-mode, hstatus.HUPMM governs U-mode
        // HLV/HSV with SPVP=0, and senvcfg.PMM governs U/VU-mode (and M/HS HLV/HSV SPVP=0).
        let pmlen = if !virt && privilege == Privilege::Supervisor {
            return (addr, privilege, virt);
        } else if virt && privilege == Privilege::Supervisor {
            match self.csrs.effective_henvcfg() & SENVCFG_PMM_MASK {
                SENVCFG_PMM_7 => 7,
                SENVCFG_PMM_16 => 16,
                _ => return (addr, privilege, virt),
            }
        } else if self.csrs.privilege == Privilege::User
            && !self.csrs.v
            && mode != MemMode::Normal
        {
            match self.csrs.regs[HSTATUS as usize] & HSTATUS_HUPMM_MASK {
                HSTATUS_HUPMM_7 => 7,
                HSTATUS_HUPMM_16 => 16,
                _ => return (addr, privilege, virt),
            }
        } else {
            match self.csrs.regs[SENVCFG as usize] & SENVCFG_PMM_MASK {
                SENVCFG_PMM_7 => 7,
                SENVCFG_PMM_16 => 16,
                _ => return (addr, privilege, virt),
            }
        };

        let satp = self.csrs.regs[if virt { VSATP } else { SATP } as usize];
        let vaddr = if satp >> SATP_MODE_SHIFT == SATP_MODE_BARE {
            addr & (u64::MAX >> pmlen)
        } else {
            // Only the tag bits are replaced. Sv39 still checks the remaining
            // high bits for a canonical address before consulting the TLB.
            sext(addr, 64 - pmlen) as u64
        };
        (vaddr, privilege, virt)
    }

    /// Return the masked address and effective privilege for an explicit data
    /// access. MPRV selects the privilege (and MPV virtualization) for both
    /// masking and translation.
    pub fn data_address(&self, addr: u64) -> (u64, Privilege) {
        let (vaddr, privilege, _) = self.data_address_mode(addr, MemMode::Normal);
        (vaddr, privilege)
    }

    pub fn translate(&mut self, addr: u64, access: Access) -> Result<u64, Trap> {
        self.translate_access_mode(addr, access, MemMode::Normal)
            .map(|(_, paddr, _, _)| paddr)
    }

    /// G-stage Sv39x4 translation (`gpa -> spa`). Used both for final guest
    /// physical addresses (`is_for_vs_pt = false`) and implicit VS-stage PTE
    /// reads/writes (`is_for_vs_pt = true`, which report pseudoinstruction
    /// `0x3000`/`0x3020` in `mtinst`/`htinst` and ignore `MXR`/`HLVX`).
    fn translate_gstage(
        &mut self,
        gpa: u64,
        access: Access,
        trap_access: Access,
        gva: u64,
        hlvx: bool,
        is_for_vs_pt: bool,
    ) -> Result<u64, Trap> {
        let hgatp = self.csrs.regs[HGATP as usize];
        if hgatp >> HGATP_MODE_SHIFT == HGATP_MODE_BARE {
            return Ok(gpa);
        }

        let tinst = if !is_for_vs_pt {
            0
        } else if access == Access::Store {
            0x3020
        } else {
            0x3000
        };
        let gpf = self.guest_page_fault(gva, gpa, trap_access, tinst);

        if (gpa >> SV39X4_GPA_BITS) != 0 {
            return Err(gpf);
        }

        let vmid = ((hgatp & HGATP_VMID_MASK) >> HGATP_VMID_SHIFT) as u16;
        let hgatp_ppn = hgatp & HGATP_PPN_MASK;
        let mxr = !is_for_vs_pt && (self.csrs.regs[MSTATUS as usize] & MSTATUS_MXR) != 0;
        let eff_hlvx = !is_for_vs_pt && hlvx;

        if let Some(spa) = self
            .g_tlb
            .lookup(gpa, vmid, hgatp_ppn, access, eff_hlvx, mxr)
        {
            return Ok(spa);
        }

        let mut root = hgatp_ppn << PAGE_SHIFT;
        let menvcfg = self.csrs.regs[MENVCFG as usize];
        let pbmte = (menvcfg & MENVCFG_PBMTE) != 0;
        let g_hw_ad = self.hw_ad_update || (menvcfg & MENVCFG_ADUE) != 0;

        for i in (0..PAGE_LEVELS).rev() {
            let vpn_mask = if i == PAGE_LEVELS - 1 {
                SV39X4_ROOT_VPN_MASK
            } else {
                PAGE_VPN_MASK
            };
            let vpn = (gpa >> (PAGE_VPN_BITS * i + PAGE_SHIFT as u64)) & vpn_mask;
            let pte_addr = root + vpn * PTE_SIZE;
            // Implicit page-table accesses check PMP with S-mode effective privilege.
            self.check_pmp_aligned(
                pte_addr,
                PTE_SIZE,
                gva,
                PmpCtx {
                    access: PmpAccess::Load,
                    fault: trap_access,
                    privilege: Privilege::Supervisor,
                    gva: true,
                },
            )?;
            let mut pte = self
                .bus
                .read(pte_addr, PTE_SIZE, trap_access)
                .map_err(|mut trap| {
                    trap.val = gva;
                    trap.gva = true;
                    trap
                })?;

            let readable = (pte & PTE_R) != 0;
            let writeable = (pte & PTE_W) != 0;
            if (pte & PTE_V) == 0 || (!readable && writeable) || (pte & PTE_RESERVED_MASK) != 0 {
                return Err(gpf);
            }

            if !readable && (pte & PTE_X) == 0 {
                if (pte & (PTE_D | PTE_A | PTE_U | PTE_PBMT_MASK | PTE_N)) != 0 {
                    return Err(gpf);
                }
                root = ((pte >> PTE_PPN_SHIFT) & PTE_PPN_MASK) << PAGE_SHIFT;
                continue;
            }

            let pbmt = (pte & PTE_PBMT_MASK) >> PTE_PBMT_SHIFT;
            if pbmt != PTE_PBMT_PMA && (!pbmte || pbmt == PTE_PBMT_RESERVED) {
                return Err(gpf);
            }

            let mut ppn = (pte >> PTE_PPN_SHIFT) & PTE_PPN_MASK;
            if pte & PTE_N != 0 {
                if i != 0 || ppn & NAPOT_64K_PPN_MASK != NAPOT_64K_PPN_ENCODING {
                    return Err(gpf);
                }
                ppn = (ppn & !NAPOT_64K_PPN_MASK) | (vpn & NAPOT_64K_PPN_MASK);
            }
            let low = (1 << (PAGE_VPN_BITS * i)) - 1;
            if (ppn & low) != 0 {
                return Err(gpf);
            }

            let mut flags = (pte & 0xff) as u8;
            if !g_pte_permits_rwx(flags, access, eff_hlvx, mxr) {
                return Err(gpf);
            }

            let need_a = (pte & PTE_A) == 0;
            let need_d = access == Access::Store && (pte & PTE_D) == 0;
            if need_a || need_d {
                if g_hw_ad {
                    self.check_pmp_aligned(
                        pte_addr,
                        PTE_SIZE,
                        gva,
                        PmpCtx {
                            access: PmpAccess::Store,
                            fault: trap_access,
                            privilege: Privilege::Supervisor,
                            gva: true,
                        },
                    )?;
                    pte |= PTE_A | if access == Access::Store { PTE_D } else { 0 };
                    self.bus
                        .write(pte_addr, PTE_SIZE, pte, trap_access)
                        .map_err(|mut trap| {
                            trap.val = gva;
                            trap.gva = true;
                            trap
                        })?;
                    flags = (pte & 0xff) as u8;
                } else {
                    return Err(gpf);
                }
            }

            let spa_base = ppn << PAGE_SHIFT;
            self.g_tlb
                .insert(i as u8, gpa, spa_base, vmid, hgatp_ppn, flags);

            let offset_mask = (1u64 << (PAGE_SHIFT as u64 + PAGE_VPN_BITS * i)) - 1;
            return Ok(spa_base | (gpa & offset_mask));
        }

        Err(gpf)
    }

    /// Return the transformed address reported in `mtval`/`stval`, the physical
    /// address, effective privilege for PMP checks, and whether the access
    /// targets guest virtual space (`GVA`). Instruction fetches bypass MPRV/MPV
    /// and pointer masking.
    fn translate_access_mode(
        &mut self,
        addr: u64,
        access: Access,
        mode: MemMode,
    ) -> Result<(u64, u64, Privilege, bool), Trap> {
        let (vaddr, privilege, virt) = if access == Access::Fetch {
            (addr, self.csrs.privilege, self.csrs.v)
        } else {
            self.data_address_mode(addr, mode)
        };
        if privilege == Privilege::Machine {
            return Ok((vaddr, vaddr, privilege, false));
        }

        if virt {
            let hlvx = mode == MemMode::Hlvx;
            let vsatp = self.csrs.regs[VSATP as usize];
            if vsatp >> SATP_MODE_SHIFT == SATP_MODE_BARE {
                let spa = self.translate_gstage(vaddr, access, access, vaddr, hlvx, false)?;
                return Ok((vaddr, spa, privilege, true));
            }

            if sext(vaddr, 39) != (vaddr as i64) {
                return Err(self.page_fault(vaddr, access, true));
            }

            let vmid = self.effective_vmid();
            let asid = ((vsatp & SATP_ASID_MASK) >> SATP_ASID_SHIFT) as u16;
            let vsatp_ppn = vsatp & SATP_PPN_MASK;
            let vsstatus = self.csrs.regs[VSSTATUS as usize];
            let sum = (vsstatus & MSTATUS_SUM) != 0;
            let vs_mxr = ((self.csrs.regs[MSTATUS as usize] | vsstatus) & MSTATUS_MXR) != 0;

            if let Some(gpa) = self.vs_tlb.lookup(
                vaddr, vmid, asid, vsatp_ppn, access, hlvx, privilege, sum, vs_mxr,
            ) {
                let spa = self.translate_gstage(gpa, access, access, vaddr, hlvx, false)?;
                return Ok((vaddr, spa, privilege, true));
            }

            let mut root = vsatp_ppn << PAGE_SHIFT;
            let henvcfg = self.csrs.effective_henvcfg();
            let pbmte = (henvcfg & MENVCFG_PBMTE) != 0;
            let vs_hw_ad = self.hw_ad_update || (henvcfg & MENVCFG_ADUE) != 0;

            for i in (0..PAGE_LEVELS).rev() {
                let vpn = (vaddr >> (PAGE_VPN_BITS * i + PAGE_SHIFT as u64)) & PAGE_VPN_MASK;
                let pte_gpa = root + vpn * PTE_SIZE;
                let pte_spa =
                    self.translate_gstage(pte_gpa, Access::Load, access, vaddr, false, true)?;
                self.check_pmp_aligned(
                    pte_spa,
                    PTE_SIZE,
                    vaddr,
                    PmpCtx {
                        access: PmpAccess::Load,
                        fault: access,
                        privilege: Privilege::Supervisor,
                        gva: true,
                    },
                )?;
                let mut pte = self
                    .bus
                    .read(pte_spa, PTE_SIZE, access)
                    .map_err(|mut trap| {
                        trap.val = vaddr;
                        trap.gva = true;
                        trap
                    })?;

                let readable = (pte & PTE_R) != 0;
                let writeable = (pte & PTE_W) != 0;
                if (pte & PTE_V) == 0 || (!readable && writeable) || (pte & PTE_RESERVED_MASK) != 0
                {
                    return Err(self.page_fault(vaddr, access, true));
                }

                if !readable && (pte & PTE_X) == 0 {
                    if (pte & (PTE_D | PTE_A | PTE_U | PTE_PBMT_MASK | PTE_N)) != 0 {
                        return Err(self.page_fault(vaddr, access, true));
                    }
                    root = ((pte >> PTE_PPN_SHIFT) & PTE_PPN_MASK) << PAGE_SHIFT;
                    continue;
                }

                let pbmt = (pte & PTE_PBMT_MASK) >> PTE_PBMT_SHIFT;
                if pbmt != PTE_PBMT_PMA && (!pbmte || pbmt == PTE_PBMT_RESERVED) {
                    return Err(self.page_fault(vaddr, access, true));
                }

                let mut ppn = (pte >> PTE_PPN_SHIFT) & PTE_PPN_MASK;
                if pte & PTE_N != 0 {
                    if i != 0 || ppn & NAPOT_64K_PPN_MASK != NAPOT_64K_PPN_ENCODING {
                        return Err(self.page_fault(vaddr, access, true));
                    }
                    ppn = (ppn & !NAPOT_64K_PPN_MASK) | (vpn & NAPOT_64K_PPN_MASK);
                }
                let low = (1 << (PAGE_VPN_BITS * i)) - 1;
                if (ppn & low) != 0 {
                    return Err(self.page_fault(vaddr, access, true));
                }

                let mut flags = (pte & 0xff) as u8;
                if !vs_pte_permits_rwx(flags, access, hlvx, privilege, sum, vs_mxr) {
                    return Err(self.page_fault(vaddr, access, true));
                }

                let need_a = (pte & PTE_A) == 0;
                let need_d = access == Access::Store && (pte & PTE_D) == 0;
                if need_a || need_d {
                    if vs_hw_ad {
                        // Updating VS-stage PTE A/D bits performs an implicit store through G-stage.
                        let pte_spa_w = self.translate_gstage(
                            pte_gpa,
                            Access::Store,
                            access,
                            vaddr,
                            false,
                            true,
                        )?;
                        self.check_pmp_aligned(
                            pte_spa_w,
                            PTE_SIZE,
                            vaddr,
                            PmpCtx {
                                access: PmpAccess::Store,
                                fault: access,
                                privilege: Privilege::Supervisor,
                                gva: true,
                            },
                        )?;
                        pte |= PTE_A | if access == Access::Store { PTE_D } else { 0 };
                        self.bus
                            .write(pte_spa_w, PTE_SIZE, pte, access)
                            .map_err(|mut trap| {
                                trap.val = vaddr;
                                trap.gva = true;
                                trap
                            })?;
                        flags = (pte & 0xff) as u8;
                    } else {
                        return Err(self.page_fault(vaddr, access, true));
                    }
                }

                let gpa_base = ppn << PAGE_SHIFT;
                self.vs_tlb
                    .insert(i as u8, vaddr, gpa_base, vmid, vsatp_ppn, asid, flags);

                let offset_mask = (1u64 << (PAGE_SHIFT as u64 + PAGE_VPN_BITS * i)) - 1;
                let gpa = gpa_base | (vaddr & offset_mask);
                let spa = self.translate_gstage(gpa, access, access, vaddr, hlvx, false)?;
                return Ok((vaddr, spa, privilege, true));
            }

            return Err(self.page_fault(vaddr, access, true));
        }

        let satp = self.csrs.regs[SATP as usize];
        let satp_mode = satp >> SATP_MODE_SHIFT;
        let mstatus = self.csrs.regs[MSTATUS as usize];
        if satp_mode == SATP_MODE_BARE {
            return Ok((vaddr, vaddr, privilege, false));
        }

        if sext(vaddr, 39) != (vaddr as i64) {
            return Err(self.page_fault(vaddr, access, false));
        }

        let asid = ((satp & SATP_ASID_MASK) >> SATP_ASID_SHIFT) as u16;
        let satp_ppn = satp & SATP_PPN_MASK;
        if let Some(paddr) = self
            .tlb
            .lookup(vaddr, asid, satp_ppn, access, privilege, mstatus)
        {
            return Ok((vaddr, paddr, privilege, false));
        }
        if let Some(pinned) = self.pinned.iter().find(|p| p.is_for(vaddr, access)) {
            return pinned
                .result
                .map(|page| (vaddr, page | vaddr & (PAGE_SIZE - 1), privilege, false))
                .map_err(|trap| Trap { val: vaddr, ..trap });
        }

        let mut root = satp_ppn << PAGE_SHIFT;
        let menvcfg = self.csrs.regs[MENVCFG as usize];
        let pbmte = (menvcfg & MENVCFG_PBMTE) != 0;
        let hw_ad = self.hw_ad_update || (menvcfg & MENVCFG_ADUE) != 0;
        for i in (0..PAGE_LEVELS).rev() {
            let vpn = (vaddr >> (PAGE_VPN_BITS * i + PAGE_SHIFT as u64)) & PAGE_VPN_MASK;
            let pte_addr = root + vpn * PTE_SIZE;
            self.check_pmp_aligned(
                pte_addr,
                PTE_SIZE,
                vaddr,
                PmpCtx {
                    access: PmpAccess::Load,
                    fault: access,
                    privilege: Privilege::Supervisor,
                    gva: false,
                },
            )?;
            let mut pte = self.bus.read(pte_addr, PTE_SIZE, access).map_err(|mut trap| {
                // A fault reading a PTE reports the virtual address that
                // started the walk, not the PTE's physical address.
                trap.val = vaddr;
                trap
            })?;

            let readable = (pte & PTE_R) != 0;
            let writeable = (pte & PTE_W) != 0;
            // Write-without-read is reserved
            if (pte & PTE_V) == 0 || (!readable && writeable) || (pte & PTE_RESERVED_MASK) != 0 {
                return Err(self.page_fault(vaddr, access, false));
            }
            if pte & PTE_N != 0 && self.csrs.isa.is_some_and(|isa| !isa.b) {
                return Err(self.page_fault(vaddr, access, false));
            }

            // Neither R nor X means this PTE points to the next level
            if !readable && (pte & PTE_X) == 0 {
                // N and PBMT are reserved on non-leaves even with both extensions enabled.
                if (pte & (PTE_D | PTE_A | PTE_U | PTE_PBMT_MASK | PTE_N)) != 0 {
                    return Err(self.page_fault(vaddr, access, false));
                }
                root = ((pte >> PTE_PPN_SHIFT) & PTE_PPN_MASK) << PAGE_SHIFT;
                continue;
            }

            // Svpbmt: leaf PTE PBMT bits are reserved (must be 0) while menvcfg.PBMTE=0,
            // and encoding 0b11 is always reserved.
            let pbmt = (pte & PTE_PBMT_MASK) >> PTE_PBMT_SHIFT;
            if pbmt != PTE_PBMT_PMA && (!pbmte || pbmt == PTE_PBMT_RESERVED) {
                return Err(self.page_fault(vaddr, access, false));
            }

            let mut ppn = (pte >> PTE_PPN_SHIFT) & PTE_PPN_MASK;
            if pte & PTE_N != 0 {
                // Svnapot 1.0 defines only 64 KiB regions at level 0.
                if i != 0 || ppn & NAPOT_64K_PPN_MASK != NAPOT_64K_PPN_ENCODING {
                    return Err(self.page_fault(vaddr, access, false));
                }
                // Cache just this 4 KiB translation. A/D writes must preserve
                // the NAPOT encoding in the original PTE.
                ppn = (ppn & !NAPOT_64K_PPN_MASK) | (vpn & NAPOT_64K_PPN_MASK);
            }
            let low = (1 << (PAGE_VPN_BITS * i)) - 1;
            if (ppn & low) != 0 {
                return Err(self.page_fault(vaddr, access, false));
            }

            let mut flags = (pte & 0xff) as u8;
            if !pte_permits_rwx(flags, access, privilege, mstatus) {
                return Err(self.page_fault(vaddr, access, false));
            }

            let need_a = (pte & PTE_A) == 0;
            let need_d = access == Access::Store && (pte & PTE_D) == 0;
            if need_a || need_d {
                if hw_ad {
                    self.check_pmp_aligned(
                        pte_addr,
                        PTE_SIZE,
                        vaddr,
                        PmpCtx {
                            access: PmpAccess::Store,
                            fault: access,
                            privilege: Privilege::Supervisor,
                            gva: false,
                        },
                    )?;
                    pte |= PTE_A | if access == Access::Store { PTE_D } else { 0 };
                    self.bus
                        .write(pte_addr, PTE_SIZE, pte, access)
                        .map_err(|mut trap| {
                            trap.val = vaddr;
                            trap
                        })?;
                    flags = (pte & 0xff) as u8;
                } else {
                    return Err(self.page_fault(vaddr, access, false));
                }
            }

            let pa_base = ppn << PAGE_SHIFT;
            self.tlb
                .insert(i as u8, vaddr, pa_base, satp_ppn, asid, flags);

            let offset_mask = (1u64 << (PAGE_SHIFT as u64 + PAGE_VPN_BITS * i)) - 1;
            return Ok((vaddr, pa_base | (vaddr & offset_mask), privilege, false));
        }

        Err(self.page_fault(vaddr, access, false))
    }

    pub fn fetch_instr(&mut self, vaddr: u64) -> Result<u32, Trap> {
        let gva = self.csrs.v;
        let ctx = PmpCtx {
            access: PmpAccess::Fetch,
            fault: Access::Fetch,
            privilege: self.csrs.privilege,
            gva,
        };
        if (vaddr & 0b1) != 0 {
            return Err(Trap::guest_exception(Exception::InstrMisalign, vaddr, gva));
        }
        let offset = vaddr & (PAGE_SIZE - 1);
        if offset <= PAGE_SIZE - 4 {
            let paddr = self.translate(vaddr, Access::Fetch)?;
            // PMP boundaries are at least 4-byte aligned, so a 4-byte-aligned
            // fetch can never straddle two PMP regions.
            if (paddr & 0b11) == 0 {
                self.check_pmp_aligned(paddr, 4, vaddr, ctx)?;
                return self.bus.fetch(paddr).map_err(|mut trap| {
                    trap.val = vaddr.wrapping_add(trap.val.wrapping_sub(paddr));
                    trap.gva = gva;
                    trap
                });
            }
            // A 2-byte-aligned fetch may straddle a PMP boundary; check each
            // 16-bit parcel independently and never check the upper half for a
            // compressed instruction.
            self.check_pmp_aligned(paddr, 2, vaddr, ctx)?;
            let low = self.bus.fetch_half(paddr).map_err(|mut trap| {
                trap.val = vaddr;
                trap.gva = gva;
                trap
            })?;
            if (low & 0b11) != 0b11 {
                return Ok(low as u32);
            }
            let high_va = vaddr.wrapping_add(2);
            let high_pa = paddr.wrapping_add(2);
            self.check_pmp_aligned(high_pa, 2, high_va, ctx)?;
            let high = self.bus.fetch_half(high_pa).map_err(|mut trap| {
                trap.val = high_va;
                trap.gva = gva;
                trap
            })?;
            return Ok((low as u32) | ((high as u32) << 16));
        }

        let low_pa = self.translate(vaddr, Access::Fetch)?;
        self.check_pmp_aligned(low_pa, 2, vaddr, ctx)?;
        let low = self.bus.fetch_half(low_pa).map_err(|mut trap| {
            trap.val = vaddr;
            trap.gva = gva;
            trap
        })?;
        // A 16-bit compressed instruction at the last two bytes of a page must
        // not translate or fetch the following page.
        if (low & 0b11) != 0b11 {
            return Ok(low as u32);
        }

        let high_va = vaddr.wrapping_add(2);
        let high_pa = self.translate(high_va, Access::Fetch)?;
        self.check_pmp_aligned(high_pa, 2, high_va, ctx)?;
        let high = self.bus.fetch_half(high_pa).map_err(|mut trap| {
            trap.val = high_va;
            trap.gva = gva;
            trap
        })?;

        Ok((low as u32) | ((high as u32) << 16))
    }

    fn load_mem(
        &mut self,
        addr: u64,
        len: u64,
        access: Access,
        mode: MemMode,
    ) -> Result<u64, Trap> {
        let pmp_access = match access {
            Access::Fetch => PmpAccess::Fetch,
            Access::Load => PmpAccess::Load,
            Access::Store => PmpAccess::Store,
        };
        let (vaddr, paddr, privilege, gva) = self.translate_access_mode(addr, access, mode)?;
        let low_ctx = PmpCtx {
            access: pmp_access,
            fault: access,
            privilege,
            gva,
        };
        let offset = vaddr & (PAGE_SIZE - 1);
        if offset + len <= PAGE_SIZE {
            self.check_pmp_data(paddr, len, vaddr, low_ctx)?;
            let val = self.bus.read(paddr, len, access).map_err(|mut trap| {
                trap.val = vaddr;
                trap.gva = gva;
                trap
            })?;
            if self.bus.is_mmio(paddr) {
                self.sync_bus_state();
            }
            return Ok(val);
        }

        // Each half is masked independently, including a carry into the tag.
        let low_len = PAGE_SIZE - offset;
        let (high_va, high_pa, high_priv, high_gva) =
            self.translate_access_mode(addr.wrapping_add(low_len), access, mode)?;
        self.check_pmp_data(paddr, low_len, vaddr, low_ctx)?;
        if !self.bus.contains(paddr, low_len) {
            return Err(Self::access_fault(access, vaddr, gva));
        }
        let high_ctx = PmpCtx {
            access: pmp_access,
            fault: access,
            privilege: high_priv,
            gva: high_gva,
        };
        self.check_pmp_data(high_pa, len - low_len, high_va, high_ctx)?;
        if !self.bus.contains(high_pa, len - low_len) {
            return Err(Self::access_fault(access, high_va, high_gva));
        }
        let low = self.bus.read(paddr, low_len, access).map_err(|mut trap| {
            trap.val = vaddr;
            trap.gva = gva;
            trap
        })?;
        let high = self
            .bus
            .read(high_pa, len - low_len, access)
            .map_err(|mut trap| {
                trap.val = high_va;
                trap.gva = high_gva;
                trap
            })?;
        if self.bus.is_mmio(paddr) || self.bus.is_mmio(high_pa) {
            self.sync_bus_state();
        }

        Ok(low | (high << (8 * low_len)))
    }

    /// AMOs pass `Access::Store` for their read half so faults report a store/AMO cause.
    pub fn load(&mut self, addr: u64, len: u64, access: Access) -> Result<u64, Trap> {
        self.load_mem(addr, len, access, MemMode::Normal)
    }

    fn tick_counters(&mut self, instruction_retired: bool) {
        self.bus.tick();
        // When a CLINT is attached it owns mtime (synced to TIME below);
        // otherwise Csrs advances TIME itself.
        let has_clint = self.bus.clint().is_some();
        self.csrs.tick_counters(instruction_retired, !has_clint);
        self.sync_bus_state();
    }

    fn store_mem(&mut self, addr: u64, len: u64, value: u64, mode: MemMode) -> Result<(), Trap> {
        let (vaddr, paddr, privilege, gva) =
            self.translate_access_mode(addr, Access::Store, mode)?;
        let low_ctx = PmpCtx {
            access: PmpAccess::Store,
            fault: Access::Store,
            privilege,
            gva,
        };
        let offset = vaddr & (PAGE_SIZE - 1);
        if offset + len <= PAGE_SIZE {
            self.check_pmp_data(paddr, len, vaddr, low_ctx)?;
            self.bus
                .write(paddr, len, value, Access::Store)
                .map_err(|mut trap| {
                    trap.val = vaddr;
                    trap.gva = gva;
                    trap
                })?;
            if self.bus.is_mmio(paddr) {
                self.sync_bus_state();
            }
            self.log_store(vaddr, len, value);
            return Ok(());
        }

        let low_len = PAGE_SIZE - offset;
        let (high_va, high_pa, high_priv, high_gva) =
            self.translate_access_mode(addr.wrapping_add(low_len), Access::Store, mode)?;
        // Check both physical halves (PMP and backing memory) before writing
        // either so a fault on the second page never leaves a partial store.
        self.check_pmp_data(paddr, low_len, vaddr, low_ctx)?;
        if !self.bus.contains(paddr, low_len) {
            return Err(Trap::guest_exception(Exception::StoreAccess, vaddr, gva));
        }
        let high_ctx = PmpCtx {
            access: PmpAccess::Store,
            fault: Access::Store,
            privilege: high_priv,
            gva: high_gva,
        };
        self.check_pmp_data(high_pa, len - low_len, high_va, high_ctx)?;
        if !self.bus.contains(high_pa, len - low_len) {
            return Err(Trap::guest_exception(
                Exception::StoreAccess,
                high_va,
                high_gva,
            ));
        }
        self.bus
            .write(paddr, low_len, value, Access::Store)
            .map_err(|mut trap| {
                trap.val = vaddr;
                trap.gva = gva;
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
                trap.gva = high_gva;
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
    fn log_store(&mut self, vaddr: u64, len: u64, data: u64) {
        if let Some(log) = &mut self.store_log {
            log.push(Store::new(vaddr, len, data));
        }
    }

    pub fn store(&mut self, addr: u64, len: u64, value: u64) -> Result<(), Trap> {
        self.store_mem(addr, len, value, MemMode::Normal)
    }

    /// Validates store translation, PMP, and backing memory for a naturally
    /// aligned access without writing, returning the translated physical
    /// address. Used by SC so a failing store-conditional still raises
    /// page/access faults.
    pub fn check_store(&mut self, addr: u64, len: u64) -> Result<u64, Trap> {
        let (vaddr, paddr, privilege, gva) =
            self.translate_access_mode(addr, Access::Store, MemMode::Normal)?;
        self.check_pmp_aligned(
            paddr,
            len,
            vaddr,
            PmpCtx {
                access: PmpAccess::Store,
                fault: Access::Store,
                privilege,
                gva,
            },
        )?;
        if !self.bus.contains(paddr, len) {
            return Err(Trap::guest_exception(Exception::StoreAccess, vaddr, gva));
        }
        Ok(paddr)
    }

    /// Checks whether the current privilege/virtualization mode may execute a
    /// CBO instruction gated by `mask` in `menvcfg`/`henvcfg`/`senvcfg`.
    fn check_cbo_permitted(&self, mask: u64, raw_instr: u64) -> Result<(), Trap> {
        let menvcfg = self.csrs.regs[MENVCFG as usize];
        let senvcfg = self.csrs.regs[SENVCFG as usize];
        if (self.csrs.privilege != Privilege::Machine && (menvcfg & mask) == 0)
            || (!self.csrs.v && self.csrs.privilege == Privilege::User && (senvcfg & mask) == 0)
        {
            return Err(Trap::exception(Exception::IllegalInstr, raw_instr));
        }
        if self.csrs.v
            && ((self.csrs.effective_henvcfg() & mask) == 0
                || (self.csrs.privilege == Privilege::User && (senvcfg & mask) == 0))
        {
            return Err(Trap::exception(Exception::VirtualInstr, raw_instr));
        }
        Ok(())
    }

    /// Translates and validates physical backing for Zicbom (`cbo.inval`,
    /// `cbo.clean`, `cbo.flush`). Per CMO spec, management ops are permitted
    /// whenever load or store is permitted (checking A but not D), and any
    /// fault reports a Store/AMO cause with the masked address before block alignment.
    fn exec_cbo_manage(&mut self, addr: u64) -> Result<(), Trap> {
        let (vaddr, paddr, privilege, gva) = self
            .translate_access_mode(addr, Access::Load, MemMode::Normal)
            .map_err(|mut trap| {
                trap.code = match trap.code {
                    c if c == Exception::LoadPage as u64 => Exception::StorePage as u64,
                    c if c == Exception::LoadAccess as u64 => Exception::StoreAccess as u64,
                    c if c == Exception::LoadGuestPage as u64 => Exception::StoreGuestPage as u64,
                    other => other,
                };
                trap
            })?;
        let block_paddr = paddr & !(CACHE_BLOCK_SIZE - 1);
        self.check_pmp_aligned(
            block_paddr,
            CACHE_BLOCK_SIZE,
            vaddr,
            PmpCtx {
                access: PmpAccess::LoadOrStore,
                fault: Access::Store,
                privilege,
                gva,
            },
        )?;
        if !self.bus.contains_range(block_paddr, CACHE_BLOCK_SIZE) {
            return Err(Trap::guest_exception(Exception::StoreAccess, vaddr, gva));
        }
        Ok(())
    }

    /// Translates and zeroes the cache block containing `addr` for Zicboz
    /// (`cbo.zero`). Requires store permission (W, A, D), PMP write permission,
    /// and writable RAM backing across the whole block (matching
    /// `supports_cbo_zero` in sail.json).
    fn exec_cbo_zero(&mut self, addr: u64) -> Result<(), Trap> {
        let (vaddr, paddr, privilege, gva) =
            self.translate_access_mode(addr, Access::Store, MemMode::Normal)?;
        let block_paddr = paddr & !(CACHE_BLOCK_SIZE - 1);
        self.check_pmp_aligned(
            block_paddr,
            CACHE_BLOCK_SIZE,
            vaddr,
            PmpCtx {
                access: PmpAccess::Store,
                fault: Access::Store,
                privilege,
                gva,
            },
        )?;
        self.bus
            .zero_ram(block_paddr, CACHE_BLOCK_SIZE)
            .map_err(|_| Trap::guest_exception(Exception::StoreAccess, vaddr, gva))?;
        if self.store_log.is_some() {
            let block = vaddr & !(CACHE_BLOCK_SIZE - 1);
            for offset in (0..CACHE_BLOCK_SIZE).step_by(8) {
                self.log_store(block + offset, 8, 0);
            }
        }
        Ok(())
    }

    /// Accrues FP exception flags into `fcsr`, marking `mstatus.FS` Dirty only
    /// when `fflags` actually changes (matching `Fflags_Dirty_Precise`).
    pub(crate) fn accrue_fflags(&mut self, flags: u64) {
        let old = self.csrs.regs[FCSR as usize];
        self.csrs.regs[FCSR as usize] |= flags;
        if self.csrs.regs[FCSR as usize] != old {
            self.csrs.mark_fp_dirty();
        }
    }

    pub fn decode(&mut self) -> Result<Instr, Trap> {
        Ok(Instr(self.fetch_instr(self.pc)?))
    }

    pub fn execute(&mut self) -> Result<u64, Trap> {
        let instr = self.decode()?;
        if let Some(isa) = self.csrs.isa
            && !isa.permits(instr)
        {
            let insn = if instr.is_compressed() && isa.c {
                instr.0 & 0xffff
            } else {
                instr.0
            };
            return Err(Trap::exception(Exception::IllegalInstr, insn as u64));
        }
        self.last_insn = instr.0;
        let illegal_instr: Result<u64, Trap> =
            Err(Trap::exception(Exception::IllegalInstr, instr.0 as u64));
        let virtual_instr: Result<u64, Trap> =
            Err(Trap::exception(Exception::VirtualInstr, instr.0 as u64));
        let with_tval = |mut t: Trap| {
            t.val = instr.0 as u64;
            t
        };

        let rs1 = self.regs.get(instr.rs1());
        let rs2 = self.regs.get(instr.rs2());
        let rd = self.regs.get(instr.rd());

        if instr.is_compressed() {
            let illegal_instr = Err(Trap::exception(
                Exception::IllegalInstr,
                (instr.0 & 0xffff) as u64,
            ));
            let rs1 = self.regs.get(instr.rs1_c());
            let rs2 = self.regs.get(instr.rs2_c());
            match instr.quadrant() {
                QUADRANT0 => match instr.funct3_c() {
                    FUNCT3C_ADDI4SPN => {
                        if instr.nzuimm() == 0 {
                            return illegal_instr;
                        }
                        self.regs
                            .set(instr.rd_c(), self.regs.get(2).wrapping_add(instr.nzuimm()));
                    }
                    FUNCT3C_FLD => {
                        if !self.csrs.fp_enabled() {
                            return illegal_instr;
                        }
                        let val =
                            self.load(rs1.wrapping_add(instr.imm_d_c()), 8, Access::Load)?;
                        self.fregs.set(instr.rd_c(), val);
                        self.csrs.mark_fp_dirty();
                    }
                    FUNCT3C_LW => {
                        let val =
                            sext32(self.load(rs1.wrapping_add(instr.imm_w_c()), 4, Access::Load)?);
                        self.regs.set(instr.rd_c(), val);
                    }
                    FUNCT3C_FSD => {
                        if !self.csrs.fp_enabled() {
                            return illegal_instr;
                        }
                        self.store(
                            rs1.wrapping_add(instr.imm_d_c()),
                            8,
                            self.fregs.get(instr.rs2_c()),
                        )?;
                    }
                    FUNCT3C_SW => self.store(rs1.wrapping_add(instr.imm_w_c()), 4, rs2)?,
                    FUNCT3C_LD => {
                        let val =
                            self.load(rs1.wrapping_add(instr.imm_d_c()), 8, Access::Load)?;
                        self.regs.set(instr.rd_c(), val);
                    }
                    FUNCT3C_SD => self.store(rs1.wrapping_add(instr.imm_d_c()), 8, rs2)?,
                    FUNCT3C_ZCB => match instr.funct6_c() {
                        FUNCT6C_LBU => {
                            let val = self.load(
                                rs1.wrapping_add(instr.imm_byte_c()),
                                1,
                                Access::Load,
                            )?;
                            self.regs.set(instr.rd_c(), val);
                        }
                        FUNCT6C_LH => {
                            let raw = self.load(
                                rs1.wrapping_add(instr.imm_half_c()),
                                2,
                                Access::Load,
                            )?;
                            let val = if ((instr.0 >> 6) & 1) == 1 {
                                sext(raw, 16) as u64
                            } else {
                                raw
                            };
                            self.regs.set(instr.rd_c(), val);
                        }
                        FUNCT6C_SB => self.store(rs1.wrapping_add(instr.imm_byte_c()), 1, rs2)?,
                        FUNCT6C_SH => {
                            if ((instr.0 >> 6) & 1) == 1 {
                                return illegal_instr;
                            }
                            self.store(rs1.wrapping_add(instr.imm_half_c()), 2, rs2)?;
                        }
                        _ => return illegal_instr,
                    },
                    _ => return illegal_instr,
                },
                QUADRANT1 => match instr.funct3_c() {
                    FUNCT3C_ADDI => self
                        .regs
                        .set(instr.rd(), (rd as i64).wrapping_add(instr.nzimm()) as u64),
                    FUNCT3C_ADDIW => {
                        if instr.rd() == 0 {
                            return illegal_instr;
                        }
                        self.regs.set(
                            instr.rd(),
                            sext32((rd as i64).wrapping_add(instr.nzimm()) as u64),
                        );
                    }
                    FUNCT3C_LI => self.regs.set(instr.rd(), instr.nzimm() as u64),
                    FUNCT3C_LUI => {
                        if instr.rd() == 2 {
                            if instr.imm_addi16_sp_c() == 0 {
                                return illegal_instr;
                            }
                            self.regs.set(
                                2,
                                self.regs
                                    .get(2)
                                    .wrapping_add(instr.imm_addi16_sp_c() as u64),
                            );
                        } else if instr.imm_lui_c() == 0 {
                            // Only Zcmop (c.mop.1..c.mop.15, odd rd < 16) is valid when
                            // nzimm == 0; all other nzimm == 0 encodings (including rd=x0)
                            // are reserved per Zca/Zcmop.
                            if instr.rd() % 2 == 0 || instr.rd() >= 16 {
                                return illegal_instr;
                            }
                        } else {
                            self.regs.set(instr.rd(), instr.imm_lui_c() as u64);
                        }
                    }
                    FUNCT3C_ALU => match instr.funct2_cb() {
                        FUNCT2CB_SRLI => self
                            .regs
                            .set(instr.rs1_c(), rs1.wrapping_shr(instr.shamt_c())),
                        FUNCT2CB_SRAI => self.regs.set(
                            instr.rs1_c(),
                            (rs1 as i64).wrapping_shr(instr.shamt_c()) as u64,
                        ),
                        FUNCT2CB_ANDI => self.regs.set(instr.rs1_c(), rs1 & (instr.nzimm() as u64)),
                        _ => match instr.funct2_word_bit() {
                            FUNCT2_DWORD => match instr.funct2_c() {
                                FUNCT2C_SUB => self.regs.set(instr.rs1_c(), rs1.wrapping_sub(rs2)),
                                FUNCT2C_XOR => self.regs.set(instr.rs1_c(), rs1 ^ rs2),
                                FUNCT2C_OR => self.regs.set(instr.rs1_c(), rs1 | rs2),
                                FUNCT2C_AND => self.regs.set(instr.rs1_c(), rs1 & rs2),
                                _ => return illegal_instr,
                            },
                            FUNCT2_WORD => match instr.funct2_c() {
                                FUNCT2C_SUBW => {
                                    self.regs.set(instr.rs1_c(), sext32(rs1.wrapping_sub(rs2)))
                                }
                                FUNCT2C_ADDW => {
                                    self.regs.set(instr.rs1_c(), sext32(rs1.wrapping_add(rs2)))
                                }
                                FUNCT2C_MUL => self.regs.set(instr.rs1_c(), rs1.wrapping_mul(rs2)),
                                FUNCT2C_UNARY => match instr.funct3_cb() {
                                    FUNCT3CB_ZEXTB => self.regs.set(instr.rs1_c(), rs1 & 0xff),
                                    FUNCT3CB_SEXTB => {
                                        self.regs.set(instr.rs1_c(), sext(rs1, 8) as u64)
                                    }
                                    FUNCT3CB_ZEXTH => self.regs.set(instr.rs1_c(), rs1 & 0xffff),
                                    FUNCT3CB_SEXTH => {
                                        self.regs.set(instr.rs1_c(), sext(rs1, 16) as u64)
                                    }
                                    FUNCT3CB_ZEXTW => {
                                        self.regs.set(instr.rs1_c(), rs1 & 0xffff_ffff)
                                    }
                                    FUNCT3CB_NOT => self.regs.set(instr.rs1_c(), !rs1),
                                    _ => return illegal_instr,
                                },
                                _ => return illegal_instr,
                            },
                            _ => return illegal_instr,
                        },
                    },
                    FUNCT3C_J => return Ok(self.pc.wrapping_add(instr.imm_j_c() as u64)),
                    FUNCT3C_BEQZ => {
                        if rs1 == 0 {
                            return Ok(self.pc.wrapping_add(instr.imm_b_c() as u64));
                        }
                    }
                    FUNCT3C_BNEZ => {
                        if rs1 != 0 {
                            return Ok(self.pc.wrapping_add(instr.imm_b_c() as u64));
                        }
                    }
                    _ => return illegal_instr,
                },
                QUADRANT2 => {
                    let rs2 = self.regs.get(instr.rs2_cr());
                    match instr.funct3_c() {
                        FUNCT3C_SLLI => self.regs.set(instr.rd(), rd.wrapping_shl(instr.shamt_c())),
                        FUNCT3C_FLDSP => {
                            if !self.csrs.fp_enabled() {
                                return illegal_instr;
                            }
                            let val = self.load(
                                self.regs.get(2).wrapping_add(instr.imm_ldsp_c()),
                                8,
                                Access::Load,
                            )?;
                            self.fregs.set(instr.rd(), val);
                            self.csrs.mark_fp_dirty();
                        }
                        FUNCT3C_LWSP => {
                            if instr.rd() == 0 {
                                return illegal_instr;
                            }
                            let val = sext32(self.load(
                                self.regs.get(2).wrapping_add(instr.imm_lwsp_c()),
                                4,
                                Access::Load,
                            )?);
                            self.regs.set(instr.rd(), val);
                        }
                        FUNCT3C_LDSP => {
                            if instr.rd() == 0 {
                                return illegal_instr;
                            }
                            let val = self.load(
                                self.regs.get(2).wrapping_add(instr.imm_ldsp_c()),
                                8,
                                Access::Load,
                            )?;
                            self.regs.set(instr.rd(), val);
                        }
                        FUNCT3C_FSDSP => {
                            if !self.csrs.fp_enabled() {
                                return illegal_instr;
                            }
                            self.store(
                                self.regs.get(2).wrapping_add(instr.imm_sdsp_c()),
                                8,
                                self.fregs.get(instr.rs2_cr()),
                            )?;
                        }
                        FUNCT3C_SWSP => {
                            self.store(self.regs.get(2).wrapping_add(instr.imm_swsp_c()), 4, rs2)?
                        }
                        FUNCT3C_SDSP => {
                            self.store(self.regs.get(2).wrapping_add(instr.imm_sdsp_c()), 8, rs2)?
                        }
                        FUNCT3C_CR => {
                            if ((instr.0 >> 12) & 1) == 0 {
                                if instr.rs2_cr() != 0 {
                                    // C.MV
                                    self.regs.set(instr.rd(), rs2);
                                } else if instr.rd() != 0 {
                                    // C.JR
                                    return Ok(rd & !1);
                                } else {
                                    return illegal_instr;
                                }
                            } else {
                                if instr.rs2_cr() != 0 {
                                    // C.ADD
                                    self.regs.set(instr.rd(), rd.wrapping_add(rs2));
                                } else if instr.rd() != 0 {
                                    // C.JALR
                                    let target = rd & !1;
                                    self.regs.set(1, self.pc.wrapping_add(2));
                                    return Ok(target);
                                } else {
                                    return Err(Trap::guest_exception(
                                        Exception::Breakpoint,
                                        self.pc,
                                        self.csrs.v,
                                    ));
                                }
                            }
                        }
                        _ => return illegal_instr,
                    }
                }
                _ => {}
            }
            return Ok(self.pc.wrapping_add(2));
        }

        match instr.opcode() {
            OPCODE_LUI => self.regs.set(instr.rd(), sext32(instr.imm_u() as u64)),
            OPCODE_AUIPC => self.regs.set(
                instr.rd(),
                self.pc.wrapping_add(sext32(instr.imm_u() as u64)),
            ),
            OPCODE_JAL => {
                let dest = (self.pc as i64).wrapping_add(instr.imm_j()) as u64;
                if dest & 0b1 != 0 {
                    return Err(Trap::guest_exception(
                        Exception::InstrMisalign,
                        dest,
                        self.csrs.v,
                    ));
                }
                self.regs.set(instr.rd(), self.pc.wrapping_add(4));
                self.pc = dest;
                return Ok(self.pc);
            }
            OPCODE_JALR => {
                if instr.funct3() != 0 {
                    return illegal_instr;
                }
                let dest = (rs1 as i64).wrapping_add(instr.imm_i()) as u64 & !1;
                if dest & 0b1 != 0 {
                    return Err(Trap::guest_exception(
                        Exception::InstrMisalign,
                        dest,
                        self.csrs.v,
                    ));
                }
                self.regs.set(instr.rd(), self.pc.wrapping_add(4));
                self.pc = dest;
                return Ok(self.pc);
            }
            OPCODE_BRANCH => match instr.funct3() {
                FUNCT3_BEQ => {
                    if rs1 == rs2 {
                        let dest = ((self.pc as i64).wrapping_add(instr.imm_b())) as u64;
                        if dest & 0b1 != 0 {
                            return Err(Trap::guest_exception(
                                Exception::InstrMisalign,
                                dest,
                                self.csrs.v,
                            ));
                        }
                        self.pc = dest;
                        return Ok(self.pc);
                    }
                }
                FUNCT3_BNE => {
                    if rs1 != rs2 {
                        let dest = ((self.pc as i64).wrapping_add(instr.imm_b())) as u64;
                        if dest & 0b1 != 0 {
                            return Err(Trap::guest_exception(
                                Exception::InstrMisalign,
                                dest,
                                self.csrs.v,
                            ));
                        }
                        self.pc = dest;
                        return Ok(self.pc);
                    }
                }
                FUNCT3_BLT => {
                    if (rs1 as i64) < (rs2 as i64) {
                        let dest = ((self.pc as i64).wrapping_add(instr.imm_b())) as u64;
                        if dest & 0b1 != 0 {
                            return Err(Trap::guest_exception(
                                Exception::InstrMisalign,
                                dest,
                                self.csrs.v,
                            ));
                        }
                        self.pc = dest;
                        return Ok(self.pc);
                    }
                }
                FUNCT3_BGE => {
                    if (rs1 as i64) >= (rs2 as i64) {
                        let dest = ((self.pc as i64).wrapping_add(instr.imm_b())) as u64;
                        if dest & 0b1 != 0 {
                            return Err(Trap::guest_exception(
                                Exception::InstrMisalign,
                                dest,
                                self.csrs.v,
                            ));
                        }
                        self.pc = dest;
                        return Ok(self.pc);
                    }
                }
                FUNCT3_BLTU => {
                    if rs1 < rs2 {
                        let dest = ((self.pc as i64).wrapping_add(instr.imm_b())) as u64;
                        if dest & 0b1 != 0 {
                            return Err(Trap::guest_exception(
                                Exception::InstrMisalign,
                                dest,
                                self.csrs.v,
                            ));
                        }
                        self.pc = dest;
                        return Ok(self.pc);
                    }
                }
                FUNCT3_BGEU => {
                    if rs1 >= rs2 {
                        let dest = ((self.pc as i64).wrapping_add(instr.imm_b())) as u64;
                        if dest & 0b1 != 0 {
                            return Err(Trap::guest_exception(
                                Exception::InstrMisalign,
                                dest,
                                self.csrs.v,
                            ));
                        }
                        self.pc = dest;
                        return Ok(self.pc);
                    }
                }
                _ => return illegal_instr,
            },
            OPCODE_LOAD => {
                let addr = (rs1 as i64).wrapping_add(instr.imm_i()) as u64;
                let val = match instr.funct3() {
                    FUNCT3_LB => sext(self.load(addr, 1, Access::Load)?, 8) as u64,
                    FUNCT3_LH => sext(self.load(addr, 2, Access::Load)?, 16) as u64,
                    FUNCT3_LW => sext(self.load(addr, 4, Access::Load)?, 32) as u64,
                    FUNCT3_LD => self.load(addr, 8, Access::Load)?,
                    FUNCT3_LBU => self.load(addr, 1, Access::Load)?,
                    FUNCT3_LHU => self.load(addr, 2, Access::Load)?,
                    FUNCT3_LWU => self.load(addr, 4, Access::Load)?,
                    _ => return illegal_instr,
                };
                self.regs.set(instr.rd(), val);
            }
            OPCODE_STORE => match instr.funct3() {
                FUNCT3_SB => self.store((rs1 as i64).wrapping_add(instr.imm_s()) as u64, 1, rs2)?,
                FUNCT3_SH => self.store((rs1 as i64).wrapping_add(instr.imm_s()) as u64, 2, rs2)?,
                FUNCT3_SW => self.store((rs1 as i64).wrapping_add(instr.imm_s()) as u64, 4, rs2)?,
                FUNCT3_SD => self.store((rs1 as i64).wrapping_add(instr.imm_s()) as u64, 8, rs2)?,
                _ => return illegal_instr,
            },
            OPCODE_OP_IMM => match instr.funct3() {
                FUNCT3_SLLI => match instr.funct6() {
                    FUNCT6_SLLI => {
                        let shift = instr.shamt();
                        self.regs.set(instr.rd(), rs1 << shift);
                    }
                    FUNCT6_BCLRI => self
                        .regs
                        .set(instr.rd(), rs1 & !(1 << (instr.shamt() & 63))),
                    FUNCT6_BSETI => self.regs.set(instr.rd(), rs1 | (1 << (instr.shamt() & 63))),
                    FUNCT6_BINVI => self.regs.set(instr.rd(), rs1 ^ (1 << (instr.shamt() & 63))),
                    _ => match instr.funct7() {
                        FUNCT7_CLZ => match instr.rs2() as u32 {
                            FUNCT5_CLZ => self.regs.set(instr.rd(), rs1.leading_zeros() as u64),
                            FUNCT5_CPOP => self.regs.set(instr.rd(), rs1.count_ones() as u64),
                            FUNCT5_CTZ => self.regs.set(instr.rd(), rs1.trailing_zeros() as u64),
                            FUNCT5_SEXTB => self.regs.set(instr.rd(), sext(rs1 & 0xff, 8) as u64),
                            FUNCT5_SEXTH => {
                                self.regs.set(instr.rd(), sext(rs1 & 0xffff, 16) as u64)
                            }
                            _ => return illegal_instr,
                        },
                        _ => return illegal_instr,
                    },
                },
                FUNCT3_SLTI => self.regs.set(
                    instr.rd(),
                    if (rs1 as i64) < instr.imm_i() {
                        1
                    } else {
                        0
                    },
                ),
                FUNCT3_SLTIU => self
                    .regs
                    .set(instr.rd(), if rs1 < instr.imm_i() as u64 { 1 } else { 0 }),
                FUNCT3_ADDI => self.regs.set(
                    instr.rd(),
                    ((rs1 as i64).wrapping_add(instr.imm_i())) as u64,
                ),
                FUNCT3_XORI => self.regs.set(instr.rd(), rs1 ^ instr.imm_i() as u64),
                FUNCT3_ORI => self.regs.set(instr.rd(), rs1 | instr.imm_i() as u64),
                FUNCT3_ANDI => self.regs.set(instr.rd(), rs1 & instr.imm_i() as u64),
                FUNCT3_SRLI_SRAI => match instr.funct6() {
                    FUNCT6_SRLI => self.regs.set(instr.rd(), rs1 >> instr.shamt()),
                    FUNCT6_SRAI => self
                        .regs
                        .set(instr.rd(), (rs1 as i64 >> instr.shamt()) as u64),
                    FUNCT6_RORI => self.regs.set(instr.rd(), rs1.rotate_right(instr.shamt())),
                    FUNCT6_BEXTI => self.regs.set(instr.rd(), (rs1 >> (instr.shamt() & 63)) & 1),
                    _ => match instr.funct12() {
                        FUNCT12_REV8 => self.regs.set(instr.rd(), rs1.swap_bytes()),
                        FUNCT12_ORCB => {
                            let mut result = 0;
                            for i in 0..8 {
                                if (rs1 >> (i * 8)) & 0xff != 0 {
                                    result |= 0xff << (i * 8);
                                }
                            }
                            self.regs.set(instr.rd(), result);
                        }
                        _ => return illegal_instr,
                    },
                },
                _ => return illegal_instr,
            },
            OPCODE_OP_IMM_32 => match instr.funct3() {
                FUNCT3_ADDI => self.regs.set(
                    instr.rd(),
                    sext32(((rs1 as i64).wrapping_add(instr.imm_i())) as u64),
                ),
                FUNCT3_SLLI => match instr.funct6() {
                    FUNCT6_SLLI => {
                        // SLLIW reserves imm[5] = 1 (bit 25).
                        if instr.funct7() != FUNCT7_OP {
                            return illegal_instr;
                        }
                        let shift = instr.shamt();
                        self.regs.set(instr.rd(), sext32(rs1 << shift));
                    }
                    FUNCT6_SLLIUW => self
                        .regs
                        .set(instr.rd(), (rs1 as u32 as u64) << instr.shamt()),
                    _ => match instr.funct7() {
                        FUNCT7_CLZ => match instr.rs2() as u32 {
                            FUNCT5_CLZ => self
                                .regs
                                .set(instr.rd(), (rs1 as u32).leading_zeros() as u64),
                            FUNCT5_CPOP => {
                                self.regs.set(instr.rd(), (rs1 as u32).count_ones() as u64)
                            }
                            FUNCT5_CTZ => self
                                .regs
                                .set(instr.rd(), (rs1 as u32).trailing_zeros() as u64),
                            _ => return illegal_instr,
                        },
                        _ => return illegal_instr,
                    },
                },
                FUNCT3_SRLI_SRAI => match instr.funct7() {
                    FUNCT7_SRLI => self
                        .regs
                        .set(instr.rd(), sext32(((rs1 as u32) >> instr.shamt()) as u64)),
                    FUNCT7_SRAI => self
                        .regs
                        .set(instr.rd(), (rs1 as i32 >> instr.shamt()) as u64),
                    FUNCT7_ROTATE => self.regs.set(
                        instr.rd(),
                        sext32((rs1 as u32).rotate_right(instr.shamt()) as u64),
                    ),
                    _ => return illegal_instr,
                },
                _ => return illegal_instr,
            },
            OPCODE_OP => match instr.funct7() {
                FUNCT7_OP => match instr.funct3() {
                    FUNCT3_ADD => self.regs.set(instr.rd(), rs1.wrapping_add(rs2)),
                    FUNCT3_SLL => self.regs.set(instr.rd(), rs1 << (rs2 & 0x3f)),
                    FUNCT3_SLT => self
                        .regs
                        .set(instr.rd(), if (rs1 as i64) < (rs2 as i64) { 1 } else { 0 }),
                    FUNCT3_SLTU => self.regs.set(instr.rd(), if rs1 < rs2 { 1 } else { 0 }),
                    FUNCT3_XOR => self.regs.set(instr.rd(), rs1 ^ rs2),
                    FUNCT3_OR => self.regs.set(instr.rd(), rs1 | rs2),
                    FUNCT3_SRL => self.regs.set(instr.rd(), rs1 >> (rs2 & 0x3f)),
                    FUNCT3_AND => self.regs.set(instr.rd(), rs1 & rs2),
                    _ => return illegal_instr,
                },
                FUNCT7_OP_ALT => match instr.funct3() {
                    FUNCT3_SUB => self.regs.set(instr.rd(), rs1.wrapping_sub(rs2)),
                    FUNCT3_SRA => self
                        .regs
                        .set(instr.rd(), ((rs1 as i64) >> (rs2 & 0x3f)) as u64),
                    FUNCT3_ANDN => self.regs.set(instr.rd(), rs1 & !rs2),
                    FUNCT3_ORN => self.regs.set(instr.rd(), rs1 | !rs2),
                    FUNCT3_XNOR => self.regs.set(instr.rd(), !(rs1 ^ rs2)),
                    _ => return illegal_instr,
                },
                FUNCT7_MULDIV => match instr.funct3() {
                    FUNCT3_MUL => self.regs.set(instr.rd(), rs1.wrapping_mul(rs2)),
                    FUNCT3_MULH => self.regs.set(
                        instr.rd(),
                        (((rs1 as i64 as i128).wrapping_mul(rs2 as i64 as i128)) >> 64) as u64,
                    ),
                    FUNCT3_MULHSU => self.regs.set(
                        instr.rd(),
                        (((rs1 as i64 as i128).wrapping_mul(rs2 as i128)) >> 64) as u64,
                    ),
                    FUNCT3_MULHU => self.regs.set(
                        instr.rd(),
                        (((rs1 as u128).wrapping_mul(rs2 as u128)) >> 64) as u64,
                    ),
                    FUNCT3_DIV => self.regs.set(
                        instr.rd(),
                        if rs2 == 0 {
                            u64::MAX
                        } else if rs1 == (1 << 63) && rs2 == u64::MAX {
                            rs1
                        } else {
                            ((rs1 as i64).wrapping_div(rs2 as i64)) as u64
                        },
                    ),
                    FUNCT3_DIVU => self.regs.set(
                        instr.rd(),
                        if rs2 == 0 {
                            u64::MAX
                        } else {
                            rs1.wrapping_div(rs2)
                        },
                    ),
                    FUNCT3_REM => self.regs.set(
                        instr.rd(),
                        if rs2 == 0 {
                            rs1
                        } else if rs1 == (1 << 63) && rs2 == u64::MAX {
                            0
                        } else {
                            ((rs1 as i64).wrapping_rem(rs2 as i64)) as u64
                        },
                    ),
                    FUNCT3_REMU => self.regs.set(
                        instr.rd(),
                        if rs2 == 0 { rs1 } else { rs1.wrapping_rem(rs2) },
                    ),
                    _ => return illegal_instr,
                },
                FUNCT7_SHADD => match instr.funct3() {
                    FUNCT3_SH1ADD => self.regs.set(instr.rd(), rs2.wrapping_add(rs1 << 1)),
                    FUNCT3_SH2ADD => self.regs.set(instr.rd(), rs2.wrapping_add(rs1 << 2)),
                    FUNCT3_SH3ADD => self.regs.set(instr.rd(), rs2.wrapping_add(rs1 << 3)),
                    _ => return illegal_instr,
                },
                FUNCT7_ROTATE => match instr.funct3() {
                    FUNCT3_ROL => self
                        .regs
                        .set(instr.rd(), rs1.rotate_left((rs2 & 0x3f) as u32)),
                    FUNCT3_ROR => self
                        .regs
                        .set(instr.rd(), rs1.rotate_right((rs2 & 0x3f) as u32)),
                    _ => return illegal_instr,
                },
                FUNCT7_MINMAX => match instr.funct3() {
                    FUNCT3_MAX => self.regs.set(
                        instr.rd(),
                        if (rs1 as i64) > (rs2 as i64) {
                            rs1
                        } else {
                            rs2
                        },
                    ),
                    FUNCT3_MAXU => self.regs.set(instr.rd(), if rs1 > rs2 { rs1 } else { rs2 }),
                    FUNCT3_MIN => self.regs.set(
                        instr.rd(),
                        if (rs1 as i64) < (rs2 as i64) {
                            rs1
                        } else {
                            rs2
                        },
                    ),
                    FUNCT3_MINU => self.regs.set(instr.rd(), if rs1 < rs2 { rs1 } else { rs2 }),
                    _ => return illegal_instr,
                },
                FUNCT7_BCLR_BEXT => match instr.funct3() {
                    FUNCT3_BCLR => self.regs.set(instr.rd(), rs1 & !(1 << (rs2 & 63))),
                    FUNCT3_BEXT => self.regs.set(instr.rd(), (rs1 >> (rs2 & 63)) & 1),
                    _ => return illegal_instr,
                },
                FUNCT7_BSET => {
                    if instr.funct3() != FUNCT3_BSET {
                        return illegal_instr;
                    }
                    self.regs.set(instr.rd(), rs1 | (1 << (rs2 & 63)));
                }
                FUNCT7_BINV => {
                    if instr.funct3() != FUNCT3_BINV {
                        return illegal_instr;
                    }
                    self.regs.set(instr.rd(), rs1 ^ (1 << (rs2 & 63)));
                }
                FUNCT7_ZICOND => match instr.funct3() {
                    FUNCT3_CZERO_EQZ => self.regs.set(instr.rd(), if rs2 == 0 { 0 } else { rs1 }),
                    FUNCT3_CZERO_NEZ => self.regs.set(instr.rd(), if rs2 != 0 { 0 } else { rs1 }),
                    _ => return illegal_instr,
                },
                _ => return illegal_instr,
            },
            OPCODE_OP_32 => match instr.funct7() {
                FUNCT7_OP => match instr.funct3() {
                    FUNCT3_ADD => self.regs.set(instr.rd(), sext32(rs1.wrapping_add(rs2))),
                    FUNCT3_SLL => self.regs.set(instr.rd(), sext32(rs1 << (rs2 & 0x1f))),
                    FUNCT3_SRL => self
                        .regs
                        .set(instr.rd(), sext32(((rs1 as u32) >> (rs2 & 0x1f)) as u64)),
                    _ => return illegal_instr,
                },
                FUNCT7_OP_ALT => match instr.funct3() {
                    FUNCT3_SUB => self.regs.set(instr.rd(), sext32(rs1.wrapping_sub(rs2))),
                    FUNCT3_SRA => self
                        .regs
                        .set(instr.rd(), sext32(((rs1 as i32) >> (rs2 & 0x1f)) as u64)),
                    _ => return illegal_instr,
                },
                FUNCT7_MULDIV => match instr.funct3() {
                    FUNCT3_MUL => self.regs.set(
                        instr.rd(),
                        sext32((rs1 as u32).wrapping_mul(rs2 as u32) as u64),
                    ),
                    FUNCT3_DIV => self.regs.set(
                        instr.rd(),
                        if (rs2 as i32) == 0 {
                            u64::MAX
                        } else if (rs1 as i32) == i32::MIN && (rs2 as i32) == -1 {
                            sext32(rs1)
                        } else {
                            (rs1 as i32).wrapping_div(rs2 as i32) as u64
                        },
                    ),
                    FUNCT3_DIVU => self.regs.set(
                        instr.rd(),
                        if rs2 as u32 == 0 {
                            u64::MAX
                        } else {
                            sext32((rs1 as u32).wrapping_div(rs2 as u32) as u64)
                        },
                    ),
                    FUNCT3_REM => self.regs.set(
                        instr.rd(),
                        if (rs2 as i32) == 0 {
                            sext32(rs1)
                        } else if (rs1 as i32) == i32::MIN && (rs2 as i32) == -1 {
                            0
                        } else {
                            sext32((rs1 as i32).wrapping_rem(rs2 as i32) as u64)
                        },
                    ),
                    FUNCT3_REMU => self.regs.set(
                        instr.rd(),
                        if (rs2 as u32) == 0 {
                            sext32(rs1)
                        } else {
                            sext32((rs1 as u32).wrapping_rem(rs2 as u32) as u64)
                        },
                    ),
                    _ => return illegal_instr,
                },
                FUNCT7_ADDUW => match instr.funct3() {
                    FUNCT3_ADDUW => self
                        .regs
                        .set(instr.rd(), (rs1 as u32 as u64).wrapping_add(rs2)),
                    FUNCT3_ZEXTH => {
                        if instr.rs2() != 0 {
                            return illegal_instr;
                        }
                        self.regs.set(instr.rd(), rs1 as u16 as u64);
                    }
                    _ => return illegal_instr,
                },
                FUNCT7_SHADD => match instr.funct3() {
                    FUNCT3_SH1ADD => self
                        .regs
                        .set(instr.rd(), rs2.wrapping_add((rs1 as u32 as u64) << 1)),
                    FUNCT3_SH2ADD => self
                        .regs
                        .set(instr.rd(), rs2.wrapping_add((rs1 as u32 as u64) << 2)),
                    FUNCT3_SH3ADD => self
                        .regs
                        .set(instr.rd(), rs2.wrapping_add((rs1 as u32 as u64) << 3)),
                    _ => return illegal_instr,
                },
                FUNCT7_ROTATE => match instr.funct3() {
                    FUNCT3_ROL => self.regs.set(
                        instr.rd(),
                        sext32((rs1 as u32).rotate_left(rs2 as u32 & 0x1f) as u64),
                    ),
                    FUNCT3_ROR => self.regs.set(
                        instr.rd(),
                        sext32((rs1 as u32).rotate_right(rs2 as u32 & 0x1f) as u64),
                    ),
                    _ => return illegal_instr,
                },
                _ => return illegal_instr,
            },
            OPCODE_VECTOR => self.exec_vector(instr)?,
            OPCODE_LOAD_FP | OPCODE_STORE_FP if instr.vector_width().is_some() => {
                self.exec_vector(instr)?;
            }
            OPCODE_LOAD_FP => {
                if !self.csrs.fp_enabled() {
                    return illegal_instr;
                }
                let addr = rs1.wrapping_add(instr.imm_i() as u64);
                let val = match instr.funct3() {
                    FUNCT3_FLH => nan_box_f16(self.load(addr, 2, Access::Load)? as u16),
                    FUNCT3_FLW => nan_box_f32(self.load(addr, 4, Access::Load)? as u32),
                    FUNCT3_FLD => self.load(addr, 8, Access::Load)?,
                    _ => return illegal_instr,
                };
                self.fregs.set(instr.rd(), val);
                self.csrs.mark_fp_dirty();
            }
            OPCODE_STORE_FP => {
                if !self.csrs.fp_enabled() {
                    return illegal_instr;
                }
                let addr = rs1.wrapping_add(instr.imm_s() as u64);
                let len = match instr.funct3() {
                    FUNCT3_FSH => 2,
                    FUNCT3_FSW => 4,
                    FUNCT3_FSD => 8,
                    _ => return illegal_instr,
                };
                self.store(addr, len, self.fregs.get(instr.rs2()))?;
            }
            OPCODE_MADD | OPCODE_MSUB | OPCODE_NMSUB | OPCODE_NMADD => {
                if !self.csrs.fp_enabled() {
                    return illegal_instr;
                }
                let frm = (self.csrs.regs[FCSR as usize] >> FRM_SHIFT) & FRM_MASK;
                match instr.fmt() {
                    FMT_S => {
                        let Some(rm) = RoundingMode::resolve(instr.rm(), frm) else {
                            return illegal_instr;
                        };
                        let a = unbox_f32(self.fregs.get(instr.rs1()));
                        let b = unbox_f32(self.fregs.get(instr.rs2()));
                        let c = unbox_f32(self.fregs.get(instr.rs3()));
                        let res = match instr.opcode() {
                            OPCODE_MADD => fmadd_s(a, b, c, rm),
                            OPCODE_MSUB => fmsub_s(a, b, c, rm),
                            OPCODE_NMSUB => fnmsub_s(a, b, c, rm),
                            OPCODE_NMADD => fnmadd_s(a, b, c, rm),
                            _ => unreachable!(),
                        };
                        self.fregs.set(instr.rd(), nan_box_f32(res.bits));
                        self.csrs.regs[FCSR as usize] |= res.flags;
                        self.csrs.mark_fp_dirty();
                    }
                    FMT_D => {
                        let Some(rm) = RoundingMode::resolve(instr.rm(), frm) else {
                            return illegal_instr;
                        };
                        let a = self.fregs.get(instr.rs1());
                        let b = self.fregs.get(instr.rs2());
                        let c = self.fregs.get(instr.rs3());
                        let res = match instr.opcode() {
                            OPCODE_MADD => fmadd_d(a, b, c, rm),
                            OPCODE_MSUB => fmsub_d(a, b, c, rm),
                            OPCODE_NMSUB => fnmsub_d(a, b, c, rm),
                            OPCODE_NMADD => fnmadd_d(a, b, c, rm),
                            _ => unreachable!(),
                        };
                        self.fregs.set(instr.rd(), res.bits);
                        self.csrs.regs[FCSR as usize] |= res.flags;
                        self.csrs.mark_fp_dirty();
                    }
                    _ => return illegal_instr,
                }
            }
            OPCODE_OP_FP => {
                if !self.csrs.fp_enabled() {
                    return illegal_instr;
                }
                let frm = (self.csrs.regs[FCSR as usize] >> FRM_SHIFT) & FRM_MASK;
                match instr.funct7() {
                    FUNCT7_FADDS | FUNCT7_FSUBS | FUNCT7_FMULS | FUNCT7_FDIVS => {
                        let Some(rm) = RoundingMode::resolve(instr.rm(), frm) else {
                            return illegal_instr;
                        };
                        let a = unbox_f32(self.fregs.get(instr.rs1()));
                        let b = unbox_f32(self.fregs.get(instr.rs2()));
                        let res = match instr.funct7() {
                            FUNCT7_FADDS => fadd_s(a, b, rm),
                            FUNCT7_FSUBS => fsub_s(a, b, rm),
                            FUNCT7_FMULS => fmul_s(a, b, rm),
                            FUNCT7_FDIVS => fdiv_s(a, b, rm),
                            _ => unreachable!(),
                        };
                        self.fregs.set(instr.rd(), nan_box_f32(res.bits));
                        self.csrs.regs[FCSR as usize] |= res.flags;
                        self.csrs.mark_fp_dirty();
                    }
                    FUNCT7_FADDD | FUNCT7_FSUBD | FUNCT7_FMULD | FUNCT7_FDIVD => {
                        let Some(rm) = RoundingMode::resolve(instr.rm(), frm) else {
                            return illegal_instr;
                        };
                        let a = self.fregs.get(instr.rs1());
                        let b = self.fregs.get(instr.rs2());
                        let res = match instr.funct7() {
                            FUNCT7_FADDD => fadd_d(a, b, rm),
                            FUNCT7_FSUBD => fsub_d(a, b, rm),
                            FUNCT7_FMULD => fmul_d(a, b, rm),
                            FUNCT7_FDIVD => fdiv_d(a, b, rm),
                            _ => unreachable!(),
                        };
                        self.fregs.set(instr.rd(), res.bits);
                        self.csrs.regs[FCSR as usize] |= res.flags;
                        self.csrs.mark_fp_dirty();
                    }
                    FUNCT7_FSQRTS => {
                        if instr.rs2() != 0 {
                            return illegal_instr;
                        }
                        let Some(rm) = RoundingMode::resolve(instr.rm(), frm) else {
                            return illegal_instr;
                        };
                        let a = unbox_f32(self.fregs.get(instr.rs1()));
                        let res = fsqrt_s(a, rm);
                        self.fregs.set(instr.rd(), nan_box_f32(res.bits));
                        self.csrs.regs[FCSR as usize] |= res.flags;
                        self.csrs.mark_fp_dirty();
                    }
                    FUNCT7_FSQRTD => {
                        if instr.rs2() != 0 {
                            return illegal_instr;
                        }
                        let Some(rm) = RoundingMode::resolve(instr.rm(), frm) else {
                            return illegal_instr;
                        };
                        let a = self.fregs.get(instr.rs1());
                        let res = fsqrt_d(a, rm);
                        self.fregs.set(instr.rd(), res.bits);
                        self.csrs.regs[FCSR as usize] |= res.flags;
                        self.csrs.mark_fp_dirty();
                    }
                    FUNCT7_FSGNJS => {
                        let a = unbox_f32(self.fregs.get(instr.rs1()));
                        let b = unbox_f32(self.fregs.get(instr.rs2()));
                        let bits = match instr.funct3() {
                            FUNCT3_FSGNJ => fsgnj_s(a, b),
                            FUNCT3_FSGNJN => fsgnjn_s(a, b),
                            FUNCT3_FSGNJX => fsgnjx_s(a, b),
                            _ => return illegal_instr,
                        };
                        self.fregs.set(instr.rd(), nan_box_f32(bits));
                        self.csrs.mark_fp_dirty();
                    }
                    FUNCT7_FSGNJD => {
                        let a = self.fregs.get(instr.rs1());
                        let b = self.fregs.get(instr.rs2());
                        let bits = match instr.funct3() {
                            FUNCT3_FSGNJ => fsgnj_d(a, b),
                            FUNCT3_FSGNJN => fsgnjn_d(a, b),
                            FUNCT3_FSGNJX => fsgnjx_d(a, b),
                            _ => return illegal_instr,
                        };
                        self.fregs.set(instr.rd(), bits);
                        self.csrs.mark_fp_dirty();
                    }
                    FUNCT7_FMINMAXS => {
                        let a = unbox_f32(self.fregs.get(instr.rs1()));
                        let b = unbox_f32(self.fregs.get(instr.rs2()));
                        let res = match instr.funct3() {
                            FUNCT3_FMIN => fmin_s(a, b),
                            FUNCT3_FMAX => fmax_s(a, b),
                            FUNCT3_FMINM => fminm_s(a, b),
                            FUNCT3_FMAXM => fmaxm_s(a, b),
                            _ => return illegal_instr,
                        };
                        self.fregs.set(instr.rd(), nan_box_f32(res.bits));
                        self.csrs.regs[FCSR as usize] |= res.flags;
                        self.csrs.mark_fp_dirty();
                    }
                    FUNCT7_FMINMAXD => {
                        let a = self.fregs.get(instr.rs1());
                        let b = self.fregs.get(instr.rs2());
                        let res = match instr.funct3() {
                            FUNCT3_FMIN => fmin_d(a, b),
                            FUNCT3_FMAX => fmax_d(a, b),
                            FUNCT3_FMINM => fminm_d(a, b),
                            FUNCT3_FMAXM => fmaxm_d(a, b),
                            _ => return illegal_instr,
                        };
                        self.fregs.set(instr.rd(), res.bits);
                        self.csrs.regs[FCSR as usize] |= res.flags;
                        self.csrs.mark_fp_dirty();
                    }
                    FUNCT7_FCVT_S_FP => {
                        let Some(rm) = RoundingMode::resolve(instr.rm(), frm) else {
                            return illegal_instr;
                        };
                        let res = match instr.rs2() {
                            RS2_FCVT_D => fcvt_s_d(self.fregs.get(instr.rs1()), rm),
                            // Widening f16 -> f32 is always exact, but reserved rm still traps.
                            RS2_FCVT_H => fcvt_s_h(unbox_f16(self.fregs.get(instr.rs1()))),
                            RS2_FROUND => fround_s(unbox_f32(self.fregs.get(instr.rs1())), rm),
                            RS2_FROUNDNX => froundnx_s(unbox_f32(self.fregs.get(instr.rs1())), rm),
                            _ => return illegal_instr,
                        };
                        self.fregs.set(instr.rd(), nan_box_f32(res.bits));
                        self.csrs.regs[FCSR as usize] |= res.flags;
                        self.csrs.mark_fp_dirty();
                    }
                    FUNCT7_FCVT_D_FP => {
                        let Some(rm) = RoundingMode::resolve(instr.rm(), frm) else {
                            return illegal_instr;
                        };
                        let res = match instr.rs2() {
                            RS2_FCVT_S => fcvt_d_s(unbox_f32(self.fregs.get(instr.rs1()))),
                            RS2_FCVT_H => fcvt_d_h(unbox_f16(self.fregs.get(instr.rs1()))),
                            RS2_FROUND => fround_d(self.fregs.get(instr.rs1()), rm),
                            RS2_FROUNDNX => froundnx_d(self.fregs.get(instr.rs1()), rm),
                            _ => return illegal_instr,
                        };
                        self.fregs.set(instr.rd(), res.bits);
                        self.csrs.regs[FCSR as usize] |= res.flags;
                        self.csrs.mark_fp_dirty();
                    }
                    FUNCT7_FCVT_H_FP => {
                        let Some(rm) = RoundingMode::resolve(instr.rm(), frm) else {
                            return illegal_instr;
                        };
                        let res = match instr.rs2() {
                            RS2_FCVT_S => fcvt_h_s(unbox_f32(self.fregs.get(instr.rs1())), rm),
                            RS2_FCVT_D => fcvt_h_d(self.fregs.get(instr.rs1()), rm),
                            _ => return illegal_instr,
                        };
                        self.fregs.set(instr.rd(), nan_box_f16(res.bits));
                        self.csrs.regs[FCSR as usize] |= res.flags;
                        self.csrs.mark_fp_dirty();
                    }
                    FUNCT7_FCMPS => {
                        let a = unbox_f32(self.fregs.get(instr.rs1()));
                        let b = unbox_f32(self.fregs.get(instr.rs2()));
                        let res = match instr.funct3() {
                            FUNCT3_FLE => fle_s(a, b),
                            FUNCT3_FLT => flt_s(a, b),
                            FUNCT3_FEQ => feq_s(a, b),
                            FUNCT3_FLEQ => fleq_s(a, b),
                            FUNCT3_FLTQ => fltq_s(a, b),
                            _ => return illegal_instr,
                        };
                        self.regs.set(instr.rd(), res.value);
                        self.accrue_fflags(res.flags);
                    }
                    FUNCT7_FCMPD => {
                        let a = self.fregs.get(instr.rs1());
                        let b = self.fregs.get(instr.rs2());
                        let res = match instr.funct3() {
                            FUNCT3_FLE => fle_d(a, b),
                            FUNCT3_FLT => flt_d(a, b),
                            FUNCT3_FEQ => feq_d(a, b),
                            FUNCT3_FLEQ => fleq_d(a, b),
                            FUNCT3_FLTQ => fltq_d(a, b),
                            _ => return illegal_instr,
                        };
                        self.regs.set(instr.rd(), res.value);
                        self.accrue_fflags(res.flags);
                    }
                    FUNCT7_FCVT_INT_S => {
                        let Some(rm) = RoundingMode::resolve(instr.rm(), frm) else {
                            return illegal_instr;
                        };
                        let a = unbox_f32(self.fregs.get(instr.rs1()));
                        let res = match instr.rs2() {
                            RS2_FCVT_W => fcvt_w_s(a, rm),
                            RS2_FCVT_WU => fcvt_wu_s(a, rm),
                            RS2_FCVT_L => fcvt_l_s(a, rm),
                            RS2_FCVT_LU => fcvt_lu_s(a, rm),
                            _ => return illegal_instr,
                        };
                        self.regs.set(instr.rd(), res.value);
                        self.accrue_fflags(res.flags);
                    }
                    FUNCT7_FCVT_INT_D => {
                        let a = self.fregs.get(instr.rs1());
                        let res = if instr.rs2() == RS2_FCVTMOD_W {
                            // Zfa requires rm to be statically encoded as RTZ; any other rm
                            // (including DYN, even when frm == RTZ) is reserved and must trap.
                            if instr.rm() != RM_RTZ {
                                return illegal_instr;
                            }
                            fcvtmod_w_d(a)
                        } else {
                            let Some(rm) = RoundingMode::resolve(instr.rm(), frm) else {
                                return illegal_instr;
                            };
                            match instr.rs2() {
                                RS2_FCVT_W => fcvt_w_d(a, rm),
                                RS2_FCVT_WU => fcvt_wu_d(a, rm),
                                RS2_FCVT_L => fcvt_l_d(a, rm),
                                RS2_FCVT_LU => fcvt_lu_d(a, rm),
                                _ => return illegal_instr,
                            }
                        };
                        self.regs.set(instr.rd(), res.value);
                        self.accrue_fflags(res.flags);
                    }
                    FUNCT7_FCVT_S_INT => {
                        let Some(rm) = RoundingMode::resolve(instr.rm(), frm) else {
                            return illegal_instr;
                        };
                        let res = match instr.rs2() {
                            RS2_FCVT_W => fcvt_s_w(rs1, rm),
                            RS2_FCVT_WU => fcvt_s_wu(rs1, rm),
                            RS2_FCVT_L => fcvt_s_l(rs1, rm),
                            RS2_FCVT_LU => fcvt_s_lu(rs1, rm),
                            _ => return illegal_instr,
                        };
                        self.fregs.set(instr.rd(), nan_box_f32(res.bits));
                        self.csrs.regs[FCSR as usize] |= res.flags;
                        self.csrs.mark_fp_dirty();
                    }
                    FUNCT7_FCVT_D_INT => {
                        let Some(rm) = RoundingMode::resolve(instr.rm(), frm) else {
                            return illegal_instr;
                        };
                        let res = match instr.rs2() {
                            RS2_FCVT_W => fcvt_d_w(rs1, rm),
                            RS2_FCVT_WU => fcvt_d_wu(rs1, rm),
                            RS2_FCVT_L => fcvt_d_l(rs1, rm),
                            RS2_FCVT_LU => fcvt_d_lu(rs1, rm),
                            _ => return illegal_instr,
                        };
                        self.fregs.set(instr.rd(), res.bits);
                        self.csrs.regs[FCSR as usize] |= res.flags;
                        self.csrs.mark_fp_dirty();
                    }
                    FUNCT7_FMVXW_FCLASS => {
                        if instr.rs2() != 0 {
                            return illegal_instr;
                        }
                        match instr.funct3() {
                            FUNCT3_FMVXW => {
                                self.regs.set(instr.rd(), sext32(self.fregs.get(instr.rs1())));
                            }
                            FUNCT3_FCLASS => {
                                let a = unbox_f32(self.fregs.get(instr.rs1()));
                                self.regs.set(instr.rd(), fclass_s(a));
                            }
                            _ => return illegal_instr,
                        }
                    }
                    FUNCT7_FMVXD_FCLASS => {
                        if instr.rs2() != 0 {
                            return illegal_instr;
                        }
                        match instr.funct3() {
                            FUNCT3_FMVXD => {
                                self.regs.set(instr.rd(), self.fregs.get(instr.rs1()));
                            }
                            FUNCT3_FCLASS => {
                                let a = self.fregs.get(instr.rs1());
                                self.regs.set(instr.rd(), fclass_d(a));
                            }
                            _ => return illegal_instr,
                        }
                    }
                    FUNCT7_FMVXH => {
                        // Zfhmin implements FMV.X.H only; FCLASS.H (funct3 = 0b001) requires full Zfh.
                        if instr.rs2() != 0 || instr.funct3() != FUNCT3_FMVXH {
                            return illegal_instr;
                        }
                        self.regs
                            .set(instr.rd(), sext16(self.fregs.get(instr.rs1())));
                    }
                    FUNCT7_FMVWX => {
                        if instr.funct3() != FUNCT3_FMVWX {
                            return illegal_instr;
                        }
                        let bits = match instr.rs2() {
                            0 => rs1 as u32,
                            RS2_FLI => fli_s(instr.rs1()),
                            _ => return illegal_instr,
                        };
                        self.fregs.set(instr.rd(), nan_box_f32(bits));
                        self.csrs.mark_fp_dirty();
                    }
                    FUNCT7_FMVDX => {
                        if instr.funct3() != FUNCT3_FMVDX {
                            return illegal_instr;
                        }
                        let bits = match instr.rs2() {
                            0 => rs1,
                            RS2_FLI => fli_d(instr.rs1()),
                            _ => return illegal_instr,
                        };
                        self.fregs.set(instr.rd(), bits);
                        self.csrs.mark_fp_dirty();
                    }
                    FUNCT7_FMVHX => {
                        if instr.rs2() != 0 || instr.funct3() != FUNCT3_FMVHX {
                            return illegal_instr;
                        }
                        self.fregs.set(instr.rd(), nan_box_f16(rs1 as u16));
                        self.csrs.mark_fp_dirty();
                    }
                    _ => return illegal_instr,
                }
            }
            OPCODE_AMO => {
                // Alignment faults precede translation, but still report the
                // transformed address in mtval/stval (with GVA when targeting V=1).
                let misaligned = |cause| {
                    let (vaddr, _, gva) = self.data_address_mode(rs1, MemMode::Normal);
                    Err(Trap::guest_exception(cause, vaddr, gva))
                };
                let amo_size = || {
                    Ok(match instr.funct3() {
                        FUNCT3_AMO_32 => 4,
                        FUNCT3_AMO_64 => 8,
                        _ => return illegal_instr,
                    })
                };
                match instr.funct5() {
                    FUNCT5_LR => {
                        if instr.rs2() != 0 {
                            return illegal_instr;
                        }
                        let size = amo_size()?;
                        if !rs1.is_multiple_of(size) {
                            return misaligned(Exception::LoadMisalign);
                        }
                        let val = self.load(rs1, size, Access::Load)?;
                        let paddr = self.translate(rs1, Access::Load)?;
                        self.regs
                            .set(instr.rd(), if size == 4 { sext32(val) } else { val });
                        self.reserve_size = size;
                        self.reserve_addr = paddr;
                        self.reserve_valid = true;
                    }
                    FUNCT5_SC => {
                        let size = amo_size()?;
                        if !rs1.is_multiple_of(size) {
                            return misaligned(Exception::StoreMisalign);
                        }
                        // Check translation and physical mapping before testing
                        // the reservation so a failing SC still reports page
                        // and access faults.
                        let paddr = self.check_store(rs1, size)?;
                        let reserve_valid = self.reserve_valid;
                        let reserve_addr = self.reserve_addr;
                        let reserve_size = self.reserve_size;
                        self.reserve_valid = false;
                        self.reserve_addr = 0;
                        self.reserve_size = 0;
                        if reserve_valid
                            && reserve_size == size
                            && (reserve_addr & !7) == (paddr & !7)
                        {
                            self.store(rs1, size, rs2)?;
                            self.regs.set(instr.rd(), 0);
                        } else {
                            self.regs.set(instr.rd(), 1);
                        }
                    }
                    funct5 => {
                        let size = amo_size()?;
                        if !matches!(
                            funct5,
                            FUNCT5_AMO_ADD
                                | FUNCT5_AMO_SWAP
                                | FUNCT5_AMO_AND
                                | FUNCT5_AMO_XOR
                                | FUNCT5_AMO_OR
                                | FUNCT5_AMO_MAX
                                | FUNCT5_AMO_MIN
                                | FUNCT5_AMO_MAXU
                                | FUNCT5_AMO_MINU
                        ) {
                            return illegal_instr;
                        }
                        if !rs1.is_multiple_of(size) {
                            return misaligned(Exception::StoreMisalign);
                        }
                        match funct5 {
                            FUNCT5_AMO_ADD => {
                                match instr.funct3() {
                                    FUNCT3_AMO_32 => {
                                        let tmp = sext32(self.load(rs1, size, Access::Store)?);
                                        self.store(
                                            rs1,
                                            size,
                                            tmp.wrapping_add((rs2 as u32) as u64),
                                        )?;
                                        self.regs.set(instr.rd(), tmp);
                                    }
                                    FUNCT3_AMO_64 => {
                                        let tmp = self.load(rs1, size, Access::Store)?;
                                        self.store(rs1, size, tmp.wrapping_add(rs2))?;
                                        self.regs.set(instr.rd(), tmp);
                                    }
                                    _ => return illegal_instr,
                                };
                            }
                            FUNCT5_AMO_SWAP => match instr.funct3() {
                                FUNCT3_AMO_32 => {
                                    let tmp = sext32(self.load(rs1, size, Access::Store)?);
                                    self.store(rs1, size, (rs2 as u32) as u64)?;
                                    self.regs.set(instr.rd(), tmp);
                                }
                                FUNCT3_AMO_64 => {
                                    let tmp = self.load(rs1, size, Access::Store)?;
                                    self.store(rs1, size, rs2)?;
                                    self.regs.set(instr.rd(), tmp);
                                }
                                _ => return illegal_instr,
                            },
                            FUNCT5_AMO_AND => match instr.funct3() {
                                FUNCT3_AMO_32 => {
                                    let tmp = sext32(self.load(rs1, size, Access::Store)?);
                                    self.store(rs1, size, tmp & (rs2 as u32) as u64)?;
                                    self.regs.set(instr.rd(), tmp);
                                }
                                FUNCT3_AMO_64 => {
                                    let tmp = self.load(rs1, size, Access::Store)?;
                                    self.store(rs1, size, tmp & rs2)?;
                                    self.regs.set(instr.rd(), tmp);
                                }
                                _ => return illegal_instr,
                            },
                            FUNCT5_AMO_XOR => match instr.funct3() {
                                FUNCT3_AMO_32 => {
                                    let tmp = sext32(self.load(rs1, size, Access::Store)?);
                                    self.store(rs1, size, tmp ^ (rs2 as u32) as u64)?;
                                    self.regs.set(instr.rd(), tmp);
                                }
                                FUNCT3_AMO_64 => {
                                    let tmp = self.load(rs1, size, Access::Store)?;
                                    self.store(rs1, size, tmp ^ rs2)?;
                                    self.regs.set(instr.rd(), tmp);
                                }
                                _ => return illegal_instr,
                            },
                            FUNCT5_AMO_OR => match instr.funct3() {
                                FUNCT3_AMO_32 => {
                                    let tmp = sext32(self.load(rs1, size, Access::Store)?);
                                    self.store(rs1, size, tmp | (rs2 as u32) as u64)?;
                                    self.regs.set(instr.rd(), tmp);
                                }
                                FUNCT3_AMO_64 => {
                                    let tmp = self.load(rs1, size, Access::Store)?;
                                    self.store(rs1, size, tmp | rs2)?;
                                    self.regs.set(instr.rd(), tmp);
                                }
                                _ => return illegal_instr,
                            },
                            FUNCT5_AMO_MAX => match instr.funct3() {
                                FUNCT3_AMO_32 => {
                                    let tmp = sext32(self.load(rs1, size, Access::Store)?);
                                    self.store(
                                        rs1,
                                        size,
                                        if (tmp as i32) > (rs2 as i32) {
                                            tmp
                                        } else {
                                            rs2
                                        },
                                    )?;
                                    self.regs.set(instr.rd(), tmp);
                                }
                                FUNCT3_AMO_64 => {
                                    let tmp = self.load(rs1, size, Access::Store)?;
                                    self.store(
                                        rs1,
                                        size,
                                        if (tmp as i64) > (rs2 as i64) {
                                            tmp
                                        } else {
                                            rs2
                                        },
                                    )?;
                                    self.regs.set(instr.rd(), tmp);
                                }
                                _ => return illegal_instr,
                            },
                            FUNCT5_AMO_MIN => match instr.funct3() {
                                FUNCT3_AMO_32 => {
                                    let tmp = sext32(self.load(rs1, size, Access::Store)?);
                                    self.store(
                                        rs1,
                                        size,
                                        if (tmp as i32) < (rs2 as i32) {
                                            tmp
                                        } else {
                                            rs2
                                        },
                                    )?;
                                    self.regs.set(instr.rd(), tmp);
                                }
                                FUNCT3_AMO_64 => {
                                    let tmp = self.load(rs1, size, Access::Store)?;
                                    self.store(
                                        rs1,
                                        size,
                                        if (tmp as i64) < (rs2 as i64) {
                                            tmp
                                        } else {
                                            rs2
                                        },
                                    )?;
                                    self.regs.set(instr.rd(), tmp);
                                }
                                _ => return illegal_instr,
                            },
                            FUNCT5_AMO_MAXU => match instr.funct3() {
                                FUNCT3_AMO_32 => {
                                    let tmp = sext32(self.load(rs1, size, Access::Store)?);
                                    self.store(
                                        rs1,
                                        size,
                                        if (tmp as u32) > (rs2 as u32) {
                                            tmp
                                        } else {
                                            rs2
                                        },
                                    )?;
                                    self.regs.set(instr.rd(), tmp);
                                }
                                FUNCT3_AMO_64 => {
                                    let tmp = self.load(rs1, size, Access::Store)?;
                                    self.store(rs1, size, if tmp > rs2 { tmp } else { rs2 })?;
                                    self.regs.set(instr.rd(), tmp);
                                }
                                _ => return illegal_instr,
                            },
                            FUNCT5_AMO_MINU => match instr.funct3() {
                                FUNCT3_AMO_32 => {
                                    let tmp = sext32(self.load(rs1, size, Access::Store)?);
                                    self.store(
                                        rs1,
                                        size,
                                        if (tmp as u32) < (rs2 as u32) {
                                            tmp
                                        } else {
                                            rs2
                                        },
                                    )?;
                                    self.regs.set(instr.rd(), tmp);
                                }
                                FUNCT3_AMO_64 => {
                                    let tmp = self.load(rs1, size, Access::Store)?;
                                    self.store(rs1, size, if tmp < rs2 { tmp } else { rs2 })?;
                                    self.regs.set(instr.rd(), tmp);
                                }
                                _ => return illegal_instr,
                            },
                            _ => return illegal_instr,
                        }
                    }
                }
            }
            OPCODE_SYSTEM => match instr.funct3() {
                0 => match instr.funct12() {
                    FUNCT12_EBREAK => {
                        if instr.rs1() != 0 || instr.rd() != 0 {
                            return illegal_instr;
                        }
                        return Err(Trap::guest_exception(
                            Exception::Breakpoint,
                            self.pc,
                            self.csrs.v,
                        ));
                    }
                    FUNCT12_ECALL => {
                        if instr.rs1() != 0 || instr.rd() != 0 {
                            return illegal_instr;
                        }
                        let cause = match (self.csrs.privilege, self.csrs.v) {
                            (Privilege::Machine, _) => Exception::MEcall,
                            (Privilege::Supervisor, false) => Exception::SEcall,
                            (Privilege::Supervisor, true) => Exception::VSEcall,
                            (Privilege::User, _) => Exception::UEcall,
                        };
                        return Err(Trap::exception(cause, 0));
                    }
                    FUNCT12_SRET => {
                        if instr.rs1() != 0 || instr.rd() != 0 {
                            return illegal_instr;
                        }
                        if self.csrs.v {
                            // In VU-mode or in VS-mode with hstatus.VTSR=1, SRET raises
                            // VirtualInstr; mstatus.TSR has no effect when V=1.
                            if self.csrs.privilege == Privilege::User
                                || (self.csrs.regs[HSTATUS as usize] & HSTATUS_VTSR) != 0
                            {
                                return virtual_instr;
                            }
                            self.trap_exit_vs();
                            return Ok(self.pc);
                        }
                        if self.csrs.privilege == Privilege::User {
                            return illegal_instr;
                        }
                        // mstatus.TSR keeps HS-mode from returning on its own, so that
                        // M-mode software can step in on every sret.
                        if self.csrs.privilege == Privilege::Supervisor
                            && (self.csrs.regs[MSTATUS as usize] & MSTATUS_TSR) != 0
                        {
                            return illegal_instr;
                        }
                        self.trap_exit(Privilege::Supervisor);
                        return Ok(self.pc);
                    }
                    FUNCT12_MRET => {
                        if instr.rs1() != 0 || instr.rd() != 0 {
                            return illegal_instr;
                        }
                        if self.csrs.privilege < Privilege::Machine {
                            return illegal_instr;
                        }
                        self.trap_exit(self.csrs.privilege);
                        return Ok(self.pc);
                    }
                    FUNCT12_WRS_NTO => {
                        if instr.rs1() != 0 || instr.rd() != 0 {
                            return illegal_instr;
                        }
                        // Per Zawrs spec, WRS.NTO completes immediately when no reservation
                        // is valid or an enabled interrupt is already pending (WFI rules).
                        let woke =
                            (self.csrs.effective_mip() & self.csrs.regs[MIE as usize]) != 0;
                        // A narrowed hart never waits, so it has nothing to trap.
                        if self.reserve_valid && !woke && self.csrs.isa.is_none() {
                            // mstatus.TW=1 in any mode below M traps WRS.NTO with IllegalInstr;
                            // otherwise hstatus.VTW=1 in VS/VU-mode traps with VirtualInstr.
                            if self.csrs.privilege < Privilege::Machine
                                && (self.csrs.regs[MSTATUS as usize] & MSTATUS_TW) != 0
                            {
                                return illegal_instr;
                            }
                            if self.csrs.v
                                && (self.csrs.regs[HSTATUS as usize] & HSTATUS_VTW) != 0
                            {
                                return virtual_instr;
                            }
                            self.wait = Some(WaitState {
                                kind: WaitKind::WrsNto,
                                waited: 0,
                            });
                            return Ok(self.pc);
                        }
                    }
                    FUNCT12_WRS_STO => {
                        if instr.rs1() != 0 || instr.rd() != 0 {
                            return illegal_instr;
                        }
                        // WRS.STO has a short implementation-defined timeout and is
                        // unaffected by mstatus.TW or hstatus.VTW.
                        let woke =
                            (self.csrs.effective_mip() & self.csrs.regs[MIE as usize]) != 0;
                        if self.reserve_valid && !woke {
                            self.wait = Some(WaitState {
                                kind: WaitKind::WrsSto,
                                waited: 0,
                            });
                            return Ok(self.pc);
                        }
                    }
                    FUNCT12_WFI => {
                        if instr.rs1() != 0 || instr.rd() != 0 {
                            return illegal_instr;
                        }
                        let tw = (self.csrs.regs[MSTATUS as usize] & MSTATUS_TW) != 0;
                        // When S-mode is implemented, WFI is unavailable in U/VU-mode
                        // (matches `wfi_available_to_user_mode: false` in sail.json).
                        // In VU-mode, mstatus.TW=1 traps IllegalInstr; otherwise VirtualInstr.
                        if self.csrs.privilege == Privilege::User {
                            return if self.csrs.v && !tw {
                                virtual_instr
                            } else {
                                illegal_instr
                            };
                        }
                        let woke =
                            (self.csrs.effective_mip() & self.csrs.regs[MIE as usize]) != 0;
                        if !woke {
                            // With mstatus.TW=1 below M-mode, use a 0-cycle wait limit
                            // (takes precedence over hstatus.VTW in VS-mode).
                            if self.csrs.privilege == Privilege::Supervisor && tw {
                                return illegal_instr;
                            }
                            if self.csrs.v
                                && (self.csrs.regs[HSTATUS as usize] & HSTATUS_VTW) != 0
                            {
                                return virtual_instr;
                            }
                            self.wait = Some(WaitState {
                                kind: WaitKind::Wfi,
                                waited: 0,
                            });
                            return Ok(self.pc);
                        }
                    }
                    FUNCT12_SFENCE_W_INVAL | FUNCT12_SFENCE_INVAL_IR => {
                        // Supervisor-only ordering fences for Svinval; unlike sinval.vma
                        // and sfence.vma, these do not trap on mstatus.TVM or hstatus.VTVM.
                        if instr.rs1() != 0 || instr.rd() != 0 {
                            return illegal_instr;
                        }
                        if self.csrs.privilege < Privilege::Supervisor {
                            return if self.csrs.v {
                                virtual_instr
                            } else {
                                illegal_instr
                            };
                        }
                    }
                    _ => match instr.funct7() {
                        FUNCT7_SFENCE_VMA | FUNCT7_SINVAL_VMA => {
                            if instr.rd() != 0 {
                                return illegal_instr;
                            }
                            if self.csrs.v {
                                // In VS/VU-mode, sfence.vma/sinval.vma act on VS-stage
                                // translations for the current VMID; VU-mode or
                                // hstatus.VTVM=1 traps VirtualInstr.
                                if self.csrs.privilege == Privilege::User
                                    || (self.csrs.regs[HSTATUS as usize] & HSTATUS_VTVM) != 0
                                {
                                    return virtual_instr;
                                }
                                let vmid = self.effective_vmid();
                                self.vs_tlb.fence(vmid, instr.rs1(), rs1, instr.rs2(), rs2);
                            } else {
                                if self.csrs.privilege < Privilege::Supervisor
                                    || (self.csrs.privilege == Privilege::Supervisor
                                        && (self.csrs.regs[MSTATUS as usize] & MSTATUS_TVM) != 0)
                                {
                                    return illegal_instr;
                                }
                                self.tlb.fence(instr.rs1(), rs1, instr.rs2(), rs2);
                            }
                        }
                        FUNCT7_HFENCE_VVMA | FUNCT7_HINVAL_VVMA => {
                            if instr.rd() != 0 {
                                return illegal_instr;
                            }
                            if self.csrs.v {
                                return virtual_instr;
                            }
                            if self.csrs.privilege < Privilege::Supervisor {
                                return illegal_instr;
                            }
                            let vmid = self.effective_vmid();
                            self.vs_tlb.fence(vmid, instr.rs1(), rs1, instr.rs2(), rs2);
                        }
                        FUNCT7_HFENCE_GVMA | FUNCT7_HINVAL_GVMA => {
                            if instr.rd() != 0 {
                                return illegal_instr;
                            }
                            if self.csrs.v {
                                return virtual_instr;
                            }
                            if self.csrs.privilege < Privilege::Supervisor
                                || (self.csrs.privilege == Privilege::Supervisor
                                    && (self.csrs.regs[MSTATUS as usize] & MSTATUS_TVM) != 0)
                            {
                                return illegal_instr;
                            }
                            if self.g_tlb.fence(instr.rs1(), rs1, instr.rs2(), rs2) {
                                // Invalidating G-stage mappings may affect cached VS-stage
                                // page-table walks for that VMID, so flush VS-TLB too.
                                if instr.rs2() == 0 {
                                    self.vs_tlb.flush_all();
                                } else {
                                    self.vs_tlb.flush_vmid((rs2 & 0x3fff) as u16);
                                }
                            }
                        }
                        _ => return illegal_instr,
                    },
                },
                FUNCT3_CSRRC => {
                    let old = self.csrs.read(instr.funct12() as u16).map_err(with_tval)?;
                    if instr.rs1() != 0 {
                        self.csrs
                            .bitclear(instr.funct12() as u16, rs1)
                            .map_err(with_tval)?;
                    }
                    self.regs.set(instr.rd(), old);
                }
                FUNCT3_CSRRCI => {
                    let old = self.csrs.read(instr.funct12() as u16).map_err(with_tval)?;
                    if instr.rs1() != 0 {
                        self.csrs
                            .bitclear(instr.funct12() as u16, instr.rs1() as u64)
                            .map_err(with_tval)?;
                    }
                    self.regs.set(instr.rd(), old);
                }
                FUNCT3_CSRRS => {
                    let old = self.csrs.read(instr.funct12() as u16).map_err(with_tval)?;
                    if instr.rs1() != 0 {
                        self.csrs
                            .bitset(instr.funct12() as u16, rs1)
                            .map_err(with_tval)?;
                    }
                    self.regs.set(instr.rd(), old);
                }
                FUNCT3_CSRRSI => {
                    let old = self.csrs.read(instr.funct12() as u16).map_err(with_tval)?;
                    if instr.rs1() != 0 {
                        self.csrs
                            .bitset(instr.funct12() as u16, instr.rs1() as u64)
                            .map_err(with_tval)?;
                    }
                    self.regs.set(instr.rd(), old);
                }
                FUNCT3_CSRRW => {
                    let old = if instr.rd() != 0 {
                        self.csrs.read(instr.funct12() as u16).map_err(with_tval)?
                    } else {
                        0
                    };
                    self.csrs
                        .write(instr.funct12() as u16, rs1)
                        .map_err(with_tval)?;
                    if instr.rd() != 0 {
                        self.regs.set(instr.rd(), old);
                    }
                }
                FUNCT3_CSRRWI => {
                    let old = if instr.rd() != 0 {
                        self.csrs.read(instr.funct12() as u16).map_err(with_tval)?
                    } else {
                        0
                    };
                    self.csrs
                        .write(instr.funct12() as u16, instr.rs1() as u64)
                        .map_err(with_tval)?;
                    if instr.rd() != 0 {
                        self.regs.set(instr.rd(), old);
                    }
                }
                FUNCT3_ZIMOP => {
                    let is_mop_r = (instr.funct12() & ZIMOP_R_FUNCT12_MASK) == ZIMOP_R_FUNCT12_MATCH;
                    let is_mop_rr =
                        (instr.funct7() & ZIMOP_RR_FUNCT7_MASK) == ZIMOP_RR_FUNCT7_MATCH;
                    if is_mop_r || is_mop_rr {
                        self.regs.set(instr.rd(), 0);
                    } else {
                        // Hypervisor virtual-machine loads (HLV.*/HLVX.*) and stores (HSV.*)
                        // share SYSTEM funct3=0b100 with Zimop (disjoint in bit 31).
                        let check_hlsv_priv = || -> Result<(), Trap> {
                            if self.csrs.v {
                                return Err(Trap::exception(
                                    Exception::VirtualInstr,
                                    instr.0 as u64,
                                ));
                            }
                            if self.csrs.privilege == Privilege::User
                                && (self.csrs.regs[HSTATUS as usize] & HSTATUS_HU) == 0
                            {
                                return Err(Trap::exception(
                                    Exception::IllegalInstr,
                                    instr.0 as u64,
                                ));
                            }
                            Ok(())
                        };
                        match instr.funct12() {
                            FUNCT12_HLV_B => {
                                check_hlsv_priv()?;
                                let v = self.load_mem(rs1, 1, Access::Load, MemMode::Hlv)?;
                                self.regs.set(instr.rd(), sext(v, 8) as u64);
                            }
                            FUNCT12_HLV_BU => {
                                check_hlsv_priv()?;
                                let v = self.load_mem(rs1, 1, Access::Load, MemMode::Hlv)?;
                                self.regs.set(instr.rd(), v);
                            }
                            FUNCT12_HLV_H => {
                                check_hlsv_priv()?;
                                let v = self.load_mem(rs1, 2, Access::Load, MemMode::Hlv)?;
                                self.regs.set(instr.rd(), sext(v, 16) as u64);
                            }
                            FUNCT12_HLV_HU => {
                                check_hlsv_priv()?;
                                let v = self.load_mem(rs1, 2, Access::Load, MemMode::Hlv)?;
                                self.regs.set(instr.rd(), v);
                            }
                            FUNCT12_HLVX_HU => {
                                check_hlsv_priv()?;
                                let v = self.load_mem(rs1, 2, Access::Load, MemMode::Hlvx)?;
                                self.regs.set(instr.rd(), v);
                            }
                            FUNCT12_HLV_W => {
                                check_hlsv_priv()?;
                                let v = self.load_mem(rs1, 4, Access::Load, MemMode::Hlv)?;
                                self.regs.set(instr.rd(), sext(v, 32) as u64);
                            }
                            FUNCT12_HLV_WU => {
                                check_hlsv_priv()?;
                                let v = self.load_mem(rs1, 4, Access::Load, MemMode::Hlv)?;
                                self.regs.set(instr.rd(), v);
                            }
                            FUNCT12_HLVX_WU => {
                                check_hlsv_priv()?;
                                let v = self.load_mem(rs1, 4, Access::Load, MemMode::Hlvx)?;
                                self.regs.set(instr.rd(), v);
                            }
                            FUNCT12_HLV_D => {
                                check_hlsv_priv()?;
                                let v = self.load_mem(rs1, 8, Access::Load, MemMode::Hlv)?;
                                self.regs.set(instr.rd(), v);
                            }
                            _ => match instr.funct7() {
                                FUNCT7_HSV_B | FUNCT7_HSV_H | FUNCT7_HSV_W | FUNCT7_HSV_D => {
                                    if instr.rd() != 0 {
                                        return illegal_instr;
                                    }
                                    check_hlsv_priv()?;
                                    let len = match instr.funct7() {
                                        FUNCT7_HSV_B => 1,
                                        FUNCT7_HSV_H => 2,
                                        FUNCT7_HSV_W => 4,
                                        FUNCT7_HSV_D => 8,
                                        _ => unreachable!(),
                                    };
                                    self.store_mem(rs1, len, rs2, MemMode::Hsv)?;
                                }
                                _ => return illegal_instr,
                            },
                        }
                    }
                }
                _ => return illegal_instr,
            },
            OPCODE_MISC_MEM => match instr.funct3() {
                FUNCT3_FENCE | FUNCT3_FENCE_I => {}
                FUNCT3_CBO => {
                    if instr.rd() != 0 {
                        return illegal_instr;
                    }
                    match instr.funct12() {
                        FUNCT12_CBO_INVAL => {
                            self.check_cbo_permitted(ENVCFG_CBIE_MASK, instr.0 as u64)?;
                            self.exec_cbo_manage(rs1)?;
                        }
                        FUNCT12_CBO_CLEAN | FUNCT12_CBO_FLUSH => {
                            self.check_cbo_permitted(ENVCFG_CBCFE, instr.0 as u64)?;
                            self.exec_cbo_manage(rs1)?;
                        }
                        FUNCT12_CBO_ZERO => {
                            self.check_cbo_permitted(ENVCFG_CBZE, instr.0 as u64)?;
                            self.exec_cbo_zero(rs1)?;
                        }
                        _ => return illegal_instr,
                    }
                }
                _ => return illegal_instr,
            },
            _ => return illegal_instr,
        };

        Ok(self.pc.wrapping_add(4))
    }

    pub fn pending_interrupt(&self) -> Option<Interrupt> {
        let pending = self.csrs.effective_mip() & self.csrs.regs[MIE as usize];
        if pending == 0 {
            return None;
        }

        // Standard priority order within the same target privilege mode (Priv Spec + H + Sscofpmf).
        let order = [
            Interrupt::MachineExternal,
            Interrupt::MachineSoftware,
            Interrupt::MachineTimer,
            Interrupt::SupervisorExternal,
            Interrupt::SupervisorSoftware,
            Interrupt::SupervisorTimer,
            Interrupt::SupervisorGuestExternal,
            Interrupt::VirtualSupervisorExternal,
            Interrupt::VirtualSupervisorSoftware,
            Interrupt::VirtualSupervisorTimer,
            Interrupt::LocalCounterOverflow,
        ];

        let mideleg = self.csrs.effective_mideleg();
        let hideleg = self.csrs.regs[HIDELEG as usize];
        let m_pending = pending & !mideleg;
        let hs_pending = pending & mideleg & !hideleg;
        let vs_pending = pending & mideleg & hideleg;

        let m_enabled = self.csrs.privilege < Privilege::Machine
            || (self.csrs.regs[MSTATUS as usize] & MSTATUS_MIE) != 0;
        // HS-targeted interrupts are always globally enabled when V=1.
        let hs_enabled = self.csrs.v
            || self.csrs.privilege < Privilege::Supervisor
            || (self.csrs.privilege == Privilege::Supervisor
                && (self.csrs.regs[MSTATUS as usize] & MSTATUS_SIE) != 0);
        // VS-targeted interrupts are never taken while V=0.
        let vs_enabled = self.csrs.v
            && (self.csrs.privilege < Privilege::Supervisor
                || (self.csrs.regs[VSSTATUS as usize] & MSTATUS_SIE) != 0);

        // Higher-privilege targets outrank lower-privilege targets: M > HS > VS.
        for (enabled, bits) in [
            (m_enabled, m_pending),
            (hs_enabled, hs_pending),
            (vs_enabled, vs_pending),
        ] {
            if !enabled {
                continue;
            }
            for irq in order {
                if bits & (1 << irq as u64) != 0 {
                    return Some(irq);
                }
            }
        }
        None
    }

    pub fn trap_vector(&self, v: u16, trap: Trap) -> u64 {
        let base = self.csrs.regs[v as usize] & !3;
        if trap.interrupt && (self.csrs.regs[v as usize] & 3) == 1 {
            base.wrapping_add(4 * (trap.code & 0x3f))
        } else {
            base
        }
    }

    pub fn trap_entry(&mut self, trap: Trap) {
        let code = trap.code & 0x3f;
        let prev_priv = self.csrs.privilege;
        let prev_v = self.csrs.v;

        let deleg_m = if trap.interrupt {
            self.csrs.effective_mideleg()
        } else {
            self.csrs.regs[MEDELEG as usize]
        };
        let deleg_h = if trap.interrupt {
            self.csrs.regs[HIDELEG as usize]
        } else {
            self.csrs.regs[HEDELEG as usize]
        };

        let to_s = prev_priv <= Privilege::Supervisor && ((deleg_m >> code) & 1) != 0;
        let to_vs = to_s && prev_v && ((deleg_h >> code) & 1) != 0;

        if to_vs {
            // VS-level interrupts (2, 6, 10) report standard S-level cause numbers
            // (1, 5, 9) in vscause and vstvec vectored dispatch.
            let vs_code = if trap.interrupt && matches!(code, 2 | 6 | 10) {
                code - 1
            } else {
                code
            };
            self.csrs.regs[VSEPC as usize] = self.pc;
            self.csrs.regs[VSCAUSE as usize] =
                vs_code | if trap.interrupt { 1 << 63 } else { 0 };
            self.csrs.regs[VSTVAL as usize] = trap.val;

            let mut vsstatus = self.csrs.regs[VSSTATUS as usize];
            vsstatus = (vsstatus & !MSTATUS_SPP)
                | (if prev_priv == Privilege::Supervisor {
                    MSTATUS_SPP
                } else {
                    0
                });
            vsstatus = (vsstatus & !MSTATUS_SPIE)
                | (((vsstatus >> MSTATUS_SIE_SHIFT) & 1) << MSTATUS_SPIE_SHIFT);
            vsstatus &= !MSTATUS_SIE;
            self.csrs.regs[VSSTATUS as usize] = vsstatus;

            self.csrs.privilege = Privilege::Supervisor;
            self.csrs.v = true;
            self.pc = self.trap_vector(
                VSTVEC,
                Trap {
                    code: vs_code,
                    ..trap
                },
            );
            return;
        }

        if to_s {
            self.csrs.regs[SEPC as usize] = self.pc;
            self.csrs.regs[SCAUSE as usize] = code | if trap.interrupt { 1 << 63 } else { 0 };
            self.csrs.regs[STVAL as usize] = trap.val;
            self.csrs.regs[HTVAL as usize] = trap.val2;
            self.csrs.regs[HTINST as usize] = trap.inst;

            let mut mstatus = self.csrs.regs[MSTATUS as usize];
            mstatus = (mstatus & !MSTATUS_SPP)
                | (if prev_priv == Privilege::Supervisor {
                    MSTATUS_SPP
                } else {
                    0
                });
            mstatus = (mstatus & !MSTATUS_SPIE)
                | (((mstatus >> MSTATUS_SIE_SHIFT) & 1) << MSTATUS_SPIE_SHIFT);
            mstatus &= !MSTATUS_SIE;
            self.csrs.regs[MSTATUS as usize] = mstatus;

            let mut hstatus = self.csrs.regs[HSTATUS as usize];
            hstatus = (hstatus & !HSTATUS_SPV) | if prev_v { HSTATUS_SPV } else { 0 };
            // SPVP is updated on trap into HS-mode only when trapping from V=1.
            if prev_v {
                hstatus = (hstatus & !HSTATUS_SPVP)
                    | if prev_priv == Privilege::Supervisor {
                        HSTATUS_SPVP
                    } else {
                        0
                    };
            }
            hstatus = (hstatus & !HSTATUS_GVA) | if trap.gva { HSTATUS_GVA } else { 0 };
            self.csrs.regs[HSTATUS as usize] = hstatus;

            self.csrs.privilege = Privilege::Supervisor;
            self.csrs.v = false;
            self.pc = self.trap_vector(STVEC, trap);
            return;
        }

        self.csrs.regs[MEPC as usize] = self.pc;
        self.csrs.regs[MCAUSE as usize] = code | if trap.interrupt { 1 << 63 } else { 0 };
        self.csrs.regs[MTVAL as usize] = trap.val;
        self.csrs.regs[MTVAL2 as usize] = trap.val2;
        self.csrs.regs[MTINST as usize] = trap.inst;

        let mut mstatus = self.csrs.regs[MSTATUS as usize];
        // Save privilege, virtualization mode, and GVA
        mstatus = (mstatus & !MSTATUS_MPP_MASK) | ((prev_priv as u64) << MSTATUS_MPP_SHIFT);
        mstatus = (mstatus & !MSTATUS_MPV) | if prev_v { MSTATUS_MPV } else { 0 };
        mstatus = (mstatus & !MSTATUS_GVA) | if trap.gva { MSTATUS_GVA } else { 0 };
        // Save interrupt enable bit
        mstatus = (mstatus & !MSTATUS_MPIE)
            | (((mstatus >> MSTATUS_MIE_SHIFT) & 1) << MSTATUS_MPIE_SHIFT);
        // Disable interrupts
        mstatus &= !MSTATUS_MIE;
        self.csrs.regs[MSTATUS as usize] = mstatus;

        self.csrs.privilege = Privilege::Machine;
        self.csrs.v = false;
        self.pc = self.trap_vector(MTVEC, trap);
    }

    pub fn trap_exit_vs(&mut self) {
        let mut vsstatus = self.csrs.regs[VSSTATUS as usize];
        vsstatus &= !MSTATUS_SIE;
        vsstatus |= ((vsstatus >> MSTATUS_SPIE_SHIFT) & 1) << MSTATUS_SIE_SHIFT;
        vsstatus |= MSTATUS_SPIE;

        self.csrs.privilege = if (vsstatus & MSTATUS_SPP) != 0 {
            Privilege::Supervisor
        } else {
            Privilege::User
        };
        vsstatus &= !MSTATUS_SPP;
        self.csrs.regs[VSSTATUS as usize] = vsstatus;
        self.csrs.regs[MSTATUS as usize] &= !MSTATUS_MPRV;
        self.csrs.v = true;

        self.pc = self.csrs.regs[VSEPC as usize];
    }

    pub fn trap_exit(&mut self, from: Privilege) {
        if from == Privilege::User {
            return;
        } else if from == Privilege::Supervisor {
            // Restore interrupts
            let mut mstatus = self.csrs.regs[MSTATUS as usize];
            mstatus &= !MSTATUS_SIE;
            mstatus |= ((mstatus >> MSTATUS_SPIE_SHIFT) & 1) << MSTATUS_SIE_SHIFT;
            mstatus |= MSTATUS_SPIE;

            // Restore privilege (SPP is a 1-bit field: 0 = U, 1 = S).
            self.csrs.privilege = if (mstatus & MSTATUS_SPP) != 0 {
                Privilege::Supervisor
            } else {
                Privilege::User
            };
            mstatus &= !MSTATUS_MPRV;
            mstatus &= !MSTATUS_SPP;
            self.csrs.regs[MSTATUS as usize] = mstatus;

            // Restore V from hstatus.SPV and clear hstatus.SPV.
            let mut hstatus = self.csrs.regs[HSTATUS as usize];
            self.csrs.v = (hstatus & HSTATUS_SPV) != 0;
            hstatus &= !HSTATUS_SPV;
            self.csrs.regs[HSTATUS as usize] = hstatus;

            self.pc = self.csrs.regs[SEPC as usize];
            return;
        }

        // Restore interrupts
        let mut mstatus = self.csrs.regs[MSTATUS as usize];
        let mpv = (mstatus & MSTATUS_MPV) != 0;
        let privilege = match (mstatus >> MSTATUS_MPP_SHIFT) & 0b11 {
            0 => Privilege::User,
            1 => Privilege::Supervisor,
            3 => Privilege::Machine,
            _ => Privilege::User,
        };
        mstatus &= !MSTATUS_MIE;
        mstatus |= ((mstatus >> MSTATUS_MPIE_SHIFT) & 1) << MSTATUS_MIE_SHIFT;
        mstatus |= MSTATUS_MPIE;
        if privilege != Privilege::Machine {
            mstatus &= !MSTATUS_MPRV;
        }
        mstatus &= !(MSTATUS_MPP_MASK | MSTATUS_MPV);
        self.csrs.regs[MSTATUS as usize] = mstatus;

        self.csrs.privilege = privilege;
        // Returning to M-mode always clears V regardless of mstatus.MPV.
        self.csrs.v = privilege != Privilege::Machine && mpv;

        // Jump to return address
        self.pc = self.csrs.regs[MEPC as usize];
    }

    pub fn step(&mut self) {
        self.trapped = false;
        self.last_trap = None;
        self.sync_bus_state();

        self.csrs.begin_step();
        if let Some(wait) = self.wait {
            let irq_pending: bool = (self.csrs.effective_mip() & self.csrs.regs[MIE as usize]) != 0;
            let (woke, max_wait) = match wait.kind {
                WaitKind::Wfi => (irq_pending, WFI_MAX_WAIT),
                WaitKind::WrsNto => (!self.reserve_valid || irq_pending, WFI_MAX_WAIT),
                WaitKind::WrsSto => (!self.reserve_valid || irq_pending, WRS_STO_MAX_WAIT),
            };
            if woke || wait.waited >= max_wait {
                self.wait = None;
                self.pc = self.pc.wrapping_add(4);
                self.tick_counters(true);
            } else {
                self.wait = Some(WaitState {
                    kind: wait.kind,
                    waited: wait.waited + 1,
                });
                self.tick_counters(false);
            }
            return;
        }

        if let Some(irq) = self.pending_interrupt() {
            let trap = Trap::interrupt(irq);
            self.trapped = true;
            self.last_trap = Some(trap);
            self.trap_entry(trap);
            self.tick_counters(false);
            return;
        }

        match self.execute() {
            Ok(next_pc) => {
                if self.wait.is_some() {
                    self.tick_counters(false);
                } else {
                    if !self.halted {
                        self.pc = next_pc;
                    }
                    self.tick_counters(true);
                }
            }
            Err(trap) => {
                self.trapped = true;
                self.last_trap = Some(trap);
                self.trap_entry(trap);
                self.tick_counters(false);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encode_r(funct7: u32, rs2: u32, rs1: u32, funct3: u32, rd: u32, opcode: u32) -> u32 {
        (funct7 << 25) | (rs2 << 20) | (rs1 << 15) | (funct3 << 12) | (rd << 7) | opcode
    }

    fn exec_r_op32(funct3: u32, rs1_val: u64, rs2_val: u64) -> u64 {
        let mut hart = Hart::new();
        hart.bus.add_ram(0x8000_0000, 0x1000);
        let insn = encode_r(FUNCT7_MULDIV, 2, 1, funct3, 3, OPCODE_OP_32);
        hart.bus
            .write(0x8000_0000, 4, insn as u64, Access::Store)
            .unwrap();
        hart.pc = 0x8000_0000;
        hart.regs.set(1, rs1_val);
        hart.regs.set(2, rs2_val);
        hart.execute().unwrap();
        hart.regs.get(3)
    }

    #[test]
    fn muldiv_w_edge_cases() {
        // DIVW overflow returns sign-extended i32::MIN regardless of upper 32 bits.
        let min_i32_sext = (i32::MIN as i64) as u64;
        assert_eq!(
            exec_r_op32(FUNCT3_DIV, min_i32_sext, u64::MAX),
            min_i32_sext
        );
        assert_eq!(
            exec_r_op32(FUNCT3_DIV, 0x1234_0000_8000_0000, 0x5678_0000_ffff_ffff),
            min_i32_sext
        );

        // REMW overflow returns 0 regardless of upper 32 bits.
        assert_eq!(
            exec_r_op32(FUNCT3_REM, 0x1234_0000_8000_0000, 0x5678_0000_ffff_ffff),
            0
        );

        // REMW/REMUW by zero checks only the low 32 bits of rs2.
        assert_eq!(
            exec_r_op32(FUNCT3_REM, 0x0000_0000_8000_0005, 0x0000_0001_0000_0000),
            0xffff_ffff_8000_0005
        );
        assert_eq!(
            exec_r_op32(FUNCT3_REMU, 0x0000_0000_8000_0005, 0x0000_0001_0000_0000),
            0xffff_ffff_8000_0005
        );
    }

    fn hart_open_pmp() -> Hart {
        let mut hart = Hart::new();
        hart.csrs.write(PMPADDR0, PMPADDR_MASK).unwrap();
        hart.csrs
            .write(
                PMPCFG0,
                (PMPCFG_A_NAPOT | PMPCFG_R | PMPCFG_W | PMPCFG_X) as u64,
            )
            .unwrap();
        hart.csrs.write(MSTATEEN0, MSTATEEN0_WRITE_MASK).unwrap();
        hart
    }

    #[test]
    fn sv39_pte_and_translated_access_faults_report_vaddr() {
        let mut hart = hart_open_pmp();
        // Root page table at an unmapped physical page (0x9000_0000).
        hart.csrs.privilege = Privilege::Supervisor;
        hart.csrs.regs[SATP as usize] = (SATP_MODE_SV39 << SATP_MODE_SHIFT) | (0x9000_0000 >> 12);
        let vaddr = 0x1234_5000;
        assert_eq!(
            hart.translate(vaddr, Access::Load),
            Err(Trap::exception(Exception::LoadAccess, vaddr))
        );

        // Valid 1 GiB superpage leaf pointing to unmapped physical RAM at 0x4000_0000.
        let pt_base = 0x8000_0000;
        hart.bus.add_ram(pt_base, PAGE_SIZE);
        hart.csrs.regs[SATP as usize] = (SATP_MODE_SV39 << SATP_MODE_SHIFT) | (pt_base >> 12);
        let pte = ((0x4000_0000u64 >> 12) << PTE_PPN_SHIFT)
            | PTE_V
            | PTE_R
            | PTE_W
            | PTE_X
            | PTE_A
            | PTE_D;
        // VPN[2] = 0 for vaddr = 0x1000.
        hart.bus.write(pt_base, 8, pte, Access::Store).unwrap();
        assert_eq!(
            hart.load(0x1000, 8, Access::Load),
            Err(Trap::exception(Exception::LoadAccess, 0x1000))
        );
        assert_eq!(
            hart.store(0x1000, 8, 0xaa),
            Err(Trap::exception(Exception::StoreAccess, 0x1000))
        );
        assert_eq!(
            hart.fetch_instr(0x1000),
            Err(Trap::exception(Exception::InstrAccess, 0x1000))
        );
    }

    #[test]
    fn cross_page_store_fault_on_second_page_is_atomic() {
        let mut hart = Hart::new();
        // Map only one page; second page at 0x8000_1000 is unmapped.
        hart.bus.add_ram(0x8000_0000, PAGE_SIZE);
        hart.bus
            .write(0x8000_0ffc, 4, 0x1122_3344, Access::Store)
            .unwrap();

        let err = hart
            .store(0x8000_0ffc, 8, 0xaabb_ccdd_eeff_0011)
            .unwrap_err();
        assert_eq!(err, Trap::exception(Exception::StoreAccess, 0x8000_1000));
        // First page must remain untouched.
        assert_eq!(
            hart.bus.read(0x8000_0ffc, 4, Access::Load).unwrap(),
            0x1122_3344
        );
    }

    #[test]
    fn sc_faults_on_unmapped_address_even_without_reservation() {
        let mut hart = Hart::new();
        hart.bus.add_ram(0x8000_0000, 0x1000);
        // sc.w x3, x2, (x1)
        let sc_w = encode_r(FUNCT5_SC << 2, 2, 1, FUNCT3_AMO_32, 3, OPCODE_AMO);
        hart.bus
            .write(0x8000_0000, 4, sc_w as u64, Access::Store)
            .unwrap();
        hart.pc = 0x8000_0000;
        hart.regs.set(1, 0x9000_0000);
        hart.regs.set(2, 0xdead_beef);
        hart.regs.set(3, 0xbad);

        let err = hart.execute().unwrap_err();
        assert_eq!(err, Trap::exception(Exception::StoreAccess, 0x9000_0000));
        assert_eq!(hart.regs.get(3), 0xbad);
    }

    #[test]
    fn svinval_privileges_tvm_and_encoding_checks() {
        let exec_raw = |priv_mode: Privilege, tvm: bool, insn: u32| {
            let mut hart = hart_open_pmp();
            hart.bus.add_ram(0x8000_0000, 0x1000);
            hart.bus
                .write(0x8000_0000, 4, insn as u64, Access::Store)
                .unwrap();
            hart.pc = 0x8000_0000;
            hart.csrs.privilege = priv_mode;
            if tvm {
                hart.csrs.regs[MSTATUS as usize] |= MSTATUS_TVM;
            }
            hart.execute()
        };

        let sfence_w_inval = (FUNCT12_SFENCE_W_INVAL << 20) | OPCODE_SYSTEM;
        let sfence_inval_ir = (FUNCT12_SFENCE_INVAL_IR << 20) | OPCODE_SYSTEM;
        let sinval_vma = encode_r(FUNCT7_SINVAL_VMA, 2, 1, 0, 0, OPCODE_SYSTEM);

        // M-mode: all three succeed regardless of mstatus.TVM.
        for tvm in [false, true] {
            assert_eq!(
                exec_raw(Privilege::Machine, tvm, sfence_w_inval),
                Ok(0x8000_0004)
            );
            assert_eq!(
                exec_raw(Privilege::Machine, tvm, sfence_inval_ir),
                Ok(0x8000_0004)
            );
            assert_eq!(
                exec_raw(Privilege::Machine, tvm, sinval_vma),
                Ok(0x8000_0004)
            );
        }

        // S-mode with TVM=0: all three succeed.
        assert_eq!(
            exec_raw(Privilege::Supervisor, false, sfence_w_inval),
            Ok(0x8000_0004)
        );
        assert_eq!(
            exec_raw(Privilege::Supervisor, false, sfence_inval_ir),
            Ok(0x8000_0004)
        );
        assert_eq!(
            exec_raw(Privilege::Supervisor, false, sinval_vma),
            Ok(0x8000_0004)
        );

        // S-mode with TVM=1: sinval.vma traps, while sfence.w.inval and sfence.inval.ir do not.
        assert_eq!(
            exec_raw(Privilege::Supervisor, true, sfence_w_inval),
            Ok(0x8000_0004)
        );
        assert_eq!(
            exec_raw(Privilege::Supervisor, true, sfence_inval_ir),
            Ok(0x8000_0004)
        );
        assert_eq!(
            exec_raw(Privilege::Supervisor, true, sinval_vma),
            Err(Trap::exception(Exception::IllegalInstr, sinval_vma as u64))
        );

        // U-mode: all three trap regardless of TVM.
        for insn in [sfence_w_inval, sfence_inval_ir, sinval_vma] {
            assert_eq!(
                exec_raw(Privilege::User, false, insn),
                Err(Trap::exception(Exception::IllegalInstr, insn as u64))
            );
        }

        // Non-zero rd or rs1 fields where spec requires zero must trap.
        let bad_sinval_rd = encode_r(FUNCT7_SINVAL_VMA, 0, 0, 0, 1, OPCODE_SYSTEM);
        let bad_w_inval_rs1 = sfence_w_inval | (1 << 15);
        let bad_w_inval_rd = sfence_w_inval | (1 << 7);
        let bad_inval_ir_rs1 = sfence_inval_ir | (1 << 15);
        let bad_inval_ir_rd = sfence_inval_ir | (1 << 7);
        for insn in [
            bad_sinval_rd,
            bad_w_inval_rs1,
            bad_w_inval_rd,
            bad_inval_ir_rs1,
            bad_inval_ir_rd,
        ] {
            assert_eq!(
                exec_raw(Privilege::Machine, false, insn),
                Err(Trap::exception(Exception::IllegalInstr, insn as u64))
            );
        }
    }

    #[test]
    fn fp_csr_instructions_gate_on_fs_and_dirty_only_on_write() {
        let encode_csr = |csr: u16, rs1: u32, funct3: u32, rd: u32| -> u32 {
            ((csr as u32) << 20) | (rs1 << 15) | (funct3 << 12) | (rd << 7) | OPCODE_SYSTEM
        };

        let exec = |fs: u64, insn: u32, rs1_idx: usize, rs1_val: u64, init_fcsr: u64| {
            let mut hart = Hart::new();
            hart.bus.add_ram(0x8000_0000, 0x1000);
            hart.bus
                .write(0x8000_0000, 4, insn as u64, Access::Store)
                .unwrap();
            hart.pc = 0x8000_0000;
            hart.csrs.regs[FCSR as usize] = init_fcsr;
            hart.csrs.write(MSTATUS, fs).unwrap();
            hart.regs.set(rs1_idx, rs1_val);
            let res = hart.execute();
            (res, hart)
        };

        // FS=Off: reads and writes to fflags/frm/fcsr all raise IllegalInstr with tval=insn.
        for csr in [FFLAGS, FRM, FCSR] {
            for insn in [
                encode_csr(csr, 0, FUNCT3_CSRRS, 1),
                encode_csr(csr, 0, FUNCT3_CSRRW, 0),
                encode_csr(csr, 1, FUNCT3_CSRRS, 1),
                encode_csr(csr, 0, FUNCT3_CSRRWI, 0),
            ] {
                let (res, _) = exec(MSTATUS_FS_OFF, insn, 1, 0x1f, 0);
                assert_eq!(
                    res,
                    Err(Trap::exception(Exception::IllegalInstr, insn as u64))
                );
            }
        }

        // Pure reads (rs1=x0 / uimm=0 on CSRRS/CSRRC/CSRRSI/CSRRCI) keep FS Initial/Clean.
        for fs in [MSTATUS_FS_INITIAL, MSTATUS_FS_CLEAN] {
            for funct3 in [FUNCT3_CSRRS, FUNCT3_CSRRC, FUNCT3_CSRRSI, FUNCT3_CSRRCI] {
                let insn = encode_csr(FCSR, 0, funct3, 1);
                let (res, hart) = exec(fs, insn, 0, 0, 0x65);
                assert_eq!(res, Ok(0x8000_0004));
                assert_eq!(hart.regs.get(1), 0x65);
                assert_eq!(
                    hart.csrs.read(MSTATUS).unwrap() & (MSTATUS_FS_MASK | MSTATUS_SD),
                    fs
                );
            }
        }

        // Any CSR instruction that writes an FP CSR transitions FS to Dirty (and SD=1),
        // even when rs1 holds 0 or the written value equals the existing CSR value.
        for (csr, funct3, rs1_idx, rs1_val) in [
            (FCSR, FUNCT3_CSRRW, 0, 0),
            (FFLAGS, FUNCT3_CSRRWI, 0, 0),
            (FRM, FUNCT3_CSRRS, 2, 0),
            (FCSR, FUNCT3_CSRRC, 2, 0),
            (FFLAGS, FUNCT3_CSRRSI, 1, 0),
            (FRM, FUNCT3_CSRRCI, 1, 0),
        ] {
            let insn = encode_csr(csr, rs1_idx as u32, funct3, 1);
            let (res, hart) = exec(MSTATUS_FS_CLEAN, insn, rs1_idx, rs1_val, 0);
            assert_eq!(res, Ok(0x8000_0004));
            assert_eq!(
                hart.csrs.read(MSTATUS).unwrap() & (MSTATUS_FS_MASK | MSTATUS_SD),
                MSTATUS_FS_DIRTY | MSTATUS_SD
            );
        }
    }

    #[test]
    fn fadd_s_execution_fs_gating_rounding_and_flag_accrual() {
        let exec = |fs: u64, rm: u32, init_fcsr: u64, rd: u32, a: u32, b: u32| {
            let mut hart = Hart::new();
            hart.bus.add_ram(0x8000_0000, 0x1000);
            let insn = encode_r(FUNCT7_FADDS, 2, 1, rm, rd, OPCODE_OP_FP);
            hart.bus
                .write(0x8000_0000, 4, insn as u64, Access::Store)
                .unwrap();
            hart.pc = 0x8000_0000;
            hart.csrs.regs[FCSR as usize] = init_fcsr;
            hart.csrs.write(MSTATUS, fs).unwrap();
            hart.fregs.set(1, nan_box_f32(a));
            hart.fregs.set(2, nan_box_f32(b));
            hart.fregs.set(rd as usize, 0xdead_beef);
            let res = hart.execute();
            (res, insn, hart)
        };

        // FS=Off traps without touching fregs or fcsr.
        let (res, insn, hart) = exec(
            MSTATUS_FS_OFF,
            RM_RNE,
            0,
            3,
            1.0f32.to_bits(),
            2.0f32.to_bits(),
        );
        assert_eq!(
            res,
            Err(Trap::exception(Exception::IllegalInstr, insn as u64))
        );
        assert_eq!(hart.fregs.get(3), 0xdead_beef);
        assert_eq!(hart.csrs.regs[FCSR as usize], 0);

        // Reserved static rm (5, 6) and reserved dynamic frm (5, 6, 7) trap without dirtying FS.
        for (rm, frm) in [(5, 0), (6, 0), (RM_DYN, 5), (RM_DYN, 6), (RM_DYN, 7)] {
            let init_fcsr = frm << FRM_SHIFT;
            let (res, insn, hart) = exec(
                MSTATUS_FS_CLEAN,
                rm,
                init_fcsr,
                3,
                1.0f32.to_bits(),
                2.0f32.to_bits(),
            );
            assert_eq!(
                res,
                Err(Trap::exception(Exception::IllegalInstr, insn as u64))
            );
            assert_eq!(hart.fregs.get(3), 0xdead_beef);
            assert_eq!(
                hart.csrs.read(MSTATUS).unwrap() & (MSTATUS_FS_MASK | MSTATUS_SD),
                MSTATUS_FS_CLEAN
            );
        }

        // Exact fadd.s into f0 writes NaN-boxed f0 (not hardwired zero) and marks FS Dirty.
        let (res, _, hart) = exec(
            MSTATUS_FS_INITIAL,
            RM_RNE,
            0,
            0,
            2.5f32.to_bits(),
            1.0f32.to_bits(),
        );
        assert_eq!(res, Ok(0x8000_0004));
        assert_eq!(hart.fregs.get(0), nan_box_f32(3.5f32.to_bits()));
        assert_eq!(hart.csrs.read(FFLAGS).unwrap(), 0);
        assert_eq!(
            hart.csrs.read(MSTATUS).unwrap() & (MSTATUS_FS_MASK | MSTATUS_SD),
            MSTATUS_FS_DIRTY | MSTATUS_SD
        );

        // Dynamic rounding (RM_DYN) uses frm and accrues fflags without clearing prior flags.
        let init_fcsr = ((RM_RDN as u64) << FRM_SHIFT) | FFLAGS_DZ;
        let (res, _, hart) = exec(
            MSTATUS_FS_CLEAN,
            RM_DYN,
            init_fcsr,
            3,
            0x0000_0000, // +0.0
            0x8000_0000, // -0.0
        );
        assert_eq!(res, Ok(0x8000_0004));
        assert_eq!(hart.fregs.get(3), nan_box_f32(0x8000_0000));
        assert_eq!(hart.csrs.read(FFLAGS).unwrap(), FFLAGS_DZ);
        assert_eq!(hart.csrs.read(FRM).unwrap(), RM_RDN as u64);

        // Inexact fadd.s accrues NX alongside existing flags while preserving frm.
        let (res, _, hart) = exec(
            MSTATUS_FS_CLEAN,
            RM_DYN,
            init_fcsr,
            3,
            (-1235.1f32).to_bits(),
            1.1f32.to_bits(),
        );
        assert_eq!(res, Ok(0x8000_0004));
        assert_eq!(hart.fregs.get(3), nan_box_f32((-1234.0f32).to_bits()));
        assert_eq!(hart.csrs.read(FFLAGS).unwrap(), FFLAGS_DZ | FFLAGS_NX);
        assert_eq!(hart.csrs.read(FRM).unwrap(), RM_RDN as u64);
    }

    #[test]
    fn f_extension_fs_dirty_policy_and_illegal_encodings() {
        let exec = |fs: u64, init_fcsr: u64, insn: u32, f1: u32, f2: u32| {
            let mut hart = Hart::new();
            hart.bus.add_ram(0x8000_0000, 0x1000);
            hart.bus
                .write(0x8000_0000, 4, insn as u64, Access::Store)
                .unwrap();
            hart.pc = 0x8000_0000;
            hart.csrs.regs[FCSR as usize] = init_fcsr;
            hart.csrs.write(MSTATUS, fs).unwrap();
            hart.fregs.set(1, nan_box_f32(f1));
            hart.fregs.set(2, nan_box_f32(f2));
            let res = hart.execute();
            (res, hart)
        };

        let feq = encode_r(FUNCT7_FCMPS, 2, 1, FUNCT3_FEQ, 3, OPCODE_OP_FP);
        let fclass = encode_r(FUNCT7_FMVXW_FCLASS, 0, 1, FUNCT3_FCLASS, 3, OPCODE_OP_FP);
        let fmv_wx = encode_r(FUNCT7_FMVWX, 0, 1, FUNCT3_FMVWX, 3, OPCODE_OP_FP);
        let snan = 0x7f80_0001;
        let one = 1.0f32.to_bits();

        // Fflags_Dirty_Precise: integer-writing FP ops leave FS Clean if fflags does not change.
        let (res, hart) = exec(MSTATUS_FS_CLEAN, 0, feq, one, one);
        assert_eq!(res, Ok(0x8000_0004));
        assert_eq!(hart.regs.get(3), 1);
        assert_eq!(
            hart.csrs.read(MSTATUS).unwrap() & (MSTATUS_FS_MASK | MSTATUS_SD),
            MSTATUS_FS_CLEAN
        );

        // Same when NV is raised but was already set in fflags.
        let (res, hart) = exec(MSTATUS_FS_CLEAN, FFLAGS_NV, feq, snan, one);
        assert_eq!(res, Ok(0x8000_0004));
        assert_eq!(hart.regs.get(3), 0);
        assert_eq!(
            hart.csrs.read(MSTATUS).unwrap() & (MSTATUS_FS_MASK | MSTATUS_SD),
            MSTATUS_FS_CLEAN
        );

        // Raising a new flag transitions FS from Clean to Dirty.
        let (res, hart) = exec(MSTATUS_FS_CLEAN, 0, feq, snan, one);
        assert_eq!(res, Ok(0x8000_0004));
        assert_eq!(hart.csrs.read(FFLAGS).unwrap(), FFLAGS_NV);
        assert_eq!(
            hart.csrs.read(MSTATUS).unwrap() & (MSTATUS_FS_MASK | MSTATUS_SD),
            MSTATUS_FS_DIRTY | MSTATUS_SD
        );

        // fclass never dirties FS; fmv.w.x always dirties FS.
        let (res, hart) = exec(MSTATUS_FS_CLEAN, 0, fclass, one, 0);
        assert_eq!(res, Ok(0x8000_0004));
        assert_eq!(hart.regs.get(3), 1 << 6);
        assert_eq!(
            hart.csrs.read(MSTATUS).unwrap() & (MSTATUS_FS_MASK | MSTATUS_SD),
            MSTATUS_FS_CLEAN
        );
        let (res, hart) = exec(MSTATUS_FS_CLEAN, 0, fmv_wx, 0, 0);
        assert_eq!(res, Ok(0x8000_0004));
        assert_eq!(
            hart.csrs.read(MSTATUS).unwrap() & (MSTATUS_FS_MASK | MSTATUS_SD),
            MSTATUS_FS_DIRTY | MSTATUS_SD
        );

        // Illegal sub-encodings must trap with IllegalInstr.
        let bad_insns = [
            // R4-type with fmt == 0b10 (half) or 0b11 (quad)
            (0b10 << 25) | (RM_RNE << 12) | OPCODE_MADD,
            (0b11 << 25) | (RM_RNE << 12) | OPCODE_MADD,
            // fsqrt.{s,d} with non-zero rs2
            encode_r(FUNCT7_FSQRTS, 1, 1, RM_RNE, 3, OPCODE_OP_FP),
            encode_r(FUNCT7_FSQRTD, 1, 1, RM_RNE, 3, OPCODE_OP_FP),
            // fsgnj.{s,d} with invalid funct3=3
            encode_r(FUNCT7_FSGNJS, 2, 1, 3, 3, OPCODE_OP_FP),
            encode_r(FUNCT7_FSGNJD, 2, 1, 3, 3, OPCODE_OP_FP),
            // fmin/fmax/fminm/fmaxm with invalid funct3=4
            encode_r(FUNCT7_FMINMAXS, 2, 1, 4, 3, OPCODE_OP_FP),
            encode_r(FUNCT7_FMINMAXD, 2, 1, 4, 3, OPCODE_OP_FP),
            // fcvt.{s,d,h}.{fp} / fround / froundnx with invalid rs2 or reserved rm
            encode_r(FUNCT7_FCVT_S_FP, 0, 1, RM_RNE, 3, OPCODE_OP_FP),
            encode_r(FUNCT7_FCVT_D_FP, 1, 1, RM_RNE, 3, OPCODE_OP_FP),
            encode_r(FUNCT7_FCVT_D_FP, 0, 1, 5, 3, OPCODE_OP_FP),
            encode_r(FUNCT7_FCVT_S_FP, RS2_FCVT_H as u32, 1, 5, 3, OPCODE_OP_FP),
            encode_r(FUNCT7_FCVT_D_FP, RS2_FCVT_H as u32, 1, 6, 3, OPCODE_OP_FP),
            encode_r(FUNCT7_FCVT_S_FP, RS2_FROUND as u32, 1, 5, 3, OPCODE_OP_FP),
            encode_r(FUNCT7_FCVT_D_FP, RS2_FROUNDNX as u32, 1, 6, 3, OPCODE_OP_FP),
            encode_r(
                FUNCT7_FCVT_H_FP,
                RS2_FCVT_H as u32,
                1,
                RM_RNE,
                3,
                OPCODE_OP_FP,
            ),
            encode_r(FUNCT7_FCVT_H_FP, RS2_FCVT_S as u32, 1, 5, 3, OPCODE_OP_FP),
            encode_r(FUNCT7_FCVT_H_FP, RS2_FCVT_D as u32, 1, 6, 3, OPCODE_OP_FP),
            encode_r(FUNCT7_FCVT_H_FP, RS2_FROUND as u32, 1, RM_RNE, 3, OPCODE_OP_FP),
            encode_r(FUNCT7_FCVT_H_FP, RS2_FROUNDNX as u32, 1, RM_RNE, 3, OPCODE_OP_FP),
            // fcmp/fleq/fltq with invalid funct3=3 or 6
            encode_r(FUNCT7_FCMPS, 2, 1, 3, 3, OPCODE_OP_FP),
            encode_r(FUNCT7_FCMPD, 2, 1, 3, 3, OPCODE_OP_FP),
            encode_r(FUNCT7_FCMPS, 2, 1, 6, 3, OPCODE_OP_FP),
            encode_r(FUNCT7_FCMPD, 2, 1, 6, 3, OPCODE_OP_FP),
            // fcvt.{int}.{s,d} with invalid rs2=4, and fcvtmod.w.d with non-RTZ rm
            encode_r(FUNCT7_FCVT_INT_S, 4, 1, RM_RNE, 3, OPCODE_OP_FP),
            encode_r(FUNCT7_FCVT_INT_D, 4, 1, RM_RNE, 3, OPCODE_OP_FP),
            encode_r(FUNCT7_FCVT_INT_D, RS2_FCVTMOD_W as u32, 1, RM_RNE, 3, OPCODE_OP_FP),
            encode_r(FUNCT7_FCVT_INT_D, RS2_FCVTMOD_W as u32, 1, RM_DYN, 3, OPCODE_OP_FP),
            // fcvt.{s,d}.{int} with invalid rs2=4
            encode_r(FUNCT7_FCVT_S_INT, 4, 1, RM_RNE, 3, OPCODE_OP_FP),
            encode_r(FUNCT7_FCVT_D_INT, 4, 1, RM_RNE, 3, OPCODE_OP_FP),
            // fclass.{s,d} with non-zero rs2 (including RV32-only fmvh.x.d), and fclass.h / bad fmv.x.h
            encode_r(FUNCT7_FMVXW_FCLASS, 1, 1, FUNCT3_FCLASS, 3, OPCODE_OP_FP),
            encode_r(FUNCT7_FMVXD_FCLASS, 1, 1, FUNCT3_FCLASS, 3, OPCODE_OP_FP),
            encode_r(FUNCT7_FMVXD_FCLASS, 1, 1, FUNCT3_FMVXD, 3, OPCODE_OP_FP),
            encode_r(FUNCT7_FMVXH, 0, 1, FUNCT3_FCLASS, 3, OPCODE_OP_FP),
            encode_r(FUNCT7_FMVXH, 1, 1, FUNCT3_FMVXH, 3, OPCODE_OP_FP),
            // fmv.{w,d,h}.x / fli.{s,d} with invalid rs2 or non-zero funct3 (fli.h requires Zfh/Zvfh)
            encode_r(FUNCT7_FMVWX, 2, 1, FUNCT3_FMVWX, 3, OPCODE_OP_FP),
            encode_r(FUNCT7_FMVWX, 0, 1, 1, 3, OPCODE_OP_FP),
            encode_r(FUNCT7_FMVWX, RS2_FLI as u32, 1, 1, 3, OPCODE_OP_FP),
            encode_r(FUNCT7_FMVDX, 2, 1, FUNCT3_FMVDX, 3, OPCODE_OP_FP),
            encode_r(FUNCT7_FMVDX, 0, 1, 1, 3, OPCODE_OP_FP),
            encode_r(FUNCT7_FMVDX, RS2_FLI as u32, 1, 1, 3, OPCODE_OP_FP),
            encode_r(FUNCT7_FMVHX, RS2_FLI as u32, 1, FUNCT3_FMVHX, 3, OPCODE_OP_FP),
            encode_r(FUNCT7_FMVHX, 0, 1, 1, 3, OPCODE_OP_FP),
        ];
        for insn in bad_insns {
            let (res, _) = exec(MSTATUS_FS_CLEAN, 0, insn, one, one);
            assert_eq!(
                res,
                Err(Trap::exception(Exception::IllegalInstr, insn as u64)),
                "insn={insn:#010x}"
            );
        }

        // R4-type traps when FS=Off.
        let fmadd = (RM_RNE << 12) | OPCODE_MADD;
        let (res, _) = exec(MSTATUS_FS_OFF, 0, fmadd, one, one);
        assert_eq!(
            res,
            Err(Trap::exception(Exception::IllegalInstr, fmadd as u64))
        );
    }

    #[test]
    fn d_extension_nan_boxing_and_zcd_fs_gating() {
        let mut hart = Hart::new();
        hart.bus.add_ram(0x8000_0000, 0x1000);
        hart.csrs.write(MSTATUS, MSTATUS_FS_CLEAN).unwrap();

        // Unboxed value in f1: fadd.s treats it as canonical qNaN, while fmv.x.w
        // reads the raw lower 32 bits sign-extended.
        let raw_unboxed = 0x1234_5678_3f80_0000u64;
        hart.fregs.set(1, raw_unboxed);
        hart.fregs.set(2, nan_box_f32(1.0f32.to_bits()));

        let fadd_s = encode_r(FUNCT7_FADDS, 2, 1, RM_RNE, 3, OPCODE_OP_FP);
        hart.bus
            .write(0x8000_0000, 4, fadd_s as u64, Access::Store)
            .unwrap();
        hart.pc = 0x8000_0000;
        assert_eq!(hart.execute(), Ok(0x8000_0004));
        assert_eq!(hart.fregs.get(3), nan_box_f32(CANONICAL_NAN));

        let fmv_xw = encode_r(FUNCT7_FMVXW_FCLASS, 0, 1, FUNCT3_FMVXW, 4, OPCODE_OP_FP);
        hart.bus
            .write(0x8000_0004, 4, fmv_xw as u64, Access::Store)
            .unwrap();
        hart.pc = 0x8000_0004;
        assert_eq!(hart.execute(), Ok(0x8000_0008));
        assert_eq!(hart.regs.get(4), 0x3f80_0000);

        // Zcd: c.fldsp allows rd = f0 (unlike c.ldsp) and traps when FS=Off.
        let c_fldsp_f0: u16 = ((FUNCT3C_FLDSP as u16) << 13) | (QUADRANT2 as u16);
        let double_bits = core::f64::consts::PI.to_bits();
        hart.bus
            .write(0x8000_0100, 8, double_bits, Access::Store)
            .unwrap();
        hart.bus
            .write(0x8000_0008, 2, c_fldsp_f0 as u64, Access::Store)
            .unwrap();
        hart.regs.set(2, 0x8000_0100);
        hart.pc = 0x8000_0008;

        hart.csrs.write(MSTATUS, MSTATUS_FS_OFF).unwrap();
        assert_eq!(
            hart.execute(),
            Err(Trap::exception(Exception::IllegalInstr, c_fldsp_f0 as u64))
        );

        hart.csrs.write(MSTATUS, MSTATUS_FS_CLEAN).unwrap();
        assert_eq!(hart.execute(), Ok(0x8000_000a));
        assert_eq!(hart.fregs.get(0), double_bits);
        assert_eq!(
            hart.csrs.read(MSTATUS).unwrap() & (MSTATUS_FS_MASK | MSTATUS_SD),
            MSTATUS_FS_DIRTY | MSTATUS_SD
        );
    }

    #[test]
    fn zfhmin_loads_stores_moves_converts_and_gating() {
        let mut hart = Hart::new();
        hart.bus.add_ram(0x8000_0000, 0x1000);
        hart.csrs.write(MSTATUS, MSTATUS_FS_CLEAN).unwrap();

        let run = |hart: &mut Hart, insn: u32| {
            hart.bus
                .write(0x8000_0000, 4, insn as u64, Access::Store)
                .unwrap();
            hart.pc = 0x8000_0000;
            hart.execute()
        };

        // flh NaN-boxes the loaded 16-bit half and dirties FS; supports misaligned addresses.
        hart.bus
            .write(0x8000_0101, 2, 0xbc00, Access::Store) // -1.0 in f16 at odd address
            .unwrap();
        hart.regs.set(10, 0x8000_0101);
        let flh = encode_i(0, 10, FUNCT3_FLH, 1, OPCODE_LOAD_FP);
        assert_eq!(run(&mut hart, flh), Ok(0x8000_0004));
        assert_eq!(hart.fregs.get(1), nan_box_f16(0xbc00));
        assert_eq!(
            hart.csrs.read(MSTATUS).unwrap() & (MSTATUS_FS_MASK | MSTATUS_SD),
            MSTATUS_FS_DIRTY | MSTATUS_SD
        );

        // fsh writes the raw low 16 bits without checking NaN-boxing and does not dirty FS.
        hart.csrs.write(MSTATUS, MSTATUS_FS_CLEAN).unwrap();
        hart.fregs.set(2, 0x1234_5678_9abc_be00); // unboxed, low 16 bits = -1.5 in f16
        let fsh = encode_s(4, 2, 10, FUNCT3_FSH, OPCODE_STORE_FP);
        assert_eq!(run(&mut hart, fsh), Ok(0x8000_0004));
        assert_eq!(hart.bus.read(0x8000_0105, 2, Access::Load), Ok(0xbe00));
        assert_eq!(
            hart.csrs.read(MSTATUS).unwrap() & (MSTATUS_FS_MASK | MSTATUS_SD),
            MSTATUS_FS_CLEAN
        );

        // fmv.x.h sign-extends bit 15 of raw low 16 bits regardless of NaN-boxing and leaves FS Clean.
        let fmv_xh = encode_r(FUNCT7_FMVXH, 0, 2, FUNCT3_FMVXH, 11, OPCODE_OP_FP);
        assert_eq!(run(&mut hart, fmv_xh), Ok(0x8000_0004));
        assert_eq!(hart.regs.get(11), 0xffff_ffff_ffff_be00);
        assert_eq!(
            hart.csrs.read(MSTATUS).unwrap() & (MSTATUS_FS_MASK | MSTATUS_SD),
            MSTATUS_FS_CLEAN
        );

        // fmv.h.x NaN-boxes the lower 16 bits of rs1 and dirties FS.
        hart.regs.set(12, 0xdead_beef_0000_3e00); // +1.5 in f16
        let fmv_hx = encode_r(FUNCT7_FMVHX, 0, 12, FUNCT3_FMVHX, 3, OPCODE_OP_FP);
        assert_eq!(run(&mut hart, fmv_hx), Ok(0x8000_0004));
        assert_eq!(hart.fregs.get(3), nan_box_f16(0x3e00));
        assert_eq!(
            hart.csrs.read(MSTATUS).unwrap() & (MSTATUS_FS_MASK | MSTATUS_SD),
            MSTATUS_FS_DIRTY | MSTATUS_SD
        );

        // fcvt.s.h / fcvt.h.s / fcvt.d.h / fcvt.h.d with proper and broken NaN-boxing.
        let fcvt_sh = encode_r(
            FUNCT7_FCVT_S_FP,
            RS2_FCVT_H as u32,
            3,
            RM_RNE,
            4,
            OPCODE_OP_FP,
        );
        assert_eq!(run(&mut hart, fcvt_sh), Ok(0x8000_0004));
        assert_eq!(hart.fregs.get(4), nan_box_f32(1.5f32.to_bits()));

        let fcvt_dh = encode_r(
            FUNCT7_FCVT_D_FP,
            RS2_FCVT_H as u32,
            3,
            RM_RNE,
            5,
            OPCODE_OP_FP,
        );
        assert_eq!(run(&mut hart, fcvt_dh), Ok(0x8000_0004));
        assert_eq!(hart.fregs.get(5), 1.5f64.to_bits());

        // Unboxed f16 input to fcvt.s.h and fcvt.d.h must produce canonical qNaN without NV.
        hart.csrs.regs[FCSR as usize] = 0;
        let fcvt_sh_bad = encode_r(
            FUNCT7_FCVT_S_FP,
            RS2_FCVT_H as u32,
            2,
            RM_RNE,
            6,
            OPCODE_OP_FP,
        );
        assert_eq!(run(&mut hart, fcvt_sh_bad), Ok(0x8000_0004));
        assert_eq!(hart.fregs.get(6), nan_box_f32(CANONICAL_NAN));
        assert_eq!(hart.csrs.read(FFLAGS).unwrap(), 0);

        let fcvt_dh_bad = encode_r(
            FUNCT7_FCVT_D_FP,
            RS2_FCVT_H as u32,
            2,
            RM_RNE,
            7,
            OPCODE_OP_FP,
        );
        assert_eq!(run(&mut hart, fcvt_dh_bad), Ok(0x8000_0004));
        assert_eq!(hart.fregs.get(7), D_CANONICAL_NAN);
        assert_eq!(hart.csrs.read(FFLAGS).unwrap(), 0);

        // fcvt.h.s and fcvt.h.d using dynamic rounding mode (RDN).
        hart.csrs.write(FRM, RM_RDN as u64).unwrap();
        hart.csrs.write(FFLAGS, 0).unwrap();
        hart.fregs.set(8, nan_box_f32(core::f32::consts::PI.to_bits()));
        let fcvt_hs = encode_r(
            FUNCT7_FCVT_H_FP,
            RS2_FCVT_S as u32,
            8,
            RM_DYN,
            9,
            OPCODE_OP_FP,
        );
        assert_eq!(run(&mut hart, fcvt_hs), Ok(0x8000_0004));
        assert_eq!(hart.fregs.get(9), nan_box_f16(0x4248)); // 3.140625
        assert_eq!(hart.csrs.read(FFLAGS).unwrap(), FFLAGS_NX);

        hart.csrs.write(FRM, RM_RUP as u64).unwrap();
        hart.csrs.write(FFLAGS, 0).unwrap();
        hart.fregs.set(10, core::f64::consts::PI.to_bits());
        let fcvt_hd = encode_r(
            FUNCT7_FCVT_H_FP,
            RS2_FCVT_D as u32,
            10,
            RM_DYN,
            11,
            OPCODE_OP_FP,
        );
        assert_eq!(run(&mut hart, fcvt_hd), Ok(0x8000_0004));
        assert_eq!(hart.fregs.get(11), nan_box_f16(0x4249)); // 3.142578125
        assert_eq!(hart.csrs.read(FFLAGS).unwrap(), FFLAGS_NX);

        // Full-Zfh instructions not in Zfhmin (e.g. fadd.h, fcvt.w.h, fcvt.h.w, fclass.h) still trap.
        let non_zfhmin = [
            encode_r(0b000_0010, 1, 3, RM_RNE, 4, OPCODE_OP_FP), // fadd.h
            encode_r(0b110_0010, RS2_FCVT_W as u32, 3, RM_RNE, 4, OPCODE_OP_FP), // fcvt.w.h
            encode_r(0b110_1010, RS2_FCVT_W as u32, 12, RM_RNE, 4, OPCODE_OP_FP), // fcvt.h.w
            encode_r(FUNCT7_FMVXH, 0, 3, FUNCT3_FCLASS, 4, OPCODE_OP_FP), // fclass.h
        ];
        for insn in non_zfhmin {
            assert_eq!(
                run(&mut hart, insn),
                Err(Trap::exception(Exception::IllegalInstr, insn as u64)),
                "insn={insn:#010x}"
            );
        }

        // FS=Off traps all Zfhmin instructions.
        hart.csrs.write(MSTATUS, MSTATUS_FS_OFF).unwrap();
        for insn in [flh, fsh, fmv_xh, fmv_hx, fcvt_sh, fcvt_hs, fcvt_dh, fcvt_hd] {
            assert_eq!(
                run(&mut hart, insn),
                Err(Trap::exception(Exception::IllegalInstr, insn as u64)),
                "FS=Off insn={insn:#010x}"
            );
        }
    }

    #[test]
    fn zfa_instructions_gating_and_illegal_encodings() {
        let mut hart = Hart::new();
        hart.bus.add_ram(0x8000_0000, 0x1000);
        hart.csrs.write(MSTATUS, MSTATUS_FS_CLEAN).unwrap();

        let run = |hart: &mut Hart, insn: u32| {
            hart.bus
                .write(0x8000_0000, 4, insn as u64, Access::Store)
                .unwrap();
            hart.pc = 0x8000_0000;
            hart.execute()
        };

        // fli.s NaN-boxes, dirties FS, and leaves fflags untouched.
        let fli_s_pi_idx = 21u32; // 2.5
        let fli_s_insn = encode_r(
            FUNCT7_FMVWX,
            RS2_FLI as u32,
            fli_s_pi_idx,
            FUNCT3_FMVWX,
            1,
            OPCODE_OP_FP,
        );
        assert_eq!(run(&mut hart, fli_s_insn), Ok(0x8000_0004));
        assert_eq!(hart.fregs.get(1), nan_box_f32(2.5f32.to_bits()));
        assert_eq!(hart.csrs.read(FFLAGS).unwrap(), 0);
        assert_eq!(
            hart.csrs.read(MSTATUS).unwrap() & (MSTATUS_FS_MASK | MSTATUS_SD),
            MSTATUS_FS_DIRTY | MSTATUS_SD
        );

        // fli.d loads double-precision min normal (rs1 = 1).
        let fli_d_insn = encode_r(FUNCT7_FMVDX, RS2_FLI as u32, 1, FUNCT3_FMVDX, 2, OPCODE_OP_FP);
        assert_eq!(run(&mut hart, fli_d_insn), Ok(0x8000_0004));
        assert_eq!(hart.fregs.get(2), f64::MIN_POSITIVE.to_bits());

        // fminm.s / fmaxm.s on improperly NaN-boxed input yields canonical NaN without NV.
        hart.fregs.set(3, 0x1234_5678_3f80_0000); // unboxed
        let fminm_s_insn = encode_r(FUNCT7_FMINMAXS, 3, 1, FUNCT3_FMINM, 4, OPCODE_OP_FP);
        let fmaxm_s_insn = encode_r(FUNCT7_FMINMAXS, 3, 1, FUNCT3_FMAXM, 5, OPCODE_OP_FP);
        assert_eq!(run(&mut hart, fminm_s_insn), Ok(0x8000_0004));
        assert_eq!(hart.fregs.get(4), nan_box_f32(CANONICAL_NAN));
        assert_eq!(run(&mut hart, fmaxm_s_insn), Ok(0x8000_0004));
        assert_eq!(hart.fregs.get(5), nan_box_f32(CANONICAL_NAN));
        assert_eq!(hart.csrs.read(FFLAGS).unwrap(), 0);

        // fround.s does not set NX; froundnx.s does (using dynamic frm = RNE).
        hart.csrs.write(FRM, RM_RNE as u64).unwrap();
        let fround_s_insn = encode_r(
            FUNCT7_FCVT_S_FP,
            RS2_FROUND as u32,
            1,
            RM_DYN,
            6,
            OPCODE_OP_FP,
        );
        let froundnx_s_insn = encode_r(
            FUNCT7_FCVT_S_FP,
            RS2_FROUNDNX as u32,
            1,
            RM_DYN,
            7,
            OPCODE_OP_FP,
        );
        assert_eq!(run(&mut hart, fround_s_insn), Ok(0x8000_0004));
        assert_eq!(hart.fregs.get(6), nan_box_f32(2.0f32.to_bits()));
        assert_eq!(hart.csrs.read(FFLAGS).unwrap(), 0);
        assert_eq!(run(&mut hart, froundnx_s_insn), Ok(0x8000_0004));
        assert_eq!(hart.fregs.get(7), nan_box_f32(2.0f32.to_bits()));
        assert_eq!(hart.csrs.read(FFLAGS).unwrap(), FFLAGS_NX);

        // fcvtmod.w.d uses static rm = RTZ even when frm holds a reserved value,
        // and leaves FS Clean when no new fflags bits are raised.
        hart.csrs.write(FRM, 0b111).unwrap();
        hart.csrs.write(FFLAGS, 0).unwrap();
        hart.csrs.write(MSTATUS, MSTATUS_FS_CLEAN).unwrap();
        hart.fregs.set(8, (-42.0f64).to_bits());
        let fcvtmod_insn = encode_r(
            FUNCT7_FCVT_INT_D,
            RS2_FCVTMOD_W as u32,
            8,
            RM_RTZ,
            10,
            OPCODE_OP_FP,
        );
        assert_eq!(run(&mut hart, fcvtmod_insn), Ok(0x8000_0004));
        assert_eq!(hart.regs.get(10), (-42i64) as u64);
        assert_eq!(hart.csrs.read(FFLAGS).unwrap(), 0);
        assert_eq!(
            hart.csrs.read(MSTATUS).unwrap() & (MSTATUS_FS_MASK | MSTATUS_SD),
            MSTATUS_FS_CLEAN
        );

        // fleq.s / fltq.s with unboxed input (= qNaN) returns 0, no NV, and leaves FS Clean.
        let fleq_s_insn = encode_r(FUNCT7_FCMPS, 3, 1, FUNCT3_FLEQ, 11, OPCODE_OP_FP);
        let fltq_s_insn = encode_r(FUNCT7_FCMPS, 3, 1, FUNCT3_FLTQ, 12, OPCODE_OP_FP);
        assert_eq!(run(&mut hart, fleq_s_insn), Ok(0x8000_0004));
        assert_eq!(hart.regs.get(11), 0);
        assert_eq!(run(&mut hart, fltq_s_insn), Ok(0x8000_0004));
        assert_eq!(hart.regs.get(12), 0);
        assert_eq!(hart.csrs.read(FFLAGS).unwrap(), 0);
        assert_eq!(
            hart.csrs.read(MSTATUS).unwrap() & (MSTATUS_FS_MASK | MSTATUS_SD),
            MSTATUS_FS_CLEAN
        );

        // RV32-only fmvp.d.x (funct7 = 0b101_1001, funct3 = 0) must trap on RV64.
        let fmvp_dx = encode_r(0b101_1001, 1, 2, 0, 3, OPCODE_OP_FP);
        assert_eq!(
            run(&mut hart, fmvp_dx),
            Err(Trap::exception(Exception::IllegalInstr, fmvp_dx as u64))
        );

        // FS=Off traps all Zfa instructions.
        hart.csrs.write(MSTATUS, MSTATUS_FS_OFF).unwrap();
        for insn in [
            fli_s_insn,
            fli_d_insn,
            fminm_s_insn,
            fmaxm_s_insn,
            fround_s_insn,
            froundnx_s_insn,
            fcvtmod_insn,
            fleq_s_insn,
            fltq_s_insn,
        ] {
            assert_eq!(
                run(&mut hart, insn),
                Err(Trap::exception(Exception::IllegalInstr, insn as u64)),
                "FS=Off insn={insn:#010x}"
            );
        }
    }

    #[test]
    fn clint_uart_plic_and_wfi_end_to_end() {
        use crate::clint::{CLINT_MSIP_OFFSET, CLINT_MTIMECMP_OFFSET};
        use crate::platform::{
            CLINT_BASE, CLINT_SIZE, PLIC_BASE, PLIC_SIZE, UART_BASE, UART_IRQ, UART_SIZE,
        };
        use crate::uart::{IER_ETBEI, UART_REG_IER_DLM};
        use crate::{Clint, Plic, Uart16550};

        let nop: u32 = 0x0000_0013; // addi x0, x0, 0
        let wfi: u32 = (FUNCT12_WFI << 20) | OPCODE_SYSTEM;

        let mut hart = hart_open_pmp();
        hart.bus.add_ram(0x8000_0000, 0x1000);
        hart.bus
            .attach(CLINT_BASE, CLINT_SIZE, Box::new(Clint::new()));
        hart.bus
            .attach(PLIC_BASE, PLIC_SIZE, Box::new(Plic::new()));
        hart.bus.attach_with_irq(
            UART_BASE,
            UART_SIZE,
            UART_IRQ,
            Box::new(Uart16550::new()),
        );
        hart.sync_bus_state();

        // Write `wfi; nop; nop` at 0x8000_0000 and trap vector at 0x8000_0100.
        hart.bus
            .write(0x8000_0000, 4, wfi as u64, Access::Store)
            .unwrap();
        hart.bus
            .write(0x8000_0004, 4, nop as u64, Access::Store)
            .unwrap();
        hart.bus
            .write(0x8000_0100, 4, nop as u64, Access::Store)
            .unwrap();
        hart.pc = 0x8000_0000;
        hart.csrs.write(MTVEC, 0x8000_0100).unwrap();
        hart.csrs.write(MSTATUS, MSTATUS_MIE).unwrap();
        hart.csrs.write(MIE, MIP_MTIP | MIP_MSIP | MIP_MEIP).unwrap();

        // Arm CLINT timer for 4 ticks ahead; WFI should stall until MTIP fires,
        // then resume at pc+4 and take the MachineTimer interrupt.
        hart.store(CLINT_BASE + CLINT_MTIMECMP_OFFSET, 8, 4).unwrap();
        for _ in 0..4 {
            hart.step();
            assert!(!hart.trapped);
            assert_eq!(hart.pc, 0x8000_0000);
        }
        // On tick 4 mtime == 4 == mtimecmp -> WFI retires to 0x8000_0004,
        // then the next step takes the MachineTimer interrupt with mepc = 0x8000_0004.
        hart.step();
        assert!(!hart.trapped);
        assert_eq!(hart.pc, 0x8000_0004);
        hart.step();
        assert!(hart.trapped);
        assert_eq!(hart.last_trap, Some(Trap::interrupt(Interrupt::MachineTimer)));
        assert_eq!(hart.csrs.read(MEPC).unwrap(), 0x8000_0004);
        assert_eq!(hart.pc, 0x8000_0100);

        // Clear timer, verify MSIP triggers MachineSoftware interrupt.
        hart.store(CLINT_BASE + CLINT_MTIMECMP_OFFSET, 8, u64::MAX)
            .unwrap();
        hart.csrs.write(MSTATUS, MSTATUS_MIE).unwrap();
        hart.store(CLINT_BASE + CLINT_MSIP_OFFSET, 4, 1).unwrap();
        assert_ne!(hart.csrs.read(MIP).unwrap() & MIP_MSIP, 0);
        hart.step();
        assert_eq!(
            hart.last_trap,
            Some(Trap::interrupt(Interrupt::MachineSoftware))
        );
        hart.store(CLINT_BASE + CLINT_MSIP_OFFSET, 4, 0).unwrap();
        assert_eq!(hart.csrs.read(MIP).unwrap() & MIP_MSIP, 0);

        // Wire UART IRQ 10 through PLIC context 0 -> raises MEIP, claim/complete clears it.
        hart.store(PLIC_BASE + 4 * (UART_IRQ as u64), 4, 7).unwrap();
        hart.store(PLIC_BASE + 0x2000, 4, 1 << UART_IRQ).unwrap();
        hart.store(PLIC_BASE + 0x200000, 4, 0).unwrap();
        hart.store(UART_BASE + UART_REG_IER_DLM, 1, IER_ETBEI as u64)
            .unwrap();
        assert_ne!(hart.csrs.read(MIP).unwrap() & MIP_MEIP, 0);
        hart.csrs.write(MSTATUS, MSTATUS_MIE).unwrap();
        hart.step();
        assert_eq!(
            hart.last_trap,
            Some(Trap::interrupt(Interrupt::MachineExternal))
        );
        hart.store(UART_BASE + UART_REG_IER_DLM, 1, 0).unwrap();
        let claimed = hart.load(PLIC_BASE + 0x200004, 4, Access::Load).unwrap();
        assert_eq!(claimed, UART_IRQ as u64);
        hart.store(PLIC_BASE + 0x200004, 4, claimed).unwrap();
        assert_eq!(hart.csrs.read(MIP).unwrap() & MIP_MEIP, 0);

        // WFI in S-mode with TW=1 and in U-mode both trap with IllegalInstr.
        hart.pc = 0x8000_0000;
        hart.csrs.write(MSTATUS, MSTATUS_TW).unwrap();
        hart.csrs.privilege = Privilege::Supervisor;
        assert_eq!(
            hart.execute(),
            Err(Trap::exception(Exception::IllegalInstr, wfi as u64))
        );
        hart.csrs.privilege = Privilege::User;
        hart.csrs.regs[MSTATUS as usize] &= !MSTATUS_TW;
        assert_eq!(
            hart.execute(),
            Err(Trap::exception(Exception::IllegalInstr, wfi as u64))
        );
    }

    #[test]
    fn tlb_caches_sv39_walks_and_invalidates_on_sfence_and_sinval() {
        let mut hart = hart_open_pmp();
        // Lay out:
        //   0x8000_0000: code page (M-mode / identity)
        //   0x8000_1000: level-2 root page table
        //   0x8000_2000: level-1 page table
        //   0x8000_3000: level-0 page table
        //   0x8000_4000: data page A
        //   0x8000_5000: data page B
        hart.bus.add_ram(0x8000_0000, 6 * PAGE_SIZE);
        let root_pt = 0x8000_1000u64;
        let l1_pt = 0x8000_2000u64;
        let l0_pt = 0x8000_3000u64;
        let page_a = 0x8000_4000u64;
        let page_b = 0x8000_5000u64;

        let make_pte = |pa: u64, flags: u64| ((pa >> PAGE_SHIFT) << PTE_PPN_SHIFT) | flags;
        // Map VA 0x0000_0000_0000_1000 -> page_a (R+W+A, D=0 initially).
        let va = 0x1000u64;
        hart.bus
            .write(root_pt, 8, make_pte(l1_pt, PTE_V), Access::Store)
            .unwrap();
        hart.bus
            .write(l1_pt, 8, make_pte(l0_pt, PTE_V), Access::Store)
            .unwrap();
        let l0_pte_addr = l0_pt + 8; // VPN[0] = 1
        hart.bus
            .write(
                l0_pte_addr,
                8,
                make_pte(page_a, PTE_V | PTE_R | PTE_W | PTE_A),
                Access::Store,
            )
            .unwrap();

        let satp = (SATP_MODE_SV39 << SATP_MODE_SHIFT) | (7 << SATP_ASID_SHIFT) | (root_pt >> 12);
        hart.csrs.regs[SATP as usize] = satp;
        hart.csrs.privilege = Privilege::Supervisor;

        // First load misses and walks; second load hits the TLB.
        assert_eq!(hart.translate(va + 0x20, Access::Load), Ok(page_a + 0x20));
        assert_eq!(hart.tlb.misses, 1);
        assert_eq!(hart.tlb.hits, 0);
        assert_eq!(hart.translate(va + 0x40, Access::Load), Ok(page_a + 0x40));
        assert_eq!(hart.tlb.hits, 1);

        // Store with D=0 faults; OS sets D=1 without sfence.vma and retry succeeds
        // via walk fallback and updates the TLB entry in place.
        assert_eq!(
            hart.translate(va, Access::Store),
            Err(Trap::exception(Exception::StorePage, va))
        );
        hart.bus
            .write(
                l0_pte_addr,
                8,
                make_pte(page_a, PTE_V | PTE_R | PTE_W | PTE_A | PTE_D),
                Access::Store,
            )
            .unwrap();
        assert_eq!(hart.translate(va, Access::Store), Ok(page_a));
        let hits_before = hart.tlb.hits;
        assert_eq!(hart.translate(va + 8, Access::Store), Ok(page_a + 8));
        assert_eq!(hart.tlb.hits, hits_before + 1);

        // Remap VA -> page_b in memory without sfence.vma: TLB serves stale page_a.
        hart.bus
            .write(
                l0_pte_addr,
                8,
                make_pte(page_b, PTE_V | PTE_R | PTE_W | PTE_A | PTE_D),
                Access::Store,
            )
            .unwrap();
        assert_eq!(hart.translate(va, Access::Load), Ok(page_a));

        // Execute `sfence.vma x1, x2` in M-mode targeting (va, ASID=7): now re-walks to page_b.
        let sfence_vma = encode_r(FUNCT7_SFENCE_VMA, 2, 1, 0, 0, OPCODE_SYSTEM);
        hart.bus
            .write(0x8000_0000, 4, sfence_vma as u64, Access::Store)
            .unwrap();
        hart.csrs.privilege = Privilege::Machine;
        hart.pc = 0x8000_0000;
        hart.regs.set(1, va);
        hart.regs.set(2, 7);
        assert_eq!(hart.execute(), Ok(0x8000_0004));

        hart.csrs.privilege = Privilege::Supervisor;
        assert_eq!(hart.translate(va, Access::Load), Ok(page_b));

        // Remap back to page_a and invalidate with `sinval.vma x1, x0` (all ASIDs).
        hart.bus
            .write(
                l0_pte_addr,
                8,
                make_pte(page_a, PTE_V | PTE_R | PTE_W | PTE_A | PTE_D),
                Access::Store,
            )
            .unwrap();
        assert_eq!(hart.translate(va, Access::Load), Ok(page_b));

        let sinval_vma = encode_r(FUNCT7_SINVAL_VMA, 0, 1, 0, 0, OPCODE_SYSTEM);
        hart.bus
            .write(0x8000_0004, 4, sinval_vma as u64, Access::Store)
            .unwrap();
        hart.csrs.privilege = Privilege::Machine;
        hart.pc = 0x8000_0004;
        assert_eq!(hart.execute(), Ok(0x8000_0008));

        hart.csrs.privilege = Privilege::Supervisor;
        assert_eq!(hart.translate(va, Access::Load), Ok(page_a));

        // Hart::reset flushes the TLB and zeroes hit/miss counters.
        hart.reset(0x8000_0000);
        assert_eq!(hart.tlb.hits, 0);
        assert_eq!(hart.tlb.misses, 0);
    }

    #[test]
    fn hw_ad_update_sets_accessed_and_dirty_bits_without_touching_faulting_ptes() {
        let mut hart = hart_open_pmp();
        hart.hw_ad_update = true;
        hart.bus.add_ram(0x8000_0000, 6 * PAGE_SIZE);

        let root_pt = 0x8000_1000u64;
        let l1_pt = 0x8000_2000u64;
        let l0_pt = 0x8000_3000u64;
        let page_rw = 0x8000_4000u64;
        let page_ro = 0x8000_5000u64;

        let make_pte = |pa: u64, flags: u64| ((pa >> PAGE_SHIFT) << PTE_PPN_SHIFT) | flags;
        hart.bus
            .write(root_pt, 8, make_pte(l1_pt, PTE_V), Access::Store)
            .unwrap();
        hart.bus
            .write(l1_pt, 8, make_pte(l0_pt, PTE_V), Access::Store)
            .unwrap();
        // VA 0x1000 -> page_rw (V|R|W, A=0, D=0, like xv6 mappages).
        let pte_rw_addr = l0_pt + 8;
        hart.bus
            .write(
                pte_rw_addr,
                8,
                make_pte(page_rw, PTE_V | PTE_R | PTE_W),
                Access::Store,
            )
            .unwrap();
        // VA 0x2000 -> page_ro (V|R, A=0, D=0).
        let pte_ro_addr = l0_pt + 16;
        hart.bus
            .write(
                pte_ro_addr,
                8,
                make_pte(page_ro, PTE_V | PTE_R),
                Access::Store,
            )
            .unwrap();

        hart.csrs.regs[SATP as usize] = (SATP_MODE_SV39 << SATP_MODE_SHIFT) | (root_pt >> 12);
        hart.csrs.privilege = Privilege::Supervisor;

        // First load sets PTE_A in RAM and leaves PTE_D clear.
        assert_eq!(hart.translate(0x1000, Access::Load), Ok(page_rw));
        let pte = hart.bus.read(pte_rw_addr, 8, Access::Load).unwrap();
        assert_eq!(pte & (PTE_A | PTE_D), PTE_A);

        // First store re-walks through TLB miss (D=0) and sets PTE_D in RAM.
        assert_eq!(hart.translate(0x1000, Access::Store), Ok(page_rw));
        let pte = hart.bus.read(pte_rw_addr, 8, Access::Load).unwrap();
        assert_eq!(pte & (PTE_A | PTE_D), PTE_A | PTE_D);

        // Subsequent store hits the TLB.
        let hits = hart.tlb.hits;
        assert_eq!(hart.translate(0x1008, Access::Store), Ok(page_rw + 8));
        assert_eq!(hart.tlb.hits, hits + 1);

        // Store to read-only page faults without setting A or D.
        assert_eq!(
            hart.translate(0x2000, Access::Store),
            Err(Trap::exception(Exception::StorePage, 0x2000))
        );
        let pte_ro = hart.bus.read(pte_ro_addr, 8, Access::Load).unwrap();
        assert_eq!(pte_ro & (PTE_A | PTE_D), 0);
    }

    fn encode_i(imm: i32, rs1: u32, funct3: u32, rd: u32, opcode: u32) -> u32 {
        (((imm as u32) & 0xfff) << 20) | (rs1 << 15) | (funct3 << 12) | (rd << 7) | opcode
    }

    fn encode_s(imm: i32, rs2: u32, rs1: u32, funct3: u32, opcode: u32) -> u32 {
        let u = (imm as u32) & 0xfff;
        ((u >> 5) << 25) | (rs2 << 20) | (rs1 << 15) | (funct3 << 12) | ((u & 0x1f) << 7) | opcode
    }

    fn make_sv39_pte(pa: u64, flags: u64) -> u64 {
        ((pa >> PAGE_SHIFT) << PTE_PPN_SHIFT) | flags
    }

    #[test]
    fn ssnpm_bare_uses_effective_privilege_and_zero_extends() {
        let mut hart = Hart::new();
        // Bits 56 and 47 are both set, distinguishing zero from sign extension.
        let addr = 0xff11_8000_0000_1000;
        for (pmm, masked) in [
            (0, addr),
            (SENVCFG_PMM_7, 0x0111_8000_0000_1000),
            (SENVCFG_PMM_16, 0x0000_8000_0000_1000),
        ] {
            hart.csrs.privilege = Privilege::Machine;
            hart.csrs.write(SENVCFG, pmm).unwrap();
            for (privilege, status, expected) in [
                (Privilege::User, 0, masked),
                (Privilege::User, MSTATUS_MXR, addr),
                (Privilege::Supervisor, MSTATUS_SUM, addr),
                (Privilege::Machine, 0, addr),
                (Privilege::Machine, MSTATUS_MPRV, masked),
                (Privilege::Machine, MSTATUS_MPRV | MSTATUS_MXR, addr),
                (
                    Privilege::Machine,
                    MSTATUS_MPRV | (1 << MSTATUS_MPP_SHIFT),
                    addr,
                ),
            ] {
                hart.csrs.privilege = privilege;
                hart.csrs.regs[MSTATUS as usize] = MSTATUS_RESET | status;
                assert_eq!(hart.translate(addr, Access::Load), Ok(expected));
                assert_eq!(hart.translate(addr, Access::Store), Ok(expected));
                assert_eq!(hart.translate(addr, Access::Fetch), Ok(addr));
            }
        }
    }

    #[test]
    fn ssnpm_sv39_masks_before_canonicality_and_tlb_lookup() {
        let mut hart = hart_open_pmp();
        // Both physical addresses would lose a bit if masking reached the
        // implicit PTE read or was applied again after translation.
        let root = 1 << 49;
        let page = 1 << 48;
        hart.bus.add_ram(root, PAGE_SIZE);
        hart.bus.add_ram(page, PAGE_SIZE);
        let pte = make_sv39_pte(page, PTE_V | PTE_U | PTE_R | PTE_W | PTE_X | PTE_A | PTE_D);
        for vpn in [0, 511] {
            hart.bus
                .write(root + vpn * PTE_SIZE, 8, pte, Access::Store)
                .unwrap();
        }
        let satp = (SATP_MODE_SV39 << SATP_MODE_SHIFT) | (root >> PAGE_SHIFT);
        hart.csrs.write(SATP, satp).unwrap();
        hart.csrs.write(SENVCFG, SENVCFG_PMM_16).unwrap();
        hart.csrs.privilege = Privilege::User;

        let low = 0xabcd_0000_0000_0100;
        let high = 0x1234_ffff_c000_0100;
        hart.store(low, 8, 42).unwrap();
        assert_eq!(hart.load(high, 8, Access::Load), Ok(42));
        let hits = hart.tlb.hits;
        assert_eq!(
            hart.translate(high ^ (1 << 63), Access::Load),
            Ok(page + 0x100)
        );
        assert_eq!(hart.tlb.hits, hits + 1);
        assert_eq!(
            hart.fetch_instr(low),
            Err(Trap::exception(Exception::InstrPage, low))
        );
        // A mismatch below the tag still faults, even with a matching VPN cached.
        assert_eq!(
            hart.store(low | (1 << 47), 8, 0),
            Err(Trap::exception(Exception::StorePage, 0xffff_8000_0000_0100))
        );
        assert_eq!(
            hart.load(high + PAGE_SIZE, 8, Access::Load),
            Err(Trap::exception(
                Exception::LoadAccess,
                0xffff_ffff_c000_1100
            ))
        );

        hart.csrs.privilege = Privilege::Supervisor;
        hart.csrs.write(SENVCFG, SENVCFG_PMM_7).unwrap();
        hart.csrs.privilege = Privilege::User;
        let tagged = 0x01ff_ffff_c000_0100;
        assert_eq!(hart.load(tagged, 8, Access::Load), Ok(42));
        assert_eq!(
            hart.load(low, 8, Access::Load),
            Err(Trap::exception(Exception::LoadPage, 0xffcd_0000_0000_0100))
        );
        hart.csrs.regs[MSTATUS as usize] |= MSTATUS_MXR;
        assert_eq!(
            hart.load(tagged, 8, Access::Load),
            Err(Trap::exception(Exception::LoadPage, tagged))
        );
    }

    #[test]
    fn ssnpm_split_access_masks_each_half() {
        let mut hart = hart_open_pmp();
        let end = 1 << 48;
        let addr = 0xabcd_ffff_ffff_fffc;
        let value = 0x1122_3344_5566_7788;
        hart.bus.add_ram(end - PAGE_SIZE, PAGE_SIZE);
        hart.csrs.write(SENVCFG, SENVCFG_PMM_16).unwrap();
        hart.csrs.privilege = Privilege::User;
        assert_eq!(
            hart.store(addr, 8, value),
            Err(Trap::exception(Exception::StoreAccess, 0))
        );
        assert_eq!(hart.bus.read(end - 4, 4, Access::Load), Ok(0));
        assert_eq!(
            hart.load(addr, 8, Access::Load),
            Err(Trap::exception(Exception::LoadAccess, 0))
        );

        hart.bus.add_ram(0, PAGE_SIZE);
        hart.store(addr, 8, value).unwrap();
        assert_eq!(hart.bus.read(0, 4, Access::Load), Ok(value >> 32));
        assert_eq!(hart.load(addr, 8, Access::Load), Ok(value));
    }

    #[test]
    fn ssnpm_atomics_and_cache_blocks_use_masked_addresses() {
        let mut hart = hart_open_pmp();
        hart.bus.add_ram(0, PAGE_SIZE);
        let cbo = ENVCFG_CBZE | ENVCFG_CBCFE;
        hart.csrs.write(MENVCFG, cbo).unwrap();
        hart.csrs.write(SENVCFG, SENVCFG_PMM_16 | cbo).unwrap();
        hart.csrs.privilege = Privilege::User;
        let run = |hart: &mut Hart, insn: u32| {
            hart.pc = 0;
            hart.bus.write(0, 4, insn as u64, Access::Store).unwrap();
            hart.execute()
        };
        let lr = encode_r(FUNCT5_LR << 2, 0, 1, FUNCT3_AMO_32, 3, OPCODE_AMO);
        let sc = encode_r(FUNCT5_SC << 2, 2, 1, FUNCT3_AMO_32, 3, OPCODE_AMO);
        let add = encode_r(FUNCT5_AMO_ADD << 2, 2, 1, FUNCT3_AMO_32, 3, OPCODE_AMO);
        let clean = encode_cbo(FUNCT12_CBO_CLEAN, 1, 0);
        let zero = encode_cbo(FUNCT12_CBO_ZERO, 1, 0);

        hart.regs.set(1, 0xabcd_0000_0000_0100);
        hart.regs.set(2, 5);
        run(&mut hart, lr).unwrap();
        assert_eq!(hart.reserve_addr, 0x100);
        hart.regs.set(1, 0x1234_0000_0000_0100);
        run(&mut hart, sc).unwrap();
        assert_eq!(hart.regs.get(3), 0);
        run(&mut hart, add).unwrap();
        assert_eq!(hart.regs.get(3), 5);
        assert_eq!(hart.bus.read(0x100, 4, Access::Load), Ok(10));

        hart.regs.set(1, 0xabcd_0000_0000_0101);
        assert_eq!(
            run(&mut hart, lr),
            Err(Trap::exception(Exception::LoadMisalign, 0x101))
        );
        for insn in [sc, add] {
            assert_eq!(
                run(&mut hart, insn),
                Err(Trap::exception(Exception::StoreMisalign, 0x101))
            );
        }
        run(&mut hart, clean).unwrap();
        run(&mut hart, zero).unwrap();
        assert_eq!(hart.bus.read(0x100, 4, Access::Load), Ok(0));

        hart.regs.set(1, 0xabcd_0000_0000_2004);
        for insn in [sc, add, clean, zero] {
            assert_eq!(
                run(&mut hart, insn),
                Err(Trap::exception(Exception::StoreAccess, 0x2004))
            );
        }
    }

    #[test]
    fn ssnpm_trap_reports_transformed_address_after_offset() {
        for (deleg, tval) in [(0, MTVAL), (1 << Exception::LoadAccess as u64, STVAL)] {
            let mut hart = hart_open_pmp();
            hart.bus.add_ram(0, PAGE_SIZE);
            hart.csrs.write(MEDELEG, deleg).unwrap();
            hart.csrs.write(SENVCFG, SENVCFG_PMM_7).unwrap();
            hart.csrs.privilege = Privilege::User;
            let ld = encode_i(-8, 1, FUNCT3_LD, 2, OPCODE_LOAD);
            hart.bus.write(0, 4, ld as u64, Access::Store).unwrap();
            hart.regs.set(1, 0x8000_0000_0000_0000);
            hart.step();
            // The subtraction borrows from the tag before the top seven bits are cleared.
            let addr = 0x01ff_ffff_ffff_fff8;
            assert_eq!(
                hart.last_trap,
                Some(Trap::exception(Exception::LoadAccess, addr))
            );
            assert_eq!(hart.csrs.read(tval), Ok(addr));
        }
    }

    #[test]
    fn fetch_cross_page_compressed_and_32bit_edge_cases() {
        let mut hart = hart_open_pmp();
        // 0x8000_0000: root PT, 0x8000_1000: L1 PT, 0x8000_2000: L0 PT
        // 0x8000_3000: page 0 (mapped at VA 0x1000), 0x8000_4000: page 1 (mapped at VA 0x2000)
        hart.bus.add_ram(0x8000_0000, 5 * PAGE_SIZE);
        let (root_pt, l1_pt, l0_pt) = (0x8000_0000u64, 0x8000_1000u64, 0x8000_2000u64);
        let (page0, page1) = (0x8000_3000u64, 0x8000_4000u64);

        hart.bus
            .write(root_pt, 8, make_sv39_pte(l1_pt, PTE_V), Access::Store)
            .unwrap();
        hart.bus
            .write(l1_pt, 8, make_sv39_pte(l0_pt, PTE_V), Access::Store)
            .unwrap();
        // Map VA 0x1000 -> page0 (R+X+A); leave VA 0x2000 unmapped initially.
        hart.bus
            .write(
                l0_pt + 8,
                8,
                make_sv39_pte(page0, PTE_V | PTE_R | PTE_X | PTE_A),
                Access::Store,
            )
            .unwrap();
        hart.csrs.regs[SATP as usize] = (SATP_MODE_SV39 << SATP_MODE_SHIFT) | (root_pt >> 12);
        hart.csrs.privilege = Privilege::Supervisor;

        // 16-bit compressed instruction (c.addi x1, 1 = 0x0085) at VA 0x1ffe must NOT touch VA 0x2000.
        hart.bus
            .write(page0 + 0xffe, 2, 0x0085, Access::Store)
            .unwrap();
        hart.pc = 0x1ffe;
        assert_eq!(hart.execute(), Ok(0x2000));
        assert_eq!(hart.regs.get(1), 1);

        // 32-bit instruction (`addi x2, x0, 7`) spanning VA 0x1ffe..0x2002 faults on VA 0x2000 when unmapped.
        let addi = encode_i(7, 0, FUNCT3_ADDI, 2, OPCODE_OP_IMM);
        hart.bus
            .write(page0 + 0xffe, 2, (addi & 0xffff) as u64, Access::Store)
            .unwrap();
        hart.pc = 0x1ffe;
        assert_eq!(
            hart.execute(),
            Err(Trap::exception(Exception::InstrPage, 0x2000))
        );

        // Mapping VA 0x2000 -> page1 (non-contiguous PA, X+A) assembles the 32-bit instruction cleanly.
        hart.bus
            .write(
                l0_pt + 16,
                8,
                make_sv39_pte(page1, PTE_V | PTE_R | PTE_X | PTE_A),
                Access::Store,
            )
            .unwrap();
        hart.bus
            .write(page1, 2, (addi >> 16) as u64, Access::Store)
            .unwrap();
        hart.pc = 0x1ffe;
        assert_eq!(hart.execute(), Ok(0x2002));
        assert_eq!(hart.regs.get(2), 7);

        // 32-bit instruction at the last 2 bytes of a small RAM region faults with InstrAccess at pc + 2.
        let mut bare = Hart::new();
        bare.bus.add_ram(0x8000_0000, 16);
        bare.bus
            .write(0x8000_000e, 2, (addi & 0xffff) as u64, Access::Store)
            .unwrap();
        bare.pc = 0x8000_000e;
        assert_eq!(
            bare.execute(),
            Err(Trap::exception(Exception::InstrAccess, 0x8000_0010))
        );
    }

    #[test]
    fn sv39_walk_fault_modes_superpages_and_mprv() {
        let mut hart = hart_open_pmp();
        hart.bus.add_ram(0x8000_0000, 5 * PAGE_SIZE);
        let (root_pt, l1_pt, l0_pt, data_page) =
            (0x8000_0000u64, 0x8000_1000u64, 0x8000_2000u64, 0x8000_3000u64);
        hart.csrs.regs[SATP as usize] = (SATP_MODE_SV39 << SATP_MODE_SHIFT) | (root_pt >> 12);
        hart.csrs.privilege = Privilege::Supervisor;

        // Non-canonical Sv39 virtual addresses (both bit 38 = 0 and bit 38 = 1) page-fault.
        let bad_va_lo = 0x0000_0080_0000_0000u64;
        let bad_va_hi = 0x0000_0040_0000_0000u64;
        assert_eq!(
            hart.translate(bad_va_lo, Access::Load),
            Err(Trap::exception(Exception::LoadPage, bad_va_lo))
        );
        assert_eq!(
            hart.translate(bad_va_hi, Access::Store),
            Err(Trap::exception(Exception::StorePage, bad_va_hi))
        );

        // Reserved upper PTE bits, write-without-read (W=1, R=0), and misaligned 1 GiB superpage fault.
        for bad_pte in [
            make_sv39_pte(0x8000_0000, PTE_V | PTE_R | PTE_A) | (1u64 << 54),
            make_sv39_pte(0x8000_0000, PTE_V | PTE_W | PTE_A | PTE_D),
            // 1 GiB leaf at level 2 with non-zero PPN[1:0].
            make_sv39_pte(0x8000_1000, PTE_V | PTE_R | PTE_A),
            // Non-leaf PTE with A/D/U set.
            make_sv39_pte(l1_pt, PTE_V | PTE_A),
            make_sv39_pte(l1_pt, PTE_V | PTE_D),
            make_sv39_pte(l1_pt, PTE_V | PTE_U),
        ] {
            hart.tlb.flush_all();
            hart.bus.write(root_pt, 8, bad_pte, Access::Store).unwrap();
            assert_eq!(
                hart.translate(0x1000, Access::Load),
                Err(Trap::exception(Exception::LoadPage, 0x1000)),
                "bad_pte={bad_pte:#018x}"
            );
        }

        // Valid 3-level walk to level 0, where L0 PTE is non-leaf (R=W=X=0) -> page fault.
        hart.tlb.flush_all();
        hart.bus
            .write(root_pt, 8, make_sv39_pte(l1_pt, PTE_V), Access::Store)
            .unwrap();
        hart.bus
            .write(l1_pt, 8, make_sv39_pte(l0_pt, PTE_V), Access::Store)
            .unwrap();
        hart.bus
            .write(l0_pt + 8, 8, make_sv39_pte(data_page, PTE_V), Access::Store)
            .unwrap();
        assert_eq!(
            hart.translate(0x1000, Access::Load),
            Err(Trap::exception(Exception::LoadPage, 0x1000))
        );

        // Misaligned 2 MiB superpage at L1 (PPN[0] != 0) faults.
        hart.tlb.flush_all();
        hart.bus
            .write(
                l1_pt,
                8,
                make_sv39_pte(0x8000_1000, PTE_V | PTE_R | PTE_A),
                Access::Store,
            )
            .unwrap();
        assert_eq!(
            hart.translate(0x1000, Access::Load),
            Err(Trap::exception(Exception::LoadPage, 0x1000))
        );

        // Restore L1 -> L0 pointer and install a U-mode RWX+A+D page at VA 0x1000.
        hart.tlb.flush_all();
        hart.bus
            .write(l1_pt, 8, make_sv39_pte(l0_pt, PTE_V), Access::Store)
            .unwrap();
        hart.bus
            .write(
                l0_pt + 8,
                8,
                make_sv39_pte(data_page, PTE_V | PTE_R | PTE_W | PTE_X | PTE_U | PTE_A | PTE_D),
                Access::Store,
            )
            .unwrap();
        // S-mode with SUM=0 cannot load/store/fetch U-page; SUM=1 permits load/store but NEVER fetch.
        assert_eq!(
            hart.translate(0x1000, Access::Load),
            Err(Trap::exception(Exception::LoadPage, 0x1000))
        );
        hart.csrs.regs[MSTATUS as usize] |= MSTATUS_SUM;
        assert_eq!(hart.translate(0x1000, Access::Load), Ok(data_page));
        assert_eq!(hart.translate(0x1000, Access::Store), Ok(data_page));
        assert_eq!(
            hart.translate(0x1000, Access::Fetch),
            Err(Trap::exception(Exception::InstrPage, 0x1000))
        );

        // MPRV=1 in M-mode with MPP=User translates loads/stores using U-mode rules,
        // leaves instruction fetches untranslated (M-mode), and never delegates M-mode faults.
        hart.csrs.privilege = Privilege::Machine;
        hart.csrs.regs[MEDELEG as usize] = MEDELEG_MASK;
        hart.csrs.regs[MTVEC as usize] = 0x8000_4000;
        hart.csrs.regs[STVEC as usize] = 0x8000_4100;
        hart.csrs.regs[MSTATUS as usize] = MSTATUS_RESET | MSTATUS_MPRV; // MPP = User (0)
        // Fetch at physical 0x8000_4000 succeeds without Sv39 mapping; load at VA 0x1000 translates!
        hart.bus
            .write(data_page, 8, 0xcafe_babe, Access::Store)
            .unwrap();
        assert_eq!(hart.load(0x1000, 8, Access::Load), Ok(0xcafe_babe));
        // Execute `ld x1, 0(x2)` with x2 = unmapped VA 0x9000 -> traps to M-mode, NOT S-mode.
        let ld_insn = encode_i(0, 2, FUNCT3_LD, 1, OPCODE_LOAD);
        hart.bus
            .write(0x8000_4000, 4, ld_insn as u64, Access::Store)
            .unwrap();
        hart.pc = 0x8000_4000;
        hart.regs.set(2, 0x9000);
        hart.step();
        assert!(hart.trapped);
        assert_eq!(hart.csrs.privilege, Privilege::Machine);
        assert_eq!(hart.csrs.read(MCAUSE).unwrap(), Exception::LoadPage as u64);
        assert_eq!(hart.csrs.read(MTVAL).unwrap(), 0x9000);
    }

    #[test]
    fn cross_page_load_store_translated_and_mmio_atomicity() {
        use crate::Uart16550;
        use crate::platform::{UART_BASE, UART_SIZE};

        let mut hart = hart_open_pmp();
        hart.bus.add_ram(0x8000_0000, 5 * PAGE_SIZE);
        let (root_pt, l1_pt, l0_pt, page_a, page_b) = (
            0x8000_0000u64,
            0x8000_1000u64,
            0x8000_2000u64,
            0x8000_3000u64,
            0x8000_4000u64,
        );
        hart.bus
            .write(root_pt, 8, make_sv39_pte(l1_pt, PTE_V), Access::Store)
            .unwrap();
        hart.bus
            .write(l1_pt, 8, make_sv39_pte(l0_pt, PTE_V), Access::Store)
            .unwrap();
        // Map VA 0x1000 -> page_b and VA 0x2000 -> page_a (reversed physical order).
        let rw = PTE_V | PTE_R | PTE_W | PTE_A | PTE_D;
        hart.bus
            .write(l0_pt + 8, 8, make_sv39_pte(page_b, rw), Access::Store)
            .unwrap();
        hart.bus
            .write(l0_pt + 16, 8, make_sv39_pte(page_a, rw), Access::Store)
            .unwrap();
        hart.csrs.regs[SATP as usize] = (SATP_MODE_SV39 << SATP_MODE_SHIFT) | (root_pt >> 12);
        hart.csrs.privilege = Privilege::Supervisor;

        // 8-byte store & load straddling VA 0x1ffc..0x2004 splits across page_b and page_a.
        let val = 0x1122_3344_5566_7788u64;
        hart.store(0x1ffc, 8, val).unwrap();
        assert_eq!(
            hart.bus.read(page_b + 0xffc, 4, Access::Load).unwrap(),
            0x5566_7788
        );
        assert_eq!(
            hart.bus.read(page_a, 4, Access::Load).unwrap(),
            0x1122_3344
        );
        assert_eq!(hart.load(0x1ffc, 8, Access::Load), Ok(val));

        // Cross-page load whose first half is UART and second half is unmapped must fault
        // without popping the UART RX FIFO.
        let mut mmio_hart = Hart::new();
        let mut uart = Uart16550::new();
        uart.push_rx(b'K');
        mmio_hart
            .bus
            .attach(UART_BASE, UART_SIZE, Box::new(uart));
        // Read 4 bytes starting at UART_BASE + 0xffe (2 bytes in UART page, 2 bytes unmapped).
        assert_eq!(
            mmio_hart.load(UART_BASE + 0xffe, 4, Access::Load),
            Err(Trap::exception(
                Exception::LoadAccess,
                UART_BASE + PAGE_SIZE
            ))
        );
        assert_eq!(
            mmio_hart.load(UART_BASE, 1, Access::Load).unwrap() as u8,
            b'K'
        );
    }

    #[test]
    fn privilege_traps_mret_sret_vectored_and_irq_priority() {
        let mret: u32 = (FUNCT12_MRET << 20) | OPCODE_SYSTEM;
        let sret: u32 = (FUNCT12_SRET << 20) | OPCODE_SYSTEM;
        let nop: u32 = 0x0000_0013;

        let mut hart = hart_open_pmp();
        hart.bus.add_ram(0x8000_0000, 0x1000);
        hart.bus
            .write(0x8000_0000, 4, mret as u64, Access::Store)
            .unwrap();
        hart.bus
            .write(0x8000_0004, 4, sret as u64, Access::Store)
            .unwrap();
        hart.bus
            .write(0x8000_0100, 4, nop as u64, Access::Store)
            .unwrap();

        // MRET returning to M-mode preserves MPRV; returning to S-mode clears MPRV.
        hart.csrs.write(MEPC, 0x8000_0004).unwrap();
        hart.csrs
            .write(MSTATUS, MSTATUS_MPRV | (3 << MSTATUS_MPP_SHIFT) | MSTATUS_MPIE)
            .unwrap();
        hart.pc = 0x8000_0000;
        assert_eq!(hart.execute(), Ok(0x8000_0004));
        assert_eq!(hart.csrs.privilege, Privilege::Machine);
        assert_ne!(hart.csrs.regs[MSTATUS as usize] & MSTATUS_MPRV, 0);
        assert_ne!(hart.csrs.regs[MSTATUS as usize] & MSTATUS_MIE, 0);

        // SRET from M-mode succeeds even when TSR=1 and always clears MPRV.
        hart.csrs.write(SEPC, 0x8000_0100).unwrap();
        hart.csrs
            .write(MSTATUS, MSTATUS_MPRV | MSTATUS_TSR | MSTATUS_SPP | MSTATUS_SPIE)
            .unwrap();
        hart.pc = 0x8000_0004;
        assert_eq!(hart.execute(), Ok(0x8000_0100));
        assert_eq!(hart.csrs.privilege, Privilege::Supervisor);
        assert_eq!(hart.csrs.regs[MSTATUS as usize] & MSTATUS_MPRV, 0);
        assert_ne!(hart.csrs.regs[MSTATUS as usize] & MSTATUS_SIE, 0);

        // SRET in S-mode with TSR=1 traps; MRET in S-mode traps; SRET in U-mode traps.
        hart.pc = 0x8000_0004;
        assert_eq!(
            hart.execute(),
            Err(Trap::exception(Exception::IllegalInstr, sret as u64))
        );
        hart.pc = 0x8000_0000;
        assert_eq!(
            hart.execute(),
            Err(Trap::exception(Exception::IllegalInstr, mret as u64))
        );
        hart.csrs.privilege = Privilege::User;
        hart.pc = 0x8000_0004;
        assert_eq!(
            hart.execute(),
            Err(Trap::exception(Exception::IllegalInstr, sret as u64))
        );

        // Vectored mtvec routes synchronous exceptions to base, interrupts to base + 4 * cause.
        hart.csrs.privilege = Privilege::Machine;
        hart.csrs.write(MTVEC, 0x8000_0201).unwrap(); // Vectored
        assert_eq!(
            hart.trap_vector(MTVEC, Trap::exception(Exception::IllegalInstr, 0)),
            0x8000_0200
        );
        assert_eq!(
            hart.trap_vector(MTVEC, Trap::interrupt(Interrupt::MachineTimer)),
            0x8000_0200 + 4 * 7
        );

        // Interrupt priority order: MEI > MSI > MTI > SEI > SSI > STI > LCOFI.
        hart.csrs.write(MIDELEG, 0).unwrap();
        hart.csrs.write(MIE, ALL_INT_MASK).unwrap();
        hart.csrs.write(MSTATUS, MSTATUS_MIE).unwrap();
        hart.csrs.set_hw_mip(MIP_MEIP | MIP_MSIP | MIP_MTIP | MIP_SEIP);
        hart.csrs.write(MIP, MIP_SSIP | MIP_STIP).unwrap();
        assert_eq!(hart.pending_interrupt(), Some(Interrupt::MachineExternal));
        hart.csrs.set_hw_mip(MIP_MSIP | MIP_MTIP | MIP_SEIP);
        assert_eq!(hart.pending_interrupt(), Some(Interrupt::MachineSoftware));
        hart.csrs.set_hw_mip(MIP_MTIP | MIP_SEIP);
        assert_eq!(hart.pending_interrupt(), Some(Interrupt::MachineTimer));
        hart.csrs.set_hw_mip(MIP_SEIP);
        assert_eq!(
            hart.pending_interrupt(),
            Some(Interrupt::SupervisorExternal)
        );
        hart.csrs.set_hw_mip(0);
        assert_eq!(
            hart.pending_interrupt(),
            Some(Interrupt::SupervisorSoftware)
        );
        hart.csrs.write(MIP, MIP_STIP | MIP_LCOFIP).unwrap();
        assert_eq!(hart.pending_interrupt(), Some(Interrupt::SupervisorTimer));
        hart.csrs.write(MIP, MIP_LCOFIP).unwrap();
        assert_eq!(hart.pending_interrupt(), Some(Interrupt::LocalCounterOverflow));
        hart.csrs.write(MIP, MIP_STIP).unwrap();

        // Delegated S-mode interrupt is masked in M-mode, gated by SIE in S-mode, always enabled in U-mode.
        hart.csrs.write(MIDELEG, S_INT_MASK).unwrap();
        assert_eq!(hart.pending_interrupt(), None);
        hart.csrs.privilege = Privilege::Supervisor;
        hart.csrs.regs[MSTATUS as usize] &= !(MSTATUS_MIE | MSTATUS_SIE);
        assert_eq!(hart.pending_interrupt(), None);
        // Undelegated M-mode interrupt preempts S-mode even when MIE=0.
        hart.csrs.set_hw_mip(MIP_MTIP);
        assert_eq!(hart.pending_interrupt(), Some(Interrupt::MachineTimer));
        hart.csrs.set_hw_mip(0);
        hart.csrs.regs[MSTATUS as usize] |= MSTATUS_SIE;
        assert_eq!(hart.pending_interrupt(), Some(Interrupt::SupervisorTimer));
        hart.csrs.privilege = Privilege::User;
        hart.csrs.regs[MSTATUS as usize] &= !MSTATUS_SIE;
        assert_eq!(hart.pending_interrupt(), Some(Interrupt::SupervisorTimer));
    }

    #[test]
    fn illegal_instruction_encodings_and_zimop_zcmop_checks() {
        let exec32 = |insn: u32, rs1_val: u64, init_rd: u64| {
            let mut hart = Hart::new();
            hart.bus.add_ram(0x8000_0000, 0x1000);
            hart.bus
                .write(0x8000_0000, 4, insn as u64, Access::Store)
                .unwrap();
            hart.pc = 0x8000_0000;
            hart.regs.set(1, rs1_val);
            hart.regs.set(3, init_rd);
            let res = hart.execute();
            (res, hart.regs.get(3))
        };
        let exec16 = |insn: u16, init_regs: &[(usize, u64)]| {
            let mut hart = Hart::new();
            hart.bus.add_ram(0x8000_0000, 0x1000);
            hart.bus
                .write(0x8000_0000, 2, insn as u64, Access::Store)
                .unwrap();
            hart.pc = 0x8000_0000;
            for &(r, v) in init_regs {
                hart.regs.set(r, v);
            }
            let res = hart.execute();
            (res, hart)
        };

        // REV8 (0x6b8) and ORC.B (0x287) succeed; wrong rs2 bits trap.
        let rev8 = encode_i(FUNCT12_REV8 as i32, 1, FUNCT3_SRLI_SRAI, 3, OPCODE_OP_IMM);
        let orcb = encode_i(FUNCT12_ORCB as i32, 1, FUNCT3_SRLI_SRAI, 3, OPCODE_OP_IMM);
        let (res, val) = exec32(rev8, 0x0102_0304_0506_0708, 0);
        assert_eq!(res, Ok(0x8000_0004));
        assert_eq!(val, 0x0807_0605_0403_0201);
        let (res, val) = exec32(orcb, 0x0001_0000_8000_00ff, 0);
        assert_eq!(res, Ok(0x8000_0004));
        assert_eq!(val, 0x00ff_0000_ff00_00ff);
        for bad in [
            encode_i(0x6b9, 1, FUNCT3_SRLI_SRAI, 3, OPCODE_OP_IMM), // REV8 wrong rs2
            encode_i(0x698, 1, FUNCT3_SRLI_SRAI, 3, OPCODE_OP_IMM), // RV32 REV8 on RV64
            encode_i(0x280, 1, FUNCT3_SRLI_SRAI, 3, OPCODE_OP_IMM), // ORC.B wrong rs2
        ] {
            let (res, _) = exec32(bad, 1, 0);
            assert_eq!(res, Err(Trap::exception(Exception::IllegalInstr, bad as u64)));
        }

        // SLLIW reserves bit 25 (shamt >= 32), while SLLI.UW permits 6-bit shamt.
        let bad_slliw = encode_i(32, 1, FUNCT3_SLLI, 3, OPCODE_OP_IMM_32);
        let (res, _) = exec32(bad_slliw, 1, 0);
        assert_eq!(
            res,
            Err(Trap::exception(Exception::IllegalInstr, bad_slliw as u64))
        );
        let slli_uw = encode_i(
            ((FUNCT6_SLLIUW << 6) | 33) as i32,
            1,
            FUNCT3_SLLI,
            3,
            OPCODE_OP_IMM_32,
        );
        let (res, val) = exec32(slli_uw, 0xffff_ffff_0000_0003, 0);
        assert_eq!(res, Ok(0x8000_0004));
        assert_eq!(val, 3u64 << 33);

        // Zimop: valid MOP.R.0/31 and MOP.RR.0/7 write 0 to rd; other funct3=100 encodings trap.
        for valid_zimop in [
            0x81c0_41f3u32, // mop.r.0 x3, x0
            0xcdf0_41f3u32, // mop.r.31 x3, x0
            0x8200_41f3u32, // mop.rr.0 x3, x0, x0
            0xce20_c1f3u32, // mop.rr.7 x3, x1, x2
        ] {
            let (res, val) = exec32(valid_zimop, 0x1234, 0xdead_beef);
            assert_eq!(res, Ok(0x8000_0004), "insn={valid_zimop:#010x}");
            assert_eq!(val, 0);
        }
        for bad_zimop in [
            0x0000_41f3u32, // bit 31 = 0
            0x8000_41f3u32, // bits 24:22 != 111 and bit 25 = 0
            0xa1c0_41f3u32, // bit 29 = 1
            0x9200_41f3u32, // bit 28 = 1
        ] {
            let (res, val) = exec32(bad_zimop, 0x1234, 0xdead_beef);
            assert_eq!(
                res,
                Err(Trap::exception(Exception::IllegalInstr, bad_zimop as u64))
            );
            assert_eq!(val, 0xdead_beef);
        }

        // SYSTEM (ECALL/EBREAK/SRET/MRET/WFI) require rs1 == 0 && rd == 0.
        for base in [
            (FUNCT12_ECALL << 20) | OPCODE_SYSTEM,
            (FUNCT12_EBREAK << 20) | OPCODE_SYSTEM,
            (FUNCT12_SRET << 20) | OPCODE_SYSTEM,
            (FUNCT12_MRET << 20) | OPCODE_SYSTEM,
            (FUNCT12_WFI << 20) | OPCODE_SYSTEM,
        ] {
            for bad in [base | (1 << 15), base | (1 << 7)] {
                let (res, _) = exec32(bad, 0, 0);
                assert_eq!(res, Err(Trap::exception(Exception::IllegalInstr, bad as u64)));
            }
        }

        // MISC_MEM allows FENCE (0), FENCE.I (1), and CBO (2) and rejects funct3 = 3..=7.
        assert_eq!(exec32(0x0100_000f, 0, 0).0, Ok(0x8000_0004)); // PAUSE
        assert_eq!(exec32(0x0000_100f, 0, 0).0, Ok(0x8000_0004)); // FENCE.I
        for f3 in 3..=7u32 {
            let bad = (f3 << 12) | OPCODE_MISC_MEM;
            assert_eq!(
                exec32(bad, 0, 0).0,
                Err(Trap::exception(Exception::IllegalInstr, bad as u64))
            );
        }

        // JALR rejects funct3 != 0; valid JALR clears target bit 0 and handles rd == rs1.
        let bad_jalr = encode_i(0, 1, 1, 3, OPCODE_JALR);
        assert_eq!(
            exec32(bad_jalr, 0x8000_0100, 0).0,
            Err(Trap::exception(Exception::IllegalInstr, bad_jalr as u64))
        );
        let jalr_alias = encode_i(3, 1, 0, 1, OPCODE_JALR); // target = (rs1 + 3) & !1
        let mut hart = Hart::new();
        hart.bus.add_ram(0x8000_0000, 0x1000);
        hart.bus
            .write(0x8000_0000, 4, jalr_alias as u64, Access::Store)
            .unwrap();
        hart.pc = 0x8000_0000;
        hart.regs.set(1, 0x8000_0100);
        assert_eq!(hart.execute(), Ok(0x8000_0102));
        assert_eq!(hart.regs.get(1), 0x8000_0004);

        // Compressed illegal encodings & Zcmop:
        // c.lui with nzimm=0 is valid ONLY for odd rd < 16 (Zcmop); rd=0 (0x6001), rd=2,
        // even rd, and rd>=16 all trap.
        for bad_c in [
            0x0000u16, // illegal zero
            0x8002u16, // c.jr x0
            0x6001u16, // c.lui x0, 0 (reserved!)
            0x6101u16, // c.addi16sp 0 (reserved)
            0x6201u16, // c.lui x4, 0 (even rd)
            0x6881u16, // c.lui x17, 0 (rd >= 16)
            0x2001u16, // c.addiw x0, 0 (reserved)
            0x4002u16, // c.lwsp x0, 0 (reserved)
            0x6002u16, // c.ldsp x0, 0 (reserved)
            0x8c40u16, // c.sh with bit 6 = 1 (reserved)
        ] {
            let (res, _) = exec16(bad_c, &[]);
            assert_eq!(
                res,
                Err(Trap::exception(Exception::IllegalInstr, bad_c as u64)),
                "bad_c={bad_c:#06x}"
            );
        }
        // Zcmop c.mop.1..c.mop.15 execute as no-ops without modifying rd.
        for n in (1..16u16).step_by(2) {
            let cmop = 0x6001u16 | (n << 7);
            let (res, hart) = exec16(cmop, &[(n as usize, 0xabcd)]);
            assert_eq!(res, Ok(0x8000_0002));
            assert_eq!(hart.regs.get(n as usize), 0xabcd);
        }
        // C.LUI x0, nzimm!=0 is a HINT (valid no-op).
        assert_eq!(exec16(0x6005u16, &[]).0, Ok(0x8000_0002));
        // C.JALR ra aliases x1 properly (jumps to old ra & !1, writes pc + 2 to ra).
        let c_jalr_ra: u16 = 0x9082; // funct3=100, bit12=1, rd=1, rs2=0, q=10
        let (res, hart) = exec16(c_jalr_ra, &[(1, 0x8000_0203)]);
        assert_eq!(res, Ok(0x8000_0202));
        assert_eq!(hart.regs.get(1), 0x8000_0002);
    }

    #[test]
    fn atomic_lr_sc_and_amo_edge_cases() {
        let mut hart = hart_open_pmp();
        hart.bus.add_ram(0x8000_0000, 5 * PAGE_SIZE);
        let lr_w = encode_r(FUNCT5_LR << 2, 0, 1, FUNCT3_AMO_32, 3, OPCODE_AMO);
        let lr_bad_rs2 = encode_r(FUNCT5_LR << 2, 1, 1, FUNCT3_AMO_32, 3, OPCODE_AMO);
        let sc_w = encode_r(FUNCT5_SC << 2, 2, 1, FUNCT3_AMO_32, 3, OPCODE_AMO);
        let sc_d = encode_r(FUNCT5_SC << 2, 2, 1, FUNCT3_AMO_64, 3, OPCODE_AMO);
        let amoadd_w = encode_r(FUNCT5_AMO_ADD << 2, 2, 1, FUNCT3_AMO_32, 1, OPCODE_AMO); // rd == rs1

        let run_one = |hart: &mut Hart, insn: u32| {
            hart.bus
                .write(0x8000_0000, 4, insn as u64, Access::Store)
                .unwrap();
            hart.pc = 0x8000_0000;
            hart.execute()
        };

        // Misaligned LR raises LoadMisalign; misaligned SC and AMO raise StoreMisalign.
        hart.regs.set(1, 0x8000_0102);
        assert_eq!(
            run_one(&mut hart, lr_w),
            Err(Trap::exception(Exception::LoadMisalign, 0x8000_0102))
        );
        assert_eq!(
            run_one(&mut hart, sc_w),
            Err(Trap::exception(Exception::StoreMisalign, 0x8000_0102))
        );
        assert_eq!(
            run_one(&mut hart, amoadd_w),
            Err(Trap::exception(Exception::StoreMisalign, 0x8000_0102))
        );
        // LR with non-zero rs2 traps with IllegalInstr.
        hart.regs.set(1, 0x8000_0100);
        assert_eq!(
            run_one(&mut hart, lr_bad_rs2),
            Err(Trap::exception(Exception::IllegalInstr, lr_bad_rs2 as u64))
        );

        // LR.W followed by SC.D (size mismatch) fails with rd=1 and clears reservation.
        hart.bus
            .write(0x8000_0100, 4, 0x8000_0005, Access::Store)
            .unwrap();
        assert_eq!(run_one(&mut hart, lr_w), Ok(0x8000_0004));
        assert_eq!(hart.regs.get(3), 0xffff_ffff_8000_0005); // sign-extended
        hart.regs.set(2, 0x1234);
        assert_eq!(run_one(&mut hart, sc_d), Ok(0x8000_0004));
        assert_eq!(hart.regs.get(3), 1);
        assert_eq!(
            hart.bus.read(0x8000_0100, 4, Access::Load).unwrap(),
            0x8000_0005
        );

        // LR.W + matching SC.W succeeds (rd=0), and a second SC.W fails (rd=1).
        assert_eq!(run_one(&mut hart, lr_w), Ok(0x8000_0004));
        assert_eq!(run_one(&mut hart, sc_w), Ok(0x8000_0004));
        assert_eq!(hart.regs.get(3), 0);
        assert_eq!(hart.bus.read(0x8000_0100, 4, Access::Load).unwrap(), 0x1234);
        hart.regs.set(2, 0x9999);
        assert_eq!(run_one(&mut hart, sc_w), Ok(0x8000_0004));
        assert_eq!(hart.regs.get(3), 1);
        assert_eq!(hart.bus.read(0x8000_0100, 4, Access::Load).unwrap(), 0x1234);

        // AMO with rd == rs1 returns old sign-extended value and writes sum to memory.
        hart.bus
            .write(0x8000_0100, 4, 0xffff_fffe, Access::Store)
            .unwrap();
        hart.regs.set(1, 0x8000_0100);
        hart.regs.set(2, 5);
        assert_eq!(run_one(&mut hart, amoadd_w), Ok(0x8000_0004));
        assert_eq!(hart.regs.get(1), 0xffff_ffff_ffff_fffe);
        assert_eq!(hart.bus.read(0x8000_0100, 4, Access::Load).unwrap(), 3);

        // AMO on unmapped address reports StoreAccess (not LoadAccess).
        hart.regs.set(1, 0x9000_0000);
        assert_eq!(
            run_one(&mut hart, amoadd_w),
            Err(Trap::exception(Exception::StoreAccess, 0x9000_0000))
        );

        // AMO on a read-only Sv39 page reports StorePage (not LoadPage).
        let (root_pt, l1_pt, l0_pt, code_page, ro_page) = (
            0x8000_1000u64,
            0x8000_2000u64,
            0x8000_3000u64,
            0x8000_0000u64,
            0x8000_4000u64,
        );
        hart.bus
            .write(root_pt, 8, make_sv39_pte(l1_pt, PTE_V), Access::Store)
            .unwrap();
        hart.bus
            .write(l1_pt, 8, make_sv39_pte(l0_pt, PTE_V), Access::Store)
            .unwrap();
        hart.bus
            .write(
                l0_pt + 8,
                8,
                make_sv39_pte(code_page, PTE_V | PTE_R | PTE_X | PTE_A),
                Access::Store,
            )
            .unwrap();
        hart.bus
            .write(
                l0_pt + 16,
                8,
                make_sv39_pte(ro_page, PTE_V | PTE_R | PTE_A),
                Access::Store,
            )
            .unwrap();
        hart.csrs.regs[SATP as usize] = (SATP_MODE_SV39 << SATP_MODE_SHIFT) | (root_pt >> 12);
        hart.csrs.privilege = Privilege::Supervisor;
        hart.regs.set(1, 0x2000);
        hart.pc = 0x1000;
        assert_eq!(
            hart.execute(),
            Err(Trap::exception(Exception::StorePage, 0x2000))
        );
    }

    #[test]
    fn bitmanip_zicond_muldiv64_wfi_and_counter_edge_cases() {
        let exec = |insn: u32, r1: u64, r2: u64| {
            let mut hart = Hart::new();
            hart.bus.add_ram(0x8000_0000, 0x1000);
            hart.bus
                .write(0x8000_0000, 4, insn as u64, Access::Store)
                .unwrap();
            hart.pc = 0x8000_0000;
            hart.regs.set(1, r1);
            hart.regs.set(2, r2);
            let res = hart.execute();
            (res, hart.regs.get(3))
        };

        // 64-bit M extension division/remainder & multiply-high edge cases.
        let div = encode_r(FUNCT7_MULDIV, 2, 1, FUNCT3_DIV, 3, OPCODE_OP);
        let divu = encode_r(FUNCT7_MULDIV, 2, 1, FUNCT3_DIVU, 3, OPCODE_OP);
        let rem = encode_r(FUNCT7_MULDIV, 2, 1, FUNCT3_REM, 3, OPCODE_OP);
        let remu = encode_r(FUNCT7_MULDIV, 2, 1, FUNCT3_REMU, 3, OPCODE_OP);
        let mulh = encode_r(FUNCT7_MULDIV, 2, 1, FUNCT3_MULH, 3, OPCODE_OP);
        let mulhsu = encode_r(FUNCT7_MULDIV, 2, 1, FUNCT3_MULHSU, 3, OPCODE_OP);
        let mulhu = encode_r(FUNCT7_MULDIV, 2, 1, FUNCT3_MULHU, 3, OPCODE_OP);

        assert_eq!(exec(div, 42, 0).1, u64::MAX);
        assert_eq!(exec(divu, 42, 0).1, u64::MAX);
        assert_eq!(exec(rem, 42, 0).1, 42);
        assert_eq!(exec(remu, 42, 0).1, 42);
        assert_eq!(exec(div, i64::MIN as u64, u64::MAX).1, i64::MIN as u64);
        assert_eq!(exec(rem, i64::MIN as u64, u64::MAX).1, 0);
        // (-1) * (-1) = +1 -> high 64 bits = 0; (-1) * (u64::MAX) = -(2^64-1) -> high = -1; u64::MAX^2 -> high = u64::MAX - 1
        assert_eq!(exec(mulh, u64::MAX, u64::MAX).1, 0);
        assert_eq!(exec(mulhsu, u64::MAX, u64::MAX).1, u64::MAX);
        assert_eq!(exec(mulhu, u64::MAX, u64::MAX).1, u64::MAX - 1);

        // Zicond: czero.eqz and czero.nez.
        let czero_eqz = encode_r(FUNCT7_ZICOND, 2, 1, FUNCT3_CZERO_EQZ, 3, OPCODE_OP);
        let czero_nez = encode_r(FUNCT7_ZICOND, 2, 1, FUNCT3_CZERO_NEZ, 3, OPCODE_OP);
        assert_eq!(exec(czero_eqz, 0xabcd, 0).1, 0);
        assert_eq!(exec(czero_eqz, 0xabcd, 1).1, 0xabcd);
        assert_eq!(exec(czero_nez, 0xabcd, 0).1, 0xabcd);
        assert_eq!(exec(czero_nez, 0xabcd, 1).1, 0);

        // Zbb: clz/ctz/cpop edge cases, word variants ignore upper 32 bits, zext.h checks rs2==0.
        let clz = encode_r(FUNCT7_CLZ, FUNCT5_CLZ, 1, FUNCT3_SLLI, 3, OPCODE_OP_IMM);
        let ctz = encode_r(FUNCT7_CLZ, FUNCT5_CTZ, 1, FUNCT3_SLLI, 3, OPCODE_OP_IMM);
        let cpop = encode_r(FUNCT7_CLZ, FUNCT5_CPOP, 1, FUNCT3_SLLI, 3, OPCODE_OP_IMM);
        let clzw = encode_r(FUNCT7_CLZ, FUNCT5_CLZ, 1, FUNCT3_SLLI, 3, OPCODE_OP_IMM_32);
        let zexth_bad = encode_r(FUNCT7_ADDUW, 1, 1, FUNCT3_ZEXTH, 3, OPCODE_OP_32);
        assert_eq!(exec(clz, 0, 0).1, 64);
        assert_eq!(exec(ctz, 0, 0).1, 64);
        assert_eq!(exec(cpop, u64::MAX, 0).1, 64);
        assert_eq!(exec(clzw, 0xffff_ffff_0000_0000, 0).1, 32);
        assert_eq!(
            exec(zexth_bad, 0x1234, 0).0,
            Err(Trap::exception(Exception::IllegalInstr, zexth_bad as u64))
        );

        // Writing minstret via CSRRW leaves the written value intact without +1,
        // and mcountinhibit stops mcycle/minstret while time still advances.
        let csrw_minstret = ((MINSTRET as u32) << 20) | (1 << 15) | (FUNCT3_CSRRW << 12) | OPCODE_SYSTEM;
        let nop: u32 = 0x0000_0013;
        let wfi: u32 = (FUNCT12_WFI << 20) | OPCODE_SYSTEM;
        let mut hart = hart_open_pmp();
        hart.bus.add_ram(0x8000_0000, 0x1000);
        hart.bus
            .write(0x8000_0000, 4, csrw_minstret as u64, Access::Store)
            .unwrap();
        hart.bus
            .write(0x8000_0004, 4, nop as u64, Access::Store)
            .unwrap();
        hart.bus
            .write(0x8000_0008, 4, wfi as u64, Access::Store)
            .unwrap();
        hart.pc = 0x8000_0000;
        hart.regs.set(1, 100);
        hart.step();
        assert_eq!(hart.csrs.read(MINSTRET).unwrap(), 100);

        hart.csrs.write(MCOUNTINHIBIT, 0b101).unwrap(); // inhibit CY and IR
        let cy_before = hart.csrs.read(MCYCLE).unwrap();
        let time_before = hart.csrs.read(TIME).unwrap();
        hart.step(); // executes nop
        assert_eq!(hart.csrs.read(MCYCLE).unwrap(), cy_before);
        assert_eq!(hart.csrs.read(MINSTRET).unwrap(), 100);
        assert_eq!(hart.csrs.read(TIME).unwrap(), time_before + 1);

        // WFI in S-mode with TW=1 completes immediately when an interrupt is already pending
        // in mip & mie (even with MIE=0 and SIE=0).
        hart.csrs.privilege = Privilege::Supervisor;
        hart.csrs.regs[MSTATUS as usize] = MSTATUS_RESET | MSTATUS_TW;
        hart.csrs.regs[MIE as usize] = MIP_SSIP;
        hart.csrs.regs[MIP as usize] = MIP_SSIP;
        assert_eq!(hart.execute(), Ok(0x8000_000c));

        // WFI with no pending interrupt in M-mode does not deadlock: retires after WFI_MAX_WAIT.
        hart.csrs.privilege = Privilege::Machine;
        hart.csrs.regs[MIE as usize] = 0;
        hart.csrs.regs[MIP as usize] = 0;
        hart.csrs.write(MCOUNTINHIBIT, 0).unwrap();
        let ir_before = hart.csrs.read(MINSTRET).unwrap();
        hart.pc = 0x8000_0008;
        for _ in 0..=WFI_MAX_WAIT + 1 {
            hart.step();
        }
        assert_eq!(hart.pc, 0x8000_000c);
        assert_eq!(hart.csrs.read(MINSTRET).unwrap(), ir_before + 1);
    }

    fn encode_cbo(funct12: u32, rs1: u32, rd: u32) -> u32 {
        (funct12 << 20) | (rs1 << 15) | (FUNCT3_CBO << 12) | (rd << 7) | OPCODE_MISC_MEM
    }

    #[test]
    fn zicbom_zicboz_encoding_and_xenvcfg_privilege_gating() {
        let cbo_inval = encode_cbo(FUNCT12_CBO_INVAL, 1, 0);
        let cbo_clean = encode_cbo(FUNCT12_CBO_CLEAN, 1, 0);
        let cbo_flush = encode_cbo(FUNCT12_CBO_FLUSH, 1, 0);
        let cbo_zero = encode_cbo(FUNCT12_CBO_ZERO, 1, 0);

        let exec_cbo = |priv_mode: Privilege, menvcfg: u64, senvcfg: u64, insn: u32, addr: u64| {
            let mut hart = hart_open_pmp();
            hart.bus.add_ram(0x8000_0000, 0x1000);
            hart.bus
                .write(0x8000_0000, 4, insn as u64, Access::Store)
                .unwrap();
            hart.pc = 0x8000_0000;
            hart.regs.set(1, addr);
            hart.csrs.write(MENVCFG, menvcfg).unwrap();
            hart.csrs.write(SENVCFG, senvcfg).unwrap();
            hart.csrs.privilege = priv_mode;
            hart.execute()
        };

        // Non-zero rd or reserved funct12 always traps with IllegalInstr.
        for bad in [
            encode_cbo(FUNCT12_CBO_INVAL, 1, 1),
            encode_cbo(FUNCT12_CBO_ZERO, 1, 2),
            encode_cbo(0x003, 1, 0),
            encode_cbo(0x005, 1, 0),
        ] {
            assert_eq!(
                exec_cbo(Privilege::Machine, ENVCFG_WRITE_MASK, ENVCFG_WRITE_MASK, bad, 0x8000_0100),
                Err(Trap::exception(Exception::IllegalInstr, bad as u64))
            );
        }

        // M-mode allows all CBO ops even with menvcfg=0 and senvcfg=0.
        for insn in [cbo_inval, cbo_clean, cbo_flush, cbo_zero] {
            assert_eq!(
                exec_cbo(Privilege::Machine, 0, 0, insn, 0x8000_0100),
                Ok(0x8000_0004)
            );
        }

        // S-mode gates on menvcfg (ignoring senvcfg) and traps IllegalInstr before
        // checking an unmapped address.
        for insn in [cbo_inval, cbo_clean, cbo_flush, cbo_zero] {
            assert_eq!(
                exec_cbo(Privilege::Supervisor, 0, ENVCFG_WRITE_MASK, insn, 0x9000_0000),
                Err(Trap::exception(Exception::IllegalInstr, insn as u64))
            );
        }
        // CBIE=0b01 (flush) and CBIE=0b11 (inval) both permit cbo.inval in S-mode.
        for cbie in [0b01u64, 0b11] {
            assert_eq!(
                exec_cbo(
                    Privilege::Supervisor,
                    cbie << ENVCFG_CBIE_SHIFT,
                    0,
                    cbo_inval,
                    0x8000_0100
                ),
                Ok(0x8000_0004)
            );
        }
        assert_eq!(
            exec_cbo(Privilege::Supervisor, ENVCFG_CBCFE, 0, cbo_clean, 0x8000_0100),
            Ok(0x8000_0004)
        );
        assert_eq!(
            exec_cbo(Privilege::Supervisor, ENVCFG_CBCFE, 0, cbo_flush, 0x8000_0100),
            Ok(0x8000_0004)
        );
        assert_eq!(
            exec_cbo(Privilege::Supervisor, ENVCFG_CBZE, 0, cbo_zero, 0x8000_0100),
            Ok(0x8000_0004)
        );

        // U-mode requires BOTH menvcfg and senvcfg bits enabled.
        for (insn, bit) in [
            (cbo_inval, 0b01u64 << ENVCFG_CBIE_SHIFT),
            (cbo_inval, 0b11u64 << ENVCFG_CBIE_SHIFT),
            (cbo_clean, ENVCFG_CBCFE),
            (cbo_flush, ENVCFG_CBCFE),
            (cbo_zero, ENVCFG_CBZE),
        ] {
            assert_eq!(
                exec_cbo(Privilege::User, bit, 0, insn, 0x8000_0100),
                Err(Trap::exception(Exception::IllegalInstr, insn as u64))
            );
            assert_eq!(
                exec_cbo(Privilege::User, 0, bit, insn, 0x8000_0100),
                Err(Trap::exception(Exception::IllegalInstr, insn as u64))
            );
            assert_eq!(
                exec_cbo(Privilege::User, bit, bit, insn, 0x8000_0100),
                Ok(0x8000_0004)
            );
        }
        // Mixed CBIE values (menvcfg=0b11, senvcfg=0b01) still enable cbo.inval in U-mode.
        assert_eq!(
            exec_cbo(
                Privilege::User,
                0b11 << ENVCFG_CBIE_SHIFT,
                0b01 << ENVCFG_CBIE_SHIFT,
                cbo_inval,
                0x8000_0100
            ),
            Ok(0x8000_0004)
        );
    }

    #[test]
    fn zicboz_zeroes_aligned_block_and_rejects_mmio_or_unmapped() {
        let mut hart = Hart::new();
        hart.bus.insert_ram(0x8000_0000, vec![0x5a; 0x1000]);
        hart.bus
            .attach(0x1000_0000, 0x1000, Box::new(crate::Uart16550::new()));

        let cbo_zero = encode_cbo(FUNCT12_CBO_ZERO, 1, 0);
        let cbo_clean = encode_cbo(FUNCT12_CBO_CLEAN, 1, 0);
        let cbo_flush = encode_cbo(FUNCT12_CBO_FLUSH, 1, 0);
        let cbo_inval = encode_cbo(FUNCT12_CBO_INVAL, 1, 0);
        hart.bus
            .write(0x8000_0000, 4, cbo_zero as u64, Access::Store)
            .unwrap();
        hart.bus
            .write(0x8000_0004, 4, cbo_clean as u64, Access::Store)
            .unwrap();
        hart.bus
            .write(0x8000_0008, 4, cbo_flush as u64, Access::Store)
            .unwrap();
        hart.bus
            .write(0x8000_000c, 4, cbo_inval as u64, Access::Store)
            .unwrap();

        // Unaligned effective address inside block [0x8000_0140, 0x8000_0180) zeroes
        // the entire 64-byte block without touching adjacent bytes.
        hart.pc = 0x8000_0000;
        hart.regs.set(1, 0x8000_0167);
        assert_eq!(hart.execute(), Ok(0x8000_0004));
        assert_eq!(hart.bus.read(0x8000_013f, 1, Access::Load).unwrap(), 0x5a);
        for addr in 0x8000_0140..0x8000_0180 {
            assert_eq!(hart.bus.read(addr, 1, Access::Load).unwrap(), 0);
        }
        assert_eq!(hart.bus.read(0x8000_0180, 1, Access::Load).unwrap(), 0x5a);

        // cbo.zero on MMIO or unmapped memory raises StoreAccess with raw rs1 in tval.
        hart.pc = 0x8000_0000;
        hart.regs.set(1, 0x1000_0013);
        assert_eq!(
            hart.execute(),
            Err(Trap::exception(Exception::StoreAccess, 0x1000_0013))
        );
        hart.regs.set(1, 0x9000_0025);
        assert_eq!(
            hart.execute(),
            Err(Trap::exception(Exception::StoreAccess, 0x9000_0025))
        );

        // Zicbom ops succeed on mapped MMIO without faulting, and raise StoreAccess
        // with raw rs1 on unmapped addresses.
        for pc in [0x8000_0004, 0x8000_0008, 0x8000_000c] {
            hart.pc = pc;
            hart.regs.set(1, 0x1000_0013);
            assert_eq!(hart.execute(), Ok(pc + 4));

            hart.regs.set(1, 0x9000_0025);
            assert_eq!(
                hart.execute(),
                Err(Trap::exception(Exception::StoreAccess, 0x9000_0025))
            );
        }
    }

    #[test]
    fn zicbom_zicboz_sv39_permissions_ad_bits_mxr_sum_and_mprv() {
        let mut hart = hart_open_pmp();
        let code_pa = 0x8000_0000u64;
        let pt_pa = 0x8000_1000u64;
        let data_pa = 0x8000_2000u64;
        hart.bus.add_ram(code_pa, PAGE_SIZE);
        hart.bus.add_ram(pt_pa, PAGE_SIZE);
        hart.bus.insert_ram(data_pa, vec![0xcc; PAGE_SIZE as usize]);

        let cbo_inval = encode_cbo(FUNCT12_CBO_INVAL, 1, 0);
        let cbo_clean = encode_cbo(FUNCT12_CBO_CLEAN, 1, 0);
        let cbo_flush = encode_cbo(FUNCT12_CBO_FLUSH, 1, 0);
        let cbo_zero = encode_cbo(FUNCT12_CBO_ZERO, 1, 0);
        for (i, insn) in [cbo_inval, cbo_clean, cbo_flush, cbo_zero]
            .into_iter()
            .enumerate()
        {
            hart.bus
                .write(code_pa + (i as u64) * 4, 4, insn as u64, Access::Store)
                .unwrap();
        }

        // Single-level Sv39 gigapage mapping at VPN[2] = 2 (VA 0x8000_0000..0xc000_0000)
        // for code fetch, plus a second gigapage slot at VPN[2] = 0 (VA 0x0..0x4000_0000)
        // that we rewrite for each permission test case.
        let code_pte = ((0x8000_0000u64 >> PAGE_SHIFT) << PTE_PPN_SHIFT)
            | PTE_V
            | PTE_R
            | PTE_W
            | PTE_X
            | PTE_A
            | PTE_D;
        hart.bus
            .write(pt_pa + 2 * PTE_SIZE, 8, code_pte, Access::Store)
            .unwrap();
        hart.csrs
            .write(SATP, (SATP_MODE_SV39 << SATP_MODE_SHIFT) | (pt_pa >> PAGE_SHIFT))
            .unwrap();
        hart.csrs.write(MENVCFG, ENVCFG_WRITE_MASK).unwrap();
        hart.csrs.write(SENVCFG, ENVCFG_WRITE_MASK).unwrap();
        hart.csrs.privilege = Privilege::Supervisor;

        // VA inside VPN[2]=0 mapping to data_pa (0x8000_2000 -> offset 0x2000 from 0x8000_0000).
        let target_va = 0x2019u64;
        let set_data_pte = |hart: &mut Hart, flags: u64| {
            let pte = ((0x8000_0000u64 >> PAGE_SHIFT) << PTE_PPN_SHIFT) | PTE_V | flags;
            hart.bus.write(pt_pa, 8, pte, Access::Store).unwrap();
            hart.tlb.flush_all();
        };

        // 1. Read-only (R=1, W=0, A=1, D=0): Zicbom succeeds, cbo.zero raises StorePage.
        set_data_pte(&mut hart, PTE_R | PTE_A);
        hart.regs.set(1, target_va);
        for pc in [code_pa, code_pa + 4, code_pa + 8] {
            hart.pc = pc;
            assert_eq!(hart.execute(), Ok(pc + 4));
        }
        hart.pc = code_pa + 12;
        assert_eq!(
            hart.execute(),
            Err(Trap::exception(Exception::StorePage, target_va))
        );

        // 2. Writable clean (R=1, W=1, A=1, D=0): Zicbom succeeds without needing D=1,
        //    while cbo.zero raises StorePage under Svade.
        set_data_pte(&mut hart, PTE_R | PTE_W | PTE_A);
        hart.pc = code_pa;
        assert_eq!(hart.execute(), Ok(code_pa + 4));
        hart.pc = code_pa + 12;
        assert_eq!(
            hart.execute(),
            Err(Trap::exception(Exception::StorePage, target_va))
        );

        // 3. Unaccessed (R=1, W=1, A=0, D=1): both Zicbom and cbo.zero raise StorePage.
        set_data_pte(&mut hart, PTE_R | PTE_W | PTE_D);
        hart.pc = code_pa + 4;
        assert_eq!(
            hart.execute(),
            Err(Trap::exception(Exception::StorePage, target_va))
        );
        hart.pc = code_pa + 12;
        assert_eq!(
            hart.execute(),
            Err(Trap::exception(Exception::StorePage, target_va))
        );

        // 4. Execute-only (R=0, W=0, X=1, A=1): Zicbom faults when MXR=0, succeeds when MXR=1;
        //    cbo.zero still faults when MXR=1.
        set_data_pte(&mut hart, PTE_X | PTE_A | PTE_D);
        hart.pc = code_pa + 8;
        assert_eq!(
            hart.execute(),
            Err(Trap::exception(Exception::StorePage, target_va))
        );
        hart.csrs.regs[MSTATUS as usize] |= MSTATUS_MXR;
        assert_eq!(hart.execute(), Ok(code_pa + 12));
        hart.pc = code_pa + 12;
        assert_eq!(
            hart.execute(),
            Err(Trap::exception(Exception::StorePage, target_va))
        );
        hart.csrs.regs[MSTATUS as usize] &= !MSTATUS_MXR;

        // 5. User page in S-mode: faults when SUM=0, succeeds when SUM=1 (and zeroes data_pa).
        set_data_pte(&mut hart, PTE_R | PTE_W | PTE_U | PTE_A | PTE_D);
        hart.pc = code_pa;
        assert_eq!(
            hart.execute(),
            Err(Trap::exception(Exception::StorePage, target_va))
        );
        hart.pc = code_pa + 12;
        assert_eq!(
            hart.execute(),
            Err(Trap::exception(Exception::StorePage, target_va))
        );
        hart.csrs.regs[MSTATUS as usize] |= MSTATUS_SUM;
        hart.pc = code_pa;
        assert_eq!(hart.execute(), Ok(code_pa + 4));
        hart.pc = code_pa + 12;
        assert_eq!(hart.execute(), Ok(code_pa + 16));
        for addr in data_pa..data_pa + CACHE_BLOCK_SIZE {
            assert_eq!(hart.bus.read(addr, 1, Access::Load).unwrap(), 0);
        }
        assert_eq!(
            hart.bus
                .read(data_pa + CACHE_BLOCK_SIZE, 1, Access::Load)
                .unwrap(),
            0xcc
        );
        hart.csrs.regs[MSTATUS as usize] &= !MSTATUS_SUM;

        // 6. Non-canonical VA raises StorePage with raw rs1 in tval.
        let non_canonical = 0x0000_0040_0000_2019u64;
        hart.regs.set(1, non_canonical);
        hart.pc = code_pa;
        assert_eq!(
            hart.execute(),
            Err(Trap::exception(Exception::StorePage, non_canonical))
        );
        hart.pc = code_pa + 12;
        assert_eq!(
            hart.execute(),
            Err(Trap::exception(Exception::StorePage, non_canonical))
        );

        // 7. Hardware A/D update: Zicbom sets A without setting D; cbo.zero sets both A and D.
        hart.hw_ad_update = true;
        hart.regs.set(1, target_va);
        set_data_pte(&mut hart, PTE_R | PTE_W);
        hart.pc = code_pa + 4;
        assert_eq!(hart.execute(), Ok(code_pa + 8));
        let pte_after_bom = hart.bus.read(pt_pa, 8, Access::Load).unwrap();
        assert_ne!(pte_after_bom & PTE_A, 0);
        assert_eq!(pte_after_bom & PTE_D, 0);

        hart.pc = code_pa + 12;
        assert_eq!(hart.execute(), Ok(code_pa + 16));
        let pte_after_boz = hart.bus.read(pt_pa, 8, Access::Load).unwrap();
        assert_ne!(pte_after_boz & PTE_A, 0);
        assert_ne!(pte_after_boz & PTE_D, 0);
        hart.hw_ad_update = false;

        // 8. M-mode with MPRV=1, MPP=User and menvcfg=0: legality uses current M-mode
        //    (no IllegalInstr), while translation uses MPP=User (faults on non-U page).
        hart.csrs.privilege = Privilege::Machine;
        hart.csrs.write(MENVCFG, 0).unwrap();
        hart.csrs.regs[MSTATUS as usize] = MSTATUS_RESET | MSTATUS_MPRV; // MPP=0 (User)
        set_data_pte(&mut hart, PTE_R | PTE_W | PTE_A | PTE_D); // U=0
        hart.pc = code_pa + 12;
        assert_eq!(
            hart.execute(),
            Err(Trap::exception(Exception::StorePage, target_va))
        );

        // 9. Fault reading a PTE during Zicbom walk raises StoreAccess (not LoadAccess).
        //    Execute from M-mode with MPRV=1, MPP=Supervisor so instruction fetch bypasses broken SATP.
        hart.csrs.privilege = Privilege::Machine;
        hart.csrs.write(MENVCFG, ENVCFG_WRITE_MASK).unwrap();
        hart.csrs.regs[SATP as usize] =
            (SATP_MODE_SV39 << SATP_MODE_SHIFT) | (0x9000_0000u64 >> PAGE_SHIFT);
        hart.tlb.flush_all();
        hart.csrs.regs[MSTATUS as usize] =
            MSTATUS_RESET | MSTATUS_MPRV | (1 << MSTATUS_MPP_SHIFT);
        hart.pc = code_pa;
        assert_eq!(
            hart.execute(),
            Err(Trap::exception(Exception::StoreAccess, target_va))
        );
    }

    #[test]
    fn zic64b_cbo_zero_targets_naturally_aligned_64_byte_blocks() {
        assert_eq!(CACHE_BLOCK_SIZE, 64);

        let mut hart = Hart::new();
        hart.bus.add_ram(0x8000_0000, 0x1000);
        let cbo_zero = encode_cbo(FUNCT12_CBO_ZERO, 1, 0);
        hart.bus
            .write(0x8000_0000, 4, cbo_zero as u64, Access::Store)
            .unwrap();

        let base = 0x8000_0200u64;
        for offset in 0..128u64 {
            for i in 0..128u64 {
                hart.bus.write(base + i, 1, 0xff, Access::Store).unwrap();
            }
            hart.regs.set(1, base + offset);
            hart.pc = 0x8000_0000;
            assert_eq!(hart.execute(), Ok(0x8000_0004));

            let zero_lo = if offset < 64 { 0 } else { 64 };
            let zero_hi = zero_lo + 64;
            for i in 0..128u64 {
                let expected = if (zero_lo..zero_hi).contains(&i) {
                    0x00
                } else {
                    0xff
                };
                assert_eq!(
                    hart.bus.read(base + i, 1, Access::Load).unwrap(),
                    expected,
                    "offset={offset}, byte={i}"
                );
            }
        }
    }

    #[test]
    fn zkt_data_independent_cycle_latency() {
        // Representative Zkt instructions across RV64I, M, B (Zba/Zbb/Zbs), Zicond, and C (Zca/Zcb).
        let add = encode_r(FUNCT7_OP, 2, 1, FUNCT3_ADD, 3, OPCODE_OP);
        let sll = encode_r(FUNCT7_OP, 2, 1, FUNCT3_SLL, 3, OPCODE_OP);
        let mul = encode_r(FUNCT7_MULDIV, 2, 1, FUNCT3_MUL, 3, OPCODE_OP);
        let mulh = encode_r(FUNCT7_MULDIV, 2, 1, FUNCT3_MULH, 3, OPCODE_OP);
        let sh1add = encode_r(FUNCT7_SHADD, 2, 1, FUNCT3_SH1ADD, 3, OPCODE_OP);
        let andn = encode_r(FUNCT7_OP_ALT, 2, 1, FUNCT3_ANDN, 3, OPCODE_OP);
        let rol = encode_r(FUNCT7_ROTATE, 2, 1, FUNCT3_ROL, 3, OPCODE_OP);
        let rev8 = (FUNCT12_REV8 << 20)
            | (1 << 15)
            | (FUNCT3_SRLI_SRAI << 12)
            | (3 << 7)
            | OPCODE_OP_IMM;
        let bset = encode_r(FUNCT7_BSET, 2, 1, FUNCT3_BSET, 3, OPCODE_OP);
        let czero_eqz = encode_r(FUNCT7_ZICOND, 2, 1, FUNCT3_CZERO_EQZ, 3, OPCODE_OP);
        let c_add = 0x908au32; // c.add x1, x2
        let c_mul = 0x9c45u32; // c.mul x8, x9

        let samples: &[(u64, u64)] = &[
            (0, 0),
            (1, 0),
            (0, 1),
            (u64::MAX, u64::MAX),
            (0x8000_0000_0000_0000, 0x7fff_ffff_ffff_ffff),
            (0x5555_5555_5555_5555, 0xaaaa_aaaa_aaaa_aaaa),
        ];

        for &(insn, is_compressed) in &[
            (add, false),
            (sll, false),
            (mul, false),
            (mulh, false),
            (sh1add, false),
            (andn, false),
            (rol, false),
            (rev8, false),
            (bset, false),
            (czero_eqz, false),
            (c_add, true),
            (c_mul, true),
        ] {
            for &(a, b) in samples {
                let mut hart = Hart::new();
                hart.bus.add_ram(0x8000_0000, 0x1000);
                let width = if is_compressed { 2 } else { 4 };
                hart.bus
                    .write(0x8000_0000, width, insn as u64, Access::Store)
                    .unwrap();
                hart.regs.set(1, a);
                hart.regs.set(2, b);
                hart.regs.set(8, a);
                hart.regs.set(9, b);
                hart.pc = 0x8000_0000;
                let cy_before = hart.csrs.read(MCYCLE).unwrap();
                hart.step();
                assert!(!hart.trapped, "insn=0x{insn:x} unexpectedly trapped");
                assert_eq!(
                    hart.csrs.read(MCYCLE).unwrap() - cy_before,
                    1,
                    "insn=0x{insn:x} had data-dependent cycle count for ({a:#x}, {b:#x})"
                );
            }
        }
    }

    #[test]
    fn sscofpmf_delegated_overflow_vectors_to_supervisor() {
        let mut hart = hart_open_pmp();
        hart.bus.add_ram(0, 0x1000);
        hart.pc = 0;
        hart.store(0, 4, 0x13).unwrap(); // nop
        hart.csrs.write(STVEC, 0x101).unwrap();
        hart.csrs.write(MIDELEG, MIP_LCOFIP).unwrap();
        hart.csrs.write(SIE, MIP_LCOFIP).unwrap();
        hart.csrs.write(MCOUNTEREN, 1 << 31).unwrap();
        hart.csrs.write(MHPMEVENT31, HPM_INSTRET).unwrap();
        hart.csrs.write(MHPMCOUNTER31, u64::MAX).unwrap();
        hart.csrs.privilege = Privilege::User;
        hart.step();
        assert_eq!(hart.pc, 4);
        hart.step();
        assert_eq!(hart.csrs.privilege, Privilege::Supervisor);
        assert_eq!(hart.pc, 0x100 + 4 * 13);
        assert_eq!(hart.csrs.read(SCAUSE), Ok((1 << 63) | 13));
        assert_eq!(hart.csrs.read(SEPC), Ok(4));
        assert_eq!(hart.csrs.read(HPMCOUNTER31), Ok(0));
        assert_eq!(hart.csrs.bitclear(SIP, MIP_LCOFIP), Ok(MIP_LCOFIP));
        assert_eq!(hart.csrs.read(SIP), Ok(0));
        assert_eq!(hart.csrs.read(SCOUNTOVF), Ok(1 << 31));
    }

    #[test]
    fn sscofpmf_counts_in_the_mode_that_started_the_step() {
        let mut hart = Hart::new();
        hart.bus.add_ram(0, 0x1000);
        hart.pc = 0;
        let mret = (FUNCT12_MRET << 20) | OPCODE_SYSTEM;
        hart.store(0, 4, mret as u64).unwrap();
        hart.csrs.write(MEPC, 4).unwrap();
        hart.csrs.write(MSTATUS, 0).unwrap();
        hart.csrs
            .write(MHPMEVENT3, HPM_CYCLES | MHPMEVENT_MINH)
            .unwrap();
        hart.csrs
            .write(MHPMEVENT31, HPM_INSTRET | MHPMEVENT_UINH)
            .unwrap();
        hart.step(); // MRET retires in M-mode.
        assert_eq!(hart.csrs.privilege, Privilege::User);
        assert_eq!(hart.csrs.regs[MHPMCOUNTER3 as usize], 0);
        hart.step(); // The illegal instruction in U-mode consumes a cycle.
        assert_eq!(hart.csrs.privilege, Privilege::Machine);
        assert_eq!(hart.csrs.read(MHPMCOUNTER3), Ok(1));
        assert_eq!(hart.csrs.read(MHPMCOUNTER31), Ok(1));
    }

    #[test]
    fn sscofpmf_counter_write_cannot_generate_overflow() {
        let mut hart = Hart::new();
        hart.bus.add_ram(0, 0x1000);
        hart.pc = 0;
        let csrw = ((MHPMCOUNTER3 as u32) << 20) | (1 << 15) | (FUNCT3_CSRRW << 12) | OPCODE_SYSTEM;
        hart.store(0, 4, csrw as u64).unwrap();
        hart.store(4, 4, 0x13).unwrap();
        hart.regs.set(1, u64::MAX);
        hart.csrs.write(MHPMEVENT3, HPM_INSTRET).unwrap();
        hart.csrs.write(MIE, MIP_LCOFIP).unwrap();
        hart.csrs.write(MSTATUS, MSTATUS_MIE).unwrap();
        hart.step();
        assert_eq!(hart.csrs.read(MHPMCOUNTER3), Ok(u64::MAX));
        assert_eq!(hart.csrs.read(MIP), Ok(0));
        hart.step();
        assert_eq!(hart.csrs.read(MHPMCOUNTER3), Ok(0));
        hart.step();
        assert_eq!(hart.csrs.read(MCAUSE), Ok((1 << 63) | 13));
        assert_eq!(hart.csrs.read(MEPC), Ok(8));
    }

    #[test]
    fn sstc_timer_interrupt_delegation_gating_and_wfi() {
        use crate::clint::Clint;
        use crate::platform::{CLINT_BASE, CLINT_SIZE};

        let csr_insn = |csr: u16, rs1: u32, funct3: u32, rd: u32| -> u32 {
            ((csr as u32) << 20) | (rs1 << 15) | (funct3 << 12) | (rd << 7) | OPCODE_SYSTEM
        };

        let csrr_stimecmp = csr_insn(STIMECMP, 0, FUNCT3_CSRRS, 5);
        let csrw_stimecmp = csr_insn(STIMECMP, 6, FUNCT3_CSRRW, 0);
        let wfi: u32 = (FUNCT12_WFI << 20) | OPCODE_SYSTEM;
        let nop: u32 = 0x0000_0013;

        let mut hart = hart_open_pmp();
        hart.bus.add_ram(0x8000_0000, 0x1000);
        hart.bus
            .attach(CLINT_BASE, CLINT_SIZE, Box::new(Clint::new()));
        hart.bus
            .write(0x8000_0000, 4, csrr_stimecmp as u64, Access::Store)
            .unwrap();
        hart.bus
            .write(0x8000_0004, 4, csrw_stimecmp as u64, Access::Store)
            .unwrap();
        hart.bus
            .write(0x8000_0008, 4, wfi as u64, Access::Store)
            .unwrap();
        hart.bus
            .write(0x8000_000c, 4, nop as u64, Access::Store)
            .unwrap();
        hart.bus
            .write(0x8000_0010, 4, nop as u64, Access::Store)
            .unwrap();

        hart.csrs.write(MTVEC, 0x8000_0100).unwrap();
        hart.csrs.write(STVEC, 0x8000_0200).unwrap();

        // 1. S-mode access traps with instruction encoding in mtval when STCE or TM is 0.
        hart.csrs.privilege = Privilege::Supervisor;
        hart.pc = 0x8000_0000;
        hart.step();
        assert!(hart.trapped);
        assert_eq!(hart.csrs.privilege, Privilege::Machine);
        assert_eq!(hart.csrs.read(MCAUSE).unwrap(), Exception::IllegalInstr as u64);
        assert_eq!(hart.csrs.read(MTVAL).unwrap(), csrr_stimecmp as u64);

        // 2. Enable STCE and TM, delegate STI to S-mode, and arm stimecmp in S-mode.
        hart.csrs.write(MENVCFG, MENVCFG_STCE).unwrap();
        hart.csrs.write(MCOUNTEREN, 1 << 1).unwrap();
        hart.csrs.write(MIDELEG, MIP_STIP).unwrap();
        hart.csrs.write(MIE, MIP_STIP).unwrap();
        hart.csrs.write(MSTATUS, MSTATUS_RESET | MSTATUS_SIE).unwrap();
        hart.csrs.privilege = Privilege::Supervisor;

        // Read reset stimecmp (u64::MAX), then write stimecmp = mtime + 5 and execute WFI.
        hart.pc = 0x8000_0000;
        hart.step();
        assert!(!hart.trapped);
        assert_eq!(hart.regs.get(5), u64::MAX);

        let target = hart.csrs.read(TIME).unwrap() + 5;
        hart.regs.set(6, target);
        hart.step(); // csrw stimecmp, x6
        assert!(!hart.trapped);
        assert_eq!(hart.csrs.read(STIMECMP).unwrap(), target);

        hart.step(); // WFI stalls while time < target
        assert!(hart.is_wfi());
        while hart.is_wfi() {
            hart.step();
        }
        assert_eq!(hart.pc, 0x8000_000c);
        assert_ne!(hart.csrs.read(SIP).unwrap() & MIP_STIP, 0);

        // Next step delivers the delegated SupervisorTimer interrupt to STVEC.
        hart.step();
        assert!(hart.trapped);
        assert_eq!(hart.pc, 0x8000_0200);
        assert_eq!(hart.csrs.privilege, Privilege::Supervisor);
        assert_eq!(
            hart.csrs.read(SCAUSE).unwrap(),
            (1u64 << 63) | (Interrupt::SupervisorTimer as u64)
        );
        assert_eq!(hart.csrs.read(SEPC).unwrap(), 0x8000_000c);

        // Re-arming stimecmp clears STIP immediately.
        hart.csrs.write(STIMECMP, u64::MAX).unwrap();
        assert_eq!(hart.csrs.read(SIP).unwrap() & MIP_STIP, 0);

        // 3. Undelegated STI in M-mode traps to MTVEC when STCE=1, MIE=1, and time >= stimecmp.
        hart.csrs.privilege = Privilege::Machine;
        hart.csrs.write(MIDELEG, 0).unwrap();
        hart.csrs.write(MSTATUS, MSTATUS_RESET | MSTATUS_MIE).unwrap();
        hart.csrs.write(STIMECMP, 0).unwrap();
        hart.pc = 0x8000_000c;
        hart.step();
        assert!(hart.trapped);
        assert_eq!(hart.pc, 0x8000_0100);
        assert_eq!(
            hart.csrs.read(MCAUSE).unwrap(),
            (1u64 << 63) | (Interrupt::SupervisorTimer as u64)
        );
    }

    #[test]
    fn zawrs_encoding_reservation_tw_and_wakeup_semantics() {
        use crate::clint::{CLINT_MTIMECMP_OFFSET, Clint};
        use crate::platform::{CLINT_BASE, CLINT_SIZE};

        let wrs_nto: u32 = (FUNCT12_WRS_NTO << 20) | OPCODE_SYSTEM;
        let wrs_sto: u32 = (FUNCT12_WRS_STO << 20) | OPCODE_SYSTEM;
        let nop: u32 = 0x0000_0013;
        assert_eq!(wrs_nto, 0x00d0_0073);
        assert_eq!(wrs_sto, 0x01d0_0073);

        let setup = |insn: u32, priv_mode: Privilege, tw: bool, reserved: bool| {
            let mut hart = hart_open_pmp();
            hart.bus.add_ram(0x8000_0000, 0x1000);
            hart.bus
                .attach(CLINT_BASE, CLINT_SIZE, Box::new(Clint::new()));
            hart.bus
                .write(0x8000_0000, 4, insn as u64, Access::Store)
                .unwrap();
            hart.bus
                .write(0x8000_0004, 4, nop as u64, Access::Store)
                .unwrap();
            hart.pc = 0x8000_0000;
            hart.csrs.write(MTVEC, 0x8000_0100).unwrap();
            hart.csrs.privilege = priv_mode;
            if tw {
                hart.csrs.regs[MSTATUS as usize] |= MSTATUS_TW;
            }
            if reserved {
                hart.reserve_valid = true;
                hart.reserve_addr = 0x8000_0800;
                hart.reserve_size = 4;
            }
            hart.sync_bus_state();
            hart
        };

        // 1. Non-zero rs1 or rd must raise IllegalInstr in all privilege modes.
        for base in [wrs_nto, wrs_sto] {
            for bad in [base | (1 << 15), base | (1 << 7)] {
                for priv_mode in [Privilege::Machine, Privilege::Supervisor, Privilege::User] {
                    let mut hart = setup(bad, priv_mode, false, false);
                    assert_eq!(
                        hart.execute(),
                        Err(Trap::exception(Exception::IllegalInstr, bad as u64))
                    );
                }
            }
        }

        // 2. Without an active reservation, both WRS.NTO and WRS.STO retire
        //    immediately in M/S/U modes even with mstatus.TW=1 and mie=0.
        for insn in [wrs_nto, wrs_sto] {
            for priv_mode in [Privilege::Machine, Privilege::Supervisor, Privilege::User] {
                let mut hart = setup(insn, priv_mode, true, false);
                hart.step();
                assert!(!hart.trapped);
                assert!(!hart.is_waiting());
                assert_eq!(hart.pc, 0x8000_0004);
                assert_eq!(hart.csrs.regs[MINSTRET as usize], 1);
            }
        }

        // 3. With a valid reservation and mstatus.TW=1:
        //    - WRS.NTO traps with IllegalInstr in S and U modes when no enabled
        //      interrupt is pending (even if mip bits are set while mie=0).
        //    - WRS.NTO does NOT trap if an enabled interrupt is pending (WFI rule).
        //    - WRS.NTO in M-mode does NOT trap; it stalls.
        //    - WRS.STO NEVER traps due to mstatus.TW in M, S, or U modes.
        for priv_mode in [Privilege::Supervisor, Privilege::User] {
            let mut hart = setup(wrs_nto, priv_mode, true, true);
            hart.csrs.regs[MIP as usize] = S_INT_MASK;
            hart.csrs.regs[MIE as usize] = 0;
            assert_eq!(
                hart.execute(),
                Err(Trap::exception(Exception::IllegalInstr, wrs_nto as u64))
            );

            // Enabling the matching bit in mie wakes WRS.NTO immediately without trapping,
            // even with mstatus.MIE=0 and sstatus.SIE=0.
            hart.csrs.regs[MIE as usize] = MIP_SSIP;
            assert_eq!(hart.execute(), Ok(0x8000_0004));
            assert!(!hart.is_waiting());
        }
        {
            let mut hart = setup(wrs_nto, Privilege::Machine, true, true);
            hart.step();
            assert!(!hart.trapped);
            assert!(hart.is_waiting());
            assert!(!hart.is_wfi());
            assert_eq!(hart.pc, 0x8000_0000);
        }
        for priv_mode in [Privilege::Machine, Privilege::Supervisor, Privilege::User] {
            let mut hart = setup(wrs_sto, priv_mode, true, true);
            hart.step();
            assert!(!hart.trapped);
            assert!(hart.is_waiting());
            assert_eq!(hart.pc, 0x8000_0000);
            assert_eq!(hart.csrs.regs[MINSTRET as usize], 0);
            while hart.is_waiting() {
                hart.step();
                assert!(!hart.trapped);
            }
            assert_eq!(hart.pc, 0x8000_0004);
            assert_eq!(hart.csrs.regs[MINSTRET as usize], 1);
            assert_eq!(hart.csrs.regs[MCYCLE as usize], WRS_STO_MAX_WAIT + 2);
            // Short timeout retirement preserves the reservation.
            assert!(hart.reserve_valid);
        }

        // 4. Clearing the reservation wakes a stalled WRS.NTO immediately.
        {
            let mut hart = setup(wrs_nto, Privilege::User, false, true);
            hart.step();
            assert!(hart.is_waiting());
            hart.step();
            assert!(hart.is_waiting());
            assert_eq!(hart.pc, 0x8000_0000);
            hart.reserve_valid = false;
            hart.step();
            assert!(!hart.is_waiting());
            assert_eq!(hart.pc, 0x8000_0004);
            assert_eq!(hart.csrs.regs[MINSTRET as usize], 1);
        }

        // 5. Armed CLINT timer wakes stalled WRS.NTO and WRS.STO mid-wait,
        //    both when MIE=1 (taking interrupt on next step) and MIE=0 (resuming).
        for insn in [wrs_nto, wrs_sto] {
            for mie_bit in [0, MSTATUS_MIE] {
                let mut hart = setup(insn, Privilege::Machine, false, true);
                hart.csrs.write(MSTATUS, MSTATUS_RESET | mie_bit).unwrap();
                hart.csrs.write(MIE, MIP_MTIP).unwrap();
                hart.store(CLINT_BASE + CLINT_MTIMECMP_OFFSET, 8, 5)
                    .unwrap();
                for _ in 0..5 {
                    hart.step();
                    assert!(!hart.trapped);
                    assert!(hart.is_waiting());
                    assert_eq!(hart.pc, 0x8000_0000);
                }
                // Tick 5 raises MTIP -> WRS wakes and retires to pc+4.
                hart.step();
                assert!(!hart.trapped);
                assert!(!hart.is_waiting());
                assert_eq!(hart.pc, 0x8000_0004);
                // Next step takes MachineTimer iff MIE=1.
                hart.step();
                if mie_bit != 0 {
                    assert!(hart.trapped);
                    assert_eq!(hart.last_trap, Some(Trap::interrupt(Interrupt::MachineTimer)));
                    assert_eq!(hart.csrs.read(MEPC).unwrap(), 0x8000_0004);
                    assert_eq!(hart.pc, 0x8000_0100);
                } else {
                    assert!(!hart.trapped);
                    assert_eq!(hart.pc, 0x8000_0008);
                }
            }
        }
    }

    fn svnapot_hart() -> (Hart, u64, u64) {
        let mut hart = hart_open_pmp();
        let (root, l1, l0) = (0x8000_0000, 0x8000_1000, 0x8000_2000);
        hart.bus.add_ram(root, 3 * PAGE_SIZE);
        for (addr, next) in [(root, l1), (l1, l0)] {
            hart.bus
                .write(addr, PTE_SIZE, make_sv39_pte(next, PTE_V), Access::Store)
                .unwrap();
        }
        hart.csrs.regs[SATP as usize] = (SATP_MODE_SV39 << SATP_MODE_SHIFT) | (root >> PAGE_SHIFT);
        hart.csrs.privilege = Privilege::Supervisor;
        (hart, l1, l0)
    }

    #[test]
    fn svnapot_translates_each_subpage_and_preserves_encoding_on_ad_updates() {
        let (mut hart, _, l0) = svnapot_hart();
        let pte = make_sv39_pte(0x8123_8000, PTE_N | PTE_V | PTE_R | PTE_W | PTE_X);
        for page in 0..16 {
            hart.bus
                .write(l0 + page * PTE_SIZE, PTE_SIZE, pte, Access::Store)
                .unwrap();
        }

        assert_eq!(
            hart.translate(0, Access::Load),
            Err(Trap::exception(Exception::LoadPage, 0))
        );
        hart.hw_ad_update = true;
        for page in 0..16 {
            let va = page * PAGE_SIZE + 0xabc;
            let pa = 0x8123_0000 + va;
            let addr = l0 + page * PTE_SIZE;
            assert_eq!(hart.bus.read(addr, PTE_SIZE, Access::Load), Ok(pte));
            assert_eq!(hart.translate(va, Access::Fetch), Ok(pa));
            assert_eq!(hart.bus.read(addr, PTE_SIZE, Access::Load), Ok(pte | PTE_A));
            assert_eq!(hart.translate(va, Access::Store), Ok(pa));
            assert_eq!(
                hart.bus.read(addr, PTE_SIZE, Access::Load),
                Ok(pte | PTE_A | PTE_D)
            );
        }

        let hits = hart.tlb.hits;
        for page in 0..16 {
            let va = page * PAGE_SIZE;
            assert_eq!(hart.translate(va, Access::Load), Ok(0x8123_0000 + va));
        }
        assert_eq!(hart.tlb.hits, hits + 16);
        hart.bus.write(l0, PTE_SIZE, 0, Access::Store).unwrap();
        hart.tlb.flush_vaddr(0);
        assert_eq!(
            hart.translate(0, Access::Load),
            Err(Trap::exception(Exception::LoadPage, 0))
        );
    }

    #[test]
    fn svnapot_reserved_encodings_fault_before_ad_updates() {
        let (mut hart, l1, l0) = svnapot_hart();
        hart.hw_ad_update = true;
        let flags = PTE_N | PTE_V | PTE_R | PTE_W | PTE_X;
        for nibble in 0..16 {
            if nibble == 8 {
                continue;
            }
            let pte = make_sv39_pte(0x8123_0000 + nibble * PAGE_SIZE, flags);
            hart.bus.write(l0, PTE_SIZE, pte, Access::Store).unwrap();
            for (access, fault) in [
                (Access::Fetch, Exception::InstrPage),
                (Access::Load, Exception::LoadPage),
                (Access::Store, Exception::StorePage),
            ] {
                assert_eq!(
                    hart.translate(0xabc, access),
                    Err(Trap::exception(fault, 0xabc))
                );
            }
            assert_eq!(hart.bus.read(l0, PTE_SIZE, Access::Load), Ok(pte));
        }

        // A valid leaf below the pointer makes ignoring N on a non-leaf observable.
        let leaf = make_sv39_pte(0x8123_8000, flags);
        hart.bus.write(l0, PTE_SIZE, leaf, Access::Store).unwrap();
        for pte in [
            make_sv39_pte(l0, PTE_V | PTE_N),
            make_sv39_pte(0x8000_0000, flags),
        ] {
            hart.bus.write(l1, PTE_SIZE, pte, Access::Store).unwrap();
            assert_eq!(
                hart.translate(0, Access::Load),
                Err(Trap::exception(Exception::LoadPage, 0))
            );
        }
    }

    #[test]
    fn sv39_svpbmt_leaf_nonleaf_and_pbmte_control() {
        let mut hart = hart_open_pmp();
        // 4 MiB RAM at 0x8000_0000 so L2 (1 GiB aligned at 0x8000_0000),
        // L1 (2 MiB aligned at 0x8020_0000), and L0 (4 KiB at 0x8000_3000) are all mapped.
        hart.bus.add_ram(0x8000_0000, 0x40_0000);
        let root_pt = 0x8000_0000u64;
        let l1_pt = 0x8000_1000u64;
        let l0_pt = 0x8000_2000u64;
        let l0_page = 0x8000_3000u64;
        let l1_page = 0x8020_0000u64;
        let l2_page = 0x8000_0000u64;
        hart.csrs.regs[SATP as usize] = (SATP_MODE_SV39 << SATP_MODE_SHIFT) | (root_pt >> 12);

        let va = 0x1000u64; // VPN[2]=0, VPN[1]=0, VPN[0]=1
        let accesses = [
            (Access::Fetch, Exception::InstrPage),
            (Access::Load, Exception::LoadPage),
            (Access::Store, Exception::StorePage),
        ];

        // 1. Leaf PTEs at L2 (1 GiB), L1 (2 MiB), and L0 (4 KiB) across S/U modes and PBMTE=0/1.
        for level in [2usize, 1, 0] {
            let (leaf_pte_addr, expected_pa) = match level {
                2 => (root_pt, l2_page | va),
                1 => {
                    hart.bus
                        .write(root_pt, 8, make_sv39_pte(l1_pt, PTE_V), Access::Store)
                        .unwrap();
                    (l1_pt, l1_page | va)
                }
                0 => {
                    hart.bus
                        .write(root_pt, 8, make_sv39_pte(l1_pt, PTE_V), Access::Store)
                        .unwrap();
                    hart.bus
                        .write(l1_pt, 8, make_sv39_pte(l0_pt, PTE_V), Access::Store)
                        .unwrap();
                    (l0_pt + 8, l0_page)
                }
                _ => unreachable!(),
            };
            let leaf_base_pa = match level {
                2 => l2_page,
                1 => l1_page,
                _ => l0_page,
            };

            for (priv_mode, u_bit) in [(Privilege::Supervisor, 0), (Privilege::User, PTE_U)] {
                hart.csrs.privilege = priv_mode;
                for pbmte in [false, true] {
                    hart.csrs.regs[MENVCFG as usize] = if pbmte { MENVCFG_PBMTE } else { 0 };
                    for pbmt in [PTE_PBMT_PMA, PTE_PBMT_NC, PTE_PBMT_IO, PTE_PBMT_RESERVED] {
                        let pte = make_sv39_pte(
                            leaf_base_pa,
                            PTE_V | PTE_R | PTE_W | PTE_X | PTE_A | PTE_D | u_bit,
                        ) | (pbmt << PTE_PBMT_SHIFT);
                        hart.tlb.flush_all();
                        hart.bus
                            .write(leaf_pte_addr, 8, pte, Access::Store)
                            .unwrap();

                        let legal =
                            pbmt == PTE_PBMT_PMA || (pbmte && pbmt != PTE_PBMT_RESERVED);
                        for (access, fault) in accesses {
                            if legal {
                                assert_eq!(
                                    hart.translate(va, access),
                                    Ok(expected_pa),
                                    "level={level} priv={priv_mode:?} pbmte={pbmte} pbmt={pbmt} access={access:?}"
                                );
                            } else {
                                assert_eq!(
                                    hart.translate(va, access),
                                    Err(Trap::exception(fault, va)),
                                    "level={level} priv={priv_mode:?} pbmte={pbmte} pbmt={pbmt} access={access:?}"
                                );
                            }
                        }
                    }
                }
            }
        }

        // 2. Non-leaf PTEs (at L2 and L1) with non-zero PBMT always fault, even with PBMTE=1.
        hart.csrs.privilege = Privilege::Supervisor;
        hart.csrs.regs[MENVCFG as usize] = MENVCFG_PBMTE;
        hart.bus
            .write(
                l0_pt + 8,
                8,
                make_sv39_pte(l0_page, PTE_V | PTE_R | PTE_W | PTE_X | PTE_A | PTE_D),
                Access::Store,
            )
            .unwrap();
        for pbmt in [PTE_PBMT_NC, PTE_PBMT_IO, PTE_PBMT_RESERVED] {
            // Non-leaf L2 with PBMT != 0
            hart.tlb.flush_all();
            hart.bus
                .write(
                    root_pt,
                    8,
                    make_sv39_pte(l1_pt, PTE_V) | (pbmt << PTE_PBMT_SHIFT),
                    Access::Store,
                )
                .unwrap();
            hart.bus
                .write(l1_pt, 8, make_sv39_pte(l0_pt, PTE_V), Access::Store)
                .unwrap();
            for (access, fault) in accesses {
                assert_eq!(hart.translate(va, access), Err(Trap::exception(fault, va)));
            }

            // Non-leaf L1 with PBMT != 0
            hart.tlb.flush_all();
            hart.bus
                .write(root_pt, 8, make_sv39_pte(l1_pt, PTE_V), Access::Store)
                .unwrap();
            hart.bus
                .write(
                    l1_pt,
                    8,
                    make_sv39_pte(l0_pt, PTE_V) | (pbmt << PTE_PBMT_SHIFT),
                    Access::Store,
                )
                .unwrap();
            for (access, fault) in accesses {
                assert_eq!(hart.translate(va, access), Err(Trap::exception(fault, va)));
            }
        }

        // 3. Bits 60:54 remain reserved even when PBMTE=1,
        //    and an illegal PBMT fault never triggers hw_ad_update in memory.
        hart.bus
            .write(root_pt, 8, make_sv39_pte(l1_pt, PTE_V), Access::Store)
            .unwrap();
        hart.bus
            .write(l1_pt, 8, make_sv39_pte(l0_pt, PTE_V), Access::Store)
            .unwrap();
        for reserved_bit in [54u32, 60] {
            hart.tlb.flush_all();
            let pte = make_sv39_pte(l0_page, PTE_V | PTE_R | PTE_W | PTE_A | PTE_D)
                | (1u64 << reserved_bit);
            hart.bus.write(l0_pt + 8, 8, pte, Access::Store).unwrap();
            assert_eq!(
                hart.translate(va, Access::Load),
                Err(Trap::exception(Exception::LoadPage, va))
            );
        }

        hart.hw_ad_update = true;
        hart.tlb.flush_all();
        let reserved_pbmt_pte =
            make_sv39_pte(l0_page, PTE_V | PTE_R | PTE_W) | (PTE_PBMT_RESERVED << PTE_PBMT_SHIFT);
        hart.bus
            .write(l0_pt + 8, 8, reserved_pbmt_pte, Access::Store)
            .unwrap();
        assert_eq!(
            hart.translate(va, Access::Store),
            Err(Trap::exception(Exception::StorePage, va))
        );
        assert_eq!(
            hart.bus.read(l0_pt + 8, 8, Access::Load).unwrap(),
            reserved_pbmt_pte
        );
    }

    #[test]
    fn h_extension_two_stage_translation_superpages_napot_pbmt_and_svadu() {
        let mut hart = hart_open_pmp();
        // Map 1 MiB DRAM at 0x8000_0000 and an extra 4 KiB page at 0x8010_0000.
        hart.bus.add_ram(0x8000_0000, 0x20_0000);
        let write_pte = |hart: &mut Hart, addr: u64, target: u64, flags: u64| {
            let pte = ((target >> PAGE_SHIFT) << PTE_PPN_SHIFT) | flags;
            hart.bus.write(addr, 8, pte, Access::Store).unwrap();
        };

        // G-stage Sv39x4 root table (16 KiB aligned at 0x8001_0000).
        let g_root = 0x8001_0000u64;
        let g_l1 = 0x8001_4000u64;
        let g_l0 = 0x8001_5000u64;
        // VS-stage Sv39 tables placed in guest physical memory at GPA 0x0002_0000..0x0002_3000,
        // backed by host physical memory 0x8002_0000..0x8002_3000.
        let vs_root_gpa = 0x0002_0000u64;
        let vs_l1_gpa = 0x0002_1000u64;
        let vs_l0_gpa = 0x0002_2000u64;
        let vs_root_spa = 0x8002_0000u64;
        let vs_l1_spa = 0x8002_1000u64;
        let vs_l0_spa = 0x8002_2000u64;
        let data_gpa = 0x0003_0000u64;
        let data_spa = 0x8004_0000u64;

        // Wire G-stage: GPA 0x0000_0000..0x0020_0000 via g_root[0] -> g_l1[0] -> g_l0.
        write_pte(&mut hart, g_root, g_l1, PTE_V);
        write_pte(&mut hart, g_l1, g_l0, PTE_V);
        let g_rw = PTE_V | PTE_R | PTE_W | PTE_U | PTE_A | PTE_D;
        let g_ro = PTE_V | PTE_R | PTE_U | PTE_A;
        write_pte(&mut hart, g_l0 + (vs_root_gpa >> 12) * 8, vs_root_spa, g_rw);
        write_pte(&mut hart, g_l0 + (vs_l1_gpa >> 12) * 8, vs_l1_spa, g_rw);
        write_pte(&mut hart, g_l0 + (vs_l0_gpa >> 12) * 8, vs_l0_spa, g_rw);
        write_pte(&mut hart, g_l0 + (data_gpa >> 12) * 8, data_spa, g_rw);
        // Also map high 41-bit GPA 0x1ff_c000_0000 (root index 2047) as a 1 GiB G-stage gigapage -> 0x8000_0000.
        write_pte(&mut hart, g_root + 2047 * 8, 0x8000_0000, g_rw);

        // Wire VS-stage: GVA 0x0000_1000 -> GPA data_gpa (0x0003_0000).
        write_pte(&mut hart, vs_root_spa, vs_l1_gpa, PTE_V);
        write_pte(&mut hart, vs_l1_spa, vs_l0_gpa, PTE_V);
        let vs_rw = PTE_V | PTE_R | PTE_W | PTE_A | PTE_D;
        write_pte(&mut hart, vs_l0_spa + 8, data_gpa, vs_rw);

        hart.csrs
            .write(
                HGATP,
                (HGATP_MODE_SV39X4 << HGATP_MODE_SHIFT) | (5 << HGATP_VMID_SHIFT) | (g_root >> 12),
            )
            .unwrap();
        hart.csrs
            .write(
                VSATP,
                (SATP_MODE_SV39 << SATP_MODE_SHIFT) | (1 << SATP_ASID_SHIFT) | (vs_root_gpa >> 12),
            )
            .unwrap();

        hart.csrs.privilege = Privilege::Supervisor;
        hart.csrs.v = true;
        hart.bus
            .write(data_spa + 0x10, 8, 0xcafe_babe_1234_5678, Access::Store)
            .unwrap();

        // 1. Two-stage 4 KiB translation succeeds.
        assert_eq!(hart.load(0x1010, 8, Access::Load), Ok(0xcafe_babe_1234_5678));

        // 2. Bare VS-stage + Sv39x4 G-stage reaches top of 41-bit GPA space and faults at bit 41.
        hart.csrs.regs[VSATP as usize] = 0;
        let top_gpa = 0x0000_01ff_c004_0010_u64;
        assert_eq!(
            hart.load(top_gpa, 8, Access::Load),
            Ok(0xcafe_babe_1234_5678)
        );
        let oob_gpa = 1u64 << 41;
        assert_eq!(
            hart.load(oob_gpa, 8, Access::Load),
            Err(Trap::guest_page_fault(
                Exception::LoadGuestPage,
                oob_gpa,
                oob_gpa,
                0
            ))
        );

        // 3. Implicit VS-stage PTE load G-stage fault reports tinst=0x3000 and val2=pte_gpa>>2.
        hart.csrs.regs[VSATP as usize] =
            (SATP_MODE_SV39 << SATP_MODE_SHIFT) | (1 << SATP_ASID_SHIFT) | (vs_root_gpa >> 12);
        write_pte(&mut hart, g_l0 + (vs_l0_gpa >> 12) * 8, 0, 0);
        hart.vs_tlb.flush_all();
        hart.g_tlb.flush_all();
        let err = hart.load(0x1010, 8, Access::Load).unwrap_err();
        assert_eq!(
            err,
            Trap::guest_page_fault(Exception::LoadGuestPage, 0x1010, vs_l0_gpa + 8, 0x3000)
        );

        // 4. Svadu implicit VS-stage PTE store G-stage fault reports tinst=0x3020.
        hart.csrs.regs[MENVCFG as usize] |= MENVCFG_ADUE;
        hart.csrs.regs[HENVCFG as usize] |= MENVCFG_ADUE;
        // Make G-stage mapping of vs_l0_gpa read-only, and clear A on VS leaf PTE.
        write_pte(&mut hart, g_l0 + (vs_l0_gpa >> 12) * 8, vs_l0_spa, g_ro);
        write_pte(&mut hart, vs_l0_spa + 8, data_gpa, PTE_V | PTE_R | PTE_W);
        hart.vs_tlb.flush_all();
        hart.g_tlb.flush_all();
        let err = hart.load(0x1010, 8, Access::Load).unwrap_err();
        assert_eq!(
            err,
            Trap::guest_page_fault(Exception::LoadGuestPage, 0x1010, vs_l0_gpa + 8, 0x3020)
        );
        // Making G-stage writable lets Svadu set A on load and D on store in VS leaf PTE.
        write_pte(&mut hart, g_l0 + (vs_l0_gpa >> 12) * 8, vs_l0_spa, g_rw);
        hart.g_tlb.flush_all();
        assert_eq!(hart.load(0x1010, 8, Access::Load), Ok(0xcafe_babe_1234_5678));
        assert_eq!(
            hart.bus.read(vs_l0_spa + 8, 8, Access::Load).unwrap() & (PTE_A | PTE_D),
            PTE_A
        );
        hart.store(0x1010, 8, 0xdead_beef).unwrap();
        assert_eq!(
            hart.bus.read(vs_l0_spa + 8, 8, Access::Load).unwrap() & (PTE_A | PTE_D),
            PTE_A | PTE_D
        );

        // 5. Svpbmt in VS-stage requires both menvcfg.PBMTE and henvcfg.PBMTE;
        //    G-stage Svpbmt requires menvcfg.PBMTE (independent of henvcfg.PBMTE).
        write_pte(
            &mut hart,
            vs_l0_spa + 8,
            data_gpa,
            vs_rw | (PTE_PBMT_NC << PTE_PBMT_SHIFT),
        );
        hart.vs_tlb.flush_all();
        assert_eq!(
            hart.load(0x1010, 8, Access::Load),
            Err(Trap::guest_exception(Exception::LoadPage, 0x1010, true))
        );
        hart.csrs.regs[MENVCFG as usize] |= MENVCFG_PBMTE;
        assert_eq!(
            hart.load(0x1010, 8, Access::Load),
            Err(Trap::guest_exception(Exception::LoadPage, 0x1010, true))
        );
        hart.csrs.regs[HENVCFG as usize] |= MENVCFG_PBMTE;
        assert_eq!(hart.load(0x1010, 8, Access::Load), Ok(0xdead_beef));

        // 6. Svnapot 64 KiB region in G-stage translates subpage offsets cleanly.
        let napot_gpa = 0x0008_0000u64; // 64 KiB aligned
        let napot_spa = 0x8008_0000u64;
        for sub in 0..16u64 {
            let pte = (((napot_spa >> 12) | NAPOT_64K_PPN_ENCODING) << PTE_PPN_SHIFT) | g_rw | PTE_N;
            hart.bus
                .write(g_l0 + ((napot_gpa >> 12) + sub) * 8, 8, pte, Access::Store)
                .unwrap();
        }
        hart.bus
            .write(napot_spa + 0x3020, 8, 0xfeed_face, Access::Store)
            .unwrap();
        hart.csrs.regs[VSATP as usize] = 0;
        hart.g_tlb.flush_all();
        assert_eq!(
            hart.load(napot_gpa + 0x3020, 8, Access::Load),
            Ok(0xfeed_face)
        );
    }

    #[test]
    fn h_extension_hlv_hlvx_hsv_and_hfence_hinval() {
        let mut hart = hart_open_pmp();
        hart.bus.add_ram(0x8000_0000, 0x4_0000);

        let write_pte = |hart: &mut Hart, addr: u64, target: u64, flags: u64| {
            let pte = ((target >> PAGE_SHIFT) << PTE_PPN_SHIFT) | flags;
            hart.bus.write(addr, 8, pte, Access::Store).unwrap();
        };

        // G-stage root at 0x8001_0000 (16 KiB), VS-stage identity maps 2 pages:
        // page 0x1000 -> RW data page (0x8002_0000), page 0x2000 -> X-only U page (0x8002_1000),
        // page 0x3000 -> RW data page (0x8002_2000) adjacent to 0x1000? Let's make 0x1000 & 0x2000 RW and 0x3000 X-only U.
        let g_root = 0x8001_0000u64;
        let g_l1 = 0x8001_4000u64;
        let g_l0 = 0x8001_5000u64;
        let vs_root = 0x8001_6000u64;
        let vs_l1 = 0x8001_7000u64;
        let vs_l0 = 0x8001_8000u64;
        let page_a = 0x8002_0000u64;
        let page_b = 0x8002_1000u64;
        let page_x = 0x8002_2000u64;

        let g_rwx = PTE_V | PTE_R | PTE_W | PTE_X | PTE_U | PTE_A | PTE_D;
        let g_xonly = PTE_V | PTE_X | PTE_U | PTE_A;
        // Identity-map 0x8000_0000..0x8003_0000 in G-stage (root idx 2 -> g_l1[0] -> g_l0).
        write_pte(&mut hart, g_root + 2 * 8, g_l1, PTE_V);
        write_pte(&mut hart, g_l1, g_l0, PTE_V);
        for p in [vs_root, vs_l1, vs_l0, page_a, page_b] {
            let idx = (p - 0x8000_0000) >> 12;
            write_pte(&mut hart, g_l0 + idx * 8, p, g_rwx);
        }
        write_pte(&mut hart, g_l0 + ((page_x - 0x8000_0000) >> 12) * 8, page_x, g_xonly);

        // VS-stage maps GVA 0x1000 -> page_a (RW, S), GVA 0x2000 -> page_b (RW, S), GVA 0x3000 -> page_x (X-only, U).
        write_pte(&mut hart, vs_root, vs_l1, PTE_V);
        write_pte(&mut hart, vs_l1, vs_l0, PTE_V);
        write_pte(&mut hart, vs_l0 + 8, page_a, PTE_V | PTE_R | PTE_W | PTE_A | PTE_D);
        write_pte(&mut hart, vs_l0 + 2 * 8, page_b, PTE_V | PTE_R | PTE_W | PTE_A | PTE_D);
        write_pte(&mut hart, vs_l0 + 3 * 8, page_x, PTE_V | PTE_X | PTE_U | PTE_A);

        hart.csrs
            .write(
                HGATP,
                (HGATP_MODE_SV39X4 << HGATP_MODE_SHIFT) | (2 << HGATP_VMID_SHIFT) | (g_root >> 12),
            )
            .unwrap();
        hart.csrs
            .write(
                VSATP,
                (SATP_MODE_SV39 << SATP_MODE_SHIFT) | (vs_root >> 12),
            )
            .unwrap();

        let enc_hlv = |funct12: u32, rs1: u32, rd: u32| -> u32 {
            (funct12 << 20) | (rs1 << 15) | (FUNCT3_ZIMOP << 12) | (rd << 7) | OPCODE_SYSTEM
        };
        let enc_hsv = |funct7: u32, rs2: u32, rs1: u32, rd: u32| -> u32 {
            (funct7 << 25)
                | (rs2 << 20)
                | (rs1 << 15)
                | (FUNCT3_ZIMOP << 12)
                | (rd << 7)
                | OPCODE_SYSTEM
        };
        let run_insn = |hart: &mut Hart, insn: u32| -> Result<u64, Trap> {
            hart.bus
                .write(0x8000_0000, 4, insn as u64, Access::Store)
                .unwrap();
            hart.pc = 0x8000_0000;
            hart.execute()
        };

        // HS-mode with SPVP=1: HSV/HLV signed & unsigned roundtrip + cross-page misaligned HSV.D/HLV.D.
        hart.csrs.privilege = Privilege::Supervisor;
        hart.csrs.v = false;
        hart.csrs.regs[HSTATUS as usize] = HSTATUS_RESET | HSTATUS_SPVP;
        hart.regs.set(1, 0x1000);
        hart.regs.set(2, 0x80ff_8080_8000_80ff);
        run_insn(&mut hart, enc_hsv(FUNCT7_HSV_D, 2, 1, 0)).unwrap();
        run_insn(&mut hart, enc_hlv(FUNCT12_HLV_D, 1, 3)).unwrap();
        assert_eq!(hart.regs.get(3), 0x80ff_8080_8000_80ff);
        run_insn(&mut hart, enc_hlv(FUNCT12_HLV_B, 1, 3)).unwrap();
        assert_eq!(hart.regs.get(3), u64::MAX);
        run_insn(&mut hart, enc_hlv(FUNCT12_HLV_BU, 1, 3)).unwrap();
        assert_eq!(hart.regs.get(3), 0xff);
        run_insn(&mut hart, enc_hlv(FUNCT12_HLV_H, 1, 3)).unwrap();
        assert_eq!(hart.regs.get(3), 0xffff_ffff_ffff_80ff);
        run_insn(&mut hart, enc_hlv(FUNCT12_HLV_HU, 1, 3)).unwrap();
        assert_eq!(hart.regs.get(3), 0x80ff);
        run_insn(&mut hart, enc_hlv(FUNCT12_HLV_W, 1, 3)).unwrap();
        assert_eq!(hart.regs.get(3), 0xffff_ffff_8000_80ff);
        run_insn(&mut hart, enc_hlv(FUNCT12_HLV_WU, 1, 3)).unwrap();
        assert_eq!(hart.regs.get(3), 0x8000_80ff);

        // Cross-page HSV.D / HLV.D straddling 0x1ffc..0x2004.
        hart.regs.set(1, 0x1ffc);
        hart.regs.set(2, 0x1122_3344_5566_7788);
        run_insn(&mut hart, enc_hsv(FUNCT7_HSV_D, 2, 1, 0)).unwrap();
        run_insn(&mut hart, enc_hlv(FUNCT12_HLV_D, 1, 4)).unwrap();
        assert_eq!(hart.regs.get(4), 0x1122_3344_5566_7788);

        // HLVX.HU / HLVX.WU on execute-only U page: fails with SPVP=1 & SUM=0 (LoadPage, GVA=true),
        // succeeds when SPVP=0 (VU) or vsstatus.SUM=1.
        hart.bus
            .write(page_x, 4, 0xabcd_1234, Access::Store)
            .unwrap();
        hart.regs.set(1, 0x3000);
        assert_eq!(
            run_insn(&mut hart, enc_hlv(FUNCT12_HLVX_WU, 1, 5)),
            Err(Trap::guest_exception(Exception::LoadPage, 0x3000, true))
        );
        hart.csrs.regs[HSTATUS as usize] &= !HSTATUS_SPVP;
        run_insn(&mut hart, enc_hlv(FUNCT12_HLVX_WU, 1, 5)).unwrap();
        assert_eq!(hart.regs.get(5), 0xabcd_1234);
        run_insn(&mut hart, enc_hlv(FUNCT12_HLVX_HU, 1, 5)).unwrap();
        assert_eq!(hart.regs.get(5), 0x1234);
        // HLVX on non-exec RW page faults LoadPage even when MXR=1.
        hart.csrs.regs[HSTATUS as usize] |= HSTATUS_SPVP;
        hart.csrs.regs[MSTATUS as usize] |= MSTATUS_MXR;
        hart.regs.set(1, 0x1000);
        assert_eq!(
            run_insn(&mut hart, enc_hlv(FUNCT12_HLVX_WU, 1, 5)),
            Err(Trap::guest_exception(Exception::LoadPage, 0x1000, true))
        );
        hart.csrs.regs[MSTATUS as usize] &= !MSTATUS_MXR;

        // U-mode HU gating, VS-mode VirtualInstr, and HSV rd!=0 IllegalInstr priority.
        hart.csrs.privilege = Privilege::User;
        hart.csrs.v = false;
        assert_eq!(
            run_insn(&mut hart, enc_hlv(FUNCT12_HLV_D, 1, 5)),
            Err(Trap::exception(
                Exception::IllegalInstr,
                enc_hlv(FUNCT12_HLV_D, 1, 5) as u64
            ))
        );
        hart.csrs.regs[HSTATUS as usize] |= HSTATUS_HU;
        run_insn(&mut hart, enc_hlv(FUNCT12_HLV_D, 1, 5)).unwrap();
        assert_eq!(hart.regs.get(5), 0x80ff_8080_8000_80ff);

        hart.csrs.privilege = Privilege::Supervisor;
        hart.csrs.v = true;
        // Fetch at 0x8000_0000 uses vsatp=Bare + G-stage identity mapping.
        hart.csrs.regs[VSATP as usize] = 0;
        write_pte(&mut hart, g_l0, 0x8000_0000, g_rwx);
        hart.g_tlb.flush_all();
        // For HSV with rd != 0, malformed encoding raises IllegalInstr even in VS-mode.
        let bad_hsv = enc_hsv(FUNCT7_HSV_D, 2, 1, 3);
        assert_eq!(
            run_insn(&mut hart, bad_hsv),
            Err(Trap::exception(Exception::IllegalInstr, bad_hsv as u64))
        );
        // Valid HLV/HSV in VS-mode raises VirtualInstr.
        let hlv_d = enc_hlv(FUNCT12_HLV_D, 1, 5);
        assert_eq!(
            run_insn(&mut hart, hlv_d),
            Err(Trap::exception(Exception::VirtualInstr, hlv_d as u64))
        );

        // HFENCE.VVMA / HINVAL.VVMA / HFENCE.GVMA / HINVAL.GVMA & TVM/VTVM rules.
        let hfence_vvma = encode_r(FUNCT7_HFENCE_VVMA, 0, 0, 0, 0, OPCODE_SYSTEM);
        let hinval_vvma = encode_r(FUNCT7_HINVAL_VVMA, 0, 0, 0, 0, OPCODE_SYSTEM);
        let hfence_gvma = encode_r(FUNCT7_HFENCE_GVMA, 0, 0, 0, 0, OPCODE_SYSTEM);
        let hinval_gvma = encode_r(FUNCT7_HINVAL_GVMA, 0, 0, 0, 0, OPCODE_SYSTEM);
        let sfence_vma = encode_r(FUNCT7_SFENCE_VMA, 0, 0, 0, 0, OPCODE_SYSTEM);
        let sinval_w = (FUNCT12_SFENCE_W_INVAL << 20) | OPCODE_SYSTEM;

        // In VS-mode: hfence.*/hinval.* raise VirtualInstr; sfence.vma respects VTVM;
        // sfence.w.inval succeeds in VS even with VTVM=1, but raises VirtualInstr in VU.
        for insn in [hfence_vvma, hinval_vvma, hfence_gvma, hinval_gvma] {
            assert_eq!(
                run_insn(&mut hart, insn),
                Err(Trap::exception(Exception::VirtualInstr, insn as u64))
            );
        }
        hart.csrs.regs[HSTATUS as usize] |= HSTATUS_VTVM;
        assert_eq!(
            run_insn(&mut hart, sfence_vma),
            Err(Trap::exception(Exception::VirtualInstr, sfence_vma as u64))
        );
        assert!(run_insn(&mut hart, sinval_w).is_ok());
        hart.csrs.privilege = Privilege::User;
        assert_eq!(
            run_insn(&mut hart, sinval_w),
            Err(Trap::exception(Exception::VirtualInstr, sinval_w as u64))
        );

        // In HS-mode with mstatus.TVM=1: hfence.gvma/hinval.gvma trap IllegalInstr,
        // while hfence.vvma/hinval.vvma succeed.
        hart.csrs.privilege = Privilege::Supervisor;
        hart.csrs.v = false;
        hart.csrs.regs[MSTATUS as usize] |= MSTATUS_TVM;
        for insn in [hfence_gvma, hinval_gvma] {
            assert_eq!(
                run_insn(&mut hart, insn),
                Err(Trap::exception(Exception::IllegalInstr, insn as u64))
            );
        }
        assert!(run_insn(&mut hart, hfence_vvma).is_ok());
        assert!(run_insn(&mut hart, hinval_vvma).is_ok());

        // Clearing TVM: hfence.gvma flushes both g_tlb and vs_tlb for the target VMID.
        hart.csrs.regs[MSTATUS as usize] &= !MSTATUS_TVM;
        hart.vs_tlb
            .insert(0, 0x1000, page_a, 2, vs_root >> 12, 0, (PTE_V | PTE_R | PTE_A) as u8);
        hart.g_tlb
            .insert(0, page_a, page_a, 2, g_root >> 12, (PTE_V | PTE_R | PTE_U | PTE_A) as u8);
        run_insn(&mut hart, hfence_gvma).unwrap();
        assert_eq!(
            hart.g_tlb
                .lookup(page_a, 2, g_root >> 12, Access::Load, false, false),
            None
        );
        assert_eq!(
            hart.vs_tlb.lookup(
                0x1000,
                2,
                0,
                vs_root >> 12,
                Access::Load,
                false,
                Privilege::Supervisor,
                false,
                false
            ),
            None
        );
    }

    #[test]
    fn h_extension_traps_delegation_xret_and_interrupt_priority() {
        let mut hart = hart_open_pmp();
        hart.bus.add_ram(0x8000_0000, 0x2000);
        let ecall: u32 = (FUNCT12_ECALL << 20) | OPCODE_SYSTEM;
        let sret: u32 = (FUNCT12_SRET << 20) | OPCODE_SYSTEM;
        let mret: u32 = (FUNCT12_MRET << 20) | OPCODE_SYSTEM;
        let ebreak: u32 = (FUNCT12_EBREAK << 20) | OPCODE_SYSTEM;

        hart.csrs.write(MTVEC, 0x8000_0400).unwrap();
        hart.csrs.write(STVEC, 0x8000_0800).unwrap();
        hart.csrs.write(VSTVEC, 0x8000_0c01).unwrap(); // vectored

        // 1. VSEcall (cause 10) from VS-mode delegated to HS updates SPV=1, SPVP=1, GVA=0.
        hart.csrs.write(MEDELEG, 1 << Exception::VSEcall as u64).unwrap();
        hart.bus
            .write(0x8000_0000, 4, ecall as u64, Access::Store)
            .unwrap();
        hart.pc = 0x8000_0000;
        hart.csrs.privilege = Privilege::Supervisor;
        hart.csrs.v = true;
        hart.step();
        assert_eq!(hart.csrs.privilege, Privilege::Supervisor);
        assert!(!hart.csrs.v);
        assert_eq!(hart.pc, 0x8000_0800);
        assert_eq!(hart.csrs.regs[SCAUSE as usize], Exception::VSEcall as u64);
        assert_ne!(hart.csrs.regs[HSTATUS as usize] & HSTATUS_SPV, 0);
        assert_ne!(hart.csrs.regs[HSTATUS as usize] & HSTATUS_SPVP, 0);
        assert_eq!(hart.csrs.regs[HSTATUS as usize] & HSTATUS_GVA, 0);

        // 2. Trap from HS (V=0) into HS must NOT modify hstatus.SPVP, and clears SPV.
        hart.csrs.regs[MEDELEG as usize] =
            (1 << Exception::VSEcall as u64) | (1 << Exception::Breakpoint as u64);
        hart.bus
            .write(0x8000_0800, 4, ebreak as u64, Access::Store)
            .unwrap();
        hart.step();
        assert_eq!(hart.csrs.regs[HSTATUS as usize] & HSTATUS_SPV, 0);
        assert_ne!(hart.csrs.regs[HSTATUS as usize] & HSTATUS_SPVP, 0);
        assert_eq!(hart.csrs.regs[HSTATUS as usize] & HSTATUS_GVA, 0);

        // 3. HS SRET restores V from SPV and clears SPV; VS SRET uses vsstatus/vsepc and checks VTSR.
        hart.csrs.regs[HSTATUS as usize] |= HSTATUS_SPV;
        hart.csrs.regs[MSTATUS as usize] |= MSTATUS_SPP;
        hart.csrs.regs[SEPC as usize] = 0x8000_0100;
        hart.bus
            .write(0x8000_0800, 4, sret as u64, Access::Store)
            .unwrap();
        hart.pc = 0x8000_0800;
        hart.step();
        assert_eq!(hart.csrs.privilege, Privilege::Supervisor);
        assert!(hart.csrs.v);
        assert_eq!(hart.pc, 0x8000_0100);
        assert_eq!(hart.csrs.regs[HSTATUS as usize] & HSTATUS_SPV, 0);

        // VS SRET with mstatus.TSR=1 succeeds, while hstatus.VTSR=1 raises VirtualInstr.
        hart.csrs.regs[MSTATUS as usize] |= MSTATUS_TSR;
        hart.csrs.regs[VSSTATUS as usize] &= !MSTATUS_SPP;
        hart.csrs.regs[VSEPC as usize] = 0x8000_0120;
        hart.bus
            .write(0x8000_0100, 4, sret as u64, Access::Store)
            .unwrap();
        hart.step();
        assert_eq!(hart.csrs.privilege, Privilege::User);
        assert!(hart.csrs.v);
        assert_eq!(hart.pc, 0x8000_0120);

        hart.csrs.privilege = Privilege::Supervisor;
        hart.csrs.regs[HSTATUS as usize] |= HSTATUS_VTSR;
        hart.pc = 0x8000_0100;
        assert_eq!(
            hart.execute(),
            Err(Trap::exception(Exception::VirtualInstr, sret as u64))
        );
        hart.csrs.regs[HSTATUS as usize] &= !HSTATUS_VTSR;

        // MRET in VS-mode raises IllegalInstr (not VirtualInstr); MRET in M-mode with MPP=M forces V=0.
        hart.bus
            .write(0x8000_0100, 4, mret as u64, Access::Store)
            .unwrap();
        assert_eq!(
            hart.execute(),
            Err(Trap::exception(Exception::IllegalInstr, mret as u64))
        );
        hart.csrs.privilege = Privilege::Machine;
        hart.csrs.v = false;
        hart.csrs.regs[MSTATUS as usize] =
            MSTATUS_RESET | (Privilege::Machine as u64) << MSTATUS_MPP_SHIFT | MSTATUS_MPV;
        hart.csrs.regs[MEPC as usize] = 0x8000_0200;
        hart.pc = 0x8000_0100;
        hart.step();
        assert_eq!(hart.csrs.privilege, Privilege::Machine);
        assert!(!hart.csrs.v);
        assert_eq!(hart.csrs.regs[MSTATUS as usize] & MSTATUS_MPV, 0);
        assert_eq!(hart.pc, 0x8000_0200);

        // 4. 3-level delegation: UEcall from VU with medeleg & hedeleg goes directly to VS-mode.
        hart.csrs.regs[MEDELEG as usize] = 1 << Exception::UEcall as u64;
        hart.csrs.regs[HEDELEG as usize] = 1 << Exception::UEcall as u64;
        hart.bus
            .write(0x8000_0120, 4, ecall as u64, Access::Store)
            .unwrap();
        hart.csrs.privilege = Privilege::User;
        hart.csrs.v = true;
        hart.pc = 0x8000_0120;
        hart.step();
        assert_eq!(hart.csrs.privilege, Privilege::Supervisor);
        assert!(hart.csrs.v);
        assert_eq!(hart.pc, 0x8000_0c00);
        assert_eq!(hart.csrs.regs[VSCAUSE as usize], Exception::UEcall as u64);
        assert_eq!(hart.csrs.regs[VSEPC as usize], 0x8000_0120);

        // 5. Interrupt priority: VS interrupts never fire when V=0; HS interrupts preempt VS
        //    even when mstatus.SIE=0 and vsstatus.SIE=0; delegated VSTI vectors to code 5.
        hart.csrs.regs[MIDELEG as usize] = S_INT_MASK | MIDELEG_RO_ONE;
        hart.csrs.regs[HIDELEG as usize] = MIP_VSTIP;
        hart.csrs.regs[MIE as usize] = MIP_SSIP | MIP_VSTIP;
        hart.csrs.regs[HVIP as usize] = MIP_VSTIP;
        hart.csrs.regs[MSTATUS as usize] &= !(MSTATUS_MIE | MSTATUS_SIE);
        hart.csrs.regs[VSSTATUS as usize] &= !MSTATUS_SIE;
        hart.csrs.privilege = Privilege::User;
        hart.csrs.v = false;
        assert_eq!(hart.pending_interrupt(), None);

        // In VS-mode with both SIEs clear: HS SSIP preempts VS immediately.
        hart.csrs.privilege = Privilege::Supervisor;
        hart.csrs.v = true;
        hart.csrs.regs[MIP as usize] = MIP_SSIP;
        assert_eq!(hart.pending_interrupt(), Some(Interrupt::SupervisorSoftware));

        // Clear SSIP and enable vsstatus.SIE: VSTI (6) traps to VS-mode with vscause=5 and vstvec+4*5.
        hart.csrs.regs[MIP as usize] = 0;
        hart.csrs.regs[VSSTATUS as usize] |= MSTATUS_SIE;
        hart.pc = 0x8000_0140;
        hart.step();
        assert_eq!(hart.csrs.privilege, Privilege::Supervisor);
        assert!(hart.csrs.v);
        assert_eq!(hart.csrs.regs[VSCAUSE as usize], (1u64 << 63) | 5);
        assert_eq!(hart.pc, 0x8000_0c00 + 4 * 5);
    }

    #[test]
    fn h_extension_wfi_zawrs_cbo_ssnpm_fp_and_vector() {
        let mut hart = hart_open_pmp();
        hart.bus.add_ram(0x8000_0000, 0x2_0000);
        let wfi: u32 = (FUNCT12_WFI << 20) | OPCODE_SYSTEM;
        let wrs_nto: u32 = (FUNCT12_WRS_NTO << 20) | OPCODE_SYSTEM;
        let cbo_inval: u32 =
            (FUNCT12_CBO_INVAL << 20) | (1 << 15) | (FUNCT3_CBO << 12) | OPCODE_MISC_MEM;
        let run_insn = |hart: &mut Hart, insn: u32| -> Result<u64, Trap> {
            hart.bus
                .write(0x8000_0000, 4, insn as u64, Access::Store)
                .unwrap();
            hart.pc = 0x8000_0000;
            hart.execute()
        };

        // 1. WFI & WRS.NTO: mstatus.TW (IllegalInstr) takes precedence over hstatus.VTW (VirtualInstr).
        hart.csrs.privilege = Privilege::Supervisor;
        hart.csrs.v = true;
        hart.csrs.regs[HSTATUS as usize] = HSTATUS_RESET | HSTATUS_VTW;
        hart.csrs.regs[MSTATUS as usize] = MSTATUS_RESET;
        assert_eq!(
            run_insn(&mut hart, wfi),
            Err(Trap::exception(Exception::VirtualInstr, wfi as u64))
        );
        hart.reserve_valid = true;
        assert_eq!(
            run_insn(&mut hart, wrs_nto),
            Err(Trap::exception(Exception::VirtualInstr, wrs_nto as u64))
        );
        hart.csrs.regs[MSTATUS as usize] |= MSTATUS_TW;
        assert_eq!(
            run_insn(&mut hart, wfi),
            Err(Trap::exception(Exception::IllegalInstr, wfi as u64))
        );
        assert_eq!(
            run_insn(&mut hart, wrs_nto),
            Err(Trap::exception(Exception::IllegalInstr, wrs_nto as u64))
        );
        // VU-mode WFI: VirtualInstr when TW=0, IllegalInstr when TW=1.
        hart.csrs.privilege = Privilege::User;
        assert_eq!(
            run_insn(&mut hart, wfi),
            Err(Trap::exception(Exception::IllegalInstr, wfi as u64))
        );
        hart.csrs.regs[MSTATUS as usize] &= !MSTATUS_TW;
        assert_eq!(
            run_insn(&mut hart, wfi),
            Err(Trap::exception(Exception::VirtualInstr, wfi as u64))
        );
        hart.reserve_valid = false;

        // 2. CBO in VS/VU: menvcfg=0 -> IllegalInstr, henvcfg/senvcfg=0 -> VirtualInstr,
        //    and LoadGuestPage converts to StoreGuestPage while preserving tinst/val2/GVA.
        hart.csrs.privilege = Privilege::Supervisor;
        hart.csrs.v = true;
        hart.regs.set(1, 0x8000_0800);
        assert_eq!(
            run_insn(&mut hart, cbo_inval),
            Err(Trap::exception(Exception::IllegalInstr, cbo_inval as u64))
        );
        hart.csrs.regs[MENVCFG as usize] |= 0b01 << ENVCFG_CBIE_SHIFT;
        assert_eq!(
            run_insn(&mut hart, cbo_inval),
            Err(Trap::exception(Exception::VirtualInstr, cbo_inval as u64))
        );
        hart.csrs.regs[HENVCFG as usize] |= 0b01 << ENVCFG_CBIE_SHIFT;
        assert!(run_insn(&mut hart, cbo_inval).is_ok());
        // Enable G-stage with a 16 KiB-aligned root so cbo.inval triggers StoreGuestPage (not LoadGuestPage).
        let g_root = 0x8001_0000u64;
        hart.csrs.regs[HGATP as usize] =
            (HGATP_MODE_SV39X4 << HGATP_MODE_SHIFT) | (g_root >> 12);
        // Map 0x8000_0000 in G-stage as a 1 GiB gigapage (index 2) so fetch succeeds, leave index 0 unmapped.
        let pte_code = ((0x8000_0000u64 >> 12) << PTE_PPN_SHIFT)
            | PTE_V
            | PTE_R
            | PTE_X
            | PTE_U
            | PTE_A;
        hart.bus
            .write(g_root + 2 * 8, 8, pte_code, Access::Store)
            .unwrap();
        hart.g_tlb.flush_all();
        hart.regs.set(1, 0x0000_1000);
        assert_eq!(
            run_insn(&mut hart, cbo_inval),
            Err(Trap::guest_page_fault(
                Exception::StoreGuestPage,
                0x0000_1000,
                0x0000_1000,
                0
            ))
        );
        hart.csrs.regs[HGATP as usize] = 0;

        // 3. Ssnpm + Supm + H pointer masking: henvcfg.PMM (VS), senvcfg.PMM (VU/HS-HLV),
        //    hstatus.HUPMM (U-mode HLV with HU=1, SPVP=0), and HLVX/MXR disabling masking.
        hart.csrs.regs[VSATP as usize] = 0; // Bare -> zero-extend masked bits
        hart.csrs.regs[HENVCFG as usize] = SENVCFG_PMM_7;
        hart.csrs.regs[SENVCFG as usize] = SENVCFG_PMM_16;
        hart.csrs.regs[HSTATUS as usize] = HSTATUS_RESET | HSTATUS_HU | HSTATUS_HUPMM_7;
        let tagged = 0xfeff_0000_8000_0500_u64;
        // VS-mode uses henvcfg.PMM (7 bits cleared).
        hart.csrs.privilege = Privilege::Supervisor;
        hart.csrs.v = true;
        assert_eq!(hart.data_address(tagged).0, tagged & (u64::MAX >> 7));
        // VU-mode uses senvcfg.PMM (16 bits cleared).
        hart.csrs.privilege = Privilege::User;
        assert_eq!(hart.data_address(tagged).0, tagged & (u64::MAX >> 16));
        // U-mode HLV with SPVP=0 uses hstatus.HUPMM (7 bits cleared); HLVX disables masking.
        hart.csrs.v = false;
        assert_eq!(
            hart.data_address_mode(tagged, MemMode::Hlv).0,
            tagged & (u64::MAX >> 7)
        );
        assert_eq!(hart.data_address_mode(tagged, MemMode::Hlvx).0, tagged);
        // HS-mode HLV with SPVP=0 uses senvcfg.PMM (16 bits cleared).
        hart.csrs.privilege = Privilege::Supervisor;
        assert_eq!(
            hart.data_address_mode(tagged, MemMode::Hlv).0,
            tagged & (u64::MAX >> 16)
        );

        // 4. FP and Vector execution in VS-mode gate on both mstatus and vsstatus, dirtying both.
        let fmv_w_x = encode_r(FUNCT7_FMVWX, 0, 1, FUNCT3_FMVWX, 1, OPCODE_OP_FP);
        let vsetivli = (0b11u32 << 30) | (1 << 15) | (0b111 << 12) | (1 << 7) | OPCODE_VECTOR;
        hart.csrs.privilege = Privilege::Supervisor;
        hart.csrs.v = true;
        hart.csrs.regs[MSTATUS as usize] = MSTATUS_RESET | MSTATUS_FS_CLEAN | MSTATUS_VS_CLEAN;
        hart.csrs.regs[VSSTATUS as usize] = 0; // FS=Off, VS=Off
        assert_eq!(
            run_insn(&mut hart, fmv_w_x),
            Err(Trap::exception(Exception::IllegalInstr, fmv_w_x as u64))
        );
        assert_eq!(
            run_insn(&mut hart, vsetivli),
            Err(Trap::exception(Exception::IllegalInstr, vsetivli as u64))
        );
        hart.csrs.regs[VSSTATUS as usize] = MSTATUS_FS_CLEAN | MSTATUS_VS_CLEAN;
        run_insn(&mut hart, fmv_w_x).unwrap();
        assert_eq!(
            hart.csrs.regs[MSTATUS as usize] & MSTATUS_FS_MASK,
            MSTATUS_FS_DIRTY
        );
        assert_eq!(
            hart.csrs.regs[VSSTATUS as usize] & MSTATUS_FS_MASK,
            MSTATUS_FS_DIRTY
        );
        run_insn(&mut hart, vsetivli).unwrap();
        assert_eq!(
            hart.csrs.regs[MSTATUS as usize] & MSTATUS_VS_MASK,
            MSTATUS_VS_DIRTY
        );
        assert_eq!(
            hart.csrs.regs[VSSTATUS as usize] & MSTATUS_VS_MASK,
            MSTATUS_VS_DIRTY
        );
    }

    #[test]
    fn pmp_enforcement_modes_partial_match_fetch_cbo_and_svadu() {
        let mut hart = Hart::new();
        let base = 0x8000_0000u64;
        hart.bus.add_ram(base, 8 * PAGE_SIZE);
        hart.bus
            .write(base, 8, 0x1122_3344_5566_7788, Access::Store)
            .unwrap();

        // 1. Default policy with all PMP entries OFF: M-mode allowed, S/U denied.
        assert_eq!(hart.load(base, 8, Access::Load), Ok(0x1122_3344_5566_7788));
        hart.csrs.privilege = Privilege::Supervisor;
        assert_eq!(
            hart.load(base, 8, Access::Load),
            Err(Trap::exception(Exception::LoadAccess, base))
        );
        assert_eq!(
            hart.fetch_instr(base),
            Err(Trap::exception(Exception::InstrAccess, base))
        );

        // 2. NA4 partial match fails aligned 8-byte load even in M-mode with L=0,
        //    while misaligned 4-byte load at +2 splits into two 2-byte accesses and succeeds.
        hart.csrs.privilege = Privilege::Machine;
        // Entry 0: NA4 [base, base+4), L=0, R|W|X
        // Entry 1: NA4 [base+4, base+8), L=0, R|W|X
        // Entry 63: background NAPOT full space, L=0, R|W|X
        hart.csrs.write(PMPADDR0, base >> 2).unwrap();
        hart.csrs.write(PMPADDR0 + 1, (base + 4) >> 2).unwrap();
        hart.csrs.write(PMPADDR63, PMPADDR_MASK).unwrap();
        let na4_rwx = (PMPCFG_A_NA4 | PMPCFG_R | PMPCFG_W | PMPCFG_X) as u64;
        hart.csrs.write(PMPCFG0, na4_rwx | (na4_rwx << 8)).unwrap();
        hart.csrs
            .write(
                PMPCFG14,
                ((PMPCFG_A_NAPOT | PMPCFG_R | PMPCFG_W | PMPCFG_X) as u64) << 56,
            )
            .unwrap();
        assert_eq!(
            hart.load(base, 8, Access::Load),
            Err(Trap::exception(Exception::LoadAccess, base))
        );
        assert_eq!(hart.load(base + 2, 4, Access::Load), Ok(0x3344_5566));

        // 3. Compressed fetch adjacent to locked no-X region succeeds; 32-bit fetch
        //    straddling into locked no-X faults at pc+2.
        let code = base + 0x100;
        // Place c.nop (0x0001) at code+2 and a 32-bit addi (0x0000_0013) at code+6.
        hart.bus
            .write(code + 2, 2, 0x0001, Access::Store)
            .unwrap();
        hart.bus
            .write(code + 6, 4, 0x0000_0013, Access::Store)
            .unwrap();
        // Entry 2: NA4 [code+4, code+8) locked R|X (executable)
        // Entry 3: NA4 [code+8, code+12) locked no-perm
        hart.csrs.write(PMPADDR0 + 2, (code + 4) >> 2).unwrap();
        hart.csrs.write(PMPADDR0 + 3, (code + 8) >> 2).unwrap();
        let locked_rx = (PMPCFG_L | PMPCFG_A_NA4 | PMPCFG_R | PMPCFG_X) as u64;
        let locked_none = (PMPCFG_L | PMPCFG_A_NA4) as u64;
        hart.csrs
            .write(
                PMPCFG0,
                na4_rwx | (na4_rwx << 8) | (locked_rx << 16) | (locked_none << 24),
            )
            .unwrap();
        // At code+2 (background RX) -> c.nop does not touch code+4.
        assert_eq!(hart.fetch_instr(code + 2), Ok(0x0001));
        // At code+6 -> low parcel in entry 2 (RX), high parcel in entry 3 (no-X) -> faults at code+8.
        assert_eq!(
            hart.fetch_instr(code + 6),
            Err(Trap::exception(Exception::InstrAccess, code + 8))
        );

        // 4. CBO permissions: locked R-only 64-byte NAPOT permits cbo.clean/flush/inval
        //    but rejects cbo.zero with StoreAccess.
        let cbo_block = base + 0x200;
        // 64-byte NAPOT: pmpaddr = (cbo_block >> 2) | 0b111 (k=3 -> 2^6 = 64 bytes)
        hart.csrs
            .write(PMPADDR0 + 4, (cbo_block >> 2) | 0b111)
            .unwrap();
        let locked_napot_r = (PMPCFG_L | PMPCFG_A_NAPOT | PMPCFG_R) as u64;
        hart.csrs
            .bitset(PMPCFG0, locked_napot_r << 32)
            .unwrap();
        assert!(hart.exec_cbo_manage(cbo_block).is_ok());
        assert_eq!(
            hart.exec_cbo_zero(cbo_block),
            Err(Trap::exception(Exception::StoreAccess, cbo_block))
        );

        // 5. Svadu + PMP: with menvcfg.ADUE=1 and PTE page locked read-only (R, no W),
        //    updating A/D raises AccessFault matching original access without modifying PTE.
        let root_pt = base + 0x1000;
        let l1_pt = base + 0x2000;
        let l0_pt = base + 0x3000;
        let data_page = base + 0x4000;
        hart.bus
            .write(root_pt, 8, make_sv39_pte(l1_pt, PTE_V), Access::Store)
            .unwrap();
        hart.bus
            .write(l1_pt, 8, make_sv39_pte(l0_pt, PTE_V), Access::Store)
            .unwrap();
        // Leaf PTE for VA 0x1000 -> data_page, A=0, D=0, R|W|X.
        let pte_addr = l0_pt + 8;
        let orig_pte = make_sv39_pte(data_page, PTE_V | PTE_R | PTE_W | PTE_X);
        hart.bus
            .write(pte_addr, 8, orig_pte, Access::Store)
            .unwrap();
        // Entry 5: TOR [l0_pt, l0_pt + 4096) with R-only (entry 4 is cbo_block NAPOT,
        // so use entries 5 & 6 for TOR on l0_pt).
        hart.csrs.write(PMPADDR0 + 5, l0_pt >> 2).unwrap();
        hart.csrs
            .write(PMPADDR0 + 6, (l0_pt + PAGE_SIZE) >> 2)
            .unwrap();
        let tor_r = (PMPCFG_A_TOR | PMPCFG_R) as u64;
        hart.csrs.bitset(PMPCFG0, tor_r << 48).unwrap();

        hart.csrs
            .write(SATP, (SATP_MODE_SV39 << SATP_MODE_SHIFT) | (root_pt >> 12))
            .unwrap();
        // ADUE=0 (Svade): A=0 raises LoadPage.
        hart.csrs.privilege = Privilege::Supervisor;
        assert_eq!(
            hart.load(0x1000, 8, Access::Load),
            Err(Trap::exception(Exception::LoadPage, 0x1000))
        );
        // ADUE=1 (Svadu): PTE write blocked by R-only PMP -> LoadAccess/StoreAccess/InstrAccess.
        hart.csrs.privilege = Privilege::Machine;
        hart.csrs.write(MENVCFG, MENVCFG_ADUE).unwrap();
        hart.csrs.privilege = Privilege::Supervisor;
        assert_eq!(
            hart.load(0x1000, 8, Access::Load),
            Err(Trap::exception(Exception::LoadAccess, 0x1000))
        );
        assert_eq!(
            hart.store(0x1000, 8, 42),
            Err(Trap::exception(Exception::StoreAccess, 0x1000))
        );
        assert_eq!(
            hart.fetch_instr(0x1000),
            Err(Trap::exception(Exception::InstrAccess, 0x1000))
        );
        // PTE must remain unmodified in RAM.
        assert_eq!(hart.bus.read(pte_addr, 8, Access::Load), Ok(orig_pte));

        // Granting W permission on the PTE page lets Svadu set A on load and D on store.
        hart.csrs.privilege = Privilege::Machine;
        let tor_rw = (PMPCFG_A_TOR | PMPCFG_R | PMPCFG_W) as u64;
        hart.csrs.bitset(PMPCFG0, tor_rw << 48).unwrap();
        hart.csrs.privilege = Privilege::Supervisor;
        assert_eq!(hart.load(0x1000, 8, Access::Load), Ok(0));
        assert_eq!(
            hart.bus.read(pte_addr, 8, Access::Load).unwrap() & (PTE_A | PTE_D),
            PTE_A
        );
        hart.store(0x1000, 8, 0xfeed_face).unwrap();
        assert_eq!(
            hart.bus.read(pte_addr, 8, Access::Load).unwrap() & (PTE_A | PTE_D),
            PTE_A | PTE_D
        );
        assert_eq!(hart.load(0x1000, 8, Access::Load), Ok(0xfeed_face));
    }
}
