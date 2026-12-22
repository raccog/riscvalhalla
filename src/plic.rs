use std::any::Any;

use crate::bus::{BusError, Device};

pub const PLIC_NUM_SOURCES: usize = 64;
pub const PLIC_NUM_WORDS: usize = PLIC_NUM_SOURCES / 32;
pub const PLIC_NUM_CONTEXTS: usize = 2;
pub const PLIC_CONTEXT_M: usize = 0;
pub const PLIC_CONTEXT_S: usize = 1;
const PLIC_PRIORITY_MASK: u32 = 0x7;

// Register region offsets (standard RISC-V PLIC / QEMU virt layout)
const PRIORITY_BASE: u64 = 0x0000_0000;
const PRIORITY_END: u64 = PRIORITY_BASE + (PLIC_NUM_SOURCES as u64) * 4;
const PENDING_BASE: u64 = 0x0000_1000;
const PENDING_END: u64 = PENDING_BASE + (PLIC_NUM_WORDS as u64) * 4;
const ENABLE_BASE: u64 = 0x0000_2000;
const ENABLE_STRIDE: u64 = 0x80;
const ENABLE_END: u64 = ENABLE_BASE + (PLIC_NUM_CONTEXTS as u64) * ENABLE_STRIDE;
const CONTEXT_BASE: u64 = 0x0020_0000;
const CONTEXT_STRIDE: u64 = 0x1000;
const CONTEXT_END: u64 = CONTEXT_BASE + (PLIC_NUM_CONTEXTS as u64) * CONTEXT_STRIDE;
const CONTEXT_THRESHOLD_OFFSET: u64 = 0x0;
const CONTEXT_CLAIM_OFFSET: u64 = 0x4;

/// RISC-V Platform-Level Interrupt Controller (PLIC) for a single hart with
/// M-mode (context 0) and S-mode (context 1) targets.
#[derive(Debug, Clone)]
pub struct Plic {
    priorities: [u32; PLIC_NUM_SOURCES],
    level: [bool; PLIC_NUM_SOURCES],
    pending: [bool; PLIC_NUM_SOURCES],
    /// Bitmask mirror of `pending` (bits 1..63) so `highest_pending` is O(1)
    /// when no external interrupts are pending.
    pending_mask: u64,
    claimed: [bool; PLIC_NUM_SOURCES],
    enables: [[u32; PLIC_NUM_WORDS]; PLIC_NUM_CONTEXTS],
    thresholds: [u32; PLIC_NUM_CONTEXTS],
}

impl Default for Plic {
    fn default() -> Self {
        Self::new()
    }
}

impl Plic {
    pub fn new() -> Self {
        Self {
            priorities: [0; PLIC_NUM_SOURCES],
            level: [false; PLIC_NUM_SOURCES],
            pending: [false; PLIC_NUM_SOURCES],
            pending_mask: 0,
            claimed: [false; PLIC_NUM_SOURCES],
            enables: [[0; PLIC_NUM_WORDS]; PLIC_NUM_CONTEXTS],
            thresholds: [0; PLIC_NUM_CONTEXTS],
        }
    }

    /// Drive a level-triggered interrupt line from an external device into the
    /// PLIC gateway for `src` (valid sources are `1..PLIC_NUM_SOURCES`).
    pub fn set_irq(&mut self, src: u32, asserted: bool) {
        let idx = src as usize;
        if idx == 0 || idx >= PLIC_NUM_SOURCES {
            return;
        }
        self.level[idx] = asserted;
        // The gateway forwards a notification only when not waiting for a
        // completion on this source.
        if asserted && !self.claimed[idx] {
            self.pending[idx] = true;
            self.pending_mask |= 1u64 << idx;
        }
    }

    fn is_enabled(&self, ctx: usize, src: usize) -> bool {
        let word = src / 32;
        let bit = src % 32;
        ((self.enables[ctx][word] >> bit) & 1) != 0
    }

    /// Highest-priority pending and enabled source exceeding `ctx`'s threshold
    /// (lowest source ID breaks ties, per PLIC spec).
    fn highest_pending(&self, ctx: usize) -> u32 {
        let enabled_mask =
            (self.enables[ctx][0] as u64) | ((self.enables[ctx][1] as u64) << 32);
        let mut active = self.pending_mask & enabled_mask;
        if active == 0 {
            return 0;
        }
        let threshold = self.thresholds[ctx];
        let mut best_src = 0u32;
        let mut best_prio = threshold;
        while active != 0 {
            let src = active.trailing_zeros() as usize;
            active &= active - 1;
            let prio = self.priorities[src];
            if prio > best_prio {
                best_prio = prio;
                best_src = src as u32;
            }
        }
        best_src
    }

    /// Whether external interrupt notification is asserted for `ctx`.
    pub fn context_irq(&self, ctx: usize) -> bool {
        ctx < PLIC_NUM_CONTEXTS && self.highest_pending(ctx) != 0
    }

    fn claim(&mut self, ctx: usize) -> u32 {
        let src = self.highest_pending(ctx);
        if src != 0 {
            let idx = src as usize;
            self.pending[idx] = false;
            self.pending_mask &= !(1u64 << idx);
            self.claimed[idx] = true;
        }
        src
    }

    fn complete(&mut self, ctx: usize, src: u32) {
        let idx = src as usize;
        if idx == 0 || idx >= PLIC_NUM_SOURCES {
            return;
        }
        // Per PLIC spec, a completion for a source not enabled on this context
        // is silently ignored.
        if !self.is_enabled(ctx, idx) {
            return;
        }
        if self.claimed[idx] {
            self.claimed[idx] = false;
            // Level-triggered source still asserted re-triggers immediately.
            if self.level[idx] {
                self.pending[idx] = true;
                self.pending_mask |= 1u64 << idx;
            }
        }
    }

    fn read_u32(&mut self, offset: u64) -> u32 {
        if (PRIORITY_BASE..PRIORITY_END).contains(&offset) {
            let src = ((offset - PRIORITY_BASE) / 4) as usize;
            return if src == 0 { 0 } else { self.priorities[src] };
        }
        if (PENDING_BASE..PENDING_END).contains(&offset) {
            let word = ((offset - PENDING_BASE) / 4) as usize;
            let mut bits = 0u32;
            for bit in 0..32 {
                let src = word * 32 + bit;
                if src > 0 && src < PLIC_NUM_SOURCES && self.pending[src] {
                    bits |= 1 << bit;
                }
            }
            return bits;
        }
        if (ENABLE_BASE..ENABLE_END).contains(&offset) {
            let rel = offset - ENABLE_BASE;
            let ctx = (rel / ENABLE_STRIDE) as usize;
            let reg = rel % ENABLE_STRIDE;
            if reg < (PLIC_NUM_WORDS as u64) * 4 {
                return self.enables[ctx][(reg / 4) as usize];
            }
            return 0;
        }
        if (CONTEXT_BASE..CONTEXT_END).contains(&offset) {
            let rel = offset - CONTEXT_BASE;
            let ctx = (rel / CONTEXT_STRIDE) as usize;
            let reg = rel % CONTEXT_STRIDE;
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
                self.priorities[src] = value & PLIC_PRIORITY_MASK;
            }
            return;
        }
        // Pending register array is read-only.
        if (PENDING_BASE..PENDING_END).contains(&offset) {
            return;
        }
        if (ENABLE_BASE..ENABLE_END).contains(&offset) {
            let rel = offset - ENABLE_BASE;
            let ctx = (rel / ENABLE_STRIDE) as usize;
            let reg = rel % ENABLE_STRIDE;
            if reg < (PLIC_NUM_WORDS as u64) * 4 {
                let word = (reg / 4) as usize;
                // Source 0 does not exist so bit 0 of word 0 stays 0.
                self.enables[ctx][word] = if word == 0 { value & !1 } else { value };
            }
            return;
        }
        if (CONTEXT_BASE..CONTEXT_END).contains(&offset) {
            let rel = offset - CONTEXT_BASE;
            let ctx = (rel / CONTEXT_STRIDE) as usize;
            let reg = rel % CONTEXT_STRIDE;
            match reg {
                CONTEXT_THRESHOLD_OFFSET => self.thresholds[ctx] = value & PLIC_PRIORITY_MASK,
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
        self.priorities.fill(0);
        self.level.fill(false);
        self.pending.fill(false);
        self.pending_mask = 0;
        self.claimed.fill(false);
        self.enables = [[0; PLIC_NUM_WORDS]; PLIC_NUM_CONTEXTS];
        self.thresholds.fill(0);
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
}
