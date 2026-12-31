//! Runs the SystemVerilog core in `rtl/`, checking every instruction against
//! the simulator.
//!
//! The core is Verilated and driven a clock cycle at a time through the C
//! interface in `rtl/tb/dut.cpp`. Memory and devices are this crate's own `Bus`.
//! Each retirement becomes a `Commit`, which the lockstep checker compares with
//! a `Hart` narrowed to the ISA that the core's `misa` claims.

mod checking;
#[cfg(feature = "probe")]
pub mod contents;
pub mod handover;
#[cfg(feature = "probe")]
pub mod history;
#[cfg(feature = "probe")]
pub mod lines;
mod machine;
mod memory;
mod model;
#[cfg(feature = "probe")]
pub mod probe;
mod retirement;

use std::collections::{BTreeMap, VecDeque};

use crate::commit::{CBO_MASK, CBO_ZERO, Commit, CommitTrap, Store};
use crate::csr::*;
use crate::elf::PT_LOAD;
use crate::hart::CACHE_BLOCK_SIZE;
use crate::isa::IsaSubset;
use crate::lockstep::{ArchState, Checker, HartReference, Outcome, Reference, Translation};
use crate::platform::{DRAM_BASE, DRAM_SIZE, TOHOST_PASS, setup_arch_platform};
use crate::{Access, Elf, SingleHart};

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

#[derive(Debug, Clone)]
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
    /// Gives the cores memory tagging, as `Csrs::enable_zimt` does the simulator (default: true).
    pub zimt: bool,
}

impl Default for RtlOptions {
    fn default() -> Self {
        Self {
            stall_seed: None,
            latency: 0,
            no_caches: false,
            vcd: None,
            spike: false,
            unchecked: false,
            harts: 0,
            zimt: true,
        }
    }
}

const BOOT_ROM_BASE: u64 = 0x1000;
const BOOT_ROM_SIZE: u64 = 0x1000;

/// Firmware wants the hart ID in a0 and the address of the device tree in a1,
/// which the core cannot be reset with. This moves `system.pc` to a small ROM
/// that sets a1 to its present value and jumps to the present `pc`.
pub fn add_boot_rom(system: &mut SingleHart) {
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
fn spike_reference(system: &SingleHart) -> Result<Box<dyn Reference>, String> {
    Ok(Box::new(crate::spike::SpikeReference::new(system)?))
}

#[cfg(not(feature = "spike"))]
fn spike_reference(_: &SingleHart) -> Result<Box<dyn Reference>, String> {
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
    pub fn new(system: SingleHart, options: &RtlOptions) -> Result<Self, String> {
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
            } else {
                system.csrs.disable_zimt();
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
    let mut system = SingleHart::new();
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
