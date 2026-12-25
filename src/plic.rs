use std::any::Any;

use crate::bus::{BusError, Device};
use crate::platform::MAX_HARTS;

pub const PLIC_NUM_SOURCES: usize = 64;
pub const PLIC_NUM_WORDS: usize = PLIC_NUM_SOURCES / 32;
/// Contexts of each hart: hart `h` has `2 * h` for M mode and `2 * h + 1` for S mode.
pub const PLIC_HART_CONTEXTS: usize = 2;
pub const PLIC_CONTEXT_M: usize = 0;
pub const PLIC_CONTEXT_S: usize = 1;
const MAX_CONTEXTS: usize = MAX_HARTS * PLIC_HART_CONTEXTS;
const PLIC_PRIORITY_MASK: u32 = 0x7;

// Register region offsets (standard RISC-V PLIC / QEMU virt layout)
const PRIORITY_BASE: u64 = 0x0000_0000;
const PRIORITY_END: u64 = PRIORITY_BASE + (PLIC_NUM_SOURCES as u64) * 4;
const PENDING_BASE: u64 = 0x0000_1000;
const PENDING_END: u64 = PENDING_BASE + (PLIC_NUM_WORDS as u64) * 4;
const ENABLE_BASE: u64 = 0x0000_2000;
const ENABLE_STRIDE: u64 = 0x80;
const CONTEXT_BASE: u64 = 0x0020_0000;
const CONTEXT_STRIDE: u64 = 0x1000;
const CONTEXT_THRESHOLD_OFFSET: u64 = 0x0;
const CONTEXT_CLAIM_OFFSET: u64 = 0x4;

/// RISC-V Platform-Level Interrupt Controller (PLIC) with an M-mode and an S-mode
/// target for each hart.
#[derive(Debug, Clone)]
pub struct Plic {
    contexts: usize,
    /// Per-source priorities (masked to `PLIC_PRIORITY_MASK`, so values fit in `u8`).
    priorities: [u8; PLIC_NUM_SOURCES],
    level_mask: u64,
    pending_mask: u64,
    claimed_mask: u64,
    enables: [u64; MAX_CONTEXTS],
    thresholds: [u32; MAX_CONTEXTS],
    /// Precomputed per-context mask of sources that are enabled with priority
    /// strictly above `thresholds[ctx]`, making `context_irq` a single AND.
    deliverable_mask: [u64; MAX_CONTEXTS],
}

impl Default for Plic {
    fn default() -> Self {
        Self::new()
    }
}

impl Plic {
    pub fn new() -> Self {
        Self::with_harts(1)
    }

    pub fn with_harts(harts: usize) -> Self {
        assert!((1..=MAX_HARTS).contains(&harts));
        Self {
            contexts: harts * PLIC_HART_CONTEXTS,
            priorities: [0; PLIC_NUM_SOURCES],
            level_mask: 0,
            pending_mask: 0,
            claimed_mask: 0,
            enables: [0; MAX_CONTEXTS],
            thresholds: [0; MAX_CONTEXTS],
            deliverable_mask: [0; MAX_CONTEXTS],
        }
    }

    /// Drive a pre-validated source bit (`1 << src`, or `0` for no-op).
    #[inline]
    pub(crate) fn set_irq_bit(&mut self, bit: u64, asserted: bool) {
        if asserted {
            self.level_mask |= bit;
            // The gateway forwards a notification only when not waiting for a
            // completion on this source.
            self.pending_mask |= bit & !self.claimed_mask;
        } else {
            self.level_mask &= !bit;
        }
    }

    /// Drive a level-triggered interrupt line from an external device into the
    /// PLIC gateway for `src` (valid sources are `1..PLIC_NUM_SOURCES`).
    #[inline]
    pub fn set_irq(&mut self, src: u32, asserted: bool) {
        let idx = src as usize;
        if idx == 0 || idx >= PLIC_NUM_SOURCES {
            return;
        }
        self.set_irq_bit(1u64 << idx, asserted);
    }

    #[inline]
    pub(crate) fn has_pending(&self) -> bool {
        self.pending_mask != 0
    }

    fn recompute_deliverable(&mut self, ctx: usize) {
        let mut enabled = self.enables[ctx];
        let threshold = self.thresholds[ctx];
        let mut mask = 0u64;
        while enabled != 0 {
            let src = enabled.trailing_zeros() as usize;
            enabled &= enabled - 1;
            if (self.priorities[src] as u32) > threshold {
                mask |= 1u64 << src;
            }
        }
        self.deliverable_mask[ctx] = mask;
    }

    /// Highest-priority pending and enabled source exceeding `ctx`'s threshold
    /// (lowest source ID breaks ties, per PLIC spec), or 0. A claim would get it.
    pub fn highest_pending(&self, ctx: usize) -> u32 {
        let mut active = self.pending_mask & self.deliverable_mask[ctx];
        if active == 0 {
            return 0;
        }
        let mut best_src = 0u32;
        let mut best_prio = self.thresholds[ctx];
        while active != 0 {
            let src = active.trailing_zeros() as usize;
            active &= active - 1;
            let prio = self.priorities[src] as u32;
            if prio > best_prio {
                best_prio = prio;
                best_src = src as u32;
            }
        }
        best_src
    }

    /// Whether external interrupt notification is asserted for `ctx`.
    #[inline]
    pub fn context_irq(&self, ctx: usize) -> bool {
        (self.pending_mask & self.deliverable_mask[ctx]) != 0
    }

    fn claim(&mut self, ctx: usize) -> u32 {
        let src = self.highest_pending(ctx);
        if src != 0 {
            let bit = 1u64 << src;
            self.pending_mask &= !bit;
            self.claimed_mask |= bit;
        }
        src
    }

    fn complete(&mut self, ctx: usize, src: u32) {
        let idx = src as usize;
        if idx == 0 || idx >= PLIC_NUM_SOURCES {
            return;
        }
        let bit = 1u64 << idx;
        // Per PLIC spec, a completion for a source not enabled on this context
        // is silently ignored.
        if (self.enables[ctx] & bit) == 0 {
            return;
        }
        if (self.claimed_mask & bit) != 0 {
            self.claimed_mask &= !bit;
            // Level-triggered source still asserted re-triggers immediately.
            if (self.level_mask & bit) != 0 {
                self.pending_mask |= bit;
            }
        }
    }

    /// The context whose block of registers an offset is in, and where in it.
    fn context_at(&self, offset: u64, base: u64, stride: u64) -> Option<(usize, u64)> {
        let at = offset.checked_sub(base)?;
        let ctx = (at / stride) as usize;
        (ctx < self.contexts).then_some((ctx, at % stride))
    }

    fn read_u32(&mut self, offset: u64) -> u32 {
        if (PRIORITY_BASE..PRIORITY_END).contains(&offset) {
            let src = ((offset - PRIORITY_BASE) / 4) as usize;
            return if src == 0 {
                0
            } else {
                self.priorities[src] as u32
            };
        }
        if (PENDING_BASE..PENDING_END).contains(&offset) {
            let word = ((offset - PENDING_BASE) / 4) as usize;
            return (self.pending_mask >> (word * 32)) as u32;
        }
        if let Some((ctx, reg)) = self.context_at(offset, ENABLE_BASE, ENABLE_STRIDE) {
            if reg < (PLIC_NUM_WORDS as u64) * 4 {
                let word = (reg / 4) as usize;
                return (self.enables[ctx] >> (word * 32)) as u32;
            }
            return 0;
        }
        if let Some((ctx, reg)) = self.context_at(offset, CONTEXT_BASE, CONTEXT_STRIDE) {
            return match reg {
                CONTEXT_THRESHOLD_OFFSET => self.thresholds[ctx],
                CONTEXT_CLAIM_OFFSET => self.claim(ctx),
                _ => 0,
            };
        }
        0
    }

    fn write_u32(&mut self, offset: u64, value: u32) {
        if (PRIORITY_BASE..PRIORITY_END).contains(&offset) {
            let src = ((offset - PRIORITY_BASE) / 4) as usize;
            if src != 0 {
                let prio = value & PLIC_PRIORITY_MASK;
                self.priorities[src] = prio as u8;
                let bit = 1u64 << src;
                for ctx in 0..self.contexts {
                    if (self.enables[ctx] & bit) != 0 && prio > self.thresholds[ctx] {
                        self.deliverable_mask[ctx] |= bit;
                    } else {
                        self.deliverable_mask[ctx] &= !bit;
                    }
                }
            }
            return;
        }
        // Pending register array is read-only.
        if (PENDING_BASE..PENDING_END).contains(&offset) {
            return;
        }
        if let Some((ctx, reg)) = self.context_at(offset, ENABLE_BASE, ENABLE_STRIDE) {
            if reg < (PLIC_NUM_WORDS as u64) * 4 {
                let word = (reg / 4) as usize;
                // Source 0 does not exist so bit 0 of word 0 stays 0.
                let masked = if word == 0 { value & !1 } else { value };
                let shift = word * 32;
                self.enables[ctx] =
                    (self.enables[ctx] & !(0xffff_ffffu64 << shift)) | ((masked as u64) << shift);
                self.recompute_deliverable(ctx);
            }
            return;
        }
        if let Some((ctx, reg)) = self.context_at(offset, CONTEXT_BASE, CONTEXT_STRIDE) {
            match reg {
                CONTEXT_THRESHOLD_OFFSET => {
                    self.thresholds[ctx] = value & PLIC_PRIORITY_MASK;
                    self.recompute_deliverable(ctx);
                }
                CONTEXT_CLAIM_OFFSET => self.complete(ctx, value),
                _ => {}
            }
        }
    }
}

impl Device for Plic {
    fn read(&mut self, offset: u64, len: u64) -> Result<u64, BusError> {
        if len != 4 || (offset & 3) != 0 {
            return Err(BusError);
        }
        Ok(self.read_u32(offset) as u64)
    }

    fn write(&mut self, offset: u64, len: u64, value: u64) -> Result<(), BusError> {
        if len != 4 || (offset & 3) != 0 {
            return Err(BusError);
        }
        self.write_u32(offset, value as u32);
        Ok(())
    }

    fn reset(&mut self) {
        *self = Self::with_harts(self.contexts / PLIC_HART_CONTEXTS);
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

#[cfg(test)]
mod tests {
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
        assert_eq!(plic.read(CONTEXT_BASE + CONTEXT_CLAIM_OFFSET, 4).unwrap(), 5);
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
        assert_eq!(
            plic.read(ENABLE_BASE + ENABLE_STRIDE, 4).unwrap(),
            1 << 10
        );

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
        assert_eq!(plic.read(CONTEXT_BASE + CONTEXT_CLAIM_OFFSET, 4).unwrap(), 0);

        // Sources in word 1 (32 and 63): priority 0 never interrupts even with threshold 0.
        plic.write(ENABLE_BASE + 4, 4, (1 << 0) | (1 << 31)).unwrap();
        assert_eq!(
            plic.read(ENABLE_BASE + 4, 4).unwrap(),
            (1 << 0) | (1 << 31)
        );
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
        plic.write(ENABLE_BASE + 4, 4, (1 << 0) | (1 << 31)).unwrap();
        assert!(!plic.context_irq(PLIC_CONTEXT_M));

        // Now completing source 63 while enabled re-triggers immediately because line is still high.
        plic.write(CONTEXT_BASE + CONTEXT_CLAIM_OFFSET, 4, 63)
            .unwrap();
        assert!(plic.context_irq(PLIC_CONTEXT_M));

        // Completing an unclaimed source or out-of-range source is a safe no-op.
        plic.write(CONTEXT_BASE + CONTEXT_CLAIM_OFFSET, 4, 0).unwrap();
        plic.write(CONTEXT_BASE + CONTEXT_CLAIM_OFFSET, 4, 999)
            .unwrap();
    }

    #[test]
    fn each_hart_has_its_own_contexts() {
        let mut plic = Plic::with_harts(2);
        let claim = |ctx: u64| CONTEXT_BASE + ctx * CONTEXT_STRIDE + CONTEXT_CLAIM_OFFSET;
        plic.write(4 * 10, 4, 1).unwrap();
        plic.write(ENABLE_BASE + 3 * ENABLE_STRIDE, 4, 1 << 10).unwrap();
        // There is no fifth.
        plic.write(ENABLE_BASE + 4 * ENABLE_STRIDE, 4, 1 << 10).unwrap();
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
}
