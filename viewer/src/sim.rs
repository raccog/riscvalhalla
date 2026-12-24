//! The simulated machine: the RTL cores, with the simulator's memory and devices, and what
//! the viewer remembers of the last cycles.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use riscvalhalla::platform::{DRAM_BASE, SYSCON_BASE, TOHOST_PASS, setup_linux_platform};
use riscvalhalla::rtl::contents::Contents;
use riscvalhalla::rtl::probe::{Probe, Stage, Timeline};
use riscvalhalla::rtl::{RtlCore, RtlOptions};
use riscvalhalla::{Access, Elf, Hart, Syscon, SysconAction};

use crate::symbols::Symbols;

const DRAM_SIZE: u64 = 128 << 20;

/// Instructions that the pipeline diagram can go back to.
const HISTORY: usize = 256;

/// A step to the next instruction gives up after this long.
const STEP_LIMIT: u64 = 20_000;

/// The first instruction has to be there in this time.
const START_LIMIT: u64 = 5_000;

/// About what the board's DDR2 takes, in cycles.
pub const DEFAULT_LATENCY: u64 = 16;

#[derive(Debug, Clone)]
pub struct Config {
    pub harts: usize,
    pub latency: u64,
    pub caches: bool,
    /// Compares every instruction with the simulator, and stops at the first difference.
    pub check: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            harts: 1,
            latency: DEFAULT_LATENCY,
            caches: true,
            check: false,
        }
    }
}

/// Why a program can go no further.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ended {
    Passed,
    /// Wrote this to `tohost`, or gave it to the power control.
    Failed(u64),
    PoweredOff,
    Reset,
    /// The simulation itself stopped: a hang, or a difference from the simulator.
    Error(String),
}

/// How far to run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Goal {
    Forever,
    Cycles(u64),
    /// Until this many more instructions or traps of a hart have finished.
    Instructions {
        hart: usize,
        count: u64,
        since: u64,
    },
    /// Until a hart is about to finish the instruction at an address: it is in commit. All
    /// before it have finished then, so the registers are as it finds them, and it is surely
    /// on the program's way, which it may not be in the stages before.
    Address {
        hart: usize,
        addr: u64,
    },
}

impl Goal {
    pub fn instructions(hart: usize, count: u64) -> Self {
        Self::Instructions {
            hart,
            count,
            since: 0,
        }
    }
}

/// The registers and CSRs of a hart, to see what has changed since.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Registers {
    pub x: [u64; 32],
    pub f: [u64; 32],
    pub csrs: BTreeMap<u16, u64>,
    pub privilege: u8,
}

struct HartView {
    timeline: Timeline,
    /// As the instruction in the write stage leaves them, like the probe's registers.
    csrs: BTreeMap<u16, u64>,
    /// Written by what retired at the end of the last cycle, which is in write in the next.
    next_csrs: Vec<(u16, u64)>,
    /// Instructions that have reached the write stage, traps not included.
    finished: u64,
    before: Registers,
}

pub struct Sim {
    pub path: PathBuf,
    pub config: Config,
    pub symbols: Symbols,
    core: RtlCore,
    tohost: Option<u64>,
    harts: Vec<HartView>,
    pub console: String,
    pub ended: Option<Ended>,
    /// What the caches and predictors hold now, and what they held at the last `mark`.
    contents: Contents,
    contents_before: Contents,
    /// The cycle in which the first instruction reached decode.
    pub began: u64,
}

impl Sim {
    pub fn load(path: &Path, config: &Config) -> Result<Self, String> {
        let elf = Elf::load(path).map_err(|e| e.to_string())?;
        let mut system = Hart::new();
        system.load_elf_into_ram(&elf, DRAM_BASE, DRAM_SIZE)?;
        setup_linux_platform(&mut system, config.harts, None);
        let options = RtlOptions {
            harts: config.harts,
            latency: config.latency,
            no_caches: !config.caches,
            unchecked: !config.check,
            ..RtlOptions::default()
        };
        let mut core = RtlCore::new(system, &options)?;
        let contents = core.machine.model.contents();
        let harts = (0..config.harts)
            .map(|hart| HartView {
                timeline: Timeline::new(HISTORY),
                csrs: core.csrs(hart).clone(),
                next_csrs: Vec::new(),
                finished: 0,
                before: Registers::default(),
            })
            .collect();
        let mut sim = Self {
            path: path.to_path_buf(),
            config: config.clone(),
            symbols: Symbols::of(&elf),
            core,
            tohost: elf.section(".tohost").map(|s| s.header.addr),
            harts,
            console: String::new(),
            ended: None,
            contents_before: contents.clone(),
            contents,
            began: 0,
        };
        // The L2 cache takes a cycle for each of its sets to come out of reset, and the first
        // instruction has to come from memory. There is nothing to see until it is there.
        for _ in 0..START_LIMIT {
            sim.cycle();
            if sim.ended.is_some() || sim.probe(0).stage(Stage::Decode).valid {
                break;
            }
        }
        sim.began = sim.cycles();
        sim.contents = sim.core.machine.model.contents();
        sim.mark();
        Ok(sim)
    }

    pub fn cycles(&self) -> u64 {
        self.core.cycles()
    }

    /// The pipeline of a hart in the last cycle.
    pub fn probe(&self, hart: usize) -> &Probe {
        self.core.machine.model.probe(hart)
    }

    pub fn timeline(&self, hart: usize) -> &Timeline {
        &self.harts[hart].timeline
    }

    pub fn finished(&self, hart: usize) -> u64 {
        self.harts[hart].finished
    }

    pub fn registers(&self, hart: usize) -> Registers {
        let probe = self.probe(hart);
        Registers {
            x: probe.x,
            f: probe.f,
            csrs: self.harts[hart].csrs.clone(),
            privilege: probe.privilege,
        }
    }

    pub fn contents(&self) -> &Contents {
        &self.contents
    }

    pub fn contents_before(&self) -> &Contents {
        &self.contents_before
    }

    /// The registers as they were at the last `mark`.
    pub fn before(&self, hart: usize) -> &Registers {
        &self.harts[hart].before
    }

    /// From here on, changes are changes from what there is now.
    pub fn mark(&mut self) {
        for hart in 0..self.harts.len() {
            self.harts[hart].before = self.registers(hart);
        }
        self.contents_before.clone_from(&self.contents);
    }

    /// Types something at the machine's console.
    pub fn send(&mut self, text: &str) {
        if let Some(uart) = self.core.machine.system.bus.uart_mut() {
            text.bytes().for_each(|byte| uart.push_rx(byte));
        }
    }

    /// One clock cycle.
    fn cycle(&mut self) {
        for hart in &mut self.harts {
            hart.csrs.extend(hart.next_csrs.drain(..));
        }
        if let Err(message) = self.core.cycle() {
            self.ended = Some(Ended::Error(message));
        }
        let cycle = self.core.cycles();
        for (i, hart) in self.harts.iter_mut().enumerate() {
            let probe = self.core.machine.model.probe(i);
            if let Err(message) = hart.timeline.observe(cycle, probe) {
                self.ended = Some(Ended::Error(message));
            }
            let write = probe.stage(Stage::Write);
            hart.finished += (write.valid && !write.trap) as u64;
        }
        let mut stored = false;
        while let Some(commit) = self.core.take_retired() {
            self.harts[commit.hart].next_csrs.extend(commit.csr_writes);
            // What the program says to a device is not among its stores to memory.
            stored |= !commit.stores.is_empty() || !commit.io.is_empty();
        }
        if stored {
            self.look_outside();
        }
    }

    /// Sees what a store has done to the console, `tohost` and the power control.
    fn look_outside(&mut self) {
        let bus = &mut self.core.machine.system.bus;
        if let Some(uart) = bus.uart_mut()
            && uart.has_tx()
        {
            self.console += &String::from_utf8_lossy(&uart.drain_tx());
        }
        let action = bus
            .device_mut::<Syscon>(SYSCON_BASE)
            .and_then(|syscon| syscon.take_action());
        let told = self
            .tohost
            .and_then(|addr| bus.read(addr, 8, Access::Load).ok());
        let ended = match (action, told) {
            (Some(SysconAction::Poweroff(0)), _) => Ended::PoweredOff,
            (Some(SysconAction::Poweroff(code)), _) => Ended::Failed(code as u64),
            (Some(SysconAction::Reboot), _) => Ended::Reset,
            (_, Some(TOHOST_PASS)) => Ended::Passed,
            // An even value asks the host for something else than to stop.
            (_, Some(value)) if value & 1 != 0 => Ended::Failed(value >> 1),
            _ => return,
        };
        self.ended.get_or_insert(ended);
    }

    /// Runs towards a goal for a limited time. Returns what is left of it, or None when it
    /// has been reached or the program has ended.
    pub fn run(&mut self, goal: Goal, budget: Duration) -> Option<Goal> {
        let left = self.run_cycles(goal, budget);
        self.contents = self.core.machine.model.contents();
        left
    }

    fn run_cycles(&mut self, mut goal: Goal, budget: Duration) -> Option<Goal> {
        // Asking for the time costs about as much as a few cycles.
        const BETWEEN_LOOKS: u64 = 64;
        let start = Instant::now();
        for n in 1.. {
            let nothing = matches!(goal, Goal::Cycles(0) | Goal::Instructions { count: 0, .. });
            if self.ended.is_some() || nothing {
                return None;
            }
            // An instruction that waits in commit has been reached already.
            let stays = |sim: &Self, hart: usize| {
                let commit = sim.probe(hart).stage(Stage::Commit);
                commit.valid && !commit.moves
            };
            let stayed = matches!(goal, Goal::Address { hart, .. } if stays(self, hart));
            self.cycle();
            match &mut goal {
                Goal::Forever => {}
                Goal::Address { hart, addr } => {
                    let commit = self.probe(*hart).stage(Stage::Commit);
                    if commit.valid && !commit.dropped && commit.pc == *addr && !stayed {
                        return None;
                    }
                }
                Goal::Cycles(left) => *left -= 1,
                Goal::Instructions { hart, count, since } => {
                    *since += 1;
                    if self.probe(*hart).stage(Stage::Write).valid {
                        *since = 0;
                        *count -= 1;
                    }
                    if *count == 0 || *since > STEP_LIMIT {
                        return None;
                    }
                }
            }
            if n % BETWEEN_LOOKS == 0 && start.elapsed() > budget {
                break;
            }
        }
        (goal != Goal::Cycles(0)).then_some(goal)
    }
}
