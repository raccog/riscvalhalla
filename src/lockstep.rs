//! Lockstep comparison: every step of a hart is repeated by a reference, and
//! the first difference stops the run.
//!
//! The hart under test is known only through its `Commit`s, so it can be this
//! simulator or an RTL core. The reference is Spike (`spike.rs`) to check the
//! simulator, or the simulator (`HartReference`) to check RTL.
//!
//! The reference has no devices and no clock. Interrupt lines, the time, and
//! the data devices return are taken from the commit. Everything else it works
//! out for itself.

mod check;
mod reference;

pub use reference::HartReference;
#[cfg(feature = "spike")]
pub(crate) use reference::is_failed_sc;

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::fmt::{self, Write as _};
use std::rc::Rc;

use crate::bus::{BusError, BusIrqState, Device};
use crate::commit::{
    Commit, CommitTrap, DeviceAccess, IRQ_LINES, Recorder, Store, csr_name, is_free_running,
    reported_csrs, reported_value,
};
use crate::csr::*;
use crate::hart::Pinned;
use crate::regs::NUM_REGS;
use crate::tlb::LEAF_IO;
use crate::trap::{Exception, Trap};
use crate::{Access, SingleHart};

/// How many steps to show before a divergence.
const HISTORY: usize = 12;

/// Every step compares the CSRs that either side wrote. All of them are
/// compared this often, to catch a write that neither side reported.
const FULL_CSR_CHECK_INTERVAL: u64 = 4096;

/// Everything a commit can change except CSRs and memory. `repr(C)` because
/// `spike_shim.cpp` fills it.
#[repr(C)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchState {
    pub pc: u64,
    pub privilege: u8,
    pub x: [u64; NUM_REGS],
    pub f: [u64; NUM_REGS],
}

impl Default for ArchState {
    fn default() -> Self {
        Self {
            pc: 0,
            privilege: Privilege::Machine as u8,
            x: [0; NUM_REGS],
            f: [0; NUM_REGS],
        }
    }
}

impl ArchState {
    pub fn of(hart: &crate::Hart) -> Self {
        Self {
            pc: hart.pc,
            privilege: hart.csrs.privilege as u8,
            x: hart.regs.snapshot(),
            f: hart.fregs.snapshot(),
        }
    }

    pub(crate) fn apply(&mut self, commit: &Commit) {
        self.pc = commit.next_pc;
        self.privilege = commit.next_privilege;
        for &(reg, value) in &commit.x_writes {
            if reg != 0 {
                self.x[reg as usize] = value;
            }
        }
        for &(reg, value) in &commit.f_writes {
            self.f[reg as usize] = value;
        }
    }
}

/// What a hart got from the page tables for an address.
#[derive(Debug)]
pub enum Outcome {
    /// One of these pages.
    Page(Vec<u64>),
    /// Some page, whether or not anything is there.
    Mapped,
    PageFault,
    /// From reading a PTE or from the access itself.
    AccessFault,
    /// The same, or that tags may not be in this page: it is mapped as I/O, or not RAM.
    NoTags,
}

#[derive(Debug)]
pub struct Translation {
    pub vaddr: u64,
    pub access: Access,
    pub outcome: Outcome,
}

/// The model a hart is checked against.
pub trait Reference {
    /// Runs one step with the inputs in `commit`: `irq`, `time`, and `io`. A
    /// WFI must retire at once. Fails if the device accesses are not the ones
    /// in `io`.
    fn step(&mut self, commit: &Commit) -> Result<(), String>;

    fn read_state(&self, state: &mut ArchState);
    fn write_state(&mut self, state: &ArchState);

    /// CSR values are as `Commit::csr_writes` defines them.
    fn csr(&self, addr: u16) -> Option<u64>;
    fn set_csr(&mut self, addr: u16, value: u64);

    /// What the last step wrote.
    fn csr_writes(&self) -> Vec<u16>;
    fn stores(&self) -> Vec<Store>;

    /// Writes RAM behind the hart's back, as a device or a test harness does.
    fn write_memory(&mut self, paddr: u64, data: &[u8]);

    /// A doubleword of RAM.
    fn read_memory(&mut self, _paddr: u64) -> Option<u64> {
        None
    }

    /// Another hart has written `data`, at the bytes set in `bytes`, to a doubleword of
    /// RAM. An SC to that line must then fail.
    fn write_from_other_hart(&mut self, _paddr: u64, _bytes: u8, _data: u64) {
        unimplemented!("this reference is for one hart");
    }

    /// Makes the reference translate addresses in the next step as the hart did. A hart
    /// may go by a PTE that has since changed until it executes an SFENCE.VMA, so where
    /// the page tables as they are now do not do, PTEs may have any of the values in
    /// `walked`. If nothing does, the next step will differ.
    fn translate_as_hart(&mut self, _made: &[Translation], _walked: &HashMap<u64, Vec<u64>>) {}

    /// The PTE that maps an address, by each walk that `translate_as_hart` could make.
    fn leaf_ptes(&mut self, _vaddr: u64, _walked: &HashMap<u64, Vec<u64>>) -> Vec<(u64, u64)> {
        Vec::new()
    }

    /// Bits of a CSR in which the two may differ without either being wrong.
    /// The reference then takes the hart's value.
    fn tolerated(&self, _addr: u16, _hart: u64, _reference: u64) -> u64 {
        0
    }

    /// Whether the outcome of this step is the implementation's choice, so that
    /// on a difference the reference takes the hart's state and the run goes on.
    fn may_differ(&self, _commit: &Commit) -> bool {
        false
    }

    fn disassemble(&self, _insn: u32) -> Option<String> {
        None
    }
}

/// The first step on which the hart and the reference differ.
#[derive(Debug)]
pub struct Divergence {
    pub order: u64,
    pub pc: u64,
    report: String,
}

impl fmt::Display for Divergence {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.report)
    }
}

impl std::error::Error for Divergence {}

/// Enough of a past commit to print it.
#[derive(Clone, Copy)]
struct Past {
    pc: u64,
    insn: u32,
    privilege: u8,
    trap: Option<CommitTrap>,
}

/// Checks a stream of commits against a reference.
pub struct Checker {
    reference: Box<dyn Reference>,
    /// The hart's state, built up from its commits.
    hart: ArchState,
    csrs: BTreeMap<u16, u64>,
    /// Scratch space for the reference's state.
    expected: ArchState,
    history: VecDeque<Past>,
    steps: u64,
    resyncs: u64,
    check_csrs: bool,
}

/// Runs a simulator hart in lockstep with a reference.
pub struct Lockstep {
    recorder: Recorder,
    checker: Checker,
}

impl Lockstep {
    /// Starts a lockstep run with the reference called `name`, if any: the
    /// value of a `--lockstep` option.
    pub fn from_option(name: Option<&str>, hart: &SingleHart) -> Result<Option<Self>, String> {
        name.map(|name| Ok(Self::new(hart, reference_by_name(name, hart)?)))
            .transpose()
    }

    /// `reference` must have been made from `hart` as it is now.
    pub fn new(hart: &SingleHart, reference: Box<dyn Reference>) -> Self {
        let csrs = reported_csrs(&hart.csrs).map(|a| (a, reported_value(&hart.csrs, a)));
        Self {
            recorder: Recorder::new(hart),
            checker: Checker::new(ArchState::of(hart), csrs, reference),
        }
    }

    /// Runs and checks one `Hart::step()`. Returns `None` while the hart waits
    /// in WFI or WRS.
    pub fn step(&mut self, hart: &mut SingleHart) -> Result<Option<&Commit>, Box<Divergence>> {
        self.step_on(&mut hart.hart, &mut hart.bus)
    }

    pub(crate) fn step_on(
        &mut self,
        hart: &mut crate::Hart,
        bus: &mut crate::Bus,
    ) -> Result<Option<&Commit>, Box<Divergence>> {
        let Some(commit) = self.recorder.step_on(hart, bus) else {
            return Ok(None);
        };
        self.checker.check(commit)?;
        Ok(Some(commit))
    }

    pub fn checker(&mut self) -> &mut Checker {
        &mut self.checker
    }
}

/// Makes the reference called `name` (`spike` or `self`), starting from the
/// state `hart` is in.
pub fn reference_by_name(name: &str, hart: &SingleHart) -> Result<Box<dyn Reference>, String> {
    match name {
        "self" => Ok(Box::new(HartReference::new(hart))),
        #[cfg(feature = "spike")]
        "spike" => Ok(Box::new(crate::spike::SpikeReference::new(hart)?)),
        #[cfg(not(feature = "spike"))]
        "spike" => Err("built without Spike: add --features spike, or use make lockstep".into()),
        _ => Err(format!(
            "unknown reference {name:?} (expected spike or self)"
        )),
    }
}

/// Visits a hart's RAM a page at a time, skipping pages that are all zero.
pub(crate) fn for_each_used_page(hart: &SingleHart, mut visit: impl FnMut(u64, &[u8])) {
    let mut page = [0u8; PAGE_SIZE as usize];
    for (base, size) in hart.bus.ram_ranges() {
        let mut offset = 0;
        while offset < size {
            let len = (size - offset).min(PAGE_SIZE) as usize;
            let chunk = &mut page[..len];
            if hart.bus.dma_read_bytes(base + offset, chunk).is_ok()
                && chunk.iter().any(|&b| b != 0)
            {
                visit(base + offset, chunk);
            }
            offset += len as u64;
        }
    }
}

#[cfg(test)]
mod tests;
