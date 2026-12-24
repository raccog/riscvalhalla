//! What one step of a hart did: an instruction retired, or a trap taken.
//!
//! A `Commit` is the interface between a hart under test and the lockstep
//! checker in `lockstep.rs`. `Recorder` fills it from the simulator; an RTL
//! testbench fills it from the core's retirement port. The checker never looks
//! at the hart itself, so it does not know which kind it is watching.

use std::fmt;

use crate::Hart;
use crate::bus::DeviceLog;
use crate::csr::*;
use crate::regs::{NUM_REGS, VLEN_BYTES};

/// The `mip` bits carried by `Commit::irq`: the lines devices drive, and
/// LCOFIP, which a counter overflow raises at a time only the hart knows.
pub const IRQ_LINES: u64 = HW_MIP_MASK | MIP_LCOFIP;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Store {
    pub vaddr: u64,
    /// 1 to 8 bytes.
    pub len: u64,
    pub data: u64,
}

/// Keeps the low `len` bytes, so that records of equal accesses are equal.
fn low_bytes(value: u64, len: u64) -> u64 {
    if len >= 8 {
        value
    } else {
        value & ((1 << (8 * len)) - 1)
    }
}

impl Store {
    pub fn new(vaddr: u64, len: u64, data: u64) -> Self {
        Self {
            vaddr,
            len,
            data: low_bytes(data, len),
        }
    }
}

/// A load or store that a device answered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeviceAccess {
    pub paddr: u64,
    pub len: u64,
    pub data: u64,
    pub store: bool,
}

impl DeviceAccess {
    pub fn new(paddr: u64, len: u64, data: u64, store: bool) -> Self {
        Self {
            paddr,
            len,
            data: low_bytes(data, len),
            store,
        }
    }
}

impl fmt::Display for DeviceAccess {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let kind = if self.store { "write" } else { "read" };
        write!(
            f,
            "{}-byte {kind} of {:#x} at {:#x}",
            self.len, self.data, self.paddr
        )
    }
}

/// RAM that a device wrote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DmaWrite {
    pub paddr: u64,
    pub data: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CommitTrap {
    pub interrupt: bool,
    /// As written to `mcause`, `scause`, or `vscause`, without the top bit.
    pub cause: u64,
    pub tval: u64,
}

#[derive(Debug, Clone, Default)]
pub struct Commit {
    /// Which hart of the machine it was.
    pub hart: usize,
    /// Commits of this hart before this one.
    pub order: u64,
    pub pc: u64,
    pub next_pc: u64,
    /// 16 or 32 bits, or 0 when nothing was fetched: an interrupt or a fetch
    /// fault.
    pub insn: u32,
    /// The mode the step ran in, and the mode it left the hart in.
    pub privilege: u8,
    pub virt: bool,
    pub next_privilege: u8,
    pub next_virt: bool,
    pub trap: Option<CommitTrap>,

    /// Registers written, with their new values. A hart may leave out a write
    /// that did not change the value, as `Recorder` does.
    pub x_writes: Vec<(u8, u64)>,
    pub f_writes: Vec<(u8, u64)>,
    pub v_writes: Vec<(u8, [u8; VLEN_BYTES])>,
    /// CSRs written, implicitly or not, as an M-mode read returns them. Leaves
    /// out counters other than `minstret`, and views such as `sstatus`. `mip`
    /// holds only its stored bits, not the lines in `irq`.
    pub csr_writes: Vec<(u16, u64)>,
    pub stores: Vec<Store>,

    /// Inputs from outside the instruction stream. A reference has no devices,
    /// so it is given these instead. `irq` (in `mip`'s bit positions) and `time`
    /// are as the hart sampled them when the step began; for WFI that is before
    /// the wait.
    pub irq: u64,
    pub time: u64,
    /// Whether the time had reached stimecmp when the hart looked, if that was not
    /// exactly at `time`.
    pub stimecmp_line: Option<bool>,
    pub io: Vec<DeviceAccess>,
    pub dma: Vec<DmaWrite>,
}

/// CBO.ZERO, and the bits that say so: all but rs1.
pub const CBO_ZERO: u32 = 0x0040_200f;
pub const CBO_MASK: u32 = 0xfff0_7fff;

impl Commit {
    /// 2 or 4, or 0 when nothing was fetched.
    pub fn insn_len(&self) -> u64 {
        match self.insn {
            0 => 0,
            insn if insn & 0b11 == 0b11 => 4,
            _ => 2,
        }
    }

    /// The CSR that a Zicsr instruction names.
    pub fn csr_operand(&self) -> Option<u16> {
        const OPCODE_SYSTEM: u32 = 0x73;
        let funct3 = (self.insn >> 12) & 0b111;
        (self.insn & 0x7f == OPCODE_SYSTEM && funct3 & 0b11 != 0)
            .then_some((self.insn >> 20) as u16)
    }

    /// The `rd` field of a 32-bit instruction.
    pub fn rd(&self) -> usize {
        (self.insn >> 7) as usize & 31
    }

    fn clear(&mut self) {
        self.trap = None;
        self.x_writes.clear();
        self.f_writes.clear();
        self.v_writes.clear();
        self.csr_writes.clear();
        self.stores.clear();
        self.io.clear();
        self.dma.clear();
    }
}

/// The format of Spike's `--log-commits`, so the two logs can be diffed. Spike
/// logs nothing for a trap; here it gets a line of its own.
impl fmt::Display for Commit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "core{:>4}: ", self.hart)?;
        if let Some(trap) = self.trap {
            let kind = if trap.interrupt {
                "interrupt"
            } else {
                "exception"
            };
            return write!(
                f,
                "{kind} {}, epc {:#018x}, tval {:#018x}",
                trap.cause, self.pc, trap.tval
            );
        }
        write!(f, "{} {:#018x} ", self.privilege, self.pc)?;
        if self.insn_len() == 2 {
            write!(f, "({:#06x})", self.insn)?;
        } else {
            write!(f, "({:#010x})", self.insn)?;
        }
        for (reg, value) in &self.x_writes {
            write!(f, " x{reg:<2} {value:#018x}")?;
        }
        for (reg, value) in &self.f_writes {
            write!(f, " f{reg:<2} {value:#018x}")?;
        }
        for (reg, value) in &self.v_writes {
            write!(f, " v{reg:<2} {}", VectorHex(value))?;
        }
        for &(addr, value) in self.csr_writes.iter().filter(|w| w.0 != MINSTRET) {
            write!(f, " c{addr}_{} {value:#018x}", csr_name(addr))?;
        }
        for store in &self.stores {
            let digits = 2 + 2 * store.len as usize;
            write!(f, " mem {:#018x} {:#0digits$x}", store.vaddr, store.data)?;
        }
        Ok(())
    }
}

/// A vector register as one number, element 0 at the right.
pub(crate) struct VectorHex<'a>(pub &'a [u8; VLEN_BYTES]);

impl fmt::Display for VectorHex<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "0x")?;
        self.0.iter().rev().try_for_each(|b| write!(f, "{b:02x}"))
    }
}

pub fn csr_name(addr: u16) -> String {
    let numbered = |stem: &str, first: u16, base: u16| format!("{stem}{}", addr - first + base);
    let name = match addr {
        FFLAGS => "fflags",
        FRM => "frm",
        FCSR => "fcsr",
        VSTART => "vstart",
        VXSAT => "vxsat",
        VXRM => "vxrm",
        VCSR => "vcsr",
        VL => "vl",
        VTYPE => "vtype",
        VLENB => "vlenb",
        CYCLE => "cycle",
        TIME => "time",
        INSTRET => "instret",
        SSTATUS => "sstatus",
        SIE => "sie",
        STVEC => "stvec",
        SCOUNTEREN => "scounteren",
        SENVCFG => "senvcfg",
        SSCRATCH => "sscratch",
        SEPC => "sepc",
        SCAUSE => "scause",
        STVAL => "stval",
        SIP => "sip",
        STIMECMP => "stimecmp",
        SATP => "satp",
        SCOUNTOVF => "scountovf",
        HSTATUS => "hstatus",
        HEDELEG => "hedeleg",
        HIDELEG => "hideleg",
        HIE => "hie",
        HTIMEDELTA => "htimedelta",
        HCOUNTEREN => "hcounteren",
        HGEIE => "hgeie",
        HGEIP => "hgeip",
        HENVCFG => "henvcfg",
        HTVAL => "htval",
        HIP => "hip",
        HVIP => "hvip",
        HTINST => "htinst",
        HGATP => "hgatp",
        VSSTATUS => "vsstatus",
        VSIE => "vsie",
        VSTVEC => "vstvec",
        VSSCRATCH => "vsscratch",
        VSEPC => "vsepc",
        VSCAUSE => "vscause",
        VSTVAL => "vstval",
        VSIP => "vsip",
        VSTIMECMP => "vstimecmp",
        VSATP => "vsatp",
        MVENDORID => "mvendorid",
        MARCHID => "marchid",
        MIMPID => "mimpid",
        MHARTID => "mhartid",
        MCONFIGPTR => "mconfigptr",
        MSTATUS => "mstatus",
        MISA => "misa",
        MEDELEG => "medeleg",
        MIDELEG => "mideleg",
        MIE => "mie",
        MTVEC => "mtvec",
        MCOUNTEREN => "mcounteren",
        MENVCFG => "menvcfg",
        MCOUNTINHIBIT => "mcountinhibit",
        MSCRATCH => "mscratch",
        MEPC => "mepc",
        MCAUSE => "mcause",
        MTVAL => "mtval",
        MIP => "mip",
        MTINST => "mtinst",
        MTVAL2 => "mtval2",
        MCYCLE => "mcycle",
        MINSTRET => "minstret",
        TSELECT => "tselect",
        TDATA1 => "tdata1",
        TDATA2 => "tdata2",
        SSTATEEN0..=SSTATEEN3 => return numbered("sstateen", SSTATEEN0, 0),
        HSTATEEN0..=HSTATEEN3 => return numbered("hstateen", HSTATEEN0, 0),
        MSTATEEN0..=MSTATEEN3 => return numbered("mstateen", MSTATEEN0, 0),
        MHPMEVENT3..=MHPMEVENT31 => return numbered("mhpmevent", MHPMEVENT3, 3),
        MHPMCOUNTER3..=MHPMCOUNTER31 => return numbered("mhpmcounter", MHPMCOUNTER3, 3),
        HPMCOUNTER3..=HPMCOUNTER31 => return numbered("hpmcounter", HPMCOUNTER3, 3),
        PMPCFG0..=PMPCFG14 => return numbered("pmpcfg", PMPCFG0, 0),
        PMPADDR0..=PMPADDR63 => return numbered("pmpaddr", PMPADDR0, 0),
        _ => return format!("csr{addr:#x}"),
    };
    name.to_string()
}

/// Counters that move with time or with events only the hart sees. `minstret`
/// is not among them: every hart must agree on what has retired.
pub(crate) fn is_free_running(addr: u16) -> bool {
    matches!(
        addr,
        MCYCLE | CYCLE | TIME | MHPMCOUNTER3..=MHPMCOUNTER31 | HPMCOUNTER3..=HPMCOUNTER31
    )
}

/// The CSRs that a `Commit` reports.
pub(crate) fn reported_csrs(csrs: &Csrs) -> impl Iterator<Item = u16> + '_ {
    csrs.addresses()
        .filter(|&a| !csrs.is_alias(a) && !is_free_running(a) && a != SCOUNTOVF)
}

/// A CSR's value as a `Commit` reports it.
pub(crate) fn reported_value(csrs: &Csrs, addr: u16) -> u64 {
    match addr {
        MIP => csrs.regs[MIP as usize],
        _ => csrs.peek(addr).unwrap_or(0),
    }
}

/// The state a step starts from, against which its writes are found.
struct Before {
    x: [u64; NUM_REGS],
    f: [u64; NUM_REGS],
    v: [[u8; VLEN_BYTES]; NUM_REGS],
    csrs: Vec<u64>,
}

/// Steps a hart and reports each step as a `Commit`.
pub struct Recorder {
    csrs: Vec<u16>,
    before: Box<Before>,
    commit: Commit,
    waiting: bool,
    next_order: u64,
}

impl Recorder {
    pub fn new(hart: &Hart) -> Self {
        let csrs: Vec<u16> = reported_csrs(&hart.csrs).collect();
        Self {
            before: Box::new(Before {
                x: [0; NUM_REGS],
                f: [0; NUM_REGS],
                v: [[0; VLEN_BYTES]; NUM_REGS],
                csrs: vec![0; csrs.len()],
            }),
            csrs,
            commit: Commit::default(),
            waiting: false,
            next_order: 0,
        }
    }

    /// Runs one `Hart::step()`. Returns `None` while the hart waits in WFI or
    /// WRS; the instruction is reported by the step that retires it.
    pub fn step(&mut self, hart: &mut Hart) -> Option<&Commit> {
        if !self.waiting {
            self.begin(hart);
        }
        hart.store_log = Some(std::mem::take(&mut self.commit.stores));
        hart.bus.device_log = Some(Box::new(DeviceLog {
            io: std::mem::take(&mut self.commit.io),
            dma: std::mem::take(&mut self.commit.dma),
        }));

        hart.step();

        self.commit.stores = hart.store_log.take().unwrap_or_default();
        if let Some(log) = hart.bus.device_log.take() {
            self.commit.io = log.io;
            self.commit.dma = log.dma;
        }
        self.waiting = hart.is_waiting();
        if self.waiting {
            return None;
        }
        self.end(hart);
        Some(&self.commit)
    }

    /// Like `step`, but retires WFI and WRS at once.
    pub(crate) fn step_without_waiting(&mut self, hart: &mut Hart) -> &Commit {
        if self.step(hart).is_none() {
            hart.finish_wait();
            self.waiting = false;
            self.end(hart);
        }
        &self.commit
    }

    fn begin(&mut self, hart: &mut Hart) {
        // `Hart::step` samples the lines first thing; doing it here as well
        // changes nothing and shows what it will see.
        hart.sync_bus_state();
        hart.last_insn = 0;

        let commit = &mut self.commit;
        commit.clear();
        commit.pc = hart.pc;
        commit.privilege = hart.csrs.privilege as u8;
        commit.virt = hart.csrs.v;
        commit.irq = hart.csrs.hw_mip | (hart.csrs.regs[MIP as usize] & MIP_LCOFIP);
        commit.time = hart.csrs.regs[TIME as usize];

        self.before.x = hart.regs.snapshot();
        self.before.f = hart.fregs.snapshot();
        self.before.v = *hart.vregs.bytes();
        for (value, &addr) in self.before.csrs.iter_mut().zip(&self.csrs) {
            *value = hart.csrs.regs[addr as usize];
        }
    }

    fn end(&mut self, hart: &Hart) {
        let commit = &mut self.commit;
        commit.order = self.next_order;
        self.next_order += 1;
        commit.next_pc = hart.pc;
        commit.next_privilege = hart.csrs.privilege as u8;
        commit.next_virt = hart.csrs.v;
        commit.insn = match hart.last_insn {
            insn if insn & 0b11 == 0b11 => insn,
            insn => insn & 0xffff,
        };
        commit.trap = hart.last_trap.map(|trap| {
            let cause = match (hart.csrs.privilege, hart.csrs.v) {
                (Privilege::Machine, _) => MCAUSE,
                (_, false) => SCAUSE,
                (_, true) => VSCAUSE,
            };
            CommitTrap {
                interrupt: trap.interrupt,
                cause: hart.csrs.regs[cause as usize] & !(1 << 63),
                tval: trap.val,
            }
        });

        let x = hart.regs.snapshot();
        let f = hart.fregs.snapshot();
        let v = hart.vregs.bytes();
        for i in 0..NUM_REGS {
            if x[i] != self.before.x[i] {
                commit.x_writes.push((i as u8, x[i]));
            }
            if f[i] != self.before.f[i] {
                commit.f_writes.push((i as u8, f[i]));
            }
            if v[i] != self.before.v[i] {
                commit.v_writes.push((i as u8, v[i]));
            }
        }

        // Some CSRs read differently when another one changes.
        let mut dependent = [None; 2];
        for (&addr, &before) in self.csrs.iter().zip(&self.before.csrs) {
            if hart.csrs.regs[addr as usize] == before {
                continue;
            }
            match addr {
                MIP => dependent[0] = Some(HVIP),
                MENVCFG => dependent[1] = Some(HENVCFG),
                _ => {}
            }
            commit
                .csr_writes
                .push((addr, reported_value(&hart.csrs, addr)));
        }
        for addr in dependent.into_iter().flatten() {
            if !commit.csr_writes.iter().any(|w| w.0 == addr) {
                commit
                    .csr_writes
                    .push((addr, reported_value(&hart.csrs, addr)));
            }
        }
    }
}
