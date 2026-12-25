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

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::fmt::{self, Write as _};
use std::rc::Rc;

use crate::bus::{BusError, BusIrqState, Device};
use crate::commit::{
    Commit, CommitTrap, DeviceAccess, IRQ_LINES, Recorder, Store, VectorHex, csr_name,
    is_free_running, reported_csrs, reported_value,
};
use crate::csr::*;
use crate::hart::Pinned;
use crate::regs::{NUM_REGS, VLEN_BYTES};
use crate::trap::{Exception, Trap};
use crate::{Access, Hart};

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
    pub virt: bool,
    pub x: [u64; NUM_REGS],
    pub f: [u64; NUM_REGS],
    pub v: [[u8; VLEN_BYTES]; NUM_REGS],
}

impl Default for ArchState {
    fn default() -> Self {
        Self {
            pc: 0,
            privilege: Privilege::Machine as u8,
            virt: false,
            x: [0; NUM_REGS],
            f: [0; NUM_REGS],
            v: [[0; VLEN_BYTES]; NUM_REGS],
        }
    }
}

impl ArchState {
    pub fn of(hart: &Hart) -> Self {
        Self {
            pc: hart.pc,
            privilege: hart.csrs.privilege as u8,
            virt: hart.csrs.v,
            x: hart.regs.snapshot(),
            f: hart.fregs.snapshot(),
            v: *hart.vregs.bytes(),
        }
    }

    pub(crate) fn apply(&mut self, commit: &Commit) {
        self.pc = commit.next_pc;
        self.privilege = commit.next_privilege;
        self.virt = commit.next_virt;
        for &(reg, value) in &commit.x_writes {
            if reg != 0 {
                self.x[reg as usize] = value;
            }
        }
        for &(reg, value) in &commit.f_writes {
            self.f[reg as usize] = value;
        }
        for &(reg, value) in &commit.v_writes {
            self.v[reg as usize] = value;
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
    virt: bool,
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

impl Checker {
    /// `state` and `csrs` are what the hart starts with, and the reference must
    /// start with the same.
    pub fn new(
        state: ArchState,
        csrs: impl IntoIterator<Item = (u16, u64)>,
        reference: Box<dyn Reference>,
    ) -> Self {
        Self {
            reference,
            expected: state.clone(),
            hart: state,
            csrs: csrs.into_iter().collect(),
            history: VecDeque::with_capacity(HISTORY),
            steps: 0,
            resyncs: 0,
            check_csrs: true,
        }
    }

    /// For a core that does not report `Commit::csr_writes` yet. Trap causes,
    /// and every CSR value the program reads, are still compared.
    pub fn ignore_csr_writes(&mut self) {
        self.check_csrs = false;
    }

    /// Commits compared so far.
    pub fn steps(&self) -> u64 {
        self.steps
    }

    /// Steps after which the reference took the hart's state
    /// (`Reference::may_differ`).
    pub fn resyncs(&self) -> u64 {
        self.resyncs
    }

    /// Tells the reference about a write to RAM made outside the hart.
    pub fn write_memory(&mut self, paddr: u64, data: &[u8]) {
        self.reference.write_memory(paddr, data);
    }

    /// The model itself, for what a machine of several harts has to tell it.
    pub fn reference(&mut self) -> &mut dyn Reference {
        self.reference.as_mut()
    }

    /// A register of the hart, after the commits so far.
    pub fn x(&self, reg: usize) -> u64 {
        self.hart.x[reg]
    }

    pub fn check(&mut self, commit: &Commit) -> Result<(), Box<Divergence>> {
        let mut diff = String::new();
        if (commit.pc, commit.privilege, commit.virt)
            != (self.hart.pc, self.hart.privilege, self.hart.virt)
        {
            let _ = writeln!(
                diff,
                "  the step began at {:#x} in {}, but the one before it ended at {:#x} in {}",
                commit.pc,
                mode_name(commit.privilege, commit.virt),
                self.hart.pc,
                mode_name(self.hart.privilege, self.hart.virt),
            );
            return Err(self.diverged(commit, &diff));
        }

        self.hart.apply(commit);
        if self.check_csrs {
            self.csrs.extend(commit.csr_writes.iter().copied());
        }

        let io = self.reference.step(commit);
        self.take_hart_only_values(commit);
        self.reference.read_state(&mut self.expected);

        if let Err(error) = io {
            let _ = writeln!(diff, "  {error}");
        }
        self.compare_state(&mut diff);
        self.compare_trap(commit, &mut diff);
        self.compare_stores(commit, &mut diff);
        if self.check_csrs {
            let mut touched = self.reference.csr_writes();
            touched.extend(commit.csr_writes.iter().map(|w| w.0));
            // Counting is not reported as a write.
            touched.push(MINSTRET);
            if self.steps.is_multiple_of(FULL_CSR_CHECK_INTERVAL) {
                touched.extend(self.csrs.keys());
            }
            touched.sort_unstable();
            touched.dedup();
            self.compare_csrs(&touched, &mut diff);
        }

        if !diff.is_empty() {
            if !self.reference.may_differ(commit) {
                return Err(self.diverged(commit, &diff));
            }
            self.resync();
        }
        for write in &commit.dma {
            self.reference.write_memory(write.paddr, &write.data);
        }

        self.steps += 1;
        if self.history.len() == HISTORY {
            self.history.pop_front();
        }
        self.history.push_back(Past {
            pc: commit.pc,
            insn: commit.insn,
            privilege: commit.privilege,
            virt: commit.virt,
            trap: commit.trap,
        });
        Ok(())
    }

    /// A read of a counter that only the hart can know, or of a CSR in which a
    /// difference is tolerated, gives the reference's `rd` the hart's value.
    fn take_hart_only_values(&mut self, commit: &Commit) {
        let Some(addr) = commit.csr_operand() else {
            return;
        };
        let rd = commit.rd();
        if commit.trap.is_some() || rd == 0 {
            return;
        }
        self.reference.read_state(&mut self.expected);
        let (hart, reference) = (self.hart.x[rd], self.expected.x[rd]);
        if hart == reference {
            return;
        }
        let known = (is_free_running(addr) && addr != TIME)
            || (hart ^ reference) & !self.reference.tolerated(addr, hart, reference) == 0;
        if known {
            self.expected.x[rd] = hart;
            self.reference.write_state(&self.expected);
        }
    }

    fn compare_state(&self, diff: &mut String) {
        let (hart, reference) = (&self.hart, &self.expected);
        if hart == reference {
            return;
        }
        if hart.pc != reference.pc {
            let _ = writeln!(
                diff,
                "  next pc: hart {:#x}, reference {:#x}",
                hart.pc, reference.pc
            );
        }
        if (hart.privilege, hart.virt) != (reference.privilege, reference.virt) {
            let _ = writeln!(
                diff,
                "  mode: hart {}, reference {}",
                mode_name(hart.privilege, hart.virt),
                mode_name(reference.privilege, reference.virt)
            );
        }
        for i in 0..NUM_REGS {
            if hart.x[i] != reference.x[i] {
                differ(diff, &format!("x{i}"), hart.x[i], reference.x[i]);
            }
        }
        for i in 0..NUM_REGS {
            if hart.f[i] != reference.f[i] {
                differ(diff, &format!("f{i}"), hart.f[i], reference.f[i]);
            }
        }
        for i in 0..NUM_REGS {
            if hart.v[i] != reference.v[i] {
                let _ = writeln!(
                    diff,
                    "  v{i}: hart {}, reference {}",
                    VectorHex(&hart.v[i]),
                    VectorHex(&reference.v[i])
                );
            }
        }
    }

    /// A trap's cause and value, for a hart whose CSR writes are not reported.
    /// The program counter and mode already show whether the reference trapped.
    fn compare_trap(&self, commit: &Commit, diff: &mut String) {
        let Some(trap) = commit.trap else {
            return;
        };
        let (cause_csr, tval_csr) = match (commit.next_privilege, commit.next_virt) {
            (p, _) if p == Privilege::Machine as u8 => (MCAUSE, MTVAL),
            (_, false) => (SCAUSE, STVAL),
            (_, true) => (VSCAUSE, VSTVAL),
        };
        let cause = trap.cause | (trap.interrupt as u64) << 63;
        for (addr, hart) in [(cause_csr, cause), (tval_csr, trap.tval)] {
            if let Some(reference) = self.reference.csr(addr)
                && hart != reference
            {
                differ(
                    diff,
                    &format!("{} of the trap", csr_name(addr)),
                    hart,
                    reference,
                );
            }
        }
    }

    /// Compares bytes rather than accesses, since harts split misaligned ones
    /// differently.
    fn compare_stores(&self, commit: &Commit, diff: &mut String) {
        let reference = self.reference.stores();
        if commit.stores == reference {
            return;
        }
        let hart = store_bytes(&commit.stores);
        let reference = store_bytes(&reference);
        if hart == reference {
            return;
        }
        let _ = writeln!(
            diff,
            "  stores: hart {}, reference {}",
            describe_bytes(&hart),
            describe_bytes(&reference)
        );
    }

    fn compare_csrs(&mut self, addrs: &[u16], diff: &mut String) {
        for &addr in addrs {
            // A CSR that only the reference has cannot be reached by a program:
            // the access would trap on one side.
            let (Some(&hart), Some(reference)) = (self.csrs.get(&addr), self.reference.csr(addr))
            else {
                continue;
            };
            let mut differing = hart ^ reference;
            if addr == MIP {
                differing &= self.comparable_mip_bits();
            }
            if differing == 0 {
                continue;
            }
            let tolerated = self.reference.tolerated(addr, hart, reference);
            if differing & !tolerated == 0 {
                self.reference
                    .set_csr(addr, (reference & !tolerated) | (hart & tolerated));
                continue;
            }
            differ(diff, &csr_name(addr), hart, reference);
        }
    }

    /// The bits of `mip` that are stored rather than driven from outside. VSTIP
    /// and VSEIP are compared through `hvip`.
    fn comparable_mip_bits(&self) -> u64 {
        let stce = self
            .csrs
            .get(&MENVCFG)
            .is_some_and(|v| v & MENVCFG_STCE != 0);
        MIP_SSIP | MIP_VSSIP | if stce { 0 } else { MIP_STIP }
    }

    fn resync(&mut self) {
        self.reference.write_state(&self.hart);
        // Which values the others can take depends on these two.
        let first = [MISA, MSTATUS].into_iter();
        for addr in first.chain(self.csrs.keys().copied()) {
            if addr != MIP
                && let Some(&value) = self.csrs.get(&addr)
                && self.reference.csr(addr).is_some_and(|v| v != value)
            {
                self.reference.set_csr(addr, value);
            }
        }
        self.resyncs += 1;
    }

    fn disassemble(&self, insn: u32) -> String {
        self.reference
            .disassemble(insn)
            .map_or(String::new(), |text| format!("  {text}"))
    }

    fn diverged(&self, commit: &Commit, diff: &str) -> Box<Divergence> {
        let mut report = format!(
            "lockstep: mismatch at step {}, pc {:#x}{}\n{diff}  hart: {commit}\n",
            commit.order,
            commit.pc,
            self.disassemble(commit.insn),
        );
        if commit.irq != 0 {
            let _ = writeln!(report, "  interrupt lines: {:#x}", commit.irq);
        }
        for access in &commit.io {
            let _ = writeln!(report, "  device: {access}");
        }
        if !self.history.is_empty() {
            report.push_str("the steps before it, which agreed:\n");
        }
        for past in &self.history {
            let _ = write!(
                report,
                "  {:<2} {:#018x} ({:08x}){}",
                mode_name(past.privilege, past.virt),
                past.pc,
                past.insn,
                self.disassemble(past.insn)
            );
            if let Some(trap) = past.trap {
                let kind = if trap.interrupt {
                    "interrupt"
                } else {
                    "exception"
                };
                let _ = write!(report, "  -> {kind} {}", trap.cause);
            }
            report.push('\n');
        }
        Box::new(Divergence {
            order: commit.order,
            pc: commit.pc,
            report,
        })
    }
}

fn mode_name(privilege: u8, virt: bool) -> &'static str {
    match (privilege, virt) {
        (0, false) => "U",
        (0, true) => "VU",
        (1, false) => "S",
        (1, true) => "VS",
        (3, _) => "M",
        _ => "?",
    }
}

fn differ(diff: &mut String, what: &str, hart: u64, reference: u64) {
    let _ = writeln!(
        diff,
        "  {what}: hart {hart:#018x}, reference {reference:#018x}"
    );
}

fn store_bytes(stores: &[Store]) -> BTreeMap<u64, u8> {
    let mut bytes = BTreeMap::new();
    for store in stores {
        for i in 0..store.len {
            bytes.insert(store.vaddr.wrapping_add(i), (store.data >> (8 * i)) as u8);
        }
    }
    bytes
}

fn describe_bytes(bytes: &BTreeMap<u64, u8>) -> String {
    let Some((first, _)) = bytes.first_key_value() else {
        return "none".to_string();
    };
    let hex: String = bytes.values().map(|b| format!("{b:02x}")).collect();
    format!("[{hex}] from {first:#x}")
}

/// Runs a simulator hart in lockstep with a reference.
pub struct Lockstep {
    recorder: Recorder,
    checker: Checker,
}

impl Lockstep {
    /// Starts a lockstep run with the reference called `name`, if any: the
    /// value of a `--lockstep` option.
    pub fn from_option(name: Option<&str>, hart: &Hart) -> Result<Option<Self>, String> {
        name.map(|name| Ok(Self::new(hart, reference_by_name(name, hart)?)))
            .transpose()
    }

    /// `reference` must have been made from `hart` as it is now.
    pub fn new(hart: &Hart, reference: Box<dyn Reference>) -> Self {
        let csrs = reported_csrs(&hart.csrs).map(|a| (a, reported_value(&hart.csrs, a)));
        Self {
            recorder: Recorder::new(hart),
            checker: Checker::new(ArchState::of(hart), csrs, reference),
        }
    }

    /// Runs and checks one `Hart::step()`. Returns `None` while the hart waits
    /// in WFI or WRS.
    pub fn step(&mut self, hart: &mut Hart) -> Result<Option<&Commit>, Box<Divergence>> {
        let Some(commit) = self.recorder.step(hart) else {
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
pub fn reference_by_name(name: &str, hart: &Hart) -> Result<Box<dyn Reference>, String> {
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
pub(crate) fn for_each_used_page(hart: &Hart, mut visit: impl FnMut(u64, &[u8])) {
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

/// Device accesses the reference has yet to make this step, and the first way
/// it departed from them.
#[derive(Default)]
struct Replay {
    pending: VecDeque<DeviceAccess>,
    error: Option<String>,
}

impl Replay {
    fn next(&mut self, paddr: u64, len: u64, store: Option<u64>) -> Result<u64, BusError> {
        // With nothing left to replay, the hart's own access must have faulted.
        // If it did not, the comparison after the step says so.
        let expected = self.pending.pop_front().ok_or(BusError)?;
        let actual = DeviceAccess::new(paddr, len, store.unwrap_or(expected.data), store.is_some());
        if actual != expected {
            self.error
                .get_or_insert_with(|| format!("device: hart {expected}, reference {actual}"));
            return Err(BusError);
        }
        Ok(expected.data)
    }
}

/// Stands where a device would be, answering with what the hart's device said.
struct ReplayDevice {
    base: u64,
    replay: Rc<RefCell<Replay>>,
}

impl Device for ReplayDevice {
    fn read(&mut self, offset: u64, len: u64) -> Result<u64, BusError> {
        let paddr = self.base + offset;
        self.replay.borrow_mut().next(paddr, len, None)
    }

    fn write(&mut self, offset: u64, len: u64, value: u64) -> Result<(), BusError> {
        let paddr = self.base + offset;
        let mut replay = self.replay.borrow_mut();
        replay.next(paddr, len, Some(value)).map(|_| ())
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

/// This simulator as the reference, for checking an RTL core.
pub struct HartReference {
    hart: Hart,
    recorder: Recorder,
    replay: Rc<RefCell<Replay>>,
    csr_writes: Vec<u16>,
    stores: Vec<Store>,
}

impl HartReference {
    /// Copies the state and RAM of `hart`, with its devices replaced by replays
    /// of what the commits say. For an RTL core, load the program into a `Hart`
    /// whose bus has the core's memory map and pass that.
    pub fn new(hart: &Hart) -> Self {
        let mut copy = Hart::new();
        for (base, size) in hart.bus.ram_ranges() {
            copy.bus.add_ram(base, size);
        }
        for_each_used_page(hart, |paddr, data| {
            let _ = copy.bus.dma_write_bytes(paddr, data);
        });
        let replay = Rc::new(RefCell::new(Replay::default()));
        for (base, size) in hart.bus.device_ranges() {
            let device = ReplayDevice {
                base,
                replay: replay.clone(),
            };
            copy.bus.attach(base, size, Box::new(device));
        }
        copy.pc = hart.pc;
        copy.regs = hart.regs.clone();
        copy.fregs = hart.fregs.clone();
        copy.vregs = hart.vregs.clone();
        copy.csrs = hart.csrs.clone();
        copy.reserve_valid = hart.reserve_valid;
        copy.reserve_addr = hart.reserve_addr;
        copy.reserve_size = hart.reserve_size;
        copy.hw_ad_update = hart.hw_ad_update;
        Self {
            recorder: Recorder::new(&copy),
            hart: copy,
            replay,
            csr_writes: Vec::new(),
            stores: Vec::new(),
        }
    }
}

impl HartReference {
    /// The page or fault that the page tables give, if that is what the hart got.
    fn gives(&mut self, made: &Translation) -> Option<Result<u64, Trap>> {
        const ACCESS_FAULTS: [Exception; 3] = [
            Exception::InstrAccess,
            Exception::LoadAccess,
            Exception::StoreAccess,
        ];
        const PAGE_FAULTS: [Exception; 3] = [
            Exception::InstrPage,
            Exception::LoadPage,
            Exception::StorePage,
        ];
        let one_of =
            |trap: &Trap, faults: [Exception; 3]| faults.iter().any(|&f| trap.code == f as u64);
        let result = self.hart.translate(made.vaddr, made.access);
        let exists = result.is_ok_and(|paddr| self.hart.bus.contains(paddr, 1));
        let result = result.map(|paddr| paddr & !(PAGE_SIZE - 1));
        let agrees = match (&made.outcome, &result) {
            (Outcome::Page(pages), Ok(page)) => pages.contains(page),
            (Outcome::Mapped, Ok(_)) => true,
            (Outcome::AccessFault, Ok(_)) => !exists,
            (Outcome::AccessFault, Err(trap)) => one_of(trap, ACCESS_FAULTS),
            (Outcome::PageFault, Err(trap)) => one_of(trap, PAGE_FAULTS),
            _ => false,
        };
        agrees.then_some(result)
    }

    /// The walks for an address, each a list of PTEs and their values, that a hart could
    /// make if every PTE has either its present value or one in `walked`. The first is
    /// the one that memory gives now.
    fn paths(&mut self, vaddr: u64, walked: &HashMap<u64, Vec<u64>>) -> Vec<Vec<(u64, u64)>> {
        const PPN: u64 = (1 << 44) - 1;
        let satp = self.hart.csrs.regs[SATP as usize];
        let mut done = Vec::new();
        let mut open = vec![(Vec::new(), (satp & PPN) << 12)];
        for level in (0..3).rev() {
            for (path, table) in std::mem::take(&mut open) {
                let pte = table + (vaddr >> (12 + 9 * level) & 0x1ff) * 8;
                let Some(now) = self.read_memory(pte) else {
                    done.push(path);
                    continue;
                };
                let old = walked.get(&pte).into_iter().flatten().copied();
                let mut values = vec![now];
                values.extend(old.filter(|&value| value != now));
                for value in values {
                    let mut path: Vec<(u64, u64)> = path.clone();
                    path.push((pte, value));
                    // Valid, and neither readable, writable nor executable.
                    if value & 0xf == 1 && level > 0 {
                        open.push((path, (value >> 10 & PPN) << 12));
                    } else {
                        done.push(path);
                    }
                }
            }
        }
        done
    }
}

/// An SC that failed without trapping. It may do so for reasons only the hart
/// knows, so the reference's must fail too.
pub(crate) fn is_failed_sc(commit: &Commit) -> bool {
    const OPCODE_AMO: u32 = 0x2f;
    const FUNCT5_SC: u32 = 0b00011;
    commit.insn & 0x7f == OPCODE_AMO
        && commit.insn >> 27 == FUNCT5_SC
        && commit.trap.is_none()
        && commit.stores.is_empty()
}

impl Reference for HartReference {
    fn step(&mut self, commit: &Commit) -> Result<(), String> {
        {
            let mut replay = self.replay.borrow_mut();
            replay.pending.clear();
            replay.pending.extend(&commit.io);
            replay.error = None;
        }
        self.hart.bus.drive_irqs(BusIrqState {
            mip: commit.irq & HW_MIP_MASK,
            mtime: Some(commit.time),
        });
        let mip = &mut self.hart.csrs.regs[MIP as usize];
        *mip = (*mip & !MIP_LCOFIP) | (commit.irq & MIP_LCOFIP);
        self.hart.csrs.stimecmp_line = commit.stimecmp_line;
        if is_failed_sc(commit) {
            self.hart.reserve_valid = false;
        }

        let pbmte = |hart: &Hart| hart.csrs.regs[MENVCFG as usize] & MENVCFG_PBMTE;
        let old_pbmte = pbmte(&self.hart);
        let own = self.recorder.step_without_waiting(&mut self.hart);
        // Software must fence after this. The RTL core does not need it to.
        if pbmte(&self.hart) != old_pbmte {
            self.hart.tlb.flush_all();
        }
        self.hart.pinned.clear();
        self.csr_writes.clear();
        self.csr_writes.extend(own.csr_writes.iter().map(|w| w.0));
        self.stores.clone_from(&own.stores);

        let replay = self.replay.borrow();
        match (&replay.error, replay.pending.front()) {
            (Some(error), _) => Err(error.clone()),
            (None, Some(access)) => Err(format!("device: only the hart made a {access}")),
            (None, None) => Ok(()),
        }
    }

    fn read_state(&self, state: &mut ArchState) {
        *state = ArchState::of(&self.hart);
    }

    fn write_state(&mut self, state: &ArchState) {
        self.hart.pc = state.pc;
        self.hart.csrs.privilege =
            Privilege::from_bits(state.privilege as u64).unwrap_or(Privilege::Machine);
        self.hart.csrs.v = state.virt;
        for i in 0..NUM_REGS {
            self.hart.regs.set(i, state.x[i]);
            self.hart.fregs.set(i, state.f[i]);
        }
        self.hart.vregs.set_bytes(&state.v);
    }

    fn csr(&self, addr: u16) -> Option<u64> {
        self.hart.csrs.peek(addr)?;
        Some(reported_value(&self.hart.csrs, addr))
    }

    fn set_csr(&mut self, addr: u16, value: u64) {
        self.hart.csrs.regs[addr as usize] = value;
    }

    fn csr_writes(&self) -> Vec<u16> {
        self.csr_writes.clone()
    }

    fn stores(&self) -> Vec<Store> {
        self.stores.clone()
    }

    fn write_memory(&mut self, paddr: u64, data: &[u8]) {
        for (i, &byte) in data.iter().enumerate() {
            let _ = self
                .hart
                .bus
                .write(paddr + i as u64, 1, byte as u64, Access::Store);
        }
    }

    fn read_memory(&mut self, paddr: u64) -> Option<u64> {
        if !self.hart.bus.is_ram_range(paddr, 8) {
            return None;
        }
        self.hart.bus.read(paddr, 8, Access::Load).ok()
    }

    fn write_from_other_hart(&mut self, paddr: u64, bytes: u8, data: u64) {
        const LINE: u64 = 64;
        for i in (0..8).filter(|i| bytes >> i & 1 != 0) {
            self.write_memory(paddr + i, &[(data >> (8 * i)) as u8]);
        }
        if self.hart.reserve_addr & !(LINE - 1) == paddr & !(LINE - 1) {
            self.hart.reserve_valid = false;
        }
    }

    fn translate_as_hart(&mut self, made: &[Translation], walked: &HashMap<u64, Vec<u64>>) {
        // Twice, since the walk for one can replace the TLB entry that another used.
        if (0..2).all(|_| made.iter().all(|made| self.gives(made).is_some())) {
            return;
        }
        // The TLB may be what is out of date.
        self.hart.tlb.flush_all();
        let mut pinned = Vec::new();
        for translation in made {
            for path in self.paths(translation.vaddr, walked) {
                let mut old = Vec::new();
                for (pte, value) in path {
                    old.extend(self.read_memory(pte).map(|now| (pte, now)));
                    self.write_memory(pte, &value.to_le_bytes());
                }
                let result = self.gives(translation);
                for (pte, value) in old.into_iter().rev() {
                    self.write_memory(pte, &value.to_le_bytes());
                }
                self.hart.tlb.flush_all();
                if let Some(result) = result {
                    pinned.push(Pinned {
                        vaddr: translation.vaddr,
                        access: translation.access,
                        result,
                    });
                    break;
                }
            }
        }
        self.hart.pinned = pinned;
    }

    fn leaf_ptes(&mut self, vaddr: u64, walked: &HashMap<u64, Vec<u64>>) -> Vec<(u64, u64)> {
        let paths = self.paths(vaddr, walked);
        paths
            .iter()
            .filter_map(|path| path.last().copied())
            .collect()
    }

    fn tolerated(&self, addr: u16, _hart: u64, _reference: u64) -> u64 {
        // Counters that count cycles overflow when the hart's do.
        match addr {
            MHPMEVENT3..=MHPMEVENT31 => MHPMEVENT_OF,
            SCOUNTOVF => u64::MAX,
            MIP => IRQ_LINES,
            _ => 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commit::DmaWrite;

    const ENTRY: u64 = 0x8000_0000;
    const DEVICE: u64 = 0x1000_0000;
    const HANDLER: u64 = ENTRY + 0x100;

    /// A device that answers reads with a count and pulls no interrupt line.
    #[derive(Default)]
    struct Ticker {
        reads: u64,
    }

    impl Device for Ticker {
        fn read(&mut self, _offset: u64, _len: u64) -> Result<u64, BusError> {
            self.reads += 1;
            Ok(self.reads)
        }

        fn write(&mut self, _offset: u64, _len: u64, _value: u64) -> Result<(), BusError> {
            Ok(())
        }

        fn as_any(&self) -> &dyn std::any::Any {
            self
        }

        fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
            self
        }
    }

    // Covers each kind of thing a commit reports.
    const PROGRAM: [u32; 16] = [
        0x1000_02b7, // lui   t0, 0x10000
        0x0002_b303, // ld    t1, 0(t0)       a device read
        0x0062_b023, // sd    t1, 0(t0)       a device write
        0x0000_0397, // auipc t2, 0
        0x2063_b023, // sd    t1, 512(t2)     a store to RAM
        0x3403_1073, // csrw  mscratch, t1    a CSR write
        0xb000_2e73, // csrr  t3, mcycle      a value only the hart knows
        0xb020_2ef3, // csrr  t4, minstret
        0x0000_6f37, // lui   t5, 6
        0x300f_2073, // csrs  mstatus, t5     turns on FS
        0xf203_0053, // fmv.d.x f0, t1
        0x1050_0073, // wfi
        0xc010_2ff3, // csrr  t6, time
        0x0000_100f, // fence.i
        0x0000_0073, // ecall                 a trap
        0x0000_006f, // j     .
    ];

    fn hart() -> Hart {
        let mut hart = Hart::new();
        hart.bus.add_ram(ENTRY, 0x1000);
        for (i, &word) in PROGRAM.iter().enumerate() {
            let paddr = ENTRY + 4 * i as u64;
            hart.bus.write(paddr, 4, word as u64, Access::Store).unwrap();
        }
        hart.bus.write(HANDLER, 4, 0x6f, Access::Store).unwrap(); // j .
        hart.bus.attach(DEVICE, 0x1000, Box::new(Ticker::default()));
        hart.csrs.write(MTVEC, HANDLER).unwrap();
        hart.pc = ENTRY;
        hart
    }

    fn checker(hart: &Hart) -> Checker {
        Lockstep::new(hart, Box::new(HartReference::new(hart))).checker
    }

    /// The commits of the program up to its trap.
    fn commits() -> Vec<Commit> {
        let mut hart = hart();
        let mut recorder = Recorder::new(&hart);
        let mut commits = Vec::new();
        while commits.last().is_none_or(|c: &Commit| c.trap.is_none()) {
            commits.extend(recorder.step(&mut hart).cloned());
        }
        assert_eq!(commits.len(), PROGRAM.len() - 1);
        commits
    }

    fn check_all(checker: &mut Checker, commits: &[Commit]) -> Result<(), Box<Divergence>> {
        commits.iter().try_for_each(|c| checker.check(c))
    }

    #[test]
    fn unchanged_commits_agree() {
        let mut checker = checker(&hart());
        check_all(&mut checker, &commits()).unwrap_or_else(|d| panic!("{d}"));
        assert_eq!(checker.steps(), PROGRAM.len() as u64 - 1);
        assert_eq!(checker.resyncs(), 0);
    }

    #[test]
    fn each_kind_of_fault_is_caught_on_its_step() {
        type Fault = fn(&mut Commit);
        let faults: [(&str, usize, Fault, &str); 16] = [
            ("wrong x value", 0, |c| c.x_writes[0].1 ^= 1, "x5:"),
            ("missing x write", 0, |c| c.x_writes.clear(), "x5:"),
            ("extra x write", 4, |c| c.x_writes.push((9, 1)), "x9:"),
            ("wrong f value", 10, |c| c.f_writes[0].1 ^= 1 << 63, "f0:"),
            ("extra v write", 0, |c| c.v_writes.push((3, [1; 32])), "v3:"),
            ("wrong next pc", 0, |c| c.next_pc += 4, "next pc:"),
            ("wrong mode", 0, |c| c.next_privilege = 0, "mode:"),
            ("wrong store data", 4, |c| c.stores[0].data ^= 1, "stores:"),
            ("wrong store address", 4, |c| c.stores[0].vaddr += 8, "stores:"),
            ("missing store", 4, |c| c.stores.clear(), "stores:"),
            ("missing device access", 1, |c| c.io.clear(), "next pc:"),
            ("wrong device write", 2, |c| c.io[0].data ^= 1, "device:"),
            (
                "extra device access",
                3,
                |c| c.io.push(DeviceAccess::new(DEVICE, 4, 0, false)),
                "device: only the hart",
            ),
            (
                "wrong CSR value",
                5,
                |c| c.csr_writes.iter_mut().for_each(|w| w.1 ^= 2),
                "mscratch:",
            ),
            (
                "missing CSR write",
                5,
                |c| c.csr_writes.retain(|w| w.0 != MSCRATCH),
                "mscratch:",
            ),
            (
                "wrong trap cause",
                14,
                |c| c.trap.as_mut().unwrap().cause = 8,
                "mcause of the trap:",
            ),
        ];
        for (name, step, fault, expected) in faults {
            let mut commits = commits();
            fault(&mut commits[step]);
            let mut checker = checker(&hart());
            let divergence = check_all(&mut checker, &commits).expect_err(name);
            assert_eq!(divergence.order, step as u64, "{name}:\n{divergence}");
            assert!(
                divergence.to_string().contains(expected),
                "{name}: no {expected:?} in\n{divergence}"
            );
        }
    }

    #[test]
    fn a_gap_in_the_commits_is_caught() {
        let mut commits = commits();
        commits.remove(3);
        let divergence = check_all(&mut checker(&hart()), &commits).unwrap_err();
        assert!(divergence.to_string().contains("the step began at"));
    }

    #[test]
    fn without_csr_writes_the_trap_is_still_checked() {
        let mut commits = commits();
        for commit in &mut commits {
            commit.csr_writes.clear();
        }
        let mut lenient = checker(&hart());
        lenient.ignore_csr_writes();
        check_all(&mut lenient, &commits).unwrap_or_else(|d| panic!("{d}"));

        commits.last_mut().unwrap().trap.as_mut().unwrap().tval = 4;
        let mut lenient = checker(&hart());
        lenient.ignore_csr_writes();
        let divergence = check_all(&mut lenient, &commits).unwrap_err();
        assert!(divergence.to_string().contains("mtval of the trap:"));
    }

    #[test]
    fn interrupts_are_taken_when_the_commit_says_the_line_is_up() {
        let mut hart = hart();
        hart.csrs.write(MIE, MIP_MTIP).unwrap();
        hart.csrs.write(MSTATUS, MSTATUS_MIE).unwrap();
        hart.bus.attach(0x0200_0000, 0x1_0000, Box::new(crate::Clint::new()));
        let mut lockstep = Lockstep::new(&hart, Box::new(HartReference::new(&hart)));
        // mtimecmp = 5
        hart.bus.write(0x0200_4000, 8, 5, Access::Store).unwrap();
        for _ in 0..20 {
            let commit = lockstep
                .step(&mut hart)
                .unwrap_or_else(|d| panic!("{d}"))
                .expect("no wait before the interrupt");
            if let Some(trap) = commit.trap {
                assert!(trap.interrupt);
                assert_eq!((trap.cause, commit.insn), (7, 0));
                assert_eq!(commit.next_pc, HANDLER);
                return;
            }
        }
        panic!("no interrupt");
    }

    #[test]
    fn device_writes_to_ram_reach_the_reference() {
        let mut commits = commits();
        // As if a device replaced the final `ecall` while the first step ran.
        commits[0].dma.push(DmaWrite {
            paddr: ENTRY + 4 * 14,
            data: 0x0010_0073u32.to_le_bytes().to_vec(), // ebreak
        });
        let divergence = check_all(&mut checker(&hart()), &commits).unwrap_err();
        assert_eq!(divergence.order, 14);
    }

    #[test]
    fn the_log_reads_like_spikes() {
        let log: Vec<String> = commits().iter().map(Commit::to_string).collect();
        assert_eq!(
            log[0],
            "core   0: 3 0x0000000080000000 (0x100002b7) x5  0x0000000010000000"
        );
        assert_eq!(
            log[4],
            "core   0: 3 0x0000000080000010 (0x2063b023) \
             mem 0x000000008000020c 0x0000000000000001"
        );
        assert_eq!(
            log[5],
            "core   0: 3 0x0000000080000014 (0x34031073) c832_mscratch 0x0000000000000001"
        );
        assert_eq!(
            log[14],
            "core   0: exception 11, epc 0x0000000080000038, tval 0x0000000000000000"
        );
    }
}
