//! A machine owns the bus and lends it to one hart for a step.

use crate::csr::MHARTID;
use crate::decode::Instr;
use crate::{Access, Bus, Elf, Hart, Trap};

/// A standalone machine for single-hart programs and lockstep references.
#[derive(Default)]
pub struct SingleHart {
    pub hart: Hart,
    pub bus: Bus,
}

impl std::ops::Deref for SingleHart {
    type Target = Hart;
    fn deref(&self) -> &Hart {
        &self.hart
    }
}

impl std::ops::DerefMut for SingleHart {
    fn deref_mut(&mut self) -> &mut Hart {
        &mut self.hart
    }
}

impl SingleHart {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn load_elf(&mut self, elf: &Elf) -> Result<(), &'static str> {
        self.bus.load_elf(elf)?;
        self.tlb.flush_all();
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
        self.pc = elf.header.entry;
        Ok(())
    }

    pub fn reset(&mut self, entry: u64) {
        self.hart.reset(entry);
        self.bus.reset_devices();
        self.sync_bus_state();
    }

    #[inline]
    pub fn sync_bus_state(&mut self) {
        self.hart.sync_bus_state(&mut self.bus)
    }

    #[inline]
    pub fn decode(&mut self) -> Result<Instr, Trap> {
        self.hart.decode(&mut self.bus)
    }

    #[inline]
    pub fn execute(&mut self) -> Result<u64, Trap> {
        self.hart.execute(&mut self.bus)
    }

    #[inline]
    pub fn step(&mut self) {
        self.hart.step(&mut self.bus)
    }

    #[inline]
    pub fn store(&mut self, addr: u64, len: u64, value: u64) -> Result<(), Trap> {
        self.hart.store(&mut self.bus, addr, len, value)
    }

    #[inline]
    pub fn check_store(&mut self, addr: u64, len: u64) -> Result<u64, Trap> {
        self.hart.check_store(&mut self.bus, addr, len)
    }

    #[inline]
    pub fn translate(&mut self, addr: u64, access: Access) -> Result<u64, Trap> {
        self.hart.translate(&mut self.bus, addr, access)
    }

    #[inline]
    pub(crate) fn translate_flags(
        &mut self,
        vaddr: u64,
        access: Access,
    ) -> Result<(u64, u16), Trap> {
        self.hart.translate_flags(&mut self.bus, vaddr, access)
    }

    #[inline]
    pub fn fetch_instr(&mut self, vaddr: u64) -> Result<u32, Trap> {
        self.hart.fetch_instr(&mut self.bus, vaddr)
    }

    #[inline]
    pub fn load(&mut self, addr: u64, len: u64, access: Access) -> Result<u64, Trap> {
        self.hart.load(&mut self.bus, addr, len, access)
    }
}

/// Steps in a turn. Harts wait for one another in loops, which end with the turn, but an LR
/// and its SC have to be in one nearly always.
const TURN: u64 = 500;

pub struct Harts {
    pub bus: Bus,
    harts: Vec<Hart>,
    now: usize,
    /// Steps left of this turn.
    left: u64,
}

impl Harts {
    /// All start like `first`, but with their own numbers in a0 and `mhartid`. The CLINT and
    /// PLIC on its bus have to serve as many.
    pub fn new(first: SingleHart, count: usize) -> Self {
        let mut harts = vec![first.hart];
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
        Self::of(harts, first.bus)
    }

    pub fn of(harts: Vec<Hart>, bus: Bus) -> Self {
        assert!(!harts.is_empty());
        Self {
            bus,
            harts,
            now: 0,
            left: TURN,
        }
    }

    /// The hart that makes the next step.
    pub fn current(&mut self) -> &mut Hart {
        &mut self.harts[self.now]
    }

    pub fn current_with_bus(&mut self) -> (&mut Hart, &mut Bus) {
        (&mut self.harts[self.now], &mut self.bus)
    }

    pub fn step(&mut self) {
        let hart = &mut self.harts[self.now];
        hart.step(&mut self.bus);
        self.left -= 1;
        // One that waits needs its steps to see an interrupt, but not all of a turn.
        if self.left == 0 || hart.is_waiting() {
            self.pass_on();
        }
    }

    fn pass_on(&mut self) {
        self.left = TURN;
        if self.harts.len() == 1 {
            return;
        }
        self.now = (self.now + 1) % self.harts.len();
        let hart = self.current();
        // The others may have written there.
        hart.reservation = None;
    }

    pub fn count(&self) -> usize {
        self.harts.len()
    }

    pub fn hart(&self, id: usize) -> &Hart {
        &self.harts[id]
    }

    /// Whether every hart is currently asleep in WFI.
    pub fn all_waiting(&self) -> bool {
        self.harts.iter().all(Hart::is_waiting)
    }

    /// Transfer the machine bus to the RTL model.
    pub fn take_bus(&mut self) -> Bus {
        std::mem::take(&mut self.bus)
    }
}

#[cfg(test)]
mod tests;
