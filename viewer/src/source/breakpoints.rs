//! Source breakpoints are shared by all harts. Resolve the selected lines
//! once, so a running core need only compare instruction addresses.

use std::ops::Range;
use std::path::{Path, PathBuf};

use eframe::egui::Ui;
use riscvalhalla::rtl::probe::{End, Stage};

use crate::program::Program;
use crate::sim::Sim;

#[derive(PartialEq)]
pub(super) enum Point {
    Line(PathBuf, usize),
    Address(u64),
}

impl Point {
    fn name(&self) -> String {
        match self {
            Self::Line(path, n) => format!(
                "{}:{n}",
                path.file_name().unwrap_or_default().to_string_lossy()
            ),
            Self::Address(pc) => format!("{pc:x}"),
        }
    }

    fn ranges(&self, program: &Program) -> Vec<Range<u64>> {
        let (path, n) = match self {
            Self::Line(path, n) => (path, n),
            Self::Address(pc) => return std::iter::once(*pc..pc.saturating_add(1)).collect(),
        };
        let mut ranges = Vec::new();
        for lines in &program.lines {
            let Ok(rows) = lines.context.find_location_range(0, u64::MAX) else {
                continue;
            };
            for (pc, size, loc) in rows {
                if size != 0
                    && loc.line == Some(*n as u32)
                    && loc
                        .file
                        .is_some_and(|file| lines.directory.join(file) == *path)
                {
                    ranges.push(pc..pc.saturating_add(size));
                }
            }
        }
        ranges.sort_unstable_by_key(|r| r.start);
        ranges.dedup();
        ranges
    }
}

struct Stop {
    point: Point,
    ranges: Vec<Range<u64>>,
}

impl Stop {
    fn contains(&self, pc: u64) -> bool {
        self.ranges.iter().any(|range| range.contains(&pc))
    }
}

#[derive(Default)]
pub(crate) struct Breakpoints {
    stops: Vec<Stop>,
    message: Option<String>,
}

impl Breakpoints {
    pub fn reload(&mut self, program: &Program) {
        self.message = None;
        self.stops.retain_mut(|stop| {
            stop.ranges = stop.point.ranges(program);
            !stop.ranges.is_empty()
        });
    }

    pub(super) fn marked(&self, file: &Path, line: usize) -> bool {
        self.stops
            .iter()
            .any(|s| matches!(&s.point, Point::Line(path,n) if *n == line && path == file))
    }

    pub(super) fn address(&self, pc: u64) -> bool {
        self.stops.iter().any(|s| s.point == Point::Address(pc))
    }

    pub(super) fn toggle(&mut self, point: Point, program: &Program) {
        self.message = None;
        if let Some(i) = self.stops.iter().position(|s| s.point == point) {
            self.stops.remove(i);
            return;
        }
        let ranges = point.ranges(program);
        if ranges.is_empty() {
            self.message = Some(format!("No instruction at {}", point.name()));
        } else {
            self.stops.push(Stop { point, ranges });
        }
    }

    pub fn resume(&mut self) {
        self.message = None;
    }

    pub fn hit(&mut self, sim: &Sim) -> Option<usize> {
        if self.stops.is_empty() {
            return None;
        }
        for hart in 0..sim.config.harts {
            let timeline = sim.timeline(hart);
            let Some(t) = timeline.at(Stage::Commit) else {
                continue;
            };
            // A stall keeps the same instruction in Commit for several cycles.
            if t.end == Some(End::Dropped) || t.spans.last().is_none_or(|s| s.first != sim.cycles())
            {
                continue;
            }
            let Some(stop) = self.stops.iter().find(|s| s.contains(t.pc)) else {
                continue;
            };
            // A source statement may occupy several consecutive instructions.
            // A jump back to the same line is a new visit.
            if let Some(prev) = timeline
                .traced()
                .iter()
                .rev()
                .find(|p| p.end == Some(End::Retired))
                && prev
                    .pc
                    .wrapping_add(if prev.fetched & 3 == 3 { 4 } else { 2 })
                    == t.pc
                && stop.contains(prev.pc)
            {
                continue;
            }
            self.message = Some(format!("Breakpoint · Core {hart} · {}", stop.point.name()));
            return Some(hart);
        }
        None
    }

    pub(super) fn controls(&mut self, ui: &mut Ui) {
        ui.horizontal_wrapped(|ui| {
            if let Some(message) = &self.message {
                ui.strong(message);
            } else {
                ui.weak("Click a line to toggle a breakpoint on all cores.");
            }
            if !self.stops.is_empty() {
                ui.separator();
                let n = self.stops.len();
                ui.menu_button(format!("Breakpoints ({n})"), |ui| {
                    let mut remove = None;
                    for (i, stop) in self.stops.iter().enumerate() {
                        if ui.button(format!("Remove {}", stop.point.name())).clicked() {
                            remove = Some(i);
                        }
                    }
                    if let Some(i) = remove {
                        self.stops.remove(i);
                        self.resume();
                        ui.close();
                    }
                    if ui.button("Clear all").clicked() {
                        *self = Self::default();
                        ui.close();
                    }
                });
            }
        });
    }
}
