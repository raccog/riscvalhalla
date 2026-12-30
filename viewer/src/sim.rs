//! The simulated machine: the RTL cores, with the simulator's memory and devices, and what
//! the viewer remembers of the last cycles.

use std::collections::{BTreeMap, VecDeque};
use std::rc::Rc;
use std::time::{Duration, Instant};

use riscvalhalla::csr::{MINSTRET, MIP, MIP_LCOFIP};
use riscvalhalla::harts::Harts;
use riscvalhalla::rtl::contents::Contents;
use riscvalhalla::rtl::handover::{ROM, can_hand_back, hand_back, hand_over};
use riscvalhalla::rtl::history::History;
use riscvalhalla::rtl::lines::Lines;
use riscvalhalla::rtl::probe::{Probe, Reason, Stage, Timeline};
use riscvalhalla::rtl::{RtlCore, RtlOptions};
use riscvalhalla::{Bus, Hart};

use crate::costs::{Costs, Part, Record};
use crate::program::{Program, Skip, look_outside};
use crate::traps::{Found, Kinds, Trap};

mod watch;
pub use watch::{Change, Search, Watch};
pub mod trace;

/// Instructions that the pipeline diagram can go back to.
const HISTORY: usize = 256;

/// Traps that a core's view remembers.
const TRAPS: usize = 64;

/// A step to the next instruction gives up after this long.
const STEP_LIMIT: u64 = 20_000;

/// The first instruction has to be there in this time. When the simulator has begun, the
/// cores first have to load their registers from a ROM.
const START_LIMIT: u64 = 50_000;

/// How many earlier programs are kept to go back to, from before the last skips. Each has two
/// copies of the memory that the program uses.
const KEPT: usize = 4;

/// About what the board's DDR2 takes, in cycles.
pub const DEFAULT_LATENCY: u64 = 16;

#[derive(Debug, Clone)]
pub struct Config {
    pub harts: usize,
    pub latency: u64,
    pub caches: bool,
    /// Compares every instruction with the simulator, and stops at the first difference.
    pub check: bool,
    pub zimt: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            harts: 1,
            latency: DEFAULT_LATENCY,
            caches: true,
            check: false,
            zimt: false,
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
    /// To this cycle, on the way back to it.
    ToCycle(u64),
    /// To the cycle in which this instruction or trap of a hart finished, counted from 1, on
    /// the way back to it.
    ToFinish {
        hart: usize,
        nth: u64,
    },
    /// Until a hart is about to finish the instruction at an address: it is in commit. All
    /// before it have finished then, so the registers are as it finds them, and it is surely
    /// on the program's way, which it may not be in the stages before.
    Address {
        hart: usize,
        addr: u64,
    },
    /// Until a hart has taken a trap of one of these kinds: it is in the write stage, so the
    /// CSRs have what the trap has put there.
    Trap {
        hart: usize,
        kinds: Kinds,
    },
    /// Until a data cache has the line at an address in another state than before.
    Line(u64),
}

impl Goal {
    pub fn instructions(hart: usize, count: u64) -> Self {
        Self::Instructions {
            hart,
            count,
            since: 0,
        }
    }

    /// Whether it is on the way back to somewhere.
    pub fn is_back(&self) -> bool {
        matches!(self, Self::ToCycle(_) | Self::ToFinish { .. })
    }
}

/// How far to go back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Back {
    Cycles(u64),
    /// To where this many instructions or traps of a hart ago one had just finished.
    Instructions {
        hart: usize,
        count: u64,
    },
}

/// The registers and CSRs of a hart, at some time.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Registers {
    pub x: [u64; 32],
    pub f: [u64; 32],
    pub csrs: BTreeMap<u16, u64>,
    pub privilege: u8,
}

impl Registers {
    /// 0 if the core does not have it.
    pub fn csr(&self, addr: u16) -> u64 {
        self.csrs.get(&addr).copied().unwrap_or(0)
    }
}

#[derive(Clone)]
struct HartView {
    timeline: Timeline,
    events: crate::os::Events,
    /// Last cycle that a change to each register reaches Write. The latest
    /// retirement may still be one cycle ahead of the probe.
    changed_x: [u64; 32],
    changed_f: [u64; 32],
    /// Retirement cycle of the writer of each visible x and f register, even
    /// for a write of its old value. The next retirement becomes visible in Write.
    writers: [u64; 64],
    next_writer: Option<usize>,
    /// As the instruction in the write stage leaves them, like the probe's registers.
    csrs: BTreeMap<u16, u64>,
    /// Written by what retired at the end of the last cycle, which is in write in the next.
    next_csrs: Vec<(u16, u64)>,
    /// The last traps, oldest first, and one that will be in write in the next cycle.
    traps: VecDeque<Rc<Trap>>,
    next_trap: Option<Found>,
    /// What its cycles went to. The instructions in it are those of the program that have
    /// reached the write stage, traps not included.
    costs: Costs,
    /// All that have since `began`, with the traps.
    written: u64,
}

/// What belongs to a state of the core in the `History`.
struct View {
    harts: Vec<HartView>,
    /// How much of the console there was, and of what was typed.
    console: usize,
    typed: usize,
}

/// How the program got to where the RTL cores began.
enum Way {
    /// It is where it starts.
    Start,
    /// The simulator made this many steps from there.
    Steps(u64),
    /// It made them from where another `Sim` still is, or was if that is no longer kept.
    From(Option<Box<Sim>>, u64),
}

pub struct Sim {
    pub program: Rc<Program>,
    pub config: Config,
    way: Way,
    core: RtlCore,
    harts: Vec<HartView>,
    /// What the cycles of each went to, over time.
    records: Vec<Record>,
    /// How the lines have moved between the caches.
    lines: Lines,
    /// The registers at the last `mark`.
    before: Vec<Registers>,
    /// Empty if the core is checked, as what it is compared with cannot go back.
    history: History<View>,
    pub console: String,
    /// What was typed at the console and after which cycle, and how much of it the machine
    /// has got. After going back it gets the rest when it did before.
    typed: Vec<(u64, String)>,
    typed_given: usize,
    pub ended: Option<Ended>,
    /// What the caches and predictors hold now, and what they held at the last `mark`.
    contents: Contents,
    contents_before: Contents,
    /// Whether a counter of each hart has overflowed: LCOFIP, which `registers` do not have.
    overflowed: Vec<bool>,
    /// The RAM and devices of the machine at the last `mark`, if this has taken its place
    /// since. Otherwise the machine knows what its RAM held.
    ram_before: Option<Bus>,
    /// The cycle in which the first instruction reached decode.
    pub began: u64,
    /// What each hart had finished by then, by its own count, if the simulator brought it there.
    earlier: Vec<u64>,
}

impl Sim {
    /// From the first instruction of the program.
    pub fn new(program: Rc<Program>, config: &Config) -> Result<Self, String> {
        if program.needs_registers() {
            return Self::after(Skip::again(program, config, 0)?);
        }
        let system = program.system(config.harts)?;
        Self::start(system, program, config, String::new())
    }

    /// From where the simulator is.
    pub fn after(mut skip: Skip) -> Result<Self, String> {
        let system = hand_over(&mut skip.harts)?;
        let mut sim = Self::start(system, skip.program, &skip.config, skip.console)?;
        if skip.steps > 0 {
            let counts = sim.harts.iter().map(|hart| hart.csrs.get(&MINSTRET));
            sim.earlier = counts.map(|count| count.copied().unwrap_or(0)).collect();
        }
        sim.way = Way::Steps(skip.steps);
        Ok(sim)
    }

    /// Keeps the program from before the skip, from where the simulator has made its steps.
    pub fn keep_earlier(&mut self, earlier: Box<Self>) {
        let Way::Steps(steps) = self.way else {
            panic!("there was no skip");
        };
        self.way = Way::From(Some(earlier), steps);
        let mut oldest = self;
        for _ in 0..KEPT {
            match &mut oldest.way {
                Way::From(Some(earlier), _) => oldest = earlier,
                _ => return,
            }
        }
        if let Way::From(earlier, _) = &mut oldest.way {
            *earlier = None;
        }
    }

    /// Harts of the simulator that are where the cores are. For that these may have to go on
    /// for a few cycles, until none has made only a part of an instruction's accesses. What
    /// was typed for later cycles they get now.
    pub fn hand_back(&mut self) -> Result<Harts, String> {
        if self.config.zimt {
            return Err("Cannot skip with memory tagging enabled.".into());
        }
        let start = self.cycles();
        while !can_hand_back(&self.core) {
            if self.ended.is_some() || self.cycles() - start > STEP_LIMIT {
                return Err("The simulator cannot go on from here.".into());
            }
            self.cycle();
        }
        self.look_inside();
        let mut harts = hand_back(&mut self.core)?;
        if let Some(uart) = harts.current().bus.uart_mut() {
            let left = self.typed[self.typed_given..].iter();
            left.for_each(|(_, text)| text.bytes().for_each(|byte| uart.push_rx(byte)));
        }
        Ok(harts)
    }

    fn start(
        system: Hart,
        program: Rc<Program>,
        config: &Config,
        console: String,
    ) -> Result<Self, String> {
        let options = RtlOptions {
            harts: config.harts,
            latency: config.latency,
            no_caches: !config.caches,
            unchecked: !config.check,
            zimt: config.zimt,
            ..RtlOptions::default()
        };
        let mut core = RtlCore::new(system, &options)?;
        let contents = core.machine.model.contents();
        let harts = (0..config.harts)
            .map(|hart| HartView {
                timeline: Timeline::new(HISTORY),
                events: crate::os::Events::default(),
                changed_x: [0; 32],
                changed_f: [0; 32],
                writers: [0; 64],
                next_writer: None,
                csrs: core.csrs(hart).clone(),
                next_csrs: Vec::new(),
                traps: VecDeque::new(),
                next_trap: None,
                costs: Costs::default(),
                written: 0,
            })
            .collect();
        let mut sim = Self {
            program,
            config: config.clone(),
            way: Way::Start,
            core,
            harts,
            records: vec![Record::default(); config.harts],
            lines: Lines::default(),
            before: Vec::new(),
            history: History::default(),
            console,
            typed: Vec::new(),
            typed_given: 0,
            ended: None,
            contents_before: contents.clone(),
            ram_before: None,
            contents,
            overflowed: vec![false; config.harts],
            began: 0,
            earlier: vec![0; config.harts],
        };
        // The L2 cache takes a cycle for each of its sets to come out of reset, and the first
        // instruction has to come from memory. There is nothing to see until it is there.
        for _ in 0..START_LIMIT {
            sim.cycle();
            let is_there = |hart: usize| {
                let decode = sim.probe(hart).stage(Stage::Decode);
                decode.valid && !ROM.contains(&decode.pc)
            };
            if sim.ended.is_some() || (0..config.harts).any(is_there) {
                break;
            }
        }
        for hart in &mut sim.harts {
            hart.written = 0;
            hart.costs = Costs::default();
        }
        sim.began = sim.cycles();
        sim.look_inside();
        sim.mark();
        sim.keep();
        Ok(sim)
    }

    pub fn cycles(&self) -> u64 {
        self.core.cycles()
    }

    /// The pipeline of a hart in the last cycle.
    pub fn probe(&self, hart: usize) -> &Probe {
        self.core.machine.model.probe(hart)
    }

    pub(crate) fn events(&self, hart: usize) -> &crate::os::Events {
        &self.harts[hart].events
    }

    pub fn timeline(&self, hart: usize) -> &Timeline {
        &self.harts[hart].timeline
    }

    /// The last traps of a hart, oldest first.
    pub fn traps(&self, hart: usize) -> &VecDeque<Rc<Trap>> {
        &self.harts[hart].traps
    }

    /// A cycle as it is shown, counted from where the program began on the RTL cores, as
    /// `finished` is. What was in the pipeline then came before 0.
    pub fn number(&self, cycle: u64) -> i64 {
        cycle as i64 - self.began as i64
    }

    /// Instructions of a hart since it began on the RTL core.
    pub fn finished(&self, hart: usize) -> u64 {
        self.harts[hart].costs.finished
    }

    /// Instructions of a hart from before that.
    pub fn earlier(&self, hart: usize) -> u64 {
        self.earlier[hart]
    }

    /// Cycles since it began in which a hart slept until an interrupt.
    pub fn slept(&self, hart: usize) -> u64 {
        self.harts[hart].costs.of(Reason::Sleep)
    }

    /// What the cycles of a hart went to since it began.
    pub fn costs(&self, hart: usize) -> &Costs {
        &self.harts[hart].costs
    }

    /// The same for some of them, counted from there, in at most about this many parts.
    pub fn cost_parts(&self, hart: usize, from: u64, to: u64, most: u64) -> Vec<Part> {
        let now = self.cycles() - self.began;
        self.records[hart].parts(from, to, most, now, &self.harts[hart].costs)
    }

    /// What has happened to the lines of the caches.
    pub fn lines(&self) -> &Lines {
        &self.lines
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

    /// Sees what the probe does not show in each cycle.
    fn look_inside(&mut self) {
        let model = &mut self.core.machine.model;
        self.contents = model.contents();
        for (hart, overflowed) in self.overflowed.iter_mut().enumerate() {
            let counters = model.counters(hart);
            *overflowed =
                (counters.iter()).any(|(csr, value)| *csr == MIP && value & MIP_LCOFIP != 0);
        }
    }

    pub fn has_overflowed(&self, hart: usize) -> bool {
        self.overflowed[hart]
    }

    pub fn contents(&self) -> &Contents {
        &self.contents
    }

    pub fn contents_before(&self) -> &Contents {
        &self.contents_before
    }

    /// The registers as they were at the last `mark`.
    pub fn before(&self, hart: usize) -> &Registers {
        &self.before[hart]
    }

    /// From here on, changes are changes from what there is now.
    pub fn mark(&mut self) {
        self.before = (0..self.harts.len())
            .map(|hart| self.registers(hart))
            .collect();
        self.contents_before.clone_from(&self.contents);
        self.core.machine.mark_ram();
        self.ram_before = None;
    }

    /// Reads RAM as programs see it, even if that is only in a cache yet. The part may not
    /// cross pages. Returns false where there is none.
    pub fn read_ram(&self, addr: u64, bytes: &mut [u8]) -> bool {
        let bus = &self.core.machine.system.bus;
        bus.dma_read_bytes(addr, bytes).is_ok()
    }

    /// As it was at the last `mark`.
    pub fn read_ram_before(&self, addr: u64, bytes: &mut [u8]) -> bool {
        match &self.ram_before {
            Some(bus) => bus.dma_read_bytes(addr, bytes).is_ok(),
            None => self.core.machine.read_marked(addr, bytes),
        }
    }

    /// The devices of the machine, to look at.
    pub fn bus(&self) -> &Bus {
        &self.core.machine.system.bus
    }

    /// Whether there is a device, which a read could change.
    pub fn is_device(&self, addr: u64) -> bool {
        self.core.machine.system.bus.is_mmio(addr)
    }

    /// Puts another in its place, which shows what has changed since this one's last `mark`.
    fn replace(&mut self, with: Self) {
        let old = std::mem::replace(self, with);
        self.before = old.before;
        self.contents_before = old.contents_before;
        self.ram_before = Some(old.core.machine.system.bus);
    }

    /// Types something at the machine's console. What was typed later, before going back, is
    /// forgotten.
    pub fn send(&mut self, text: &str) {
        self.typed.truncate(self.typed_given);
        self.typed.push((self.cycles(), text.into()));
        self.give_typed();
    }

    fn give_typed(&mut self) {
        while let Some((cycle, text)) = self.typed.get(self.typed_given)
            && *cycle <= self.core.cycles()
        {
            if let Some(uart) = self.core.machine.system.bus.uart_mut() {
                text.bytes().for_each(|byte| uart.push_rx(byte));
            }
            self.typed_given += 1;
        }
    }

    /// Keeps the present state, to go back to.
    fn keep(&mut self) {
        if self.ended.is_none() && self.core.can_save() {
            let view = View {
                harts: self.harts.clone(),
                console: self.console.len(),
                typed: self.typed_given,
            };
            self.history.keep(&mut self.core, view);
        }
    }

    pub fn can_go_back(&self) -> bool {
        self.cycles() > self.first() || matches!(self.way, Way::From(Some(_), _))
    }

    /// The first cycle that it can go back to. That is where it began, if it can do so again.
    fn first(&self) -> u64 {
        match self.way {
            Way::From(None, _) => self.history.first().map_or(self.cycles(), |first| first.0),
            _ => self.began,
        }
    }

    /// Goes back to a state from before the place to go to, or to the start. The goal that it
    /// returns leads from there to that place. If it is at the start already, that is before
    /// the skip there. Changes are changes from what there is now.
    pub fn go_back(&mut self, back: Back) -> Result<Goal, String> {
        self.mark();
        let first = self.first();
        if self.cycles() <= first {
            if let Way::From(earlier, _) = &mut self.way
                && let Some(earlier) = earlier.take()
            {
                self.replace(*earlier);
            }
            return Ok(Goal::ToCycle(self.cycles()));
        }
        let goal = match back {
            Back::Cycles(count) => {
                let target = self.cycles().saturating_sub(count);
                Goal::ToCycle(target.max(first))
            }
            Back::Instructions { hart, count } => {
                // If none finishes just now, the last one that did is the first on the way.
                let finishes = self.probe(hart).stage(Stage::Write).valid;
                let next = self.harts[hart].written + !finishes as u64;
                let nth = next.saturating_sub(count);
                let is_lost = |(_, view): (u64, &View)| view.harts[hart].written >= nth;
                let can_restart = !matches!(self.way, Way::From(None, _));
                if nth == 0 || (!can_restart && self.history.first().is_none_or(is_lost)) {
                    Goal::ToCycle(first)
                } else {
                    Goal::ToFinish { hart, nth }
                }
            }
        };
        let is_before = |cycle: u64, view: &View| match goal {
            Goal::ToFinish { hart, nth } => view.harts[hart].written < nth,
            Goal::ToCycle(target) => cycle <= target,
            _ => unreachable!("not a way back"),
        };
        if let Some(view) = self.history.go_back(&mut self.core, is_before) {
            self.harts.clone_from(&view.harts);
            self.console.truncate(view.console);
            self.typed_given = view.typed;
            self.ended = None;
            self.lines.go_back(self.core.cycles());
            let now = self.core.cycles() - self.began;
            self.records
                .iter_mut()
                .for_each(|record| record.go_back(now));
        } else {
            let program = self.program.clone();
            let mut start = match &mut self.way {
                Way::Start => Self::new(program, &self.config)?,
                Way::Steps(steps) => Self::after(Skip::again(program, &self.config, *steps)?)?,
                Way::From(earlier, steps) => {
                    let from = earlier.as_mut().expect("the history goes back this far");
                    let mut start = Self::after(Skip::onward_again(from, *steps)?)?;
                    start.keep_earlier(earlier.take().unwrap());
                    start
                }
            };
            start.typed = std::mem::take(&mut self.typed);
            self.replace(start);
        }
        Ok(goal)
    }

    /// Whether a goal on the way back has been reached.
    fn is_back_at(&self, goal: &Goal) -> bool {
        match *goal {
            Goal::ToCycle(cycle) => self.cycles() >= cycle,
            Goal::ToFinish { hart, nth } => self.harts[hart].written >= nth,
            _ => false,
        }
    }

    /// One clock cycle.
    fn cycle(&mut self) {
        self.give_typed();
        for hart in &mut self.harts {
            hart.csrs.extend(hart.next_csrs.drain(..));
        }
        if let Err(message) = self.core.cycle() {
            self.ended = Some(Ended::Error(message));
        }
        let cycle = self.core.cycles();
        self.lines.observe(cycle, self.core.machine.model.lines());
        for (i, hart) in self.harts.iter_mut().enumerate() {
            if let Some(reg) = hart.next_writer.take() {
                hart.writers[reg] = cycle - 1;
            }
            let probe = self.core.machine.model.probe(i);
            if let Err(message) = hart.timeline.observe(cycle, probe) {
                self.ended = Some(Ended::Error(message));
            }
            if let Some(found) = hart.next_trap.take()
                && let Some(traced) = hart.timeline.at(Stage::Write)
            {
                if hart.traps.len() == TRAPS {
                    hart.traps.pop_front();
                }
                let bus = &self.core.machine.system.bus;
                let trap = Trap::new(cycle, found, traced, &self.program, bus);
                hart.traps.push_back(Rc::new(trap));
            }
            let write = probe.stage(Stage::Write);
            let finishes = write.valid && !write.trap && !ROM.contains(&write.pc);
            hart.costs.finished += finishes as u64;
            hart.written += write.valid as u64;
            hart.costs.add(probe.stage(Stage::Commit).reason());
            if self.began > 0 {
                self.records[i].observe(cycle - self.began, &hart.costs);
            }
        }
        let mut stored = false;
        while let Some(commit) = self.core.take_retired() {
            // What the program says to a device is not among its stores to memory.
            stored |= !commit.stores.is_empty() || !commit.io.is_empty();
            let probe = self.core.machine.model.probe(commit.hart);
            let hart = &mut self.harts[commit.hart];
            if let Some(kernel) = &self.program.kernel {
                hart.events
                    .observe(kernel, &self.core.machine.system.bus, cycle, &commit, probe);
            }
            for &(reg, value) in &commit.x_writes {
                hart.next_writer = Some(reg as usize);
                if probe.x[reg as usize] != value {
                    hart.changed_x[reg as usize] = cycle + 1;
                }
            }
            for &(reg, value) in &commit.f_writes {
                hart.next_writer = Some(32 + reg as usize);
                if probe.f[reg as usize] != value {
                    hart.changed_f[reg as usize] = cycle + 1;
                }
            }
            hart.next_csrs.extend(&commit.csr_writes);
            if commit.trap.is_some() {
                let registers = Registers {
                    x: probe.x,
                    f: probe.f,
                    csrs: hart.csrs.clone(),
                    privilege: commit.privilege,
                };
                hart.next_trap = Some(Found { commit, registers });
            }
        }
        if stored {
            self.look_outside();
        }
        // There is nothing to go back to before the first instruction.
        if self.began > 0 && self.history.is_due(&self.core) {
            self.keep();
        }
    }

    /// Sees what a store has done to the console, `tohost` and the power control.
    fn look_outside(&mut self) {
        let bus = &mut self.core.machine.system.bus;
        if let Some(ended) = look_outside(bus, self.program.tohost, &mut self.console) {
            self.ended.get_or_insert(ended);
        }
    }

    /// Runs towards a goal for a limited time. Returns what is left of it, or None when it
    /// has been reached or the program has ended.
    pub fn run(&mut self, goal: Goal, budget: Duration) -> Option<Goal> {
        self.run_until(goal, budget, |_| false)
    }

    pub(crate) fn run_until(
        &mut self,
        goal: Goal,
        budget: Duration,
        stop: impl FnMut(&Self) -> bool,
    ) -> Option<Goal> {
        let left = self.run_checking(goal, budget, stop);
        self.look_inside();
        left
    }

    fn run_cycles(&mut self, goal: Goal, budget: Duration) -> Option<Goal> {
        self.run_checking(goal, budget, |_| false)
    }

    fn run_checking(
        &mut self,
        mut goal: Goal,
        budget: Duration,
        mut stop: impl FnMut(&Self) -> bool,
    ) -> Option<Goal> {
        // Asking for the time costs about as much as a few cycles.
        const BETWEEN_LOOKS: u64 = 64;
        let start = Instant::now();
        for n in 1.. {
            let nothing = matches!(goal, Goal::Cycles(0) | Goal::Instructions { count: 0, .. });
            if self.ended.is_some() || nothing || self.is_back_at(&goal) {
                return None;
            }
            // An instruction that waits in commit has been reached already.
            let stays = |sim: &Self, hart: usize| {
                let commit = sim.probe(hart).stage(Stage::Commit);
                commit.valid && !commit.moves
            };
            let stayed = matches!(goal, Goal::Address { hart, .. } if stays(self, hart));
            self.cycle();
            if stop(self) {
                return None;
            }
            match &mut goal {
                Goal::Forever | Goal::ToCycle(_) | Goal::ToFinish { .. } => {}
                Goal::Address { hart, addr } => {
                    let commit = self.probe(*hart).stage(Stage::Commit);
                    if commit.valid && !commit.dropped && commit.pc == *addr && !stayed {
                        return None;
                    }
                }
                Goal::Trap { hart, kinds } => {
                    let trap = self.probe(*hart).trap();
                    if trap.is_some_and(|(interrupt, cause, _)| kinds.have(interrupt, cause)) {
                        return None;
                    }
                }
                Goal::Line(line) => {
                    if self.lines.changed_in(*line, self.cycles()) {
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
        (goal != Goal::Cycles(0) && !self.is_back_at(&goal)).then_some(goal)
    }
}
