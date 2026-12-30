use super::*;

#[test]
fn priority_threshold_tiebreak_and_claim_complete() {
    let mut plic = Plic::new();
    // Configure sources 5 (prio 3) and 10 (prio 3) on M-context.
    plic.write(4 * 5, 4, 3).unwrap();
    plic.write(4 * 10, 4, 3).unwrap();
    plic.write(ENABLE_BASE, 4, (1 << 5) | (1 << 10)).unwrap();
    plic.write(CONTEXT_BASE, 4, 2).unwrap(); // threshold = 2

    plic.set_irq(10, true);
    plic.set_irq(5, true);
    assert!(plic.context_irq(PLIC_CONTEXT_M));
    assert!(!plic.context_irq(PLIC_CONTEXT_S));

    // Equal priority breaks ties in favor of the lower source ID (5).
    assert_eq!(
        plic.read(CONTEXT_BASE + CONTEXT_CLAIM_OFFSET, 4).unwrap(),
        5
    );
    // Source 10 is still pending.
    assert!(plic.context_irq(PLIC_CONTEXT_M));
    assert_eq!(
        plic.read(CONTEXT_BASE + CONTEXT_CLAIM_OFFSET, 4).unwrap(),
        10
    );
    assert!(!plic.context_irq(PLIC_CONTEXT_M));

    // Deassert source 5, keep source 10 asserted, then complete both.
    plic.set_irq(5, false);
    plic.write(CONTEXT_BASE + CONTEXT_CLAIM_OFFSET, 4, 5)
        .unwrap();
    assert!(!plic.context_irq(PLIC_CONTEXT_M));

    // Level-triggered source 10 is still asserted, so completing re-raises it.
    plic.write(CONTEXT_BASE + CONTEXT_CLAIM_OFFSET, 4, 10)
        .unwrap();
    assert!(plic.context_irq(PLIC_CONTEXT_M));

    // Raising threshold to 3 masks priority-3 interrupts.
    plic.write(CONTEXT_BASE, 4, 3).unwrap();
    assert!(!plic.context_irq(PLIC_CONTEXT_M));
}

#[test]
fn s_context_and_source_zero_invariants() {
    let mut plic = Plic::new();
    // Source 0 is hardwired to 0.
    plic.write(0, 4, 7).unwrap();
    assert_eq!(plic.read(0, 4).unwrap(), 0);
    plic.write(ENABLE_BASE + ENABLE_STRIDE, 4, (1 << 0) | (1 << 10))
        .unwrap();
    assert_eq!(plic.read(ENABLE_BASE + ENABLE_STRIDE, 4).unwrap(), 1 << 10);

    plic.write(4 * 10, 4, 5).unwrap();
    plic.set_irq(10, true);
    assert!(!plic.context_irq(PLIC_CONTEXT_M));
    assert!(plic.context_irq(PLIC_CONTEXT_S));
    assert_eq!(
        plic.read(CONTEXT_BASE + CONTEXT_STRIDE + CONTEXT_CLAIM_OFFSET, 4)
            .unwrap(),
        10
    );
    assert!(!plic.context_irq(PLIC_CONTEXT_S));
}

#[test]
fn high_sources_priority_zero_disabled_complete_and_bus_errors() {
    let mut plic = Plic::new();

    // Non-4-byte or unaligned accesses must fail with BusError.
    assert_eq!(plic.read(0, 1), Err(BusError));
    assert_eq!(plic.read(0, 8), Err(BusError));
    assert_eq!(plic.read(2, 4), Err(BusError));
    assert_eq!(plic.write(0, 2, 1), Err(BusError));
    assert_eq!(plic.write(2, 4, 1), Err(BusError));

    // Claim when nothing is pending returns 0.
    assert_eq!(
        plic.read(CONTEXT_BASE + CONTEXT_CLAIM_OFFSET, 4).unwrap(),
        0
    );

    // Sources in word 1 (32 and 63): priority 0 never interrupts even with threshold 0.
    plic.write(ENABLE_BASE + 4, 4, (1 << 0) | (1 << 31))
        .unwrap();
    assert_eq!(plic.read(ENABLE_BASE + 4, 4).unwrap(), (1 << 0) | (1 << 31));
    plic.set_irq(32, true);
    plic.set_irq(63, true);
    assert_eq!(
        plic.read(PENDING_BASE + 4, 4).unwrap(),
        (1 << 0) | (1 << 31)
    );
    // Pending array is read-only.
    plic.write(PENDING_BASE + 4, 4, 0).unwrap();
    assert_eq!(
        plic.read(PENDING_BASE + 4, 4).unwrap(),
        (1 << 0) | (1 << 31)
    );
    assert!(!plic.context_irq(PLIC_CONTEXT_M));

    // Raising priorities above threshold (0) enables delivery: source 63 (prio 5) beats 32 (prio 2).
    plic.write(4 * 32, 4, 2).unwrap();
    plic.write(4 * 63, 4, 5).unwrap();
    assert!(plic.context_irq(PLIC_CONTEXT_M));
    assert_eq!(
        plic.read(CONTEXT_BASE + CONTEXT_CLAIM_OFFSET, 4).unwrap(),
        63
    );
    assert_eq!(
        plic.read(CONTEXT_BASE + CONTEXT_CLAIM_OFFSET, 4).unwrap(),
        32
    );

    // Completion for a source not enabled on this context is ignored (gateway stays claimed).
    plic.write(ENABLE_BASE + 4, 4, 1 << 0).unwrap(); // disable source 63 on M-context
    plic.write(CONTEXT_BASE + CONTEXT_CLAIM_OFFSET, 4, 63)
        .unwrap();
    // Re-enabling source 63 should NOT re-raise because completion was ignored.
    plic.write(ENABLE_BASE + 4, 4, (1 << 0) | (1 << 31))
        .unwrap();
    assert!(!plic.context_irq(PLIC_CONTEXT_M));

    // Now completing source 63 while enabled re-triggers immediately because line is still high.
    plic.write(CONTEXT_BASE + CONTEXT_CLAIM_OFFSET, 4, 63)
        .unwrap();
    assert!(plic.context_irq(PLIC_CONTEXT_M));

    // Completing an unclaimed source or out-of-range source is a safe no-op.
    plic.write(CONTEXT_BASE + CONTEXT_CLAIM_OFFSET, 4, 0)
        .unwrap();
    plic.write(CONTEXT_BASE + CONTEXT_CLAIM_OFFSET, 4, 999)
        .unwrap();
}

#[test]
fn each_hart_has_its_own_contexts() {
    let mut plic = Plic::with_harts(2);
    let claim = |ctx: u64| CONTEXT_BASE + ctx * CONTEXT_STRIDE + CONTEXT_CLAIM_OFFSET;
    plic.write(4 * 10, 4, 1).unwrap();
    plic.write(ENABLE_BASE + 3 * ENABLE_STRIDE, 4, 1 << 10)
        .unwrap();
    // There is no fifth.
    plic.write(ENABLE_BASE + 4 * ENABLE_STRIDE, 4, 1 << 10)
        .unwrap();
    assert_eq!(plic.read(ENABLE_BASE + 4 * ENABLE_STRIDE, 4).unwrap(), 0);
    plic.set_irq(10, true);
    let raised: Vec<bool> = (0..4).map(|ctx| plic.context_irq(ctx)).collect();
    assert_eq!(raised, [false, false, false, true]);

    // What one context has claimed, no other can.
    plic.write(ENABLE_BASE + ENABLE_STRIDE, 4, 1 << 10).unwrap();
    assert!(plic.context_irq(1));
    assert_eq!(plic.read(claim(3), 4).unwrap(), 10);
    assert_eq!(plic.read(claim(1), 4).unwrap(), 0);
    assert!(!plic.context_irq(1) && !plic.context_irq(3));
}
