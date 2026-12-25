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
mod tests {
    use super::*;
    use crate::csr::PTE_V;

    const RWX_AD: u16 = (PTE_V | PTE_R | PTE_W | PTE_X | PTE_A | PTE_D) as u16;
    const RWX_GAD: u16 = (PTE_V | PTE_R | PTE_W | PTE_X | PTE_G | PTE_A | PTE_D) as u16;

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
        let flags_clean = (PTE_V | PTE_R | PTE_W | PTE_U | PTE_A) as u16;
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
        let flags_dirty = flags_clean | (PTE_D as u16);
        tlb.insert(0, va, 0x8000_4000, 0x80000, 0, flags_dirty);
        assert_eq!(
            tlb.lookup(va, 0, 0x80000, Access::Store, Privilege::User, 0),
            Some(0x8000_4000)
        );

        // Execute-only page: Fetch hits, Load misses unless MXR=1.
        let xo = (PTE_V | PTE_X | PTE_A) as u16;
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
        let u_rwx_ad = (PTE_V | PTE_R | PTE_W | PTE_X | PTE_U | PTE_A | PTE_D) as u16;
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
            (PTE_V | PTE_R | PTE_W | PTE_X | PTE_D) as u16,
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
}
