//! What the cycles of a core went to, over time, and the graphs of it. Each cycle finishes an
//! instruction, or is charged to the one thing that kept commit from it: see
//! `rtl/tb/cycles.sv`.

mod chart;

pub use chart::*;

use eframe::egui::{
    Align, Color32, Grid, Id, Layout, Rect, RichText, Sense, Stroke, Tooltip, Ui, vec2,
};
use egui_plot::{Bar, BarChart, GridMark, Line, Plot, PlotPoints, PlotResponse};
use riscvalhalla::rtl::probe::Reason;

use crate::app::Palette;
use crate::sim::Sim;
use crate::words;

// ------------------------------------------------------------------- record

/// Cycles by what they went to, since the core began.
#[derive(Debug, Clone, PartialEq)]
pub struct Costs {
    cycles: [u64; Reason::ALL.len()],
    /// Instructions, traps not included.
    pub finished: u64,
}

impl Default for Costs {
    fn default() -> Self {
        Self {
            cycles: [0; Reason::ALL.len()],
            finished: 0,
        }
    }
}

impl Costs {
    pub fn add(&mut self, reason: Reason) {
        self.cycles[reason as usize] += 1;
    }

    pub fn of(&self, reason: Reason) -> u64 {
        self.cycles[reason as usize]
    }

    pub fn all(&self) -> u64 {
        self.cycles.iter().sum()
    }

    /// Those in which the core did not sleep.
    pub fn awake(&self) -> u64 {
        self.all() - self.of(Reason::Sleep)
    }

    /// Without the cycles asleep. None if nothing finished.
    pub fn per_instruction(&self) -> Option<f64> {
        (self.finished > 0).then(|| self.awake() as f64 / self.finished as f64)
    }

    /// What was added since.
    fn since(&self, before: &Self) -> Self {
        let mut costs = self.clone();
        for (now, before) in costs.cycles.iter_mut().zip(before.cycles) {
            *now -= before;
        }
        costs.finished -= before.finished;
        costs
    }

    fn of_group(&self, group: &Group) -> u64 {
        group.reasons.iter().map(|&reason| self.of(reason)).sum()
    }
}

/// How many points a record has at most. Then every second one goes.
const MOST: usize = 4096;
const FIRST_WIDTH: u64 = 64;

/// What the sums were after every so many cycles. As they are sums, those from after the
/// place that a core goes back to can just be dropped: the rest is still right, and the core
/// makes the same ones again.
#[derive(Debug, Clone)]
pub struct Record {
    width: u64,
    sums: Vec<Costs>,
}

impl Default for Record {
    fn default() -> Self {
        Self {
            width: FIRST_WIDTH,
            sums: Vec::new(),
        }
    }
}

impl Record {
    /// To be told of every cycle, which are counted from 1.
    pub fn observe(&mut self, cycle: u64, costs: &Costs) {
        if !cycle.is_multiple_of(self.width) {
            return;
        }
        self.sums.push(costs.clone());
        if self.sums.len() == MOST {
            let mut n = 0;
            self.sums.retain(|_| {
                n += 1;
                n % 2 == 0
            });
            self.width *= 2;
        }
    }

    pub fn go_back(&mut self, cycle: u64) {
        self.sums.truncate((cycle / self.width) as usize);
    }

    /// The cycles from `from` to `to` in at most about this many parts of the same length.
    /// The last ends at `now`, where the sums are `costs`, if it gets that far.
    pub fn parts(&self, from: u64, to: u64, most: u64, now: u64, costs: &Costs) -> Vec<Part> {
        let to = to.min(now);
        let points = to.saturating_sub(from) / self.width;
        // Powers of two, so that the parts stay where they are as more come.
        let length = self.width * points.div_ceil(most.max(1)).max(1).next_power_of_two();
        let zero = Costs::default();
        let sum_at = |cycle: u64| match (cycle / self.width) as usize {
            _ if cycle >= now => costs,
            0 => &zero,
            n => self.sums.get(n - 1).unwrap_or(costs),
        };
        let mut parts = Vec::new();
        let mut start = from / length * length;
        while start < to {
            let end = (start + length).min(now);
            parts.push(Part {
                start,
                end,
                costs: sum_at(end).since(sum_at(start)),
            });
            start += length;
        }
        parts
    }
}

#[derive(Debug, Clone)]
pub struct Part {
    pub start: u64,
    pub end: u64,
    pub costs: Costs,
}

// ------------------------------------------------------------------- groups

pub struct Group {
    pub name: &'static str,
    pub reasons: &'static [Reason],
    /// In dark mode and in light. The order of the colours is one in which neighbours can be
    /// told apart by those who do not see all colours.
    colour: (u32, u32),
}

/// In the order in which they are stacked. What is missing to 100% is sleep.
pub const GROUPS: &[Group] = &[
    Group {
        name: "Finished an instruction",
        reasons: &[Reason::Retired],
        colour: (0x55585e, 0xc9ccd1),
    },
    Group {
        name: "Data cache",
        reasons: &[
            Reason::LoadMiss,
            Reason::StoreMiss,
            Reason::DataCacheBusy,
            Reason::Atomic,
            Reason::Misaligned,
        ],
        colour: (0x338ced, 0x257de0),
    },
    Group {
        name: "Fetching instructions",
        reasons: &[Reason::InstructionMiss, Reason::Fetch],
        colour: (0xe76624, 0xf47230),
    },
    Group {
        name: "TLB misses",
        reasons: &[Reason::InstructionTlb, Reason::DataTlb],
        colour: (0x00a888, 0x00b894),
    },
    Group {
        name: "Wrong branch guesses",
        reasons: &[
            Reason::BranchWrong,
            Reason::BranchUnknown,
            Reason::JumpUnknown,
            Reason::ReturnWrong,
            Reason::IndirectWrong,
            Reason::Misplaced,
        ],
        colour: (0xd28e05, 0xf2a600),
    },
    Group {
        name: "Results not ready",
        reasons: &[
            Reason::UseLoad,
            Reason::UseMultiply,
            Reason::UseBits,
            Reason::UseFloat,
            Reason::UseOther,
            Reason::Serial,
            Reason::Divide,
            Reason::Float,
        ],
        colour: (0xe24d8b, 0xee7fac),
    },
    Group {
        name: "Devices",
        reasons: &[Reason::Device],
        colour: (0x0aac23, 0x008a17),
    },
    Group {
        name: "Traps and restarts",
        reasons: &[Reason::Trap, Reason::Refetch, Reason::System],
        colour: (0x9887ef, 0x6a4ce2),
    },
];

impl Group {
    fn colour(&self, ui: &Ui) -> Color32 {
        Palette::of(ui).pick(self.colour.0, self.colour.1)
    }
}

// --------------------------------------------------------------------- view

/// Bars across the graph.
const BARS: u64 = 110;
const LEGEND: f32 = 250.0;

#[cfg(test)]
mod tests;
