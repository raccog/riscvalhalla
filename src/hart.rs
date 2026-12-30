mod atomic;
mod compressed;
mod floating;
mod integer;
mod memory;
mod stores;
mod system;

use crate::bus::{Access, Bus};
use crate::commit::Store;
use crate::csr::*;
use crate::decode::*;
use crate::elf::Elf;
use crate::float::*;
use crate::regs::{FloatRegisters, Registers};
use crate::tagging::TAG_RANDOM_SEED;
use crate::tlb::{LEAF_IO, LEAF_MTAG, Tlb, pte_permits};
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

/// Architectural cache block size for Zic64b/Zicbom/Zicboz (matches
/// `CACHE_BLOCK_SIZE` in `riscvalhalla-rv64gc.yaml` and `cache_block_size_exp: 6`
/// in `sail.json`).
pub const CACHE_BLOCK_SIZE: u64 = 64;

/// The page that an address is on, or the fault that it gives.
#[derive(Clone, Copy, Debug)]
pub struct Pinned {
    pub vaddr: u64,
    pub access: Access,
    /// The page and its flags, as `translate_as` returns them.
    pub result: Result<(u64, u16), Trap>,
}

impl Pinned {
    fn is_for(&self, vaddr: u64, access: Access) -> bool {
        (self.vaddr ^ vaddr) & !(PAGE_SIZE - 1) == 0 && self.access == access
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Reservation {
    pub address: u64,
    pub size: u64,
}

impl Reservation {
    fn matches(self, address: u64, size: u64) -> bool {
        self.size == size && self.address & !7 == address & !7
    }
}

pub struct Hart {
    pub bus: Bus,
    /// Whose interrupt lines of the CLINT and PLIC it looks at.
    pub id: usize,
    pub pc: u64,
    pub regs: Registers,
    pub fregs: FloatRegisters,
    pub csrs: Csrs,
    pub tlb: Tlb,
    /// Translations to use instead of a page-table walk, for a lockstep reference whose
    /// hart goes by PTEs that are no longer in memory. Not looked at on a TLB hit.
    pub pinned: Vec<Pinned>,
    pub halted: bool,

    pub reservation: Option<Reservation>,

    pub trapped: bool,
    pub last_trap: Option<Trap>,

    /// Where Zimt's GENTAG gets its next tag from.
    pub(crate) tag_random: u64,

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
    pub(crate) fn invalidate_reservation(&mut self, address: u64, line_size: u64) {
        let mask = !(line_size - 1);
        if self
            .reservation
            .is_some_and(|r| r.address & mask == address & mask)
        {
            self.reservation = None;
        }
    }

    pub fn new() -> Self {
        Self {
            bus: Bus::new(),
            id: 0,
            pc: 0,
            regs: Registers::default(),
            fregs: FloatRegisters::default(),
            csrs: Csrs::new(),
            tlb: Tlb::new(),
            pinned: Vec::new(),
            halted: false,
            reservation: None,
            trapped: false,
            last_trap: None,
            tag_random: TAG_RANDOM_SEED,
            last_insn: 0,
            store_log: None,
            wait: None,
        }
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

    pub fn is_wfi(&self) -> bool {
        matches!(
            self.wait,
            Some(WaitState {
                kind: WaitKind::Wfi,
                ..
            })
        )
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
        self.csrs.reset();
        self.tlb.reset();
        self.bus.reset_devices();
        self.halted = false;
        self.reservation = None;
        self.trapped = false;
        self.last_trap = None;
        self.tag_random = TAG_RANDOM_SEED;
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

    fn tick_counters(&mut self, instruction_retired: bool) {
        self.bus.tick();
        // When a CLINT is attached it owns mtime (synced to TIME below);
        // otherwise Csrs advances TIME itself.
        let has_clint = self.bus.clint().is_some();
        self.csrs.tick_counters(instruction_retired, !has_clint);
        self.sync_bus_state();
    }

    /// Accrues FP exception flags into `fcsr`, marking `mstatus.FS` Dirty only
    /// when `fflags` actually changes (matching `Fflags_Dirty_Precise`).
    fn accrue_fflags(&mut self, flags: u64) {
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

        if instr.is_compressed() {
            return self.exec_compressed(instr);
        }
        match instr.opcode() {
            OPCODE_AMO => self.exec_atomic(instr),
            OPCODE_SYSTEM | OPCODE_MISC_MEM => self.exec_system(instr),
            OPCODE_LOAD_FP | OPCODE_STORE_FP | OPCODE_MADD | OPCODE_MSUB | OPCODE_NMSUB
            | OPCODE_NMADD | OPCODE_OP_FP => self.exec_floating(instr),
            _ => self.exec_integer(instr),
        }
    }

    pub fn pending_interrupt(&self) -> Option<Interrupt> {
        let pending = self.csrs.effective_mip() & self.csrs.regs[MIE as usize];
        if pending == 0 {
            return None;
        }

        // Standard priority order within the same target privilege mode (Priv Spec + Sscofpmf).
        let order = [
            Interrupt::MachineExternal,
            Interrupt::MachineSoftware,
            Interrupt::MachineTimer,
            Interrupt::SupervisorExternal,
            Interrupt::SupervisorSoftware,
            Interrupt::SupervisorTimer,
            Interrupt::LocalCounterOverflow,
        ];

        let m_pending = pending & !self.csrs.regs[MIDELEG as usize];
        let s_pending = pending & self.csrs.regs[MIDELEG as usize];

        let m_enabled = self.csrs.privilege < Privilege::Machine
            || (self.csrs.regs[MSTATUS as usize] & MSTATUS_MIE) != 0;
        let s_enabled = self.csrs.privilege < Privilege::Supervisor
            || (self.csrs.privilege == Privilege::Supervisor
                && (self.csrs.regs[MSTATUS as usize] & MSTATUS_SIE) != 0);

        // Machine-targeted interrupts outrank all delegated interrupts.
        for (enabled, bits) in [(m_enabled, m_pending), (s_enabled, s_pending)] {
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

        let deleg = if trap.interrupt {
            self.csrs.regs[MIDELEG as usize]
        } else {
            self.csrs.regs[MEDELEG as usize]
        };

        if prev_priv <= Privilege::Supervisor && ((deleg >> code) & 1) != 0 {
            self.csrs.regs[SEPC as usize] = self.pc;
            self.csrs.regs[SCAUSE as usize] = code | if trap.interrupt { 1 << 63 } else { 0 };
            self.csrs.regs[STVAL as usize] = trap.val;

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

            self.csrs.privilege = Privilege::Supervisor;
            self.pc = self.trap_vector(STVEC, trap);
            return;
        }

        self.csrs.regs[MEPC as usize] = self.pc;
        self.csrs.regs[MCAUSE as usize] = code | if trap.interrupt { 1 << 63 } else { 0 };
        self.csrs.regs[MTVAL as usize] = trap.val;

        let mut mstatus = self.csrs.regs[MSTATUS as usize];
        // Save privilege
        mstatus = (mstatus & !MSTATUS_MPP_MASK) | ((prev_priv as u64) << MSTATUS_MPP_SHIFT);
        // Save interrupt enable bit
        mstatus = (mstatus & !MSTATUS_MPIE)
            | (((mstatus >> MSTATUS_MIE_SHIFT) & 1) << MSTATUS_MPIE_SHIFT);
        // Disable interrupts
        mstatus &= !MSTATUS_MIE;
        self.csrs.regs[MSTATUS as usize] = mstatus;

        self.csrs.privilege = Privilege::Machine;
        self.pc = self.trap_vector(MTVEC, trap);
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

            self.pc = self.csrs.regs[SEPC as usize];
            return;
        }

        // Restore interrupts
        let mut mstatus = self.csrs.regs[MSTATUS as usize];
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
        mstatus &= !MSTATUS_MPP_MASK;
        self.csrs.regs[MSTATUS as usize] = mstatus;
        self.csrs.privilege = privilege;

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
                WaitKind::WrsNto => (self.reservation.is_none() || irq_pending, WFI_MAX_WAIT),
                WaitKind::WrsSto => (self.reservation.is_none() || irq_pending, WRS_STO_MAX_WAIT),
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
mod tests;
