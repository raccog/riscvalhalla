//! Runs the SystemVerilog core in `rtl/`, checking every instruction against
//! the simulator.
//!
//! The core is Verilated and driven a clock cycle at a time through the C
//! interface in `rtl/tb/dut.cpp`. Memory and devices are this crate's own `Bus`.
//! Each retirement becomes a `Commit`, which the lockstep checker compares with
//! a `Hart` narrowed to the ISA that the core's `misa` claims.

mod machine;
mod memory;
mod model;

use std::collections::BTreeMap;

use crate::bus::DeviceLog;
use crate::commit::{Commit, CommitTrap, Store};
use crate::csr::*;
use crate::elf::PT_LOAD;
use crate::isa::IsaSubset;
use crate::lockstep::{ArchState, Checker, HartReference, Reference};
use crate::platform::{DRAM_BASE, DRAM_SIZE, TOHOST_PASS, setup_arch_platform};
use crate::{Access, Elf, Hart};

pub use machine::{
    DMEM_AMO, DMEM_LR, DMEM_PLAIN, DMEM_SC, DataRequest, DataResponse, Fetched, Machine,
    MachineOptions, is_cacheable,
};
pub use model::{HartInputs, HartOutputs, Mode};

/// A core that retires nothing for this long has hung. WFI does not count.
const HANG_CYCLES: u64 = 10_000;

/// CSRs change only on traps and SYSTEM instructions, so they are read then,
/// and this often in case the core changes one when it should not.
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

/// The RTL core with its memory, devices, and reference.
pub struct RtlCore {
    pub machine: Machine,
    checker: Option<Checker>,
    csrs: BTreeMap<u16, u64>,
    pub retired: u64,
}

impl RtlCore {
    /// Loads the core with the RAM and devices of `system`, and starts it at
    /// that hart's `pc`. Its registers do not carry over; see `add_boot_rom`.
    pub fn new(system: Hart, options: &RtlOptions) -> Result<Self, String> {
        let mut machine = Machine::new(
            system,
            &MachineOptions {
                harts: 1,
                mode: if options.no_caches {
                    Mode::Bare
                } else {
                    Mode::Cached
                },
                stall_seed: options.stall_seed,
                latency: options.latency,
                check_code: !options.unchecked,
                vcd: options.vcd.as_deref(),
            },
        )?;
        let csrs: BTreeMap<u16, u64> = machine.model.csrs(0).into_iter().collect();
        let system = &mut machine.system;
        system.csrs.narrow(IsaSubset::from_misa(csrs[&MISA]));
        let checker = if options.unchecked {
            None
        } else {
            let reference: Box<dyn Reference> = if options.spike {
                spike_reference(system)?
            } else {
                Box::new(HartReference::new(system))
            };
            Some(Checker::new(ArchState::of(system), csrs.clone(), reference))
        };
        Ok(Self {
            machine,
            checker,
            csrs,
            retired: 0,
        })
    }

    /// Clock cycles so far, and those of them spent waiting in WFI.
    pub fn cycles(&self) -> u64 {
        self.machine.cycles
    }

    pub fn asleep(&self) -> u64 {
        self.machine.asleep(0)
    }

    /// The doublewords that this instruction came from, where the core runs what was
    /// there before a store. That is allowed until the next FENCE.I, and `Machine`
    /// has checked that the code was there since the last one.
    fn stale_code(&self, commit: &Commit) -> Vec<Fetched> {
        let bus = &self.machine.system.bus;
        let halves = if commit.insn & 3 == 3 { 2 } else { 1 };
        let came_from = |half: u64| {
            let pc = commit.pc.wrapping_add(2 * half);
            let ran = (commit.insn >> (16 * half)) as u16;
            self.machine.fetched(0).iter().copied().find(|fetched| {
                // Pages keep the lower 12 bits of an address.
                let now = bus.fetch_half(fetched.addr + (pc & 6));
                (pc ^ fetched.addr) & 0xff8 == 0
                    && (fetched.data >> (8 * (pc & 6))) as u16 == ran
                    && now.is_ok_and(|now| now != ran)
            })
        };
        (0..halves).filter_map(came_from).collect()
    }

    fn check(&mut self, commit: &Commit) -> Result<(), String> {
        let stale = self.stale_code(commit);
        // This comes after the search, since the FENCE.I may itself be old code.
        const FENCE_I: u32 = 0x100f;
        if commit.insn & 0x707f == FENCE_I && commit.trap.is_none() {
            self.machine.fence_i(0);
        }
        let Some(checker) = &mut self.checker else {
            return Ok(());
        };
        // The reference has no fetch queue, so it gets the old code for one step.
        // That is wrong in one rare case: an instruction that loads the very
        // doubleword it is in.
        for old in &stale {
            checker.write_memory(old.addr, &old.data.to_le_bytes());
        }
        checker.check(commit).map_err(|d| d.to_string())?;
        for old in &stale {
            let now = self.machine.system.bus.read(old.addr, 8, Access::Load);
            let now = now.map_err(|t| t.to_string())?;
            checker.write_memory(old.addr, &now.to_le_bytes());
        }
        Ok(())
    }

    /// Runs the core to its next retirement and checks it. `Ok(None)` means the
    /// core is still asleep in WFI after a while.
    pub fn step(&mut self) -> Result<Option<Commit>, String> {
        self.machine.system.bus.device_log = Some(Box::new(DeviceLog::default()));
        let start = self.cycles();
        loop {
            self.machine.cycle()?;
            if self.machine.harts_out(0).retire_valid {
                break;
            }
            if self.cycles() - start > HANG_CYCLES {
                if self.machine.harts_out(0).sleeping {
                    return Ok(None);
                }
                return Err(format!(
                    "the core has retired nothing for {HANG_CYCLES} cycles, after {} steps",
                    self.retired
                ));
            }
        }
        let commit = self.commit();
        self.retired += 1;
        self.check(&commit)?;
        Ok(Some(commit))
    }

    fn commit(&mut self) -> Commit {
        const OPCODE_SYSTEM: u32 = 0x73;
        let log = self
            .machine
            .system
            .bus
            .device_log
            .take()
            .unwrap_or_default();
        let out = self.machine.harts_out(0);
        let line = |bit: u32, mip: u64| {
            if out.retire_irq_lines >> bit & 1 != 0 {
                mip
            } else {
                0
            }
        };
        let mut commit = Commit {
            order: self.retired,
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
            irq: line(0, MIP_MSIP) | line(1, MIP_MTIP) | line(2, MIP_MEIP) | line(3, MIP_SEIP),
            time: out.retire_mtime,
            io: log.io,
            dma: log.dma,
            ..Commit::default()
        };
        if out.retire_rd_we && out.retire_rd != 0 {
            commit.x_writes.push((out.retire_rd, out.retire_rd_data));
        }
        if out.retire_store {
            commit.stores.push(Store::new(
                out.retire_store_addr,
                out.retire_store_len as u64,
                out.retire_store_data,
            ));
        }

        if commit.trap.is_some()
            || commit.insn & 0x7f == OPCODE_SYSTEM
            || self.retired.is_multiple_of(CSR_SCAN_INTERVAL)
        {
            for (addr, value) in self.machine.model.csrs(0) {
                if self.csrs.insert(addr, value) != Some(value) {
                    commit.csr_writes.push((addr, value));
                }
            }
        } else if commit.trap.is_none() && self.csrs[&MCOUNTINHIBIT] & 4 == 0 {
            // The checker looks at minstret on every step.
            let minstret = self.csrs.get_mut(&MINSTRET).unwrap();
            *minstret = minstret.wrapping_add(1);
            commit.csr_writes.push((MINSTRET, *minstret));
        }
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
