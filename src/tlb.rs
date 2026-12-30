use crate::bus::Access;
use crate::csr::{
    MSTATUS_MXR, MSTATUS_SUM, PAGE_LEVELS, PAGE_SHIFT, PAGE_VPN_BITS, PTE_A, PTE_D, PTE_G, PTE_R,
    PTE_U, PTE_W, PTE_X, Privilege,
};
use crate::decode::sext;

const VPN_MASK_27: u64 = (1 << (PAGE_VPN_BITS * PAGE_LEVELS)) - 1;
const OFFSET_MASK_L0: u64 = (1 << PAGE_SHIFT) - 1;
const OFFSET_MASK_L1: u64 = (1 << (PAGE_SHIFT as u64 + PAGE_VPN_BITS)) - 1;
const OFFSET_MASK_L2: u64 = (1 << (PAGE_SHIFT as u64 + 2 * PAGE_VPN_BITS)) - 1;

/// Kept with an entry's low PTE bits: the page has Zimt's MTAG set.
pub const LEAF_MTAG: u16 = 1 << 8;
/// And this one that Svpbmt makes it I/O.
pub const LEAF_IO: u16 = 1 << 9;

const L0_SETS: usize = 64;
const L0_WAYS: usize = 4;
const L1_SETS: usize = 16;
const L1_WAYS: usize = 2;
const L2_SETS: usize = 4;
const L2_WAYS: usize = 2;

/// Checks Sv39 leaf PTE permission and A/D bits against the effective privilege
/// mode and `mstatus.{SUM,MXR}`. Shared by the TLB fast path and page-table walk.
#[inline]
pub fn pte_permits(flags: u16, access: Access, privilege: Privilege, mstatus: u64) -> bool {
    let f = flags as u64;
    // Svade: software sets A and D.
    if (f & PTE_A) == 0 {
        return false;
    }
    if access == Access::Store && (f & PTE_D) == 0 {
        return false;
    }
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

#[derive(Clone, Copy, Default)]
struct TlbEntry {
    pa_base: u64,
    satp_ppn: u64,
    vpn_tag: u32,
    asid: u16,
    flags: u16,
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
    /// With the physical address come the flags given to `insert`.
    #[inline]
    pub fn lookup_leaf(
        &mut self,
        vaddr: u64,
        asid: u16,
        satp_ppn: u64,
        access: Access,
        privilege: Privilege,
        mstatus: u64,
    ) -> Option<(u64, u16)> {
        let vpn = ((vaddr >> PAGE_SHIFT) & VPN_MASK_27) as u32;

        if let Some(entry) = self.l0.lookup(vpn, asid, satp_ppn) {
            if pte_permits(entry.flags, access, privilege, mstatus) {
                self.hits += 1;
                return Some((entry.pa_base | (vaddr & OFFSET_MASK_L0), entry.flags));
            }
            self.misses += 1;
            return None;
        }
        if let Some(entry) = self.l1.lookup(vpn >> PAGE_VPN_BITS, asid, satp_ppn) {
            if pte_permits(entry.flags, access, privilege, mstatus) {
                self.hits += 1;
                return Some((entry.pa_base | (vaddr & OFFSET_MASK_L1), entry.flags));
            }
            self.misses += 1;
            return None;
        }
        if let Some(entry) = self.l2.lookup(vpn >> (2 * PAGE_VPN_BITS), asid, satp_ppn) {
            if pte_permits(entry.flags, access, privilege, mstatus) {
                self.hits += 1;
                return Some((entry.pa_base | (vaddr & OFFSET_MASK_L2), entry.flags));
            }
            self.misses += 1;
            return None;
        }

        self.misses += 1;
        None
    }

    /// `lookup_leaf` without the flags.
    #[cfg(test)]
    fn lookup(
        &mut self,
        vaddr: u64,
        asid: u16,
        satp_ppn: u64,
        access: Access,
        privilege: Privilege,
        mstatus: u64,
    ) -> Option<u64> {
        self.lookup_leaf(vaddr, asid, satp_ppn, access, privilege, mstatus)
            .map(|(paddr, _)| paddr)
    }

    pub fn insert(
        &mut self,
        level: u8,
        vaddr: u64,
        pa_base: u64,
        satp_ppn: u64,
        asid: u16,
        flags: u16,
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

#[cfg(test)]
mod tests;
