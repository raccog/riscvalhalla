//! The harts of the Verilated model with their memory and devices.
//!
//! RAM exists twice when there are caches. `Machine::system` has it as a program
//! sees it: every store is made there as the core gets its answer. `LineMemory` has
//! what the caches have written back. So whatever a cache answers can be checked,
//! at once, against the last store to that address by any hart.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;

#[cfg(feature = "probe")]
use super::history::Overwritten;
use super::memory::LineMemory;
#[cfg(feature = "probe")]
use super::memory::SavedMemory;
#[cfg(feature = "probe")]
use super::model::SavedModel;
use super::model::{HartInputs, HartOutputs, Mode, Model};
use crate::bus::DeviceLog;
#[cfg(feature = "probe")]
use crate::bus::SavedDevices;
use crate::commit::{DeviceAccess, DmaWrite};
use crate::csr::*;
use crate::platform::MAX_HARTS;
use crate::{Access, Hart};

/// Clock cycles per device tick. The simulator ticks once a step. This is between
/// the core's cycles per instruction with memory that answers at once and with
/// memory that stalls: some arch tests set a timer and expect to reach a WFI
/// before it goes off.
const CYCLES_PER_TICK: u64 = 2;

/// The most fetches a core has under way, by the rules of its bus.
const MAX_FETCHES: usize = 4;

/// More doublewords than a core can have fetched but not yet run.
const FETCH_HISTORY: usize = 32;

/// Addresses that the caches hold (`CACHEABLE` in riscv_pkg.sv).
pub fn is_cacheable(addr: u64) -> bool {
    addr >> 31 == 1
}

/// `dmem_op_t` in riscv_pkg.sv.
pub const DMEM_PLAIN: u8 = 0;
pub const DMEM_LR: u8 = 1;
pub const DMEM_SC: u8 = 2;
pub const DMEM_AMO: u8 = 3;

/// An access a data bus has taken and not yet answered.
#[derive(Clone, Copy, Debug)]
pub struct DataRequest {
    pub write: bool,
    pub op: u8,
    pub addr: u64,
    /// The bytes read or written, a bit for each.
    pub bytes: u8,
    pub data: u64,
    /// The cycle it was taken in.
    pub at: u64,
}

/// The answer to one.
#[derive(Clone, Copy, Debug, Default)]
pub struct DataResponse {
    pub data: u64,
    pub error: bool,
    pub sc_fail: bool,
    /// It was the page-table walker that asked.
    pub walk: bool,
    /// It was to compare tags with those of a pointer.
    pub tag: bool,
}

/// An access that a hart has made for an instruction not yet retired.
#[derive(Clone, Copy, Debug)]
pub struct Made {
    /// When the data bus answered, including for each half of a split load.
    #[cfg(feature = "probe")]
    pub cycle: u64,
    pub request: DataRequest,
    pub response: DataResponse,
    /// Another hart has written to the doubleword since. Only an instruction that
    /// crosses a doubleword can see this, as others retire with their last access.
    pub overwritten: bool,
}

impl Made {
    /// Whether it changed anything.
    pub fn is_store(&self) -> bool {
        self.request.write
            && self.request.bytes != 0
            && !self.response.error
            && !self.response.sc_fail
    }
}

#[cfg(feature = "probe")]
type Page = [u8; PAGE_SIZE as usize];

/// What a hart's page-table walker has read since its last SFENCE.VMA, by address.
pub type Walked = HashMap<u64, Vec<u64>>;

#[derive(Clone)]
struct Fetch {
    addr: u64,
    at: u64,
    /// From before a FENCE.I. The core will not use the answer, and it may be old.
    abandoned: bool,
}

/// A doubleword as a core fetched it.
#[derive(Clone, Copy)]
pub struct Fetched {
    pub addr: u64,
    pub data: u64,
}

/// What a hart's instruction cache may hold: the lines it has asked for since the
/// last FENCE.I, and the values that have since been overwritten there.
#[derive(Clone, Default)]
struct CodeHistory {
    lines: HashSet<u64>,
    old: HashMap<u64, Vec<u64>>,
}

#[derive(Clone, Default)]
struct HartState {
    fetches: VecDeque<Fetch>,
    data_request: Option<DataRequest>,
    /// The answer that came in the last cycle, if one did.
    answered: Option<(DataRequest, DataResponse)>,
    fetched: VecDeque<Fetched>,
    history: CodeHistory,
    asleep: u64,
    /// For the instruction that is not yet retired, or has been in this cycle.
    made: Vec<Made>,
    device_accesses: Vec<DeviceAccess>,
    walked: Walked,
}

pub struct MachineOptions<'a> {
    pub harts: usize,
    pub mode: Mode,
    pub stall_seed: Option<u64>,
    pub latency: u64,
    /// The cores have memory tagging.
    pub zimt: bool,
    /// Keeps track of code that is overwritten, to check what is fetched.
    pub check_code: bool,
    pub vcd: Option<&'a Path>,
}

pub struct Machine {
    pub model: Model,
    /// Only its bus is used: RAM and devices.
    pub system: Hart,
    mode: Mode,
    stall_state: Option<u64>,
    latency: u64,
    check_code: bool,
    pub memory: Option<LineMemory>,
    io_request: Option<(DataRequest, bool)>,
    /// What the last access outside the caches did to a device, until it is known
    /// whose it was.
    io_log: Vec<DeviceAccess>,
    /// The stores made in the last cycle, and by whom.
    stores: Vec<(usize, DataRequest)>,
    harts: Vec<HartState>,
    mtime: u64,
    pub cycles: u64,
    /// Data accesses made outside the caches.
    pub io_accesses: u64,
    /// What was in RAM before it was written, if anyone wants to go back.
    #[cfg(feature = "probe")]
    overwritten: Option<HashMap<u64, u64>>,
    /// The pages of RAM written since `mark_ram`, as they were then. None before the first.
    #[cfg(feature = "probe")]
    marked: Option<HashMap<u64, Box<Page>>>,
}

/// All of a machine but what is in its memories.
#[cfg(feature = "probe")]
pub struct SavedMachine {
    model: SavedModel,
    devices: SavedDevices,
    stall_state: Option<u64>,
    memory: Option<SavedMemory>,
    io_request: Option<(DataRequest, bool)>,
    io_log: Vec<DeviceAccess>,
    stores: Vec<(usize, DataRequest)>,
    harts: Vec<HartState>,
    mtime: u64,
    cycles: u64,
    io_accesses: u64,
}

/// Makes an access on the bus. Returns what a load reads, or None if it fails.
fn access(system: &mut Hart, request: &DataRequest) -> Option<u64> {
    let first = request.bytes.trailing_zeros() as u64;
    let len = request.bytes.count_ones() as u64;
    let bus = &mut system.bus;
    // No bytes means only to ask whether the address can be written.
    if len == 0 {
        return bus.contains(request.addr, 1).then_some(0);
    }
    let mut rdata = 0;
    let mut error = false;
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
    (!error).then_some(rdata)
}

/// Reads a doubleword of code, or None where there is none.
fn fetch(system: &Hart, addr: u64) -> Option<u64> {
    let (low, high) = (system.bus.fetch(addr), system.bus.fetch(addr + 4));
    if low.is_err() && high.is_err() {
        return None;
    }
    Some(low.unwrap_or(0) as u64 | (high.unwrap_or(0) as u64) << 32)
}

fn byte_mask(bytes: u8) -> u64 {
    (0..8)
        .filter(|i| bytes >> i & 1 != 0)
        .fold(0, |mask, i| mask | 0xff << (8 * i))
}

impl Machine {
    /// Uses the RAM and devices of `system`, and starts the cores at its `pc`.
    pub fn new(mut system: Hart, options: &MachineOptions) -> Result<Self, String> {
        assert!(options.harts <= MAX_HARTS);
        let cached = options.mode != Mode::Bare;
        if cached && system.bus.virtio().is_some() {
            return Err(
                "the RTL caches do not see what a virtio disk writes to memory: \
                        run without them (--no-caches)"
                    .into(),
            );
        }
        system.bus.device_log = Some(Box::new(DeviceLog::default()));
        Ok(Self {
            model: Model::new(
                options.harts,
                options.mode,
                options.vcd,
                system.pc,
                options.zimt,
            ),
            mode: options.mode,
            stall_state: options.stall_seed.map(|seed| seed | 1),
            latency: options.latency.max(1),
            check_code: options.check_code && cached,
            memory: cached.then(|| LineMemory::new(&system.bus, options.latency)),
            io_request: None,
            io_log: Vec::new(),
            stores: Vec::new(),
            harts: (0..options.harts).map(|_| HartState::default()).collect(),
            mtime: 0,
            cycles: 0,
            io_accesses: 0,
            #[cfg(feature = "probe")]
            overwritten: None,
            #[cfg(feature = "probe")]
            marked: None,
            system,
        })
    }

    pub fn harts_out(&self, hart: usize) -> &HartOutputs {
        &self.model.harts_out[hart]
    }

    /// What drives a hart's buses in `Mode::Driven`.
    pub fn harts_in(&mut self, hart: usize) -> &mut HartInputs {
        &mut self.model.harts_in[hart]
    }

    pub fn asleep(&self, hart: usize) -> u64 {
        self.harts[hart].asleep
    }

    /// The data access that a hart got its answer to in the last cycle.
    pub fn answered(&self, hart: usize) -> Option<(DataRequest, DataResponse)> {
        self.harts[hart].answered
    }

    /// What the hart has fetched lately and may still run.
    pub fn fetched(&self, hart: usize) -> &VecDeque<Fetched> {
        &self.harts[hart].fetched
    }

    /// The accesses of the instruction that a hart retired in the last cycle, oldest
    /// first.
    pub fn made(&self, hart: usize) -> &[Made] {
        &self.harts[hart].made
    }

    /// What it exchanged with devices.
    pub fn take_device_accesses(&mut self, hart: usize) -> Vec<DeviceAccess> {
        std::mem::take(&mut self.harts[hart].device_accesses)
    }

    /// What devices have written to RAM since this was last asked.
    pub fn take_dma(&mut self) -> Vec<DmaWrite> {
        let log = self.system.bus.device_log.as_mut();
        log.map_or(Vec::new(), |log| std::mem::take(&mut log.dma))
    }

    /// The stores made in the last cycle, and by whom.
    pub fn stores(&self) -> &[(usize, DataRequest)] {
        &self.stores
    }

    /// What a hart may still take the page tables to say. Kept only where another
    /// hart can change them, and with `check_code`.
    pub fn walked(&mut self, hart: usize) -> &mut Walked {
        &mut self.harts[hart].walked
    }

    /// Whether memory and the devices are as the instructions that have retired leave them.
    /// They are not while an instruction has made some of its accesses, but not all.
    pub fn is_settled(&self) -> bool {
        let mut harts = self.harts.iter().zip(&self.model.harts_out);
        self.io_log.is_empty() && harts.all(|(hart, out)| out.retire_valid || hart.made.is_empty())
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

    /// The hart has forgotten what code it fetched.
    pub fn fence_i(&mut self, hart: usize) {
        let state = &mut self.harts[hart];
        state.fetched.clear();
        state.history.old.clear();
        state.history.lines.clear();
        for fetch in &mut state.fetches {
            fetch.abandoned = true;
            // The answer is of no use, but the line stays in the cache.
            state.history.lines.insert(fetch.addr & !63);
        }
    }

    /// Its state, for `restore`, and what has been overwritten since the last time.
    #[cfg(feature = "probe")]
    pub fn save(&mut self) -> (SavedMachine, Overwritten) {
        let overwritten = self.take_overwritten();
        // With all fields, so that a new one is not forgotten.
        let Self {
            model,
            system,
            mode: _,
            stall_state,
            latency: _,
            check_code: _,
            memory,
            io_request,
            io_log,
            stores,
            harts,
            mtime,
            cycles,
            io_accesses,
            overwritten: _,
            marked: _,
        } = self;
        let saved = SavedMachine {
            model: model.save(),
            devices: system.bus.save_devices(),
            stall_state: *stall_state,
            memory: memory.as_ref().map(LineMemory::save),
            io_request: *io_request,
            io_log: io_log.clone(),
            stores: stores.clone(),
            harts: harts.clone(),
            mtime: *mtime,
            cycles: *cycles,
            io_accesses: *io_accesses,
        };
        (saved, overwritten)
    }

    /// What has been overwritten since the last `save` or `restore`. From here on it is kept.
    #[cfg(feature = "probe")]
    pub fn take_overwritten(&mut self) -> Overwritten {
        let seen = self.overwritten.replace(HashMap::new());
        let memory = self.memory.as_mut();
        let behind = memory.and_then(|memory| memory.overwritten.replace(HashMap::new()));
        Overwritten {
            seen: seen.unwrap_or_default(),
            behind: behind.unwrap_or_default(),
        }
    }

    /// Whether the current interval of the history includes a store to this doubleword.
    #[cfg(feature = "probe")]
    pub(super) fn wrote_since_save(&self, addr: u64) -> bool {
        self.overwritten
            .as_ref()
            .is_some_and(|old| old.contains_key(&addr))
    }

    /// Goes back to what `save` returned. `overwritten` is all that was since.
    #[cfg(feature = "probe")]
    pub fn restore(&mut self, saved: &SavedMachine, overwritten: &Overwritten) {
        self.take_overwritten();
        for (&addr, &old) in &overwritten.seen {
            self.keep_marked(addr);
            let written = self.system.bus.write(addr, 8, old, Access::Store);
            written.expect("RAM that was written before");
        }
        self.model.restore(&saved.model);
        self.system.bus.restore_devices(&saved.devices);
        self.stall_state = saved.stall_state;
        if let (Some(memory), Some(saved)) = (&mut self.memory, &saved.memory) {
            memory.restore(saved, &overwritten.behind);
        }
        self.io_request = saved.io_request;
        self.io_log.clone_from(&saved.io_log);
        self.stores.clone_from(&saved.stores);
        self.harts.clone_from(&saved.harts);
        self.mtime = saved.mtime;
        self.cycles = saved.cycles;
        self.io_accesses = saved.io_accesses;
    }

    /// Before RAM is written.
    #[cfg(feature = "probe")]
    fn keep_old(&mut self, request: &DataRequest) {
        if !request.write || request.bytes == 0 || self.system.bus.is_mmio(request.addr) {
            return;
        }
        self.keep_marked(request.addr);
        if let Some(overwritten) = &mut self.overwritten
            && let Ok(old) = self.system.bus.read(request.addr, 8, Access::Load)
        {
            overwritten.entry(request.addr).or_insert(old);
        }
    }

    /// Whole pages, as a long run writes to the same ones again and again: there are never
    /// more of them than RAM has.
    #[cfg(feature = "probe")]
    fn keep_marked(&mut self, addr: u64) {
        let page = addr & !(PAGE_SIZE - 1);
        let Some(marked) = &mut self.marked else {
            return;
        };
        if marked.contains_key(&page) {
            return;
        }
        let mut old = Box::new([0; PAGE_SIZE as usize]);
        if self.system.bus.dma_read_bytes(page, &mut old[..]).is_ok() {
            marked.insert(page, old);
        }
    }

    /// From here on, `read_marked` tells what RAM held now.
    #[cfg(feature = "probe")]
    pub fn mark_ram(&mut self) {
        self.marked = Some(HashMap::new());
    }

    /// What was in a part of a page of RAM at the last `mark_ram`, as programs saw it. False
    /// if there is no RAM.
    #[cfg(feature = "probe")]
    pub fn read_marked(&self, addr: u64, bytes: &mut [u8]) -> bool {
        let (page, at) = (addr & !(PAGE_SIZE - 1), (addr % PAGE_SIZE) as usize);
        match self.marked.as_ref().and_then(|marked| marked.get(&page)) {
            Some(old) => bytes.copy_from_slice(&old[at..at + bytes.len()]),
            None => return self.system.bus.dma_read_bytes(addr, bytes).is_ok(),
        }
        true
    }

    /// Makes an access to RAM, with a note of the code that it changes.
    fn access(&mut self, request: &DataRequest) -> Option<u64> {
        #[cfg(feature = "probe")]
        self.keep_old(request);
        if self.check_code && request.write && request.bytes != 0 {
            let line = request.addr & !63;
            if self.harts.iter().any(|h| h.history.lines.contains(&line))
                && let Some(old) = fetch(&self.system, request.addr)
            {
                for hart in &mut self.harts {
                    if hart.history.lines.contains(&line) {
                        let values = hart.history.old.entry(request.addr).or_default();
                        if !values.contains(&old) {
                            values.push(old);
                        }
                    }
                }
            }
        }
        access(&mut self.system, request)
    }

    /// Answers a core that has no caches.
    fn drive_bare(&mut self, hart: usize) {
        // An access is made when it is answered, not when it is asked for. The
        // instruction then retires at the end of this same cycle, before the
        // next one's access, so each finds its own in the device log.
        let old_enough = |at: u64| self.cycles - at >= self.latency;
        let fetch_due = self.harts[hart]
            .fetches
            .front()
            .is_some_and(|f| old_enough(f.at));
        let data_due = self.harts[hart]
            .data_request
            .is_some_and(|r| old_enough(r.at));
        let imem_answers = fetch_due && !self.stalls();
        if imem_answers {
            let data = fetch(&self.system, self.harts[hart].fetches[0].addr);
            let inputs = &mut self.model.harts_in[hart];
            inputs.imem_resp_err = data.is_none();
            inputs.imem_resp_rdata = data.unwrap_or(0);
        }
        let dmem_answers = data_due && !self.stalls();
        if dmem_answers {
            let request = self.harts[hart].data_request.unwrap();
            let data = self.access(&request);
            self.log_device_accesses();
            let inputs = &mut self.model.harts_in[hart];
            inputs.dmem_resp_err = data.is_none();
            inputs.dmem_resp_rdata = data.unwrap_or(0);
        }
        let (imem_ready, dmem_ready) = (!self.stalls(), !self.stalls());
        let inputs = &mut self.model.harts_in[hart];
        inputs.imem_resp_valid = imem_answers;
        inputs.dmem_resp_valid = dmem_answers;
        inputs.imem_req_ready = imem_ready;
        inputs.dmem_req_ready = dmem_ready;
    }

    /// Answers the caches.
    fn drive_memory(&mut self) {
        let stall = self.stalls();
        let memory = self.memory.as_mut().unwrap();
        memory.drive(&mut self.model.inputs, stall);

        let ready = self.io_request.is_none() && !self.stalls();
        let answers = self.io_request.is_some() && !self.stalls();
        self.model.inputs.io_req_ready = ready;
        self.model.inputs.io_resp_valid = answers;
        if answers {
            let (request, is_fetch) = self.io_request.take().unwrap();
            let data = if is_fetch {
                fetch(&self.system, request.addr)
            } else {
                self.io_accesses += 1;
                #[cfg(feature = "probe")]
                self.keep_old(&request);
                let data = access(&mut self.system, &request);
                self.log_device_accesses();
                data
            };
            self.model.inputs.io_resp_err = data.is_none();
            self.model.inputs.io_resp_rdata = data.unwrap_or(0);
        }
    }

    fn log_device_accesses(&mut self) {
        if let Some(log) = &mut self.system.bus.device_log {
            self.io_log.append(&mut log.io);
        }
    }

    pub fn cycle(&mut self) -> Result<(), String> {
        self.cycles += 1;
        self.stores.clear();
        for (state, out) in self.harts.iter_mut().zip(&self.model.harts_out) {
            if out.retire_valid {
                state.made.clear();
                state.device_accesses.clear();
            }
        }
        if self.mode == Mode::Bare {
            for hart in 0..self.harts.len() {
                self.drive_bare(hart);
            }
        } else {
            self.drive_memory();
        }

        if self.cycles.is_multiple_of(CYCLES_PER_TICK) {
            self.system.bus.tick();
            self.mtime += 1;
        }
        let state = self.system.bus.poll_irqs();
        self.mtime = state.mtime.unwrap_or(self.mtime);
        for (hart, inputs) in self.model.harts_in.iter_mut().enumerate() {
            let lines = match hart {
                0 => state.mip,
                _ => self.system.bus.hart_lines(hart),
            };
            inputs.irq_msi = lines & MIP_MSIP != 0;
            inputs.irq_mti = lines & MIP_MTIP != 0;
            inputs.irq_mei = lines & MIP_MEIP != 0;
            inputs.irq_sei = lines & MIP_SEIP != 0;
        }
        self.model.inputs.mtime = self.mtime;
        self.model.cycle();

        if let Some(memory) = &mut self.memory {
            let (inputs, outputs) = (&self.model.inputs, &self.model.outputs);
            memory.update(inputs, outputs)?;
            if outputs.io_req_valid && inputs.io_req_ready {
                let request = DataRequest {
                    write: outputs.io_req_we,
                    op: DMEM_PLAIN,
                    addr: outputs.io_req_addr,
                    bytes: outputs.io_req_be,
                    data: outputs.io_req_wdata,
                    at: self.cycles,
                };
                self.io_request = Some((request, outputs.io_req_fetch));
            }
        }
        // Stores first, for a load that another hart makes in the same cycle must
        // not have been able to see the line at all.
        for write in [true, false] {
            for hart in 0..self.harts.len() {
                self.watch_data_answer(hart, write)
                    .map_err(|e| format!("hart {hart}, cycle {}: {e}", self.cycles))?;
            }
        }
        for hart in 0..self.harts.len() {
            self.watch_fetches(hart)
                .map_err(|e| format!("hart {hart}, cycle {}: {e}", self.cycles))?;
            self.watch_data_request(hart);
            self.harts[hart].asleep += self.model.harts_out[hart].sleeping as u64;
        }
        Ok(())
    }

    /// Checks the answer to a load, or makes the store in RAM as programs see it.
    fn watch_data_answer(&mut self, hart: usize, write: bool) -> Result<(), String> {
        let bus = self.model.harts_out[hart];
        let state = &mut self.harts[hart];
        if write {
            state.answered = None;
        }
        let is_turn = state.data_request.is_none_or(|r| r.write == write);
        if !bus.dmem_resp_valid || state.answered.is_some() || !is_turn {
            return Ok(());
        }
        let request = state
            .data_request
            .take()
            .ok_or("a data answer to no request")?;
        let response = DataResponse {
            data: bus.dmem_resp_rdata,
            error: bus.dmem_resp_err,
            sc_fail: bus.dmem_resp_sc_fail,
            walk: bus.dmem_resp_walk,
            tag: bus.dmem_resp_tag,
        };
        state.answered = Some((request, response));
        if self.mode != Mode::Driven {
            self.note(hart, request, response)?;
        }
        if self.mode == Mode::Bare || !is_cacheable(request.addr) {
            return Ok(());
        }
        let mut made = request;
        if request.op == DMEM_SC && response.sc_fail {
            made.bytes = 0;
        }
        let expected = self.access(&made);
        if expected.is_none() != response.error {
            return Err(format!("wrong error answer {response:x?} to {request:x?}"));
        }
        let mask = byte_mask(request.bytes);
        if let (false, Some(expected)) = (request.write, expected)
            && (expected ^ response.data) & mask != 0
        {
            return Err(format!(
                "a load got {:#x}, but the last store left {expected:#x}: {request:x?}",
                response.data & mask
            ));
        }
        Ok(())
    }

    /// Keeps what a lockstep check of the hart, and of the others, will need.
    fn note(
        &mut self,
        hart: usize,
        request: DataRequest,
        response: DataResponse,
    ) -> Result<(), String> {
        let several = self.harts.len() > 1;
        let state = &mut self.harts[hart];
        if self.mode == Mode::Bare || !is_cacheable(request.addr) {
            // One such access is made at a time, so what is in the log is this one's.
            state.device_accesses.append(&mut self.io_log);
        }
        if response.walk {
            // The cache keeps the line of an AMO's read for the next access only.
            let last = state.made.last();
            if last.is_some_and(|m| m.request.op == DMEM_AMO && !m.request.write) {
                return Err(format!(
                    "hart {hart} walked page tables between the read and write of an AMO"
                ));
            }
            if several && self.check_code && !response.error {
                let values = state.walked.entry(request.addr).or_default();
                if !values.contains(&response.data) {
                    values.push(response.data);
                }
            }
            return Ok(());
        }
        let made = Made {
            #[cfg(feature = "probe")]
            cycle: self.cycles,
            request,
            response,
            overwritten: false,
        };
        state.made.push(made);
        if made.is_store() && !self.system.bus.is_mmio(request.addr) {
            self.stores.push((hart, request));
            for (other, state) in self.harts.iter_mut().enumerate() {
                for earlier in state.made.iter_mut().filter(|_| other != hart) {
                    earlier.overwritten |= earlier.request.addr == request.addr;
                }
            }
        }
        Ok(())
    }

    fn watch_fetches(&mut self, hart: usize) -> Result<(), String> {
        let bus = self.model.harts_out[hart];
        let state = &mut self.harts[hart];
        if bus.imem_resp_valid {
            let fetch_ = state
                .fetches
                .pop_front()
                .ok_or("a fetch answer to no request")?;
            let addr = fetch_.addr;
            let data = bus.imem_resp_rdata;
            if self.check_code && is_cacheable(addr) && !fetch_.abandoned {
                let now = fetch(&self.system, addr);
                let was = state.history.old.get(&addr);
                if now.is_none() != bus.imem_resp_err {
                    return Err(format!("wrong error answer to a fetch from {addr:#x}"));
                }
                if now.is_some_and(|now| now != data) && !was.is_some_and(|w| w.contains(&data)) {
                    return Err(format!(
                        "fetched {data:#x} from {addr:#x}, which has not been there since FENCE.I"
                    ));
                }
            }
            if !fetch_.abandoned {
                if state.fetched.len() == FETCH_HISTORY {
                    state.fetched.pop_front();
                }
                state.fetched.push_back(Fetched { addr, data });
            }
        }
        if bus.imem_req_valid && bus.imem_req_ready {
            let addr = bus.imem_req_addr;
            state.fetches.push_back(Fetch {
                addr,
                at: self.cycles,
                abandoned: false,
            });
            assert!(state.fetches.len() <= MAX_FETCHES, "too many fetches");
            if self.check_code {
                state.history.lines.insert(addr & !63);
            }
        }
        Ok(())
    }

    fn watch_data_request(&mut self, hart: usize) {
        let bus = &self.model.harts_out[hart];
        if bus.dmem_req_valid && bus.dmem_req_ready {
            let state = &mut self.harts[hart];
            assert!(state.data_request.is_none(), "two data accesses at once");
            state.data_request = Some(DataRequest {
                write: bus.dmem_req_we,
                op: bus.dmem_req_op,
                addr: bus.dmem_req_addr,
                bytes: bus.dmem_req_be,
                data: bus.dmem_req_wdata,
                at: self.cycles,
            });
        }
    }

    /// Checks what the data caches hold in the lines with these address bits 11:6:
    /// no line that one may write to is anywhere else, and each is what programs
    /// see and, if it is not modified, what the L2 cache or else memory has.
    pub fn check_set(&mut self, set: u64) -> Result<(), String> {
        const MODIFIED: u8 = 3;
        const EXCLUSIVE: u8 = 2;
        let settled = self.model.outputs.idle;
        for word in 0..8 {
            let mut held = self.model.caches(set << 3 | word);
            held.retain(|w| w.state != 0);
            for (i, a) in held.iter().enumerate() {
                for b in &held[i + 1..] {
                    if a.addr == b.addr
                        && (a.hart == b.hart || a.state >= EXCLUSIVE || b.state >= EXCLUSIVE)
                    {
                        return Err(format!("cycle {}: held twice: {a:x?}, {b:x?}", self.cycles));
                    }
                }
                let seen = self.system.bus.read(a.addr, 8, Access::Load).ok();
                let l2 = self.model.l2(a.addr);
                let ram = self.memory.as_mut().unwrap().read(a.addr);
                if let (true, Some((data, false))) = (settled, l2)
                    && ram != Some(data)
                {
                    return Err(format!(
                        "cycle {}: the L2 cache has {data:#x} at {:#x} as unmodified, but memory has {ram:x?}",
                        self.cycles, a.addr
                    ));
                }
                let memory = l2.map(|(data, _)| data).or(ram);
                if seen != Some(a.data) || (settled && a.state != MODIFIED && memory != seen) {
                    return Err(format!(
                        "cycle {}: {a:x?}, but programs see {seen:x?} and memory has {memory:x?}",
                        self.cycles
                    ));
                }
            }
        }
        Ok(())
    }
}
