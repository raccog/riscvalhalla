use crate::bus::Access;
use crate::csr::{
    MSTATUS_MXR, MSTATUS_SUM, PAGE_LEVELS, PAGE_SHIFT, PAGE_VPN_BITS, PTE_A, PTE_D, PTE_G, PTE_R,
    PTE_U, PTE_W, PTE_X, Privilege, SV39X4_GPA_BITS,
};
use crate::decode::sext;

const VPN_MASK_27: u64 = (1 << (PAGE_VPN_BITS * PAGE_LEVELS)) - 1;
const GPN_MASK_29: u64 = (1 << (SV39X4_GPA_BITS as u64 - PAGE_SHIFT as u64)) - 1;
const OFFSET_MASK_L0: u64 = (1 << PAGE_SHIFT) - 1;
const OFFSET_MASK_L1: u64 = (1 << (PAGE_SHIFT as u64 + PAGE_VPN_BITS)) - 1;
const OFFSET_MASK_L2: u64 = (1 << (PAGE_SHIFT as u64 + 2 * PAGE_VPN_BITS)) - 1;

const L0_SETS: usize = 64;
const L0_WAYS: usize = 4;
const L1_SETS: usize = 16;
const L1_WAYS: usize = 2;
const L2_SETS: usize = 4;
const L2_WAYS: usize = 2;

/// Checks Sv39 leaf PTE privilege and RWX permission bits against the effective
/// privilege mode and `mstatus.{SUM,MXR}` without enforcing A/D bits.
#[inline]
pub fn pte_permits_rwx(flags: u8, access: Access, privilege: Privilege, mstatus: u64) -> bool {
    let f = flags as u64;
    let is_user_page = (f & PTE_U) != 0;
    match privilege {
        Privilege::User => {
            if !is_user_page {
                return false;
            }
        }
        Privilege::Supervisor => {
            // S-mode can never execute U-mode pages even when mstatus.SUM=1.
            if is_user_page && (access == Access::Fetch || (mstatus & MSTATUS_SUM) == 0) {
                return false;
            }
        }
        Privilege::Machine => return false,
    }
    match access {
        Access::Fetch => (f & PTE_X) != 0,
        Access::Load => (f & PTE_R) != 0 || ((mstatus & MSTATUS_MXR) != 0 && (f & PTE_X) != 0),
        Access::Store => (f & PTE_W) != 0,
    }
}

/// Checks Sv39 leaf PTE permission and A/D bits against the effective privilege
/// mode and `mstatus.{SUM,MXR}`. Shared by the TLB fast path and page-table walk.
#[inline]
pub fn pte_permits(flags: u8, access: Access, privilege: Privilege, mstatus: u64) -> bool {
    let f = flags as u64;
    // Under Svade, A=0 always faults; under Svadu, missing A/D causes a TLB
    // miss so the page-table walk updates the PTE in memory.
    if (f & PTE_A) == 0 {
        return false;
    }
    if access == Access::Store && (f & PTE_D) == 0 {
        return false;
    }
    pte_permits_rwx(flags, access, privilege, mstatus)
}

/// Checks VS-stage Sv39 leaf PTE privilege and RWX permissions (including HLVX
/// execute-as-load and combined `mstatus.MXR | vsstatus.MXR`) without A/D bits.
#[inline]
pub fn vs_pte_permits_rwx(
    flags: u8,
    access: Access,
    hlvx: bool,
    privilege: Privilege,
    sum: bool,
    mxr: bool,
) -> bool {
    let f = flags as u64;
    let is_user_page = (f & PTE_U) != 0;
    match privilege {
        Privilege::User => {
            if !is_user_page {
                return false;
            }
        }
        Privilege::Supervisor => {
            // S/VS-mode cannot fetch U pages even when SUM=1; HLVX is a load so SUM applies.
            if is_user_page && (access == Access::Fetch || !sum) {
                return false;
            }
        }
        Privilege::Machine => return false,
    }
    if access == Access::Fetch || hlvx {
        (f & PTE_X) != 0
    } else {
        match access {
            Access::Load => (f & PTE_R) != 0 || (mxr && (f & PTE_X) != 0),
            Access::Store => (f & PTE_W) != 0,
            Access::Fetch => unreachable!(),
        }
    }
}

#[inline]
pub fn vs_pte_permits(
    flags: u8,
    access: Access,
    hlvx: bool,
    privilege: Privilege,
    sum: bool,
    mxr: bool,
) -> bool {
    let f = flags as u64;
    if (f & PTE_A) == 0 {
        return false;
    }
    if access == Access::Store && (f & PTE_D) == 0 {
        return false;
    }
    vs_pte_permits_rwx(flags, access, hlvx, privilege, sum, mxr)
}

/// Checks G-stage Sv39x4 leaf PTE permissions without A/D bits. All G-stage
/// accesses are checked as U-mode (`PTE_U` must be set) and only `mstatus.MXR`
/// applies (not `vsstatus.MXR`, and not on implicit VS-stage PTE accesses).
#[inline]
pub fn g_pte_permits_rwx(flags: u8, access: Access, hlvx: bool, mxr: bool) -> bool {
    let f = flags as u64;
    if (f & PTE_U) == 0 {
        return false;
    }
    if access == Access::Fetch || hlvx {
        (f & PTE_X) != 0
    } else {
        match access {
            Access::Load => (f & PTE_R) != 0 || (mxr && (f & PTE_X) != 0),
            Access::Store => (f & PTE_W) != 0,
            Access::Fetch => unreachable!(),
        }
    }
}

#[inline]
pub fn g_pte_permits(flags: u8, access: Access, hlvx: bool, mxr: bool) -> bool {
    let f = flags as u64;
    if (f & PTE_A) == 0 {
        return false;
    }
    if access == Access::Store && (f & PTE_D) == 0 {
        return false;
    }
    g_pte_permits_rwx(flags, access, hlvx, mxr)
}

#[derive(Clone, Copy, Default)]
struct TlbEntry {
    pa_base: u64,
    satp_ppn: u64,
    vpn_tag: u32,
    asid: u16,
    flags: u8,
    valid: bool,
}

impl TlbEntry {
    #[inline]
    fn is_global(self) -> bool {
        (self.flags as u64 & PTE_G) != 0
    }

    #[inline]
    fn matches(self, vpn_tag: u32, asid: u16, satp_ppn: u64) -> bool {
        self.valid
            && self.vpn_tag == vpn_tag
            && (self.is_global() || (self.asid == asid && self.satp_ppn == satp_ppn))
    }
}

struct TlbLevel<const SETS: usize, const WAYS: usize> {
    sets: [[TlbEntry; WAYS]; SETS],
    next_victim: [u8; SETS],
    populated: bool,
}

impl<const SETS: usize, const WAYS: usize> TlbLevel<SETS, WAYS> {
    fn new() -> Self {
        Self {
            sets: [[TlbEntry::default(); WAYS]; SETS],
            next_victim: [0; SETS],
            populated: false,
        }
    }

    /// XOR-folds upper VPN bits so pages strided by 2 MiB / 1 GiB do not alias
    /// onto the same set while sequential pages still map bijectively.
    #[inline]
    fn index(vpn_tag: u32) -> usize {
        ((vpn_tag ^ (vpn_tag >> PAGE_VPN_BITS)) as usize) & (SETS - 1)
    }

    #[inline]
    fn lookup(&self, vpn_tag: u32, asid: u16, satp_ppn: u64) -> Option<TlbEntry> {
        if !self.populated {
            return None;
        }
        let set = &self.sets[Self::index(vpn_tag)];
        for entry in set {
            if entry.matches(vpn_tag, asid, satp_ppn) {
                return Some(*entry);
            }
        }
        None
    }

    fn insert(&mut self, entry: TlbEntry) {
        let idx = Self::index(entry.vpn_tag);
        let set = &mut self.sets[idx];

        // Overwrite a matching entry in place (e.g. after D=0 -> D=1 re-walk
        // without sfence.vma) so a set never accumulates duplicates.
        for slot in set.iter_mut() {
            if slot.matches(entry.vpn_tag, entry.asid, entry.satp_ppn) {
                *slot = entry;
                self.populated = true;
                return;
            }
        }

        for slot in set.iter_mut() {
            if !slot.valid {
                *slot = entry;
                self.populated = true;
                return;
            }
        }

        let victim = self.next_victim[idx] as usize;
        set[victim] = entry;
        self.next_victim[idx] = ((victim + 1) % WAYS) as u8;
        self.populated = true;
    }

    fn flush_all(&mut self) {
        if !self.populated {
            return;
        }
        for set in &mut self.sets {
            for entry in set {
                entry.valid = false;
            }
        }
        self.populated = false;
    }

    fn flush_asid(&mut self, asid: u16) {
        if !self.populated {
            return;
        }
        for set in &mut self.sets {
            for entry in set {
                if entry.valid && !entry.is_global() && entry.asid == asid {
                    entry.valid = false;
                }
            }
        }
    }

    fn flush_vaddr(&mut self, vpn_tag: u32) {
        if !self.populated {
            return;
        }
        for entry in &mut self.sets[Self::index(vpn_tag)] {
            if entry.valid && entry.vpn_tag == vpn_tag {
                entry.valid = false;
            }
        }
    }

    fn flush_vaddr_asid(&mut self, vpn_tag: u32, asid: u16) {
        if !self.populated {
            return;
        }
        for entry in &mut self.sets[Self::index(vpn_tag)] {
            if entry.valid && entry.vpn_tag == vpn_tag && !entry.is_global() && entry.asid == asid {
                entry.valid = false;
            }
        }
    }
}

/// Set-associative Sv39 software TLB with separate tables for 4 KiB (`l0`),
/// 2 MiB (`l1`), and 1 GiB (`l2`) pages so superpages do not miss across 4 KiB
/// subpages and `sfence.vma` by virtual address stays O(1) at every level.
pub struct Tlb {
    l0: TlbLevel<L0_SETS, L0_WAYS>,
    l1: TlbLevel<L1_SETS, L1_WAYS>,
    l2: TlbLevel<L2_SETS, L2_WAYS>,
    pub hits: u64,
    pub misses: u64,
}

impl Default for Tlb {
    fn default() -> Self {
        Self::new()
    }
}

impl Tlb {
    pub fn new() -> Self {
        Self {
            l0: TlbLevel::new(),
            l1: TlbLevel::new(),
            l2: TlbLevel::new(),
            hits: 0,
            misses: 0,
        }
    }

    pub fn reset(&mut self) {
        self.flush_all();
        self.l0.next_victim.fill(0);
        self.l1.next_victim.fill(0);
        self.l2.next_victim.fill(0);
        self.hits = 0;
        self.misses = 0;
    }

    /// Looks up a canonical Sv39 virtual address. Returns `None` on miss OR when
    /// the cached PTE flags do not permit the access, letting the caller fall back
    /// to a page-table walk (which picks up OS permission/D-bit upgrades performed
    /// without `sfence.vma` and reports the exact fault if still disallowed).
    #[inline]
    pub fn lookup(
        &mut self,
        vaddr: u64,
        asid: u16,
        satp_ppn: u64,
        access: Access,
        privilege: Privilege,
        mstatus: u64,
    ) -> Option<u64> {
        let vpn = ((vaddr >> PAGE_SHIFT) & VPN_MASK_27) as u32;

        if let Some(entry) = self.l0.lookup(vpn, asid, satp_ppn) {
            if pte_permits(entry.flags, access, privilege, mstatus) {
                self.hits += 1;
                return Some(entry.pa_base | (vaddr & OFFSET_MASK_L0));
            }
            self.misses += 1;
            return None;
        }
        if let Some(entry) = self.l1.lookup(vpn >> PAGE_VPN_BITS, asid, satp_ppn) {
            if pte_permits(entry.flags, access, privilege, mstatus) {
                self.hits += 1;
                return Some(entry.pa_base | (vaddr & OFFSET_MASK_L1));
            }
            self.misses += 1;
            return None;
        }
        if let Some(entry) = self.l2.lookup(vpn >> (2 * PAGE_VPN_BITS), asid, satp_ppn) {
            if pte_permits(entry.flags, access, privilege, mstatus) {
                self.hits += 1;
                return Some(entry.pa_base | (vaddr & OFFSET_MASK_L2));
            }
            self.misses += 1;
            return None;
        }

        self.misses += 1;
        None
    }

    pub fn insert(
        &mut self,
        level: u8,
        vaddr: u64,
        pa_base: u64,
        satp_ppn: u64,
        asid: u16,
        flags: u8,
    ) {
        let vpn = ((vaddr >> PAGE_SHIFT) & VPN_MASK_27) as u32;
        let vpn_tag = vpn >> (PAGE_VPN_BITS as u32 * level as u32);
        let entry = TlbEntry {
            pa_base,
            satp_ppn,
            vpn_tag,
            asid,
            flags,
            valid: true,
        };
        match level {
            0 => self.l0.insert(entry),
            1 => self.l1.insert(entry),
            2 => self.l2.insert(entry),
            _ => unreachable!(),
        }
    }

    pub fn flush_all(&mut self) {
        self.l0.flush_all();
        self.l1.flush_all();
        self.l2.flush_all();
    }

    pub fn flush_asid(&mut self, asid: u16) {
        self.l0.flush_asid(asid);
        self.l1.flush_asid(asid);
        self.l2.flush_asid(asid);
    }

    pub fn flush_vaddr(&mut self, vaddr: u64) {
        let vpn = ((vaddr >> PAGE_SHIFT) & VPN_MASK_27) as u32;
        self.l0.flush_vaddr(vpn);
        self.l1.flush_vaddr(vpn >> PAGE_VPN_BITS);
        self.l2.flush_vaddr(vpn >> (2 * PAGE_VPN_BITS));
    }

    pub fn flush_vaddr_asid(&mut self, vaddr: u64, asid: u16) {
        let vpn = ((vaddr >> PAGE_SHIFT) & VPN_MASK_27) as u32;
        self.l0.flush_vaddr_asid(vpn, asid);
        self.l1.flush_vaddr_asid(vpn >> PAGE_VPN_BITS, asid);
        self.l2.flush_vaddr_asid(vpn >> (2 * PAGE_VPN_BITS), asid);
    }

    /// Applies `sfence.vma` / `sinval.vma` per Priv Spec 12.2.1: register *indices*
    /// `rs1_idx` and `rs2_idx` select wildcard (`x0`) vs targeted invalidation,
    /// while `vaddr` and `asid_val` are the register values.
    pub fn fence(&mut self, rs1_idx: usize, vaddr: u64, rs2_idx: usize, asid_val: u64) {
        let asid = (asid_val & 0xffff) as u16;
        match (rs1_idx == 0, rs2_idx == 0) {
            (true, true) => self.flush_all(),
            (true, false) => self.flush_asid(asid),
            // Priv Spec 12.2.1: invalid (non-canonical) virtual addresses are a no-op.
            (false, true) => {
                if sext(vaddr, 39) == (vaddr as i64) {
                    self.flush_vaddr(vaddr);
                }
            }
            (false, false) => {
                if sext(vaddr, 39) == (vaddr as i64) {
                    self.flush_vaddr_asid(vaddr, asid);
                }
            }
        }
    }
}

#[derive(Clone, Copy, Default)]
struct VsTlbEntry {
    gpa_base: u64,
    vsatp_ppn: u64,
    vpn_tag: u32,
    vmid: u16,
    asid: u16,
    flags: u8,
    valid: bool,
}

impl VsTlbEntry {
    #[inline]
    fn is_global(self) -> bool {
        (self.flags as u64 & PTE_G) != 0
    }

    #[inline]
    fn matches(self, vpn_tag: u32, vmid: u16, asid: u16, vsatp_ppn: u64) -> bool {
        // VS-stage global mappings are global across ASIDs within the same VMID only.
        self.valid
            && self.vpn_tag == vpn_tag
            && self.vmid == vmid
            && (self.is_global() || (self.asid == asid && self.vsatp_ppn == vsatp_ppn))
    }
}

struct VsTlbLevel<const SETS: usize, const WAYS: usize> {
    sets: [[VsTlbEntry; WAYS]; SETS],
    next_victim: [u8; SETS],
    populated: bool,
}

impl<const SETS: usize, const WAYS: usize> VsTlbLevel<SETS, WAYS> {
    fn new() -> Self {
        Self {
            sets: [[VsTlbEntry::default(); WAYS]; SETS],
            next_victim: [0; SETS],
            populated: false,
        }
    }

    #[inline]
    fn index(vpn_tag: u32) -> usize {
        ((vpn_tag ^ (vpn_tag >> PAGE_VPN_BITS)) as usize) & (SETS - 1)
    }

    #[inline]
    fn lookup(&self, vpn_tag: u32, vmid: u16, asid: u16, vsatp_ppn: u64) -> Option<VsTlbEntry> {
        if !self.populated {
            return None;
        }
        let set = &self.sets[Self::index(vpn_tag)];
        for entry in set {
            if entry.matches(vpn_tag, vmid, asid, vsatp_ppn) {
                return Some(*entry);
            }
        }
        None
    }

    fn insert(&mut self, entry: VsTlbEntry) {
        let idx = Self::index(entry.vpn_tag);
        let set = &mut self.sets[idx];

        for slot in set.iter_mut() {
            if slot.matches(entry.vpn_tag, entry.vmid, entry.asid, entry.vsatp_ppn) {
                *slot = entry;
                self.populated = true;
                return;
            }
        }

        for slot in set.iter_mut() {
            if !slot.valid {
                *slot = entry;
                self.populated = true;
                return;
            }
        }

        let victim = self.next_victim[idx] as usize;
        set[victim] = entry;
        self.next_victim[idx] = ((victim + 1) % WAYS) as u8;
        self.populated = true;
    }

    fn flush_all(&mut self) {
        if !self.populated {
            return;
        }
        for set in &mut self.sets {
            for entry in set {
                entry.valid = false;
            }
        }
        self.populated = false;
    }

    fn flush_vmid(&mut self, vmid: u16) {
        if !self.populated {
            return;
        }
        for set in &mut self.sets {
            for entry in set {
                if entry.valid && entry.vmid == vmid {
                    entry.valid = false;
                }
            }
        }
    }

    fn flush_vmid_asid(&mut self, vmid: u16, asid: u16) {
        if !self.populated {
            return;
        }
        for set in &mut self.sets {
            for entry in set {
                if entry.valid && entry.vmid == vmid && !entry.is_global() && entry.asid == asid {
                    entry.valid = false;
                }
            }
        }
    }

    fn flush_vmid_vaddr(&mut self, vmid: u16, vpn_tag: u32) {
        if !self.populated {
            return;
        }
        for entry in &mut self.sets[Self::index(vpn_tag)] {
            if entry.valid && entry.vmid == vmid && entry.vpn_tag == vpn_tag {
                entry.valid = false;
            }
        }
    }

    fn flush_vmid_vaddr_asid(&mut self, vmid: u16, vpn_tag: u32, asid: u16) {
        if !self.populated {
            return;
        }
        for entry in &mut self.sets[Self::index(vpn_tag)] {
            if entry.valid
                && entry.vmid == vmid
                && entry.vpn_tag == vpn_tag
                && !entry.is_global()
                && entry.asid == asid
            {
                entry.valid = false;
            }
        }
    }
}

/// Set-associative VS-stage Sv39 software TLB (`GVA -> GPA`), tagged by VMID,
/// ASID, and `vsatp.PPN`.
pub struct VsTlb {
    l0: VsTlbLevel<L0_SETS, L0_WAYS>,
    l1: VsTlbLevel<L1_SETS, L1_WAYS>,
    l2: VsTlbLevel<L2_SETS, L2_WAYS>,
    pub hits: u64,
    pub misses: u64,
}

impl Default for VsTlb {
    fn default() -> Self {
        Self::new()
    }
}

impl VsTlb {
    pub fn new() -> Self {
        Self {
            l0: VsTlbLevel::new(),
            l1: VsTlbLevel::new(),
            l2: VsTlbLevel::new(),
            hits: 0,
            misses: 0,
        }
    }

    pub fn reset(&mut self) {
        self.flush_all();
        self.l0.next_victim.fill(0);
        self.l1.next_victim.fill(0);
        self.l2.next_victim.fill(0);
        self.hits = 0;
        self.misses = 0;
    }

    #[allow(clippy::too_many_arguments)]
    #[inline]
    pub fn lookup(
        &mut self,
        gva: u64,
        vmid: u16,
        asid: u16,
        vsatp_ppn: u64,
        access: Access,
        hlvx: bool,
        privilege: Privilege,
        sum: bool,
        mxr: bool,
    ) -> Option<u64> {
        let vpn = ((gva >> PAGE_SHIFT) & VPN_MASK_27) as u32;

        if let Some(entry) = self.l0.lookup(vpn, vmid, asid, vsatp_ppn) {
            if vs_pte_permits(entry.flags, access, hlvx, privilege, sum, mxr) {
                self.hits += 1;
                return Some(entry.gpa_base | (gva & OFFSET_MASK_L0));
            }
            self.misses += 1;
            return None;
        }
        if let Some(entry) = self.l1.lookup(vpn >> PAGE_VPN_BITS, vmid, asid, vsatp_ppn) {
            if vs_pte_permits(entry.flags, access, hlvx, privilege, sum, mxr) {
                self.hits += 1;
                return Some(entry.gpa_base | (gva & OFFSET_MASK_L1));
            }
            self.misses += 1;
            return None;
        }
        if let Some(entry) = self
            .l2
            .lookup(vpn >> (2 * PAGE_VPN_BITS), vmid, asid, vsatp_ppn)
        {
            if vs_pte_permits(entry.flags, access, hlvx, privilege, sum, mxr) {
                self.hits += 1;
                return Some(entry.gpa_base | (gva & OFFSET_MASK_L2));
            }
            self.misses += 1;
            return None;
        }

        self.misses += 1;
        None
    }

    #[allow(clippy::too_many_arguments)]
    pub fn insert(
        &mut self,
        level: u8,
        gva: u64,
        gpa_base: u64,
        vmid: u16,
        vsatp_ppn: u64,
        asid: u16,
        flags: u8,
    ) {
        let vpn = ((gva >> PAGE_SHIFT) & VPN_MASK_27) as u32;
        let vpn_tag = vpn >> (PAGE_VPN_BITS as u32 * level as u32);
        let entry = VsTlbEntry {
            gpa_base,
            vsatp_ppn,
            vpn_tag,
            vmid,
            asid,
            flags,
            valid: true,
        };
        match level {
            0 => self.l0.insert(entry),
            1 => self.l1.insert(entry),
            2 => self.l2.insert(entry),
            _ => unreachable!(),
        }
    }

    pub fn flush_all(&mut self) {
        self.l0.flush_all();
        self.l1.flush_all();
        self.l2.flush_all();
    }

    pub fn flush_vmid(&mut self, vmid: u16) {
        self.l0.flush_vmid(vmid);
        self.l1.flush_vmid(vmid);
        self.l2.flush_vmid(vmid);
    }

    /// Applies `hfence.vvma` / `hinval.vvma` or VS-mode `sfence.vma` / `sinval.vma`
    /// scoped to the effective `vmid`.
    pub fn fence(&mut self, vmid: u16, rs1_idx: usize, vaddr: u64, rs2_idx: usize, asid_val: u64) {
        let asid = (asid_val & 0xffff) as u16;
        match (rs1_idx == 0, rs2_idx == 0) {
            (true, true) => self.flush_vmid(vmid),
            (true, false) => {
                self.l0.flush_vmid_asid(vmid, asid);
                self.l1.flush_vmid_asid(vmid, asid);
                self.l2.flush_vmid_asid(vmid, asid);
            }
            (false, true) => {
                if sext(vaddr, 39) == (vaddr as i64) {
                    let vpn = ((vaddr >> PAGE_SHIFT) & VPN_MASK_27) as u32;
                    self.l0.flush_vmid_vaddr(vmid, vpn);
                    self.l1.flush_vmid_vaddr(vmid, vpn >> PAGE_VPN_BITS);
                    self.l2.flush_vmid_vaddr(vmid, vpn >> (2 * PAGE_VPN_BITS));
                }
            }
            (false, false) => {
                if sext(vaddr, 39) == (vaddr as i64) {
                    let vpn = ((vaddr >> PAGE_SHIFT) & VPN_MASK_27) as u32;
                    self.l0.flush_vmid_vaddr_asid(vmid, vpn, asid);
                    self.l1
                        .flush_vmid_vaddr_asid(vmid, vpn >> PAGE_VPN_BITS, asid);
                    self.l2
                        .flush_vmid_vaddr_asid(vmid, vpn >> (2 * PAGE_VPN_BITS), asid);
                }
            }
        }
    }
}

#[derive(Clone, Copy, Default)]
struct GTlbEntry {
    spa_base: u64,
    hgatp_ppn: u64,
    gpn_tag: u32,
    vmid: u16,
    flags: u8,
    valid: bool,
}

impl GTlbEntry {
    #[inline]
    fn matches(self, gpn_tag: u32, vmid: u16, hgatp_ppn: u64) -> bool {
        // G-stage PTE.G is ignored (not global across VMIDs).
        self.valid && self.gpn_tag == gpn_tag && self.vmid == vmid && self.hgatp_ppn == hgatp_ppn
    }
}

struct GTlbLevel<const SETS: usize, const WAYS: usize> {
    sets: [[GTlbEntry; WAYS]; SETS],
    next_victim: [u8; SETS],
    populated: bool,
}

impl<const SETS: usize, const WAYS: usize> GTlbLevel<SETS, WAYS> {
    fn new() -> Self {
        Self {
            sets: [[GTlbEntry::default(); WAYS]; SETS],
            next_victim: [0; SETS],
            populated: false,
        }
    }

    #[inline]
    fn index(gpn_tag: u32) -> usize {
        ((gpn_tag ^ (gpn_tag >> PAGE_VPN_BITS)) as usize) & (SETS - 1)
    }

    #[inline]
    fn lookup(&self, gpn_tag: u32, vmid: u16, hgatp_ppn: u64) -> Option<GTlbEntry> {
        if !self.populated {
            return None;
        }
        let set = &self.sets[Self::index(gpn_tag)];
        for entry in set {
            if entry.matches(gpn_tag, vmid, hgatp_ppn) {
                return Some(*entry);
            }
        }
        None
    }

    fn insert(&mut self, entry: GTlbEntry) {
        let idx = Self::index(entry.gpn_tag);
        let set = &mut self.sets[idx];

        for slot in set.iter_mut() {
            if slot.matches(entry.gpn_tag, entry.vmid, entry.hgatp_ppn) {
                *slot = entry;
                self.populated = true;
                return;
            }
        }

        for slot in set.iter_mut() {
            if !slot.valid {
                *slot = entry;
                self.populated = true;
                return;
            }
        }

        let victim = self.next_victim[idx] as usize;
        set[victim] = entry;
        self.next_victim[idx] = ((victim + 1) % WAYS) as u8;
        self.populated = true;
    }

    fn flush_all(&mut self) {
        if !self.populated {
            return;
        }
        for set in &mut self.sets {
            for entry in set {
                entry.valid = false;
            }
        }
        self.populated = false;
    }

    fn flush_vmid(&mut self, vmid: u16) {
        if !self.populated {
            return;
        }
        for set in &mut self.sets {
            for entry in set {
                if entry.valid && entry.vmid == vmid {
                    entry.valid = false;
                }
            }
        }
    }

    fn flush_gpn(&mut self, gpn_tag: u32) {
        if !self.populated {
            return;
        }
        for entry in &mut self.sets[Self::index(gpn_tag)] {
            if entry.valid && entry.gpn_tag == gpn_tag {
                entry.valid = false;
            }
        }
    }

    fn flush_gpn_vmid(&mut self, gpn_tag: u32, vmid: u16) {
        if !self.populated {
            return;
        }
        for entry in &mut self.sets[Self::index(gpn_tag)] {
            if entry.valid && entry.gpn_tag == gpn_tag && entry.vmid == vmid {
                entry.valid = false;
            }
        }
    }
}

/// Set-associative G-stage Sv39x4 software TLB (`GPA -> SPA`) supporting 4 KiB,
/// 2 MiB, and 1 GiB guest pages tagged by VMID and `hgatp.PPN`.
pub struct GTlb {
    l0: GTlbLevel<L0_SETS, L0_WAYS>,
    l1: GTlbLevel<L1_SETS, L1_WAYS>,
    l2: GTlbLevel<L2_SETS, L2_WAYS>,
    pub hits: u64,
    pub misses: u64,
}

impl Default for GTlb {
    fn default() -> Self {
        Self::new()
    }
}

impl GTlb {
    pub fn new() -> Self {
        Self {
            l0: GTlbLevel::new(),
            l1: GTlbLevel::new(),
            l2: GTlbLevel::new(),
            hits: 0,
            misses: 0,
        }
    }

    pub fn reset(&mut self) {
        self.flush_all();
        self.l0.next_victim.fill(0);
        self.l1.next_victim.fill(0);
        self.l2.next_victim.fill(0);
        self.hits = 0;
        self.misses = 0;
    }

    #[inline]
    pub fn lookup(
        &mut self,
        gpa: u64,
        vmid: u16,
        hgatp_ppn: u64,
        access: Access,
        hlvx: bool,
        mxr: bool,
    ) -> Option<u64> {
        let gpn = ((gpa >> PAGE_SHIFT) & GPN_MASK_29) as u32;

        if let Some(entry) = self.l0.lookup(gpn, vmid, hgatp_ppn) {
            if g_pte_permits(entry.flags, access, hlvx, mxr) {
                self.hits += 1;
                return Some(entry.spa_base | (gpa & OFFSET_MASK_L0));
            }
            self.misses += 1;
            return None;
        }
        if let Some(entry) = self.l1.lookup(gpn >> PAGE_VPN_BITS, vmid, hgatp_ppn) {
            if g_pte_permits(entry.flags, access, hlvx, mxr) {
                self.hits += 1;
                return Some(entry.spa_base | (gpa & OFFSET_MASK_L1));
            }
            self.misses += 1;
            return None;
        }
        if let Some(entry) = self.l2.lookup(gpn >> (2 * PAGE_VPN_BITS), vmid, hgatp_ppn) {
            if g_pte_permits(entry.flags, access, hlvx, mxr) {
                self.hits += 1;
                return Some(entry.spa_base | (gpa & OFFSET_MASK_L2));
            }
            self.misses += 1;
            return None;
        }

        self.misses += 1;
        None
    }

    pub fn insert(
        &mut self,
        level: u8,
        gpa: u64,
        spa_base: u64,
        vmid: u16,
        hgatp_ppn: u64,
        flags: u8,
    ) {
        let gpn = ((gpa >> PAGE_SHIFT) & GPN_MASK_29) as u32;
        let gpn_tag = gpn >> (PAGE_VPN_BITS as u32 * level as u32);
        let entry = GTlbEntry {
            spa_base,
            hgatp_ppn,
            gpn_tag,
            vmid,
            flags,
            valid: true,
        };
        match level {
            0 => self.l0.insert(entry),
            1 => self.l1.insert(entry),
            2 => self.l2.insert(entry),
            _ => unreachable!(),
        }
    }

    pub fn flush_all(&mut self) {
        self.l0.flush_all();
        self.l1.flush_all();
        self.l2.flush_all();
    }

    pub fn flush_vmid(&mut self, vmid: u16) {
        self.l0.flush_vmid(vmid);
        self.l1.flush_vmid(vmid);
        self.l2.flush_vmid(vmid);
    }

    /// Applies `hfence.gvma` / `hinval.gvma` per Priv Spec 21.5.3: `rs1` carries
    /// `gpa >> 2` (wildcard if `x0`), and `rs2` carries `vmid` (wildcard if `x0`).
    /// Returns true if the fence was not ignored as an out-of-range GPA so the
    /// caller knows whether to also invalidate cached VS-stage entries.
    pub fn fence(&mut self, rs1_idx: usize, gpa_shr2: u64, rs2_idx: usize, vmid_val: u64) -> bool {
        let vmid = (vmid_val & 0x3fff) as u16;
        match (rs1_idx == 0, rs2_idx == 0) {
            (true, true) => {
                self.flush_all();
                true
            }
            (true, false) => {
                self.flush_vmid(vmid);
                true
            }
            (false, true) => {
                if (gpa_shr2 >> (SV39X4_GPA_BITS - 2)) != 0 {
                    return false;
                }
                let gpn = ((gpa_shr2 >> (PAGE_SHIFT - 2)) & GPN_MASK_29) as u32;
                self.l0.flush_gpn(gpn);
                self.l1.flush_gpn(gpn >> PAGE_VPN_BITS);
                self.l2.flush_gpn(gpn >> (2 * PAGE_VPN_BITS));
                true
            }
            (false, false) => {
                if (gpa_shr2 >> (SV39X4_GPA_BITS - 2)) != 0 {
                    return false;
                }
                let gpn = ((gpa_shr2 >> (PAGE_SHIFT - 2)) & GPN_MASK_29) as u32;
                self.l0.flush_gpn_vmid(gpn, vmid);
                self.l1.flush_gpn_vmid(gpn >> PAGE_VPN_BITS, vmid);
                self.l2.flush_gpn_vmid(gpn >> (2 * PAGE_VPN_BITS), vmid);
                true
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::csr::PTE_V;

    const RWX_AD: u8 = (PTE_V | PTE_R | PTE_W | PTE_X | PTE_A | PTE_D) as u8;
    const RWX_GAD: u8 = (PTE_V | PTE_R | PTE_W | PTE_X | PTE_G | PTE_A | PTE_D) as u8;

    #[test]
    fn lookup_hits_4k_2m_and_1g_pages_with_offsets() {
        let mut tlb = Tlb::new();

        // 4 KiB page at 0x0000_0000_0010_0000 -> 0x8000_1000
        tlb.insert(0, 0x10_0000, 0x8000_1000, 0x80000, 1, RWX_AD);
        assert_eq!(
            tlb.lookup(
                0x10_0abc,
                1,
                0x80000,
                Access::Load,
                Privilege::Supervisor,
                0
            ),
            Some(0x8000_1abc)
        );
        // Adjacent 4 KiB page misses.
        assert_eq!(
            tlb.lookup(
                0x10_1000,
                1,
                0x80000,
                Access::Load,
                Privilege::Supervisor,
                0
            ),
            None
        );

        // 2 MiB megapage at 0x0000_0000_0040_0000 -> 0x8020_0000
        tlb.insert(1, 0x40_0000, 0x8020_0000, 0x80000, 1, RWX_AD);
        assert_eq!(
            tlb.lookup(
                0x5f_f123,
                1,
                0x80000,
                Access::Store,
                Privilege::Supervisor,
                0
            ),
            Some(0x803f_f123)
        );

        // 1 GiB gigapage at high canonical kernel VA 0xffff_ffc0_0000_0000 -> 0x8000_0000
        let high_va = 0xffff_ffc0_0000_0000u64;
        tlb.insert(2, high_va, 0x8000_0000, 0x80000, 1, RWX_GAD);
        assert_eq!(
            tlb.lookup(
                high_va + 0x1234_5678,
                99,
                0x99999,
                Access::Fetch,
                Privilege::Supervisor,
                0,
            ),
            Some(0x9234_5678)
        );
    }

    #[test]
    fn asid_isolation_and_global_preservation_under_fence_forms() {
        let mut tlb = Tlb::new();
        let va_user = 0x2_0000;
        let va_global = 0xffff_ffe0_0000_0000u64;

        // Same VA mapped differently in ASID 1 and ASID 2, plus a global mapping.
        tlb.insert(0, va_user, 0x8001_0000, 0x80001, 1, RWX_AD);
        tlb.insert(0, va_user, 0x8002_0000, 0x80002, 2, RWX_AD);
        tlb.insert(1, va_global, 0x8040_0000, 0x80001, 1, RWX_GAD);

        assert_eq!(
            tlb.lookup(va_user, 1, 0x80001, Access::Load, Privilege::Supervisor, 0),
            Some(0x8001_0000)
        );
        assert_eq!(
            tlb.lookup(va_user, 2, 0x80002, Access::Load, Privilege::Supervisor, 0),
            Some(0x8002_0000)
        );

        // sfence.vma x0, rs2 (ASID=1): flushes ASID 1 only; ASID 2 and global survive.
        tlb.fence(0, 0, 5, 1);
        assert_eq!(
            tlb.lookup(va_user, 1, 0x80001, Access::Load, Privilege::Supervisor, 0),
            None
        );
        assert_eq!(
            tlb.lookup(va_user, 2, 0x80002, Access::Load, Privilege::Supervisor, 0),
            Some(0x8002_0000)
        );
        assert_eq!(
            tlb.lookup(
                va_global + 0x5000,
                1,
                0x80001,
                Access::Load,
                Privilege::Supervisor,
                0
            ),
            Some(0x8040_5000)
        );

        // sfence.vma rs1, rs2 (va_global + 0x1000, ASID=1): global survives when rs2 != x0.
        tlb.fence(4, va_global + 0x1000, 5, 1);
        assert_eq!(
            tlb.lookup(
                va_global + 0x5000,
                1,
                0x80001,
                Access::Load,
                Privilege::Supervisor,
                0
            ),
            Some(0x8040_5000)
        );

        // Non-canonical VA with rs1 != x0 is a no-op.
        let non_canonical = 0x0000_0040_0000_0000u64 | (va_user & 0x3f_ffff_ffff);
        tlb.fence(4, non_canonical, 0, 0);
        assert_eq!(
            tlb.lookup(va_user, 2, 0x80002, Access::Load, Privilege::Supervisor, 0),
            Some(0x8002_0000)
        );

        // sfence.vma rs1, x0 targeting an offset inside the 2 MiB global superpage evicts it.
        tlb.fence(4, va_global + 0x12_3000, 0, 0);
        assert_eq!(
            tlb.lookup(
                va_global + 0x5000,
                1,
                0x80001,
                Access::Load,
                Privilege::Supervisor,
                0
            ),
            None
        );
        // ASID 2 at va_user is unaffected.
        assert_eq!(
            tlb.lookup(va_user, 2, 0x80002, Access::Load, Privilege::Supervisor, 0),
            Some(0x8002_0000)
        );

        // sfence.vma rs1, rs2 (rs1 != x0, rs2 != x0) with value 0 in rs2 flushes ASID 0, not all.
        tlb.insert(0, 0x0, 0x8003_0000, 0x80003, 0, RWX_AD);
        tlb.fence(4, 0x0, 5, 0);
        assert_eq!(
            tlb.lookup(0x0, 0, 0x80003, Access::Load, Privilege::Supervisor, 0),
            None
        );
        assert_eq!(
            tlb.lookup(va_user, 2, 0x80002, Access::Load, Privilege::Supervisor, 0),
            Some(0x8002_0000)
        );

        // sfence.vma x0, x0 flushes everything including global entries.
        tlb.insert(1, va_global, 0x8040_0000, 0x80001, 1, RWX_GAD);
        tlb.fence(0, 0, 0, 0);
        assert_eq!(
            tlb.lookup(va_user, 2, 0x80002, Access::Load, Privilege::Supervisor, 0),
            None
        );
        assert_eq!(
            tlb.lookup(
                va_global,
                1,
                0x80001,
                Access::Load,
                Privilege::Supervisor,
                0
            ),
            None
        );
    }

    #[test]
    fn permission_changes_and_in_place_upgrade() {
        let mut tlb = Tlb::new();
        let va = 0x4000;
        // User page with R+W+A, D=0 (dirty not yet set).
        let flags_clean = (PTE_V | PTE_R | PTE_W | PTE_U | PTE_A) as u8;
        tlb.insert(0, va, 0x8000_4000, 0x80000, 0, flags_clean);

        // U-mode load hits; S-mode load misses when SUM=0 and hits when SUM=1.
        assert_eq!(
            tlb.lookup(va, 0, 0x80000, Access::Load, Privilege::User, 0),
            Some(0x8000_4000)
        );
        assert_eq!(
            tlb.lookup(va, 0, 0x80000, Access::Load, Privilege::Supervisor, 0),
            None
        );
        assert_eq!(
            tlb.lookup(
                va,
                0,
                0x80000,
                Access::Load,
                Privilege::Supervisor,
                MSTATUS_SUM
            ),
            Some(0x8000_4000)
        );
        // Store misses while D=0 so caller re-walks.
        assert_eq!(
            tlb.lookup(va, 0, 0x80000, Access::Store, Privilege::User, 0),
            None
        );

        // Re-inserting with D=1 updates in place; store now hits.
        let flags_dirty = flags_clean | (PTE_D as u8);
        tlb.insert(0, va, 0x8000_4000, 0x80000, 0, flags_dirty);
        assert_eq!(
            tlb.lookup(va, 0, 0x80000, Access::Store, Privilege::User, 0),
            Some(0x8000_4000)
        );

        // Execute-only page: Fetch hits, Load misses unless MXR=1.
        let xo = (PTE_V | PTE_X | PTE_A) as u8;
        tlb.insert(0, 0x8000, 0x8000_8000, 0x80000, 0, xo);
        assert_eq!(
            tlb.lookup(0x8000, 0, 0x80000, Access::Fetch, Privilege::Supervisor, 0),
            Some(0x8000_8000)
        );
        assert_eq!(
            tlb.lookup(0x8000, 0, 0x80000, Access::Load, Privilege::Supervisor, 0),
            None
        );
        assert_eq!(
            tlb.lookup(
                0x8000,
                0,
                0x80000,
                Access::Load,
                Privilege::Supervisor,
                MSTATUS_MXR
            ),
            Some(0x8000_8000)
        );
    }

    #[test]
    fn set_eviction_satp_ppn_isolation_and_privilege_edge_cases() {
        let mut tlb = Tlb::new();

        // Same ASID but different satp_ppn must not collide for non-global entries.
        tlb.insert(0, 0x1000, 0x8001_0000, 0x80001, 5, RWX_AD);
        assert_eq!(
            tlb.lookup(0x1000, 5, 0x80002, Access::Load, Privilege::Supervisor, 0),
            None
        );
        assert_eq!(
            tlb.lookup(0x1000, 5, 0x80001, Access::Load, Privilege::Supervisor, 0),
            Some(0x8001_0000)
        );

        // S-mode can never fetch a U-mode page even with SUM=1, and Machine mode
        // never passes pte_permits, and A=0 always fails.
        let u_rwx_ad = (PTE_V | PTE_R | PTE_W | PTE_X | PTE_U | PTE_A | PTE_D) as u8;
        assert!(!pte_permits(
            u_rwx_ad,
            Access::Fetch,
            Privilege::Supervisor,
            MSTATUS_SUM | MSTATUS_MXR
        ));
        assert!(!pte_permits(
            RWX_AD,
            Access::Load,
            Privilege::Machine,
            MSTATUS_SUM | MSTATUS_MXR
        ));
        assert!(!pte_permits(
            (PTE_V | PTE_R | PTE_W | PTE_X | PTE_D) as u8,
            Access::Load,
            Privilege::Supervisor,
            0
        ));

        // Filling more than L0_WAYS entries into the same set evicts oldest round-robin.
        tlb.reset();
        // VPNs spaced by L0_SETS (= 64) map to the same L0 set index.
        let base_vpn = 0u64;
        for way in 0..=(L0_WAYS as u64) {
            let va = ((base_vpn + way * (L0_SETS as u64)) << PAGE_SHIFT) | 0x123;
            let pa = 0x8000_0000 + (way << PAGE_SHIFT);
            tlb.insert(0, va, pa, 0x80000, 1, RWX_AD);
        }
        // Way 0 was evicted; ways 1..=L0_WAYS remain resident.
        let va0 = (base_vpn << PAGE_SHIFT) | 0x123;
        assert_eq!(
            tlb.lookup(va0, 1, 0x80000, Access::Load, Privilege::Supervisor, 0),
            None
        );
        for way in 1..=(L0_WAYS as u64) {
            let va = ((base_vpn + way * (L0_SETS as u64)) << PAGE_SHIFT) | 0x123;
            let pa = 0x8000_0000 + (way << PAGE_SHIFT);
            assert_eq!(
                tlb.lookup(va, 1, 0x80000, Access::Load, Privilege::Supervisor, 0),
                Some(pa | 0x123)
            );
        }

        // sfence.vma targeting a 4 KiB address inside a 1 GiB gigapage evicts the gigapage.
        let giga_va = 0xffff_ffc0_0000_0000u64;
        tlb.insert(2, giga_va, 0x8000_0000, 0x80000, 3, RWX_AD);
        tlb.fence(1, giga_va + 0x1234_5000, 2, 3);
        assert_eq!(
            tlb.lookup(giga_va, 3, 0x80000, Access::Load, Privilege::Supervisor, 0),
            None
        );
    }

    #[test]
    fn vs_tlb_vmid_asid_global_and_hfence_vvma() {
        let mut tlb = VsTlb::new();
        let va = 0x0000_0000_1234_5678u64;
        let gpa_base = 0x0000_0000_9000_0000u64;
        let global_rx = (PTE_V | PTE_R | PTE_X | PTE_A | PTE_G) as u8;
        let user_x = (PTE_V | PTE_X | PTE_U | PTE_A) as u8;

        // Global VS entries share across ASIDs within the same VMID, but not across VMIDs.
        tlb.insert(0, va, gpa_base, 1, 0x80000, 10, global_rx);
        assert_eq!(
            tlb.lookup(va, 1, 20, 0x80001, Access::Load, false, Privilege::Supervisor, false, false),
            Some(gpa_base | 0x678)
        );
        assert_eq!(
            tlb.lookup(va, 2, 10, 0x80000, Access::Load, false, Privilege::Supervisor, false, false),
            None
        );

        // HLVX checks X regardless of MXR and honors vsstatus.SUM on U-pages in VS-mode.
        let va2 = 0x0000_0000_2000_0100u64;
        tlb.insert(1, va2, 0x4000_0000, 1, 0x80000, 10, user_x);
        assert_eq!(
            tlb.lookup(va2, 1, 10, 0x80000, Access::Load, true, Privilege::Supervisor, false, true),
            None
        );
        assert_eq!(
            tlb.lookup(va2, 1, 10, 0x80000, Access::Load, true, Privilege::Supervisor, true, false),
            Some(0x4000_0100)
        );
        assert_eq!(
            tlb.lookup(va2, 1, 10, 0x80000, Access::Load, true, Privilege::User, false, false),
            Some(0x4000_0100)
        );

        // hfence.vvma (rs1=0, rs2!=0) flushes non-global entries in that VMID+ASID only.
        tlb.fence(1, 0, 0, 2, 10);
        assert_eq!(
            tlb.lookup(va2, 1, 10, 0x80000, Access::Load, true, Privilege::User, false, false),
            None
        );
        assert_eq!(
            tlb.lookup(va, 1, 10, 0x80000, Access::Load, false, Privilege::Supervisor, false, false),
            Some(gpa_base | 0x678)
        );

        // Non-canonical address in hfence.vvma is a no-op; canonical vaddr flushes global too.
        tlb.fence(1, 1, 0x0000_0080_0000_0000, 0, 0);
        assert!(tlb
            .lookup(va, 1, 10, 0x80000, Access::Load, false, Privilege::Supervisor, false, false)
            .is_some());
        tlb.fence(1, 1, va, 0, 0);
        assert_eq!(
            tlb.lookup(va, 1, 10, 0x80000, Access::Load, false, Privilege::Supervisor, false, false),
            None
        );
    }

    #[test]
    fn g_tlb_sv39x4_41bit_gpa_permissions_and_hfence_gvma() {
        let mut gtlb = GTlb::new();
        // High 41-bit GPA (bit 40 set, exercising all 29 GPN bits).
        let gpa_high = 0x0000_01ff_8000_1abc_u64;
        let spa_base = 0x0000_0000_8200_0000_u64;
        let u_rx_g = (PTE_V | PTE_R | PTE_X | PTE_U | PTE_A | PTE_G) as u8;
        let no_u = (PTE_V | PTE_R | PTE_W | PTE_X | PTE_A | PTE_D) as u8;

        // G-stage requires PTE_U=1 and ignores PTE_G across VMIDs.
        gtlb.insert(0, gpa_high, spa_base, 3, 0x80004, u_rx_g);
        assert_eq!(
            gtlb.lookup(gpa_high, 3, 0x80004, Access::Load, false, false),
            Some(spa_base | 0xabc)
        );
        assert_eq!(
            gtlb.lookup(gpa_high, 4, 0x80004, Access::Load, false, false),
            None
        );
        assert_eq!(
            gtlb.lookup(gpa_high, 3, 0x80004, Access::Store, false, false),
            None
        );

        let gpa_nou = 0x0000_0000_4000_2000_u64;
        gtlb.insert(0, gpa_nou, 0x8300_0000, 3, 0x80004, no_u);
        assert_eq!(
            gtlb.lookup(gpa_nou, 3, 0x80004, Access::Load, false, true),
            None
        );

        // Out-of-range GPA (>= 2^41, so gpa >> 2 has bit 39+ set) is ignored by hfence.gvma.
        assert!(!gtlb.fence(1, 1u64 << 39, 0, 0));
        assert!(gtlb
            .lookup(gpa_high, 3, 0x80004, Access::Load, false, false)
            .is_some());

        // Targeted hfence.gvma with gpa >> 2 and matching VMID evicts the entry.
        assert!(gtlb.fence(1, gpa_high >> 2, 2, 3));
        assert_eq!(
            gtlb.lookup(gpa_high, 3, 0x80004, Access::Load, false, false),
            None
        );

        // 1 GiB G-stage gigapage in top quarter of 41-bit GPA space.
        let giga_gpa = 0x0000_01c0_1234_5678_u64;
        gtlb.insert(2, giga_gpa, 0x8000_0000, 7, 0x80008, u_rx_g);
        assert_eq!(
            gtlb.lookup(giga_gpa, 7, 0x80008, Access::Fetch, false, false),
            Some(0x8000_0000 | 0x1234_5678)
        );
        assert!(gtlb.fence(0, 0, 2, 7));
        assert_eq!(
            gtlb.lookup(giga_gpa, 7, 0x80008, Access::Fetch, false, false),
            None
        );
    }
}
