//! Reverse watchpoints. Search the intervals between saved states newest first.
//! Replay an interval forwards, remembering its last change. Comparing just the
//! endpoints would miss a value that changed and then changed back.

use std::time::{Duration, Instant};

use riscvalhalla::rtl::handover::ROM;
use riscvalhalla::rtl::probe::Stage;

use super::{Back, Goal, Sim};

/// Memory is fixed to the physical bytes that were selected, even if a pointer
/// or page table subsequently changes. All harts can write those bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Watch {
    Integer { hart: usize, reg: usize },
    Float { hart: usize, reg: usize },
    Memory { pa: u64, size: usize },
}

impl Watch {
    /// Cut out later time in which there could be no change. A register may
    /// already have a newer write queued, so still check the interval itself.
    fn through(self, sim: &Sim, end: u64) -> u64 {
        match self {
            Self::Integer { hart, reg } => end.min(sim.harts[hart].changed_x[reg]),
            Self::Float { hart, reg } => end.min(sim.harts[hart].changed_f[reg]),
            Self::Memory { pa, .. } => sim.history.last_possible_write(&sim.core, pa, end),
        }
    }

    pub fn stage(self) -> Stage {
        match self {
            Self::Memory { .. } => Stage::Commit,
            _ => Stage::Write,
        }
    }

    pub(super) fn value(self, sim: &Sim) -> Option<u64> {
        match self {
            Self::Integer { hart, reg } if hart < sim.config.harts => {
                sim.probe(hart).x.get(reg).copied()
            }
            Self::Float { hart, reg } if hart < sim.config.harts => {
                sim.probe(hart).f.get(reg).copied()
            }
            Self::Memory { pa, size }
                if matches!(size, 1 | 2 | 4 | 8) && pa.is_multiple_of(size as u64) =>
            {
                let mut bytes = [0; 8];
                sim.read_ram(pa, &mut bytes[..size])
                    .then(|| u64::from_le_bytes(bytes))
            }
            _ => None,
        }
    }

    /// The machine reports successful stores at the cycle of the actual access,
    /// even for the first half of a split store or one word of CBO.ZERO.
    fn writer(self, sim: &Sim) -> Option<(usize, u64)> {
        let hart = match self {
            Self::Integer { hart, .. } | Self::Float { hart, .. } => hart,
            Self::Memory { pa, size } => {
                let mask = ((1u16 << size) - 1) << (pa & 7);
                let &(hart, _) =
                    sim.core.machine.stores().iter().find(|(_, store)| {
                        store.addr == pa & !7 && store.bytes & mask as u8 != 0
                    })?;
                hart
            }
        };
        sim.timeline(hart).at(self.stage()).map(|t| (hart, t.pc))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Change {
    pub cycle: u64,
    pub hart: usize,
    pub before: u64,
    pub after: u64,
}

enum Phase {
    /// Look up to and including this cycle.
    Earlier(u64),
    /// In (start, end], with the value as of the last cycle simulated.
    Scan { start: u64, end: u64, value: u64 },
    /// Go to the writer, or back to where the search began on a miss or cancel.
    Return,
}

pub struct Search {
    pub watch: Watch,
    origin: u64,
    phase: Phase,
    found: Option<Change>,
    cancelled: bool,
}

impl Search {
    /// The first search includes the cycle on screen. "Previous change" excludes
    /// it so it can find the change before that one, even one cycle earlier.
    pub fn new(sim: &Sim, watch: Watch, previous: bool) -> Result<Self, String> {
        watch
            .value(sim)
            .ok_or("Select a register or an aligned value in RAM.")?;
        let origin = sim.cycles();
        Ok(Self {
            watch,
            origin,
            phase: Phase::Earlier(origin.saturating_sub(previous as u64)),
            found: None,
            cancelled: false,
        })
    }

    pub fn cancel(&mut self) {
        self.phase = Phase::Return;
        self.cancelled = true;
        self.found = None;
    }

    pub fn cancelled(&self) -> bool {
        self.cancelled
    }

    pub fn change(&self) -> Option<Change> {
        self.found
    }

    /// Like Sim::run, this yields to the window between batches of cycles.
    pub fn advance(&mut self, sim: &mut Sim, budget: Duration) -> Result<bool, String> {
        let done = self.run(sim, budget);
        sim.look_inside();
        done
    }

    fn run(&mut self, sim: &mut Sim, budget: Duration) -> Result<bool, String> {
        let began = Instant::now();
        loop {
            match &mut self.phase {
                Phase::Earlier(end) => {
                    *end = self.watch.through(sim, *end);
                    if *end <= sim.first() {
                        self.phase = Phase::Return;
                        continue;
                    }
                    // go_back restores the checkpoint. We take care of the replay.
                    sim.go_back(Back::Cycles(sim.cycles() - *end + 1))?;
                    self.phase = Phase::Scan {
                        start: sim.cycles(),
                        end: *end,
                        value: self
                            .watch
                            .value(sim)
                            .ok_or("The watched value is unavailable.")?,
                    };
                }
                Phase::Scan { start, end, value } => {
                    for _ in 0..64 {
                        if sim.cycles() == *end {
                            if let Some(change) = self.found {
                                // Mark just before the change for the usual highlighting.
                                sim.go_back(Back::Cycles(sim.cycles() - change.cycle + 1))?;
                                self.phase = Phase::Return;
                            } else {
                                self.phase = Phase::Earlier(*start);
                            }
                            break;
                        }
                        if sim.ended.is_some() {
                            return Err("The program ended early during replay.".into());
                        }
                        sim.cycle();
                        if let Some((hart, pc)) = self.watch.writer(sim) {
                            let after = self
                                .watch
                                .value(sim)
                                .ok_or("The watched value is unavailable.")?;
                            // Another hart may still be loading its registers from
                            // the handover ROM when the first starts the program.
                            if after != *value && !ROM.contains(&pc) {
                                self.found = Some(Change {
                                    cycle: sim.cycles(),
                                    hart,
                                    before: *value,
                                    after,
                                });
                            }
                            *value = after;
                        }
                    }
                }
                Phase::Return => {
                    let target = self.found.map_or(self.origin, |c| c.cycle);
                    if sim.cycles() == target {
                        return Ok(true);
                    }
                    // Also restore the writer's highlights on a failed "Previous change".
                    let left = budget.saturating_sub(began.elapsed());
                    if sim.run_cycles(Goal::ToCycle(target - 1), left).is_some() {
                        return Ok(false);
                    }
                    if sim.cycles() != target - 1 {
                        return Err("The program ended early during replay.".into());
                    }
                    sim.look_inside();
                    sim.mark();
                    sim.cycle();
                    return Ok(true);
                }
            }
            if began.elapsed() >= budget {
                return Ok(false);
            }
        }
    }
}
