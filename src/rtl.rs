//! Runs the SystemVerilog core in `rtl/`, checking every instruction against
//! the simulator.
//!
//! The core is Verilated and driven a clock cycle at a time through the C
//! interface in `rtl/tb/dut.cpp`. Memory and devices are this crate's own `Bus`.
//! Each retirement becomes a `Commit`, which the lockstep checker compares with
//! a `Hart` narrowed to the ISA that the core's `misa` claims.

pub mod handover;
mod machine;
mod memory;
mod model;
#[cfg(feature = "probe")]
pub mod contents;
#[cfg(feature = "probe")]
pub mod history;
#[cfg(feature = "probe")]
pub mod lines;
#[cfg(feature = "probe")]
pub mod probe;

use std::collections::{BTreeMap, VecDeque};

use crate::commit::{CBO_MASK, CBO_ZERO, Commit, CommitTrap, Store};
use crate::csr::*;
use crate::elf::PT_LOAD;
use crate::isa::IsaSubset;
use crate::lockstep::{ArchState, Checker, HartReference, Outcome, Reference, Translation};
use crate::platform::{DRAM_BASE, DRAM_SIZE, TOHOST_PASS, setup_arch_platform};
use crate::hart::CACHE_BLOCK_SIZE;
use crate::{Access, Elf, Hart};

pub use machine::{
    DMEM_AMO, DMEM_LR, DMEM_PLAIN, DMEM_SC, DataRequest, DataResponse, Fetched, Machine,
    MachineOptions, Made, is_cacheable,
};
pub use model::{HartInputs, HartOutputs, Mode};

/// A core that retires nothing for this long has hung. WFI does not count.
const HANG_CYCLES: u64 = 10_000;

/// CSRs change only on traps and on SYSTEM and floating-point instructions, so they are
/// read then, and this often in case the core changes one when it should not.
const CSR_SCAN_INTERVAL: u64 = 64;

#[derive(Debug, Clone, Default)]
pub struct RtlOptions {
    /// Makes memory take a random number of cycles to take a request and to
    /// answer it, from this seed. Without it it does so at once.
    pub stall_seed: Option<u64>,
    /// Cycles from a request to the first answer: 1 at least, and if this is 0.
    /// With caches it is that of a line, which then comes in 8 cycles.
    pub latency: u64,
    /// Runs the core on its own, with every access going to memory.
    pub no_caches: bool,
    pub vcd: Option<std::path::PathBuf>,
    /// Checks the core against Spike rather than the simulator.
    pub spike: bool,
    /// Runs the core without a reference.
    pub unchecked: bool,
    /// Cores: 1 at least, and if this is 0. More than one need their caches.
    pub harts: usize,
    /// Gives the cores memory tagging, as `Csrs::enable_zimt` does the simulator.
    pub zimt: bool,
}

const BOOT_ROM_BASE: u64 = 0x1000;
const BOOT_ROM_SIZE: u64 = 0x1000;

/// Firmware wants the hart ID in a0 and the address of the device tree in a1,
/// which the core cannot be reset with. This moves `system.pc` to a small ROM
/// that sets a1 to its present value and jumps to the present `pc`.
pub fn add_boot_rom(system: &mut Hart) {
    const CODE: [u32; 6] = [
        0x0000_0297, // auipc t0, 0
        0xf140_2573, // csrr  a0, mhartid
        0x0202_b583, // ld    a1, 32(t0)
        0x0182_b283, // ld    t0, 24(t0)
        0x0002_8067, // jr    t0
        0,           // aligns the data
    ];
    let mut rom: Vec<u8> = CODE.iter().flat_map(|word| word.to_le_bytes()).collect();
    rom.extend(system.pc.to_le_bytes());
    rom.extend(system.regs.get(11).to_le_bytes());
    rom.resize(BOOT_ROM_SIZE as usize, 0);
    system.bus.insert_ram(BOOT_ROM_BASE, rom);
    system.pc = BOOT_ROM_BASE;
    system.regs.set(10, 0);
    system.regs.set(11, 0);
}

#[cfg(feature = "spike")]
fn spike_reference(system: &Hart) -> Result<Box<dyn Reference>, String> {
    Ok(Box::new(crate::spike::SpikeReference::new(system)?))
}

#[cfg(not(feature = "spike"))]
fn spike_reference(_: &Hart) -> Result<Box<dyn Reference>, String> {
    Err("built without Spike: add --features spike".into())
}

/// One of the cores, and what checks it.
struct Core {
    checker: Option<Checker>,
    /// As the last instruction that it retired left it.
    state: ArchState,
    csrs: BTreeMap<u16, u64>,
    retired: u64,
    /// The last cycle in which it retired something or slept.
    active: u64,
    /// The time and stimecmp with each of the last few instructions.
    timer: VecDeque<(u64, u64)>,
}

impl Core {
    /// The core looks whether the time has reached stimecmp when an instruction enters
    /// its memory stage, and the reference is told what it saw. This checks that it was
    /// true at some time since the instructions before were there. If the time went
    /// backwards since then, software wrote mtime or it wrapped, and what the core saw in
    /// between is not known.
    fn check_timer(&mut self, commit: &Commit) -> Result<(), String> {
        const BEFORE: usize = 4;
        let stimecmps = || self.timer.iter().map(|t| t.1);
        let (least, most) = (stimecmps().min(), stimecmps().max());
        if let (BEFORE, Some(least), Some(most)) = (self.timer.len(), least, most) {
            let times = self.timer.iter().map(|t| t.0).chain([commit.time]);
            let right = match commit.stimecmp_line {
                _ if !times.is_sorted() => true,
                Some(true) => commit.time >= least,
                Some(false) => self.timer[0].0 < most,
                None => true,
            };
            if !right {
                return Err(format!(
                    "at time {:#x} stimecmp ({least:#x} to {most:#x}) was {:?}: {commit}",
                    commit.time, commit.stimecmp_line
                ));
            }
            self.timer.pop_front();
        }
        let stimecmp = self.csrs.get(&STIMECMP).copied().unwrap_or(u64::MAX);
        self.timer.push_back((commit.time, stimecmp));
        Ok(())
    }
}

/// The RTL cores with their memory, devices, and references.
///
/// Each core has a reference of its own, with its own RAM, and is checked as it
/// retires. All but the accesses that cross a doubleword retire in the very cycle in
/// which the caches make their last access, and the caches make those that conflict
/// one after another. So the order of retirement is an order of memory: every store of
/// one core is made in the others' references in the cycle it is made, and what a load
/// or AMO then finds there is what the core must have got.
pub struct RtlCore {
    pub machine: Machine,
    cores: Vec<Core>,
    /// Of all the cores.
    pub retired: u64,
    /// Checked, but not yet returned by `step`: cores can retire in the same cycle.
    done: VecDeque<Commit>,
}

/// All of an `RtlCore` but what is in its memories.
#[cfg(feature = "probe")]
pub struct SavedCore {
    machine: machine::SavedMachine,
    cores: Vec<SavedHart>,
    retired: u64,
}

#[cfg(feature = "probe")]
struct SavedHart {
    state: ArchState,
    csrs: BTreeMap<u16, u64>,
    retired: u64,
    active: u64,
    timer: VecDeque<(u64, u64)>,
}

/// Of the MOP.RRs, which without memory tagging make no accesses.
fn is_settag(insn: u32) -> bool {
    insn & 0xff00_7fff == 0x8200_4073
}

fn page(addr: u64) -> u64 {
    addr & !(PAGE_SIZE - 1)
}

impl RtlCore {
    /// Loads the cores with the RAM and devices of `system`, and starts them at
    /// that hart's `pc`. Its registers do not carry over; see `add_boot_rom`.
    pub fn new(system: Hart, options: &RtlOptions) -> Result<Self, String> {
        let harts = options.harts.max(1);
        if harts > 1 && options.no_caches {
            return Err("without caches there is nothing to settle LR/SC between cores".into());
        }
        if harts > 1 && options.spike && !options.unchecked {
            return Err("Spike can only be the reference for one core".into());
        }
        let mut machine = Machine::new(
            system,
            &MachineOptions {
                harts,
                mode: if options.no_caches {
                    Mode::Bare
                } else {
                    Mode::Cached
                },
                stall_seed: options.stall_seed,
                latency: options.latency,
                zimt: options.zimt,
                check_code: !options.unchecked,
                vcd: options.vcd.as_deref(),
            },
        )?;
        let mut cores = Vec::new();
        for hart in 0..harts {
            let csrs: BTreeMap<u16, u64> = machine.model.csrs(hart).into_iter().collect();
            let system = &mut machine.system;
            system.csrs.narrow(IsaSubset::from_misa(csrs[&MISA]));
            if options.zimt {
                system.csrs.enable_zimt();
            }
            system.csrs.regs[MHARTID as usize] = hart as u64;
            let state = ArchState::of(system);
            let checker = if options.unchecked {
                None
            } else {
                let reference: Box<dyn Reference> = if options.spike {
                    spike_reference(system)?
                } else {
                    Box::new(HartReference::new(system))
                };
                Some(Checker::new(state.clone(), csrs.clone(), reference))
            };
            cores.push(Core {
                checker,
                state,
                csrs,
                retired: 0,
                active: 0,
                timer: VecDeque::new(),
            });
        }
        Ok(Self {
            machine,
            cores,
            retired: 0,
            done: VecDeque::new(),
        })
    }

    /// Clock cycles so far, and those of them that the cores spent waiting in WFI, on
    /// average.
    pub fn cycles(&self) -> u64 {
        self.machine.cycles
    }

    pub fn asleep(&self) -> u64 {
        let harts = self.cores.len();
        (0..harts).map(|h| self.machine.asleep(h)).sum::<u64>() / harts as u64
    }

    pub fn harts(&self) -> usize {
        self.cores.len()
    }

    /// How many instructions a core has retired.
    pub fn retired_by(&self, hart: usize) -> u64 {
        self.cores[hart].retired
    }

    /// The doublewords that a half of this instruction may have come from.
    fn fetched_from(&self, commit: &Commit, half: u64) -> impl Iterator<Item = Fetched> + '_ {
        let pc = commit.pc.wrapping_add(2 * half);
        let ran = (commit.insn >> (16 * half)) as u16;
        // Pages keep the lower 12 bits of an address.
        let fetched = self.machine.fetched(commit.hart).iter().copied();
        fetched.filter(move |fetched| {
            (pc ^ fetched.addr) & 0xff8 == 0 && (fetched.data >> (8 * (pc & 6))) as u16 == ran
        })
    }

    /// The doublewords that this instruction came from, where the core runs what was
    /// there before a store. That is allowed until the next FENCE.I, and `Machine`
    /// has checked that the code was there since the last one.
    fn stale_code(&self, commit: &Commit) -> Vec<Fetched> {
        let bus = &self.machine.system.bus;
        let halves = if commit.insn & 3 == 3 { 2 } else { 1 };
        let came_from = |half: u64| {
            let at = commit.pc.wrapping_add(2 * half) & 6;
            let ran = (commit.insn >> (16 * half)) as u16;
            self.fetched_from(commit, half).find(|fetched| {
                let now = bus.fetch_half(fetched.addr + at);
                now.is_ok_and(|now| now != ran)
            })
        };
        (0..halves).filter_map(came_from).collect()
    }

    /// What the core got from the page tables for this instruction, as far as it can be
    /// seen from outside.
    fn translations(&self, commit: &Commit) -> Vec<Translation> {
        let mut all = Vec::new();
        let mut add = |vaddr: u64, access: Access, outcome: Outcome| {
            all.push(Translation {
                vaddr,
                access,
                outcome,
            });
        };
        let next_page = |vaddr: u64| page(vaddr).wrapping_add(PAGE_SIZE);

        // An `insn` of 0 can also be an illegal instruction that was fetched.
        let fetched = commit
            .trap
            .is_none_or(|trap| !trap.interrupt && !matches!(trap.cause, 1 | 12));
        if fetched {
            // The rest of an instruction may be on another page.
            let crosses =
                commit.insn & 3 == 3 && page(commit.pc.wrapping_add(2)) != page(commit.pc);
            for half in 0..=crosses as u64 {
                let pages = self
                    .fetched_from(commit, half)
                    .map(|f| page(f.addr))
                    .collect();
                add(
                    commit.pc.wrapping_add(2 * half),
                    Access::Fetch,
                    Outcome::Page(pages),
                );
            }
        }

        // The CBOs but CBO.ZERO report the faults of stores, and ask whether they could
        // write, but need only read permission.
        let is_cbo = commit.insn & 0x7fff == 0x200f;
        let store_access = if is_cbo && commit.insn & CBO_MASK != CBO_ZERO {
            Access::Load
        } else {
            Access::Store
        };
        let addr = self.machine.harts_out(commit.hart).retire_store_addr;
        // For SETTAG that is the address of the tags.
        let settag = is_settag(commit.insn);
        let made = self.machine.made(commit.hart);
        let mut tags = made.iter().filter(|m| m.response.tag);
        if let Some(first) = tags.next() {
            let page_of = |m: &Made| Outcome::Page(vec![page(m.request.addr)]);
            let svittu = self.cores[commit.hart].csrs.get(&SVITTU);
            // Of a cache block all tags are in one doubleword.
            let vaddr = svittu.map_or(0, |svittu| svittu.wrapping_add(addr >> 5));
            add(vaddr, Access::Load, page_of(first));
            if let Some(second) = tags.next() {
                add((vaddr | 7).wrapping_add(1), Access::Load, page_of(second));
            }
            // The access itself was translated before that.
            if commit.trap.is_some() {
                add(addr, Access::Load, Outcome::Mapped);
                add(addr, Access::Store, Outcome::Mapped);
            }
        }
        if let Some(trap) = commit.trap {
            let (access, outcome) = match trap.cause {
                _ if trap.interrupt => return Vec::new(),
                1 => (Access::Fetch, Outcome::AccessFault),
                5 => (Access::Load, Outcome::AccessFault),
                7 => (store_access, Outcome::AccessFault),
                12 => (Access::Fetch, Outcome::PageFault),
                13 => (Access::Load, Outcome::PageFault),
                15 => (store_access, Outcome::PageFault),
                _ => return all,
            };
            // It got further than the first page if that is not where it stopped.
            let start = match access {
                Access::Fetch => commit.pc,
                _ => addr,
            };
            if page(start) != page(trap.tval) {
                add(start, access, Outcome::Mapped);
            }
            // The table for all of the lower half of Sv39's addresses.
            const TABLE_SIZE: u64 = 1 << 33;
            let svittu = self.cores[commit.hart].csrs.get(&SVITTU);
            let of_tag = svittu.is_some_and(|&svittu| trap.tval.wrapping_sub(svittu) < TABLE_SIZE);
            let outcome = match outcome {
                Outcome::AccessFault if of_tag && access != Access::Fetch => Outcome::NoTags,
                outcome => outcome,
            };
            add(trap.tval, access, outcome);
            return all;
        }

        let mut made = made.iter().filter(|m| !m.response.tag).peekable();
        if let Some(&first) = made.peek() {
            let made: Vec<&Made> = made.collect();
            let last = made[made.len() - 1];
            let writes = |m: &Made| {
                (m.request.write || m.request.op == DMEM_AMO) && store_access == Access::Store
            };
            let access = if made.iter().any(|m| writes(m)) {
                Access::Store
            } else {
                Access::Load
            };
            let page_of = |m: &Made| Outcome::Page(vec![page(m.request.addr)]);
            add(addr, access, page_of(first));
            // Of two doublewords, the second begins the next page.
            let is_atomic = first.request.op != DMEM_PLAIN;
            if (!is_atomic || settag)
                && !is_cbo
                && made.len() > 1
                && page(addr | 7).wrapping_add(PAGE_SIZE) == (addr | 7) + 1
            {
                add(next_page(addr), access, page_of(last));
            }
        }
        all
    }

    /// An SFENCE.VMA that a core is about to retire: from here on it must not go by PTEs
    /// that it read before.
    fn sfence(&mut self, commit: &Commit) {
        let core = &mut self.cores[commit.hart];
        let Some(checker) = &mut core.checker else {
            return;
        };
        let walked = self.machine.walked(commit.hart);
        let (rs1, rs2) = (commit.insn >> 15 & 31, commit.insn >> 20 & 31);
        if rs1 == 0 && rs2 == 0 {
            walked.clear();
        } else if rs1 != 0 {
            // Only leaves, and with an ASID only those of that address space. What this
            // does not see fenced it goes on tolerating.
            let satp = core.csrs[&SATP];
            let same_space = checker.x(rs2 as usize) & 0xffff == satp >> 44 & 0xffff;
            let vaddr = checker.x(rs1 as usize);
            const GLOBAL: u64 = 1 << 5;
            for (pte, value) in checker.reference().leaf_ptes(vaddr, walked) {
                // It may have been a pointer too, which other addresses still go by.
                if (rs2 == 0 || (same_space && value & GLOBAL == 0))
                    && let Some(values) = walked.get_mut(&pte)
                {
                    values.retain(|&old| old != value);
                }
            }
        }
    }

    fn check(&mut self, commit: &Commit) -> Result<(), String> {
        let hart = commit.hart;
        let stale = self.stale_code(commit);
        let several = self.cores.len() > 1;
        let translations = if several {
            self.translations(commit)
        } else {
            Vec::new()
        };
        // This comes after the search, since the FENCE.I may itself be old code.
        const FENCE_I: u32 = 0x100f;
        if commit.insn & 0x707f == FENCE_I && commit.trap.is_none() {
            self.machine.fence_i(hart);
        }
        let Some(checker) = &mut self.cores[hart].checker else {
            return Ok(());
        };

        if several {
            let walked = self.machine.walked(hart);
            checker.reference().translate_as_hart(&translations, walked);
        }
        // What the reference must find for this step only. Afterwards it gets what is in
        // memory now.
        let mut restore: Vec<u64> = Vec::new();
        // The reference has no fetch queue, so it gets the old code. That is wrong in one
        // rare case: an instruction that loads the very doubleword it is in.
        for old in &stale {
            checker.write_memory(old.addr, &old.data.to_le_bytes());
            restore.push(old.addr);
        }
        // Nor does it make an access in two parts, between which others can write. They
        // must not do that to an AMO, so that gets nothing but what is in memory.
        for made in self.machine.made(hart) {
            // SETTAG is two of them if its tags cross a doubleword.
            let is_load =
                !made.request.write && (made.request.op == DMEM_PLAIN || is_settag(commit.insn));
            if made.overwritten && is_load && !made.response.error {
                checker.write_memory(made.request.addr, &made.response.data.to_le_bytes());
                restore.push(made.request.addr);
            }
        }
        checker.check(commit).map_err(|d| d.to_string())?;

        const SFENCE_VMA: u32 = 0x1200_0073;
        const SINVAL_VMA: u32 = 0x1600_0073;
        let fences = matches!(commit.insn & 0xfe00_7fff, SFENCE_VMA | SINVAL_VMA);
        if several && fences && commit.trap.is_none() {
            self.sfence(commit);
        }

        let made: Vec<Made> = self.machine.made(hart).to_vec();
        let bus = &mut self.machine.system.bus;
        let checker = self.cores[hart].checker.as_mut().unwrap();
        for made in made.iter().filter(|m| m.is_store()) {
            let addr = made.request.addr;
            if made.overwritten {
                // The reference has only now made a store that others came after.
                restore.push(addr);
            } else if !restore.contains(&addr)
                && let Some(reference) = checker.reference().read_memory(addr)
            {
                let now = bus.read(addr, 8, Access::Load).map_err(|t| t.to_string())?;
                if now != reference {
                    return Err(format!(
                        "after a store to {addr:#x} it holds {now:#x}, but in the reference \
                         {reference:#x}: {commit}"
                    ));
                }
            }
        }
        for addr in restore {
            let now = bus.read(addr, 8, Access::Load);
            let now = now.map_err(|t| t.to_string())?;
            checker.write_memory(addr, &now.to_le_bytes());
        }
        Ok(())
    }

    /// Makes the stores of this cycle in the references of the other cores.
    fn share_stores(&mut self) {
        for &(hart, store) in self.machine.stores() {
            for (other, core) in self.cores.iter_mut().enumerate() {
                if other != hart
                    && let Some(checker) = &mut core.checker
                {
                    let reference = checker.reference();
                    reference.write_from_other_hart(store.addr, store.bytes, store.data);
                }
            }
        }
    }

    /// Runs the machine until a core retires something, and checks it. `Ok(None)`
    /// means that they are all still asleep in WFI after a while.
    pub fn step(&mut self) -> Result<Option<Commit>, String> {
        let start = self.cycles();
        while self.done.is_empty() {
            let all_asleep = self.cycle()?;
            if self.done.is_empty() && all_asleep && self.cycles() - start > HANG_CYCLES {
                return Ok(None);
            }
        }
        Ok(self.done.pop_front())
    }

    /// Runs the machine for one clock cycle, and checks what the cores retire at the end of
    /// it, which `take_retired` then returns. Says whether they are all asleep in WFI.
    pub fn cycle(&mut self) -> Result<bool, String> {
        self.machine.cycle()?;
        self.share_stores();
        let now = self.cycles();
        let mut all_asleep = true;
        for hart in 0..self.cores.len() {
            let out = self.machine.harts_out(hart);
            let core = &mut self.cores[hart];
            all_asleep &= out.sleeping;
            if out.sleeping || out.retire_valid {
                core.active = now;
            }
            if now - core.active > HANG_CYCLES {
                return Err(format!(
                    "core {hart} has retired nothing for {HANG_CYCLES} cycles, after {} steps",
                    core.retired
                ));
            }
            if out.retire_valid {
                let commit = self.commit(hart);
                self.retired += 1;
                self.cores[hart]
                    .check_timer(&commit)
                    .and_then(|()| self.check(&commit))
                    .map_err(|e| format!("hart {hart}, cycle {now}: {e}"))?;
                self.done.push_back(commit);
            }
        }
        Ok(all_asleep)
    }

    /// The references of a core that is checked cannot go back.
    #[cfg(feature = "probe")]
    pub fn can_save(&self) -> bool {
        self.cores.iter().all(|core| core.checker.is_none())
    }

    /// Its state between two cycles, and what has been overwritten in memory since the last
    /// time. All that has retired must have been taken.
    #[cfg(feature = "probe")]
    fn save(&mut self) -> (SavedCore, history::Overwritten) {
        assert!(self.can_save() && self.done.is_empty());
        let (machine, overwritten) = self.machine.save();
        let cores = (self.cores.iter()).map(|core| SavedHart {
            state: core.state.clone(),
            csrs: core.csrs.clone(),
            retired: core.retired,
            active: core.active,
            timer: core.timer.clone(),
        });
        let saved = SavedCore {
            machine,
            cores: cores.collect(),
            retired: self.retired,
        };
        (saved, overwritten)
    }

    #[cfg(feature = "probe")]
    fn take_overwritten(&mut self) -> history::Overwritten {
        self.machine.take_overwritten()
    }

    /// Goes back to what `save` returned. `overwritten` is all that was since.
    #[cfg(feature = "probe")]
    fn restore(&mut self, saved: &SavedCore, overwritten: &history::Overwritten) {
        self.machine.restore(&saved.machine, overwritten);
        for (core, saved) in self.cores.iter_mut().zip(&saved.cores) {
            core.state.clone_from(&saved.state);
            core.csrs.clone_from(&saved.csrs);
            core.retired = saved.retired;
            core.active = saved.active;
            core.timer.clone_from(&saved.timer);
        }
        self.retired = saved.retired;
        self.done.clear();
    }

    /// The next instruction or trap that `cycle` has seen retire.
    pub fn take_retired(&mut self) -> Option<Commit> {
        self.done.pop_front()
    }

    /// The CSRs of a core, as the last instruction that it retired left them.
    pub fn csrs(&self, hart: usize) -> &BTreeMap<u16, u64> {
        &self.cores[hart].csrs
    }

    fn commit(&mut self, hart: usize) -> Commit {
        const OPCODE_SYSTEM: u32 = 0x73;
        const OPCODE_OP_FP: u32 = 0x53;
        let io = self.machine.take_device_accesses(hart);
        let dma = self.machine.take_dma();
        let core = &mut self.cores[hart];
        let out = self.machine.harts_out(hart);
        let line = |bit: u32, mip: u64| {
            if out.retire_irq_lines >> bit & 1 != 0 {
                mip
            } else {
                0
            }
        };
        let mut commit = Commit {
            hart,
            order: core.retired,
            pc: out.retire_pc,
            next_pc: out.retire_next_pc,
            insn: out.retire_insn,
            privilege: out.retire_priv,
            next_privilege: out.retire_next_priv,
            trap: out.retire_trap.then_some(CommitTrap {
                interrupt: out.retire_trap_irq,
                cause: out.retire_trap_cause as u64,
                tval: out.retire_trap_tval,
            }),
            irq: line(0, MIP_MSIP) | line(1, MIP_MTIP) | line(2, MIP_MEIP) | line(3, MIP_SEIP) | line(5, MIP_LCOFIP),
            time: out.retire_mtime,
            stimecmp_line: Some(out.retire_irq_lines >> 4 & 1 != 0),
            io,
            dma,
            ..Commit::default()
        };
        if out.retire_rd_we && out.retire_rd != 0 {
            commit.x_writes.push((out.retire_rd, out.retire_rd_data));
        }
        if out.retire_frd_we {
            commit.f_writes.push((out.retire_rd, out.retire_frd_data));
        }
        if out.retire_store && commit.insn & CBO_MASK == CBO_ZERO {
            let block = out.retire_store_addr & !(CACHE_BLOCK_SIZE - 1);
            let words = (0..CACHE_BLOCK_SIZE).step_by(8);
            commit
                .stores
                .extend(words.map(|offset| Store::new(block + offset, 8, 0)));
        } else if out.retire_store && is_settag(commit.insn) {
            let written = self.machine.made(hart).iter().filter(|m| m.is_store());
            let writes: Vec<(u8, u64)> =
                written.map(|m| (m.request.bytes, m.request.data)).collect();
            for (i, (bytes, data)) in writes.into_iter().enumerate() {
                let start = (out.retire_store_addr & !7).wrapping_add(8 * i as u64);
                for byte in (0..8).filter(|byte| bytes >> byte & 1 != 0) {
                    let tags = data >> (8 * byte) & 0xff;
                    let vaddr = start.wrapping_add(byte);
                    commit.stores.push(Store::new(vaddr, 1, tags));
                }
            }
        } else if out.retire_store {
            commit.stores.push(Store::new(
                out.retire_store_addr,
                out.retire_store_len as u64,
                out.retire_store_data,
            ));
        }

        if commit.trap.is_some()
            || matches!(commit.insn & 0x7f, OPCODE_SYSTEM | OPCODE_OP_FP)
            || out.retire_frd_we
            || core.retired.is_multiple_of(CSR_SCAN_INTERVAL)
        {
            for (addr, value) in self.machine.model.csrs(hart) {
                if core.csrs.insert(addr, value) != Some(value) {
                    commit.csr_writes.push((addr, value));
                }
            }
        } else if commit.trap.is_none() && core.csrs[&MCOUNTINHIBIT] & 4 == 0 {
            // The checker looks at minstret on every step.
            let minstret = core.csrs.get_mut(&MINSTRET).unwrap();
            *minstret = minstret.wrapping_add(1);
            commit.csr_writes.push((MINSTRET, *minstret));
        }
        core.state.apply(&commit);
        core.retired += 1;
        commit
    }
}

#[derive(Debug)]
pub struct RtlRun {
    pub cycles: u64,
    pub retired: u64,
}

/// Runs an ISA test ELF until it writes `tohost`, calling `watch` on each step.
pub fn run_elf(
    elf: &Elf,
    max_steps: u64,
    options: &RtlOptions,
    mut watch: impl FnMut(&Commit),
) -> Result<RtlRun, String> {
    let tohost = elf
        .section(".tohost")
        .ok_or("ELF has no .tohost section")?
        .header
        .addr;
    let mut system = Hart::new();
    // One piece of RAM, of whole lines.
    let is_arch_test = elf.section(".text.rvmodel").is_some();
    let segments = elf.segments.iter().filter(|s| s.header.kind == PT_LOAD);
    let end = segments.map(|s| s.header.paddr + s.header.memsz).max();
    let mut size = end.unwrap_or(0).saturating_sub(DRAM_BASE);
    if !is_arch_test {
        size = size.max(DRAM_SIZE);
    }
    system.load_elf_into_ram(elf, DRAM_BASE, size.next_multiple_of(0x1000))?;
    if is_arch_test {
        setup_arch_platform(&mut system);
    }

    let mut core = RtlCore::new(system, options)?;
    while core.retired < max_steps {
        let Some(commit) = core.step()? else {
            return Err(format!("asleep in WFI after {} steps", core.retired));
        };
        watch(&commit);
        if commit.stores.is_empty() {
            continue;
        }
        let value = core.machine.system.bus.read(tohost, 8, Access::Load);
        match value.map_err(|t| t.to_string())? {
            0 => {}
            TOHOST_PASS => {
                return Ok(RtlRun {
                    cycles: core.cycles(),
                    retired: core.retired,
                });
            }
            value => {
                let console = core.machine.system.bus.uart().map(|u| u.tx_string());
                return Err(format!(
                    "the program reported failure (tohost={value:#x}, test {}) after {} steps\n{}",
                    value >> 1,
                    core.retired,
                    console.unwrap_or_default()
                ));
            }
        }
    }
    Err(format!("no result after {max_steps} steps"))
}
