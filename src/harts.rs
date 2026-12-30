//! Several harts on one bus. They take turns, and the one whose turn it is has the bus.

use crate::csr::MHARTID;
use crate::{Bus, Hart};

/// Steps in a turn. Harts wait for one another in loops, which end with the turn, but an LR
/// and its SC have to be in one nearly always.
const TURN: u64 = 500;

pub struct Harts {
    harts: Vec<Hart>,
    now: usize,
    /// Steps left of this turn.
    left: u64,
}

impl Harts {
    /// All start like `first`, but with their own numbers in a0 and `mhartid`. The CLINT and
    /// PLIC on its bus have to serve as many.
    pub fn new(first: Hart, count: usize) -> Self {
        let mut harts = vec![first];
        for id in 1..count {
            let first = &harts[0];
            let mut hart = Hart::new();
            hart.id = id;
            hart.pc = first.pc;
            hart.regs = first.regs.clone();
            hart.regs.set(10, id as u64);
            hart.csrs = first.csrs.clone();
            hart.csrs.regs[MHARTID as usize] = id as u64;
            harts.push(hart);
        }
        Self::of(harts)
    }

    /// The first of these has the bus, and the others have an empty one.
    pub fn of(harts: Vec<Hart>) -> Self {
        Self {
            harts,
            now: 0,
            left: TURN,
        }
    }

    /// The hart that makes the next step. It has the bus.
    pub fn current(&mut self) -> &mut Hart {
        &mut self.harts[self.now]
    }

    pub fn step(&mut self) {
        self.current().step();
        self.left -= 1;
        // One that waits needs its steps to see an interrupt, but not all of a turn.
        if self.left == 0 || self.current().is_waiting() {
            self.pass_on();
        }
    }

    fn pass_on(&mut self) {
        self.left = TURN;
        if self.harts.len() == 1 {
            return;
        }
        let bus = std::mem::take(&mut self.current().bus);
        self.now = (self.now + 1) % self.harts.len();
        let hart = self.current();
        hart.bus = bus;
        // The others may have written there.
        hart.reservation = None;
    }

    pub fn count(&self) -> usize {
        self.harts.len()
    }

    pub fn hart(&self, id: usize) -> &Hart {
        &self.harts[id]
    }

    /// Leaves them with an empty one.
    pub fn take_bus(&mut self) -> Bus {
        std::mem::take(&mut self.current().bus)
    }
}

#[cfg(test)]
mod tests;
