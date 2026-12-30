//! The harts of the Verilated model with their memory and devices.
//!
//! RAM exists twice when there are caches. `Machine::system` has it as a program
//! sees it: every store is made there as the core gets its answer. `LineMemory` has
//! what the caches have written back. So whatever a cache answers can be checked,
//! at once, against the last store to that address by any hart.

mod cycle;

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
use crate::{Access, SingleHart};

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
    /// The bus serves every core. The initial hart supplies the reference and handover CSRs.
    pub system: SingleHart,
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

impl Machine {
    /// Uses the RAM and devices of `system`, and starts the cores at its `pc`.
    pub fn new(mut system: SingleHart, options: &MachineOptions) -> Result<Self, String> {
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
}
