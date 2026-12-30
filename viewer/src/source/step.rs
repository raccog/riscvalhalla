//! Source steps stop *before* a new instruction executes, at the same
//! commit boundary as breakpoints. A stalled instruction counts just once.
use std::ops::Range;
use std::path::PathBuf;

use riscvalhalla::decode::{Instr, OPCODE_JAL, OPCODE_JALR};
use riscvalhalla::rtl::handover::ROM;
use riscvalhalla::rtl::probe::{End, Stage, Traced};

use super::{Location, current, stack};
use crate::sim::Sim;

pub(crate) enum Command {
    Into,
    Over,
    Out,
    Cursor(PathBuf, usize),
}

pub(crate) struct Step {
    pub hart: usize,
    command: Command,
    origin: Option<Location>,
    first: u64,
    began: u64,
    // Address to resume at and SP at the call, to distinguish recursive calls.
    resume: Option<(u64, Option<u64>)>,
    scope: Option<gimli::UnitOffset>,
    cursor: Vec<Range<u64>>,
    pub timed_out: bool,
}

fn call(t: &Traced, sp: u64) -> Option<(u64, Option<u64>)> {
    let op = Instr(t.insn);
    if matches!(op.opcode(), OPCODE_JAL | OPCODE_JALR) && matches!(op.rd(), 1 | 5) {
        let len = if t.fetched & 3 == 3 { 4 } else { 2 };
        Some((t.pc.wrapping_add(len), Some(sp)))
    } else {
        None
    }
}

impl Step {
    pub fn new(sim: &Sim, hart: usize, command: Command) -> Result<Self, String> {
        let now = current(sim.timeline(hart));
        let origin =
            now.and_then(|(t, _)| sim.program.lines.iter().find_map(|lines| lines.at(t.pc)));
        let mut resume = None;
        let mut scope = None;
        let mut cursor = Vec::new();
        match &command {
            Command::Cursor(path, line) => {
                cursor = super::breakpoints::line_ranges(&sim.program, path, *line);
                if cursor.is_empty() {
                    return Err(format!("No instruction at {}:{line}", super::name(path)));
                }
            }
            Command::Over | Command::Out => {
                let (t, stage) = now.ok_or("Waiting for an instruction")?;
                let stack = stack::frames(sim, hart, t.pc);
                let frame = &stack[0];
                if matches!(command, Command::Out) && !frame.inline {
                    let ra = frame
                        .return_to
                        .ok_or("No caller return address available")?;
                    resume = Some((ra, frame.cfa));
                } else {
                    scope = frame.die;
                    if stage == Some(Stage::Commit) {
                        resume = call(t, sim.probe(hart).x[2]);
                    }
                }
            }
            Command::Into => {}
        }
        Ok(Self {
            hart,
            command,
            origin,
            first: now.map_or(u64::MAX, |(t, _)| t.id),
            began: sim.cycles(),
            resume,
            scope,
            cursor,
            timed_out: false,
        })
    }

    pub fn stop(&mut self, sim: &Sim) -> bool {
        if self.cursor.is_empty() && sim.cycles() - self.began >= 1_000_000 {
            self.timed_out = true;
            return true;
        }
        let Some(t) = sim.timeline(self.hart).at(Stage::Commit) else {
            return false;
        };
        if t.end == Some(End::Dropped)
            || ROM.contains(&t.pc)
            || t.spans.last().is_none_or(|span| span.first != sim.cycles())
        {
            return false;
        }
        if !self.cursor.is_empty() {
            return self.cursor.iter().any(|range| range.contains(&t.pc));
        }
        let sp = sim.probe(self.hart).x[2];
        if let Some((ra, expected)) = self.resume {
            if t.pc != ra || expected.is_some_and(|saved| saved != sp) {
                return false;
            }
            self.resume = None;
            if matches!(self.command, Command::Out) && self.scope.is_none() {
                return true;
            }
        }
        if matches!(self.command, Command::Over | Command::Out) {
            self.resume = call(t, sp);
            // Use DWARF's nested functions to account for calls that were inlined.
            if let Some(scope) = self.scope
                && let Some(lines) = stack::lines_at(sim, t.pc)
                && let Ok(mut frames) = lines.context.find_frames(t.pc).skip_all_loads()
            {
                let mut inside = false;
                let mut nested = false;
                while let Ok(Some(frame)) = frames.next() {
                    if frame.dw_die_offset == Some(scope) {
                        inside = true;
                        break;
                    }
                    nested = true;
                }
                if matches!(self.command, Command::Out) && !inside {
                    return true;
                }
                if inside && (nested || matches!(self.command, Command::Out)) {
                    return false;
                }
            }
        }
        if t.id == self.first {
            return false;
        }
        let Some(origin) = &self.origin else {
            return true;
        };
        sim.program
            .lines
            .iter()
            .find_map(|lines| lines.at(t.pc))
            .is_some_and(|at| at.line != 0 && at != *origin)
    }
}
