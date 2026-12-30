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
