//! Runs the SystemVerilog core in `rtl/`, checking every instruction against
//! the simulator.
//!
//! The core is Verilated and driven a clock cycle at a time through the C
//! interface in `rtl/tb/dut.cpp`. Memory and devices are this crate's own `Bus`.
//! Each retirement becomes a `Commit`, which the lockstep checker compares with
//! a `Hart` narrowed to the ISA that the core's `misa` claims.

use std::collections::{BTreeMap, VecDeque};
use std::ffi::{CString, c_char};
use std::path::Path;

use crate::bus::DeviceLog;
use crate::commit::{Commit, CommitTrap, Store};
use crate::csr::*;
use crate::isa::IsaSubset;
use crate::lockstep::{ArchState, Checker, HartReference, Reference};
use crate::platform::{TOHOST_PASS, add_dram, setup_arch_platform};
use crate::{Access, Elf, Hart};

/// Clock cycles per device tick. The simulator ticks once a step. This is between
/// the core's cycles per instruction with memory that answers at once and with
/// memory that stalls: some arch tests set a timer and expect to reach a WFI
/// before it goes off.
const CYCLES_PER_TICK: u64 = 2;

/// A core that retires nothing for this long has hung. WFI does not count.
const HANG_CYCLES: u64 = 10_000;

/// CSRs change only on traps and SYSTEM instructions, so they are read then,
/// and this often in case the core changes one when it should not.
const CSR_SCAN_INTERVAL: u64 = 64;

/// The most fetches the core has under way, by the rules of its bus.
const MAX_FETCHES: usize = 4;

/// More doublewords than the core can have fetched but not yet run.
const FETCH_HISTORY: usize = 32;

#[repr(C)]
#[derive(Default)]
struct DutInputs {
    imem_req_ready: bool,
    imem_resp_valid: bool,
    imem_resp_err: bool,
    dmem_req_ready: bool,
    dmem_resp_valid: bool,
    dmem_resp_err: bool,
    irq_msi: bool,
    irq_mti: bool,
    irq_mei: bool,
    irq_sei: bool,
    imem_resp_rdata: u64,
    dmem_resp_rdata: u64,
    mtime: u64,
}

#[repr(C)]
#[derive(Default)]
struct DutOutputs {
    imem_req_valid: bool,
    dmem_req_valid: bool,
    dmem_req_we: bool,
    dmem_req_be: u8,
    sleeping: bool,
    retire_valid: bool,
    retire_priv: u8,
    retire_next_priv: u8,
    retire_trap: bool,
    retire_trap_irq: bool,
    retire_trap_cause: u8,
    retire_rd_we: bool,
    retire_rd: u8,
    retire_store: bool,
    retire_store_len: u8,
    retire_irq_lines: u8,
    retire_insn: u32,
    imem_req_addr: u64,
    dmem_req_addr: u64,
    dmem_req_wdata: u64,
    retire_pc: u64,
    retire_next_pc: u64,
    retire_trap_tval: u64,
    retire_rd_data: u64,
    retire_store_addr: u64,
    retire_store_data: u64,
    retire_mtime: u64,
}

#[repr(C)]
struct Dut {
    _opaque: [u8; 0],
}

unsafe extern "C" {
    fn dut_new(vcd_path: *const c_char, reset_pc: u64) -> *mut Dut;
    fn dut_free(dut: *mut Dut);
    fn dut_cycle(dut: *mut Dut, inputs: *const DutInputs, outputs: *mut DutOutputs);
    fn dut_csr(dut: *mut Dut, index: u32, value: *mut u64) -> u32;
}

/// The Verilated model.
struct Model {
    dut: *mut Dut,
    inputs: DutInputs,
    outputs: DutOutputs,
}

impl Model {
    fn new(vcd: Option<&Path>, reset_pc: u64) -> Self {
        let vcd = vcd.map(|p| CString::new(p.to_string_lossy().as_bytes()).unwrap());
        let path = vcd.as_ref().map_or(std::ptr::null(), |p| p.as_ptr());
        Self {
            // SAFETY: `path` is null or a C string that outlives the call.
            dut: unsafe { dut_new(path, reset_pc) },
            inputs: DutInputs::default(),
            outputs: DutOutputs::default(),
        }
    }

    fn cycle(&mut self) {
        // SAFETY: `dut` is live until `drop`, and the structs match dut.cpp's.
        unsafe { dut_cycle(self.dut, &self.inputs, &mut self.outputs) }
    }

    fn csrs(&mut self) -> Vec<(u16, u64)> {
        let mut csrs = Vec::new();
        for index in 0.. {
            let mut value = 0;
            // SAFETY: as in `cycle`.
            match unsafe { dut_csr(self.dut, index, &mut value) } {
                0 => break,
                addr => csrs.push((addr as u16, value)),
            }
        }
        csrs
    }
}

impl Drop for Model {
    fn drop(&mut self) {
        // SAFETY: `dut` came from `dut_new` and is not used again.
        unsafe { dut_free(self.dut) }
    }
}

#[derive(Debug, Clone, Default)]
pub struct RtlOptions {
    /// Makes each bus take a random number of cycles to take a request and to
    /// answer it, from this seed. Without it they do so at once, and answer in
    /// the cycle after the request.
    pub stall_seed: Option<u64>,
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

/// An access the data bus has taken and not yet answered.
struct DataRequest {
    write: bool,
    addr: u64,
    /// The bytes read or written, a bit for each.
    bytes: u8,
    data: u64,
}

/// A doubleword as the core fetched it.
#[derive(Clone, Copy)]
struct Fetched {
    /// How many fetches came before it.
    order: u64,
    addr: u64,
    data: u64,
}

/// The RTL core with its memory, devices, and reference.
pub struct RtlCore {
    model: Model,
    /// Only its bus is used: the core's memory and devices.
    pub system: Hart,
    checker: Option<Checker>,
    csrs: BTreeMap<u16, u64>,
    stall_state: Option<u64>,
    fetches: VecDeque<u64>,
    data_request: Option<DataRequest>,
    /// The last few fetches, and those of them the core has since stored to.
    fetched: VecDeque<Fetched>,
    overwritten: Vec<Fetched>,
    mtime: u64,
    pub cycles: u64,
    /// Cycles spent waiting in WFI.
    pub asleep: u64,
    pub retired: u64,
}

impl RtlCore {
    /// Loads the core with the RAM and devices of `system`, and starts it at
    /// that hart's `pc`. Its registers do not carry over; see `add_boot_rom`.
    pub fn new(mut system: Hart, options: &RtlOptions) -> Result<Self, String> {
        let mut model = Model::new(options.vcd.as_deref(), system.pc);
        let csrs: BTreeMap<u16, u64> = model.csrs().into_iter().collect();
        system.csrs.narrow(IsaSubset::from_misa(csrs[&MISA]));
        let checker = if options.unchecked {
            None
        } else {
            let reference: Box<dyn Reference> = if options.spike {
                spike_reference(&system)?
            } else {
                Box::new(HartReference::new(&system))
            };
            Some(Checker::new(
                ArchState::of(&system),
                csrs.clone(),
                reference,
            ))
        };
        Ok(Self {
            model,
            system,
            checker,
            csrs,
            stall_state: options.stall_seed.map(|seed| seed | 1),
            fetches: VecDeque::new(),
            data_request: None,
            fetched: VecDeque::new(),
            overwritten: Vec::new(),
            mtime: 0,
            cycles: 0,
            asleep: 0,
            retired: 0,
        })
    }

    /// Whether a bus makes the core wait this cycle: xorshift, one in two.
    fn stalls(&mut self) -> bool {
        let Some(state) = &mut self.stall_state else {
            return false;
        };
        *state ^= *state << 13;
        *state ^= *state >> 7;
        *state ^= *state << 17;
        *state >> 63 != 0
    }

    fn fetch(&mut self, addr: u64) {
        let (low, high) = (self.system.bus.fetch(addr), self.system.bus.fetch(addr + 4));
        let inputs = &mut self.model.inputs;
        inputs.imem_resp_err = low.is_err() && high.is_err();
        let data = low.unwrap_or(0) as u64 | (high.unwrap_or(0) as u64) << 32;
        inputs.imem_resp_rdata = data;
        if self.fetched.len() == FETCH_HISTORY {
            let oldest = self.fetched.pop_front().unwrap();
            self.overwritten.retain(|f| f.order != oldest.order);
        }
        let order = self.fetched.back().map_or(0, |f| f.order + 1);
        self.fetched.push_back(Fetched { order, addr, data });
    }

    fn access(&mut self, request: &DataRequest) {
        let first = request.bytes.trailing_zeros() as u64;
        let len = request.bytes.count_ones() as u64;
        let bus = &mut self.system.bus;
        let mut rdata = 0;
        // No bytes means only to ask whether the address can be written.
        let mut error = len == 0 && !bus.contains(request.addr, 1);
        let mut offset = first;
        while offset < first + len {
            // A whole load or store goes to a device as one access, even if
            // misaligned, as in the simulator. Part of one that crosses a
            // doubleword goes in aligned pieces.
            let mut chunk = len;
            if !len.is_power_of_two() {
                chunk = 1 << offset.trailing_zeros().min(3);
                while offset + chunk > first + len {
                    chunk /= 2;
                }
            }
            let addr = request.addr + offset;
            if request.write {
                let data = request.data >> (8 * offset);
                error |= bus.write(addr, chunk, data, Access::Store).is_err();
            } else {
                match bus.read(addr, chunk, Access::Load) {
                    Ok(data) => rdata |= data << (8 * offset),
                    Err(_) => error = true,
                }
            }
            offset += chunk;
        }
        if request.write {
            let hit = self.fetched.iter().filter(|f| f.addr == request.addr);
            self.overwritten.extend(hit);
        }
        self.model.inputs.dmem_resp_err = error;
        self.model.inputs.dmem_resp_rdata = rdata;
    }

    fn cycle(&mut self) {
        // An access is made when it is answered, not when it is asked for. The
        // instruction then retires at the end of this same cycle, before the
        // next one's access, so each finds its own in the device log.
        let imem_answers = !self.fetches.is_empty() && !self.stalls();
        if imem_answers {
            let addr = self.fetches.pop_front().unwrap();
            self.fetch(addr);
        }
        let mut dmem_answers = false;
        if self.data_request.is_some() && !self.stalls() {
            let request = self.data_request.take().unwrap();
            self.access(&request);
            dmem_answers = true;
        }
        let imem_ready = !self.stalls();
        let dmem_ready = !self.stalls();
        self.cycles += 1;
        if self.cycles.is_multiple_of(CYCLES_PER_TICK) {
            self.system.bus.tick();
            self.mtime += 1;
        }
        let state = self.system.bus.poll_irqs();
        self.mtime = state.mtime.unwrap_or(self.mtime);

        let inputs = &mut self.model.inputs;
        inputs.imem_resp_valid = imem_answers;
        inputs.dmem_resp_valid = dmem_answers;
        inputs.imem_req_ready = imem_ready;
        inputs.dmem_req_ready = dmem_ready;
        inputs.irq_msi = state.mip & MIP_MSIP != 0;
        inputs.irq_mti = state.mip & MIP_MTIP != 0;
        inputs.irq_mei = state.mip & MIP_MEIP != 0;
        inputs.irq_sei = state.mip & MIP_SEIP != 0;
        inputs.mtime = self.mtime;
        self.model.cycle();

        let outputs = &self.model.outputs;
        self.asleep += outputs.sleeping as u64;
        if outputs.imem_req_valid && imem_ready {
            self.fetches.push_back(outputs.imem_req_addr);
            assert!(self.fetches.len() <= MAX_FETCHES, "too many fetches");
        }
        if outputs.dmem_req_valid && dmem_ready {
            assert!(self.data_request.is_none(), "two data accesses at once");
            self.data_request = Some(DataRequest {
                write: outputs.dmem_req_we,
                addr: outputs.dmem_req_addr,
                bytes: outputs.dmem_req_be,
                data: outputs.dmem_req_wdata,
            });
        }
    }

    /// The doublewords that this instruction came from, where the core has stored
    /// to them since and runs what was there before. That is allowed until the
    /// next FENCE.I.
    fn stale_code(&self, commit: &Commit) -> Vec<Fetched> {
        let halves = if commit.insn & 3 == 3 { 2 } else { 1 };
        let came_from = |half: u64| {
            let pc = commit.pc.wrapping_add(2 * half);
            let ran = (commit.insn >> (16 * half)) as u16;
            self.overwritten.iter().copied().find(|fetched| {
                // Pages keep the lower 12 bits of an address.
                let now = self.system.bus.fetch_half(fetched.addr + (pc & 6));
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
            self.fetched.clear();
            self.overwritten.clear();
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
            let now = self.system.bus.read(old.addr, 8, Access::Load);
            let now = now.map_err(|t| t.to_string())?;
            checker.write_memory(old.addr, &now.to_le_bytes());
        }
        Ok(())
    }

    /// Runs the core to its next retirement and checks it. `Ok(None)` means the
    /// core is still asleep in WFI after a while.
    pub fn step(&mut self) -> Result<Option<Commit>, String> {
        self.system.bus.device_log = Some(Box::new(DeviceLog::default()));
        let start = self.cycles;
        loop {
            self.cycle();
            if self.model.outputs.retire_valid {
                break;
            }
            if self.cycles - start > HANG_CYCLES {
                if self.model.outputs.sleeping {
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
        let log = self.system.bus.device_log.take().unwrap_or_default();
        let out = &self.model.outputs;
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
            for (addr, value) in self.model.csrs() {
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
    system.load_elf(elf)?;
    if elf.section(".text.rvmodel").is_some() {
        setup_arch_platform(&mut system);
    } else {
        add_dram(&mut system);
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
        let value = core.system.bus.read(tohost, 8, Access::Load);
        match value.map_err(|t| t.to_string())? {
            0 => {}
            TOHOST_PASS => {
                return Ok(RtlRun {
                    cycles: core.cycles,
                    retired: core.retired,
                });
            }
            value => {
                let console = core.system.bus.uart().map(|u| u.tx_string());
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
