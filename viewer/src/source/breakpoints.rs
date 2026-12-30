//! Source breakpoints are shared by all harts. Resolve the selected lines
//! once, so a running core need only compare instruction addresses.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::ops::Range;
use std::path::{Path, PathBuf};

use eframe::egui::Ui;
use riscvalhalla::rtl::probe::{End, Stage};

use crate::program::{Program, Source};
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
}

// Save source positions across builds. Raw addresses belong to one program only.
#[derive(Default, serde::Serialize, serde::Deserialize)]
struct Saved {
    lines: BTreeMap<PathBuf, BTreeSet<usize>>,
    addresses: BTreeMap<PathBuf, BTreeSet<u64>>,
}

impl Saved {
    fn write(&self, path: &Path) -> std::io::Result<()> {
        let data = serde_json::to_vec_pretty(self)?;
        fs::create_dir_all(path.parent().unwrap())?;
        let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
        fs::write(&tmp, data)?;
        fs::rename(tmp, path)
    }
}

pub(super) fn line_ranges(program: &Program, path: &Path, line: usize) -> Vec<Range<u64>> {
    let mut ranges = Vec::new();
    for lines in &program.lines {
        lines.visit(|file, n, range| {
            if n == line && file == path {
                ranges.push(range);
            }
        });
    }
    ranges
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
    saved: Saved,
    storage: Option<PathBuf>,
    error: Option<String>,
    image: PathBuf,
    stops: Vec<Stop>,
    message: Option<String>,
}

impl Breakpoints {
    pub fn restore(&mut self, path: PathBuf) {
        match fs::read(&path).and_then(|data| Ok(serde_json::from_slice(&data)?)) {
            Ok(saved) => self.saved = saved,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => {
                // Don't overwrite settings we couldn't interpret.
                self.error = Some(format!(
                    "Cannot read {} ({e}). Breakpoints are temporary.",
                    path.display()
                ));
                return;
            }
        }
        self.storage = Some(path);
    }

    fn save(&mut self) {
        if let Some(path) = &self.storage {
            self.error = self
                .saved
                .write(path)
                .err()
                .map(|e| format!("Cannot save {} ({e})", path.display()));
        }
    }

    pub fn reload(&mut self, program: &Program, source: &Source) {
        self.message = None;
        let path = match source {
            Source::Elf(path) | Source::Linux { kernel: path, .. } => path,
        };
        self.image = path.canonicalize().unwrap_or_else(|_| path.clone());
        self.stops.clear();
        if let Some(addresses) = self.saved.addresses.get(&self.image) {
            for &pc in addresses {
                self.stops.push(Stop {
                    point: Point::Address(pc),
                    ranges: std::iter::once(pc..pc.saturating_add(1)).collect(),
                });
            }
        }
        // Scan once for all saved lines. Unmapped lines stay saved for other builds.
        if self.saved.lines.is_empty() {
            return;
        }
        let mut found = BTreeMap::new();
        for lines in &program.lines {
            lines.visit(|file, n, range| {
                if self
                    .saved
                    .lines
                    .get(file)
                    .is_some_and(|set| set.contains(&n))
                {
                    found
                        .entry((file.to_owned(), n))
                        .or_insert_with(Vec::new)
                        .push(range);
                }
            });
        }
        for ((file, n), ranges) in found {
            self.stops.push(Stop {
                point: Point::Line(file, n),
                ranges,
            });
        }
    }

    pub(super) fn has_file(&self, file: &Path) -> bool {
        self.stops
            .iter()
            .any(|s| matches!(&s.point, Point::Line(path, _) if path == file))
    }

    pub(super) fn marked(&self, file: &Path, line: usize) -> bool {
        self.stops
            .iter()
            .any(|s| matches!(&s.point, Point::Line(path,n) if *n == line && path == file))
    }

    pub(super) fn address(&self, pc: u64) -> bool {
        self.stops.iter().any(|s| s.point == Point::Address(pc))
    }

    fn remove(&mut self, i: usize) {
        match self.stops.remove(i).point {
            Point::Line(path, n) => {
                if let Some(set) = self.saved.lines.get_mut(&path) {
                    set.remove(&n);
                    if set.is_empty() {
                        self.saved.lines.remove(&path);
                    }
                }
            }
            Point::Address(pc) => {
                if let Some(set) = self.saved.addresses.get_mut(&self.image) {
                    set.remove(&pc);
                }
            }
        }
        self.resume();
    }

    pub(super) fn toggle(&mut self, point: Point, program: &Program) {
        self.resume();
        if let Some(i) = self.stops.iter().position(|s| s.point == point) {
            self.remove(i);
        } else {
            let mut ranges = Vec::new();
            match &point {
                Point::Line(path, n) => {
                    ranges = line_ranges(program, path, *n);
                    if ranges.is_empty() {
                        self.message = Some(format!("No instruction at {}", point.name()));
                        return;
                    }
                    self.saved.lines.entry(path.clone()).or_default().insert(*n);
                }
                Point::Address(pc) => {
                    ranges.push(*pc..pc.saturating_add(1));
                    self.saved
                        .addresses
                        .entry(self.image.clone())
                        .or_default()
                        .insert(*pc);
                }
            }
            self.stops.push(Stop { point, ranges });
        }
        self.save();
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

    pub(super) fn controls(&mut self, ui: &mut Ui) -> Option<(PathBuf, usize)> {
        let mut jump = None;
        if !self.stops.is_empty() {
            let n = self.stops.len();
            ui.menu_button(format!("Breakpoints ({n})"), |ui| {
                let mut remove = None;
                for (i, stop) in self.stops.iter().enumerate() {
                    ui.horizontal(|ui| {
                        if let Point::Line(file, line) = &stop.point {
                            if ui
                                .button(stop.point.name())
                                .on_hover_text(file.display().to_string())
                                .clicked()
                            {
                                jump = Some((file.clone(), *line));
                                ui.close();
                            }
                        } else {
                            ui.label(stop.point.name());
                        }
                        if ui.button("Remove").clicked() {
                            remove = Some(i);
                        }
                    });
                }
                if let Some(i) = remove {
                    self.remove(i);
                    self.save();
                    ui.close();
                }
                if ui.button("Clear all").clicked() {
                    for i in (0..self.stops.len()).rev() {
                        self.remove(i);
                    }
                    self.save();
                    ui.close();
                }
            });
        }
        if let Some(error) = &self.error {
            ui.colored_label(ui.visuals().error_fg_color, error);
        } else if let Some(message) = &self.message {
            ui.strong(message);
        } else {
            ui.weak("Click a line to toggle a breakpoint on all cores.");
        }
        jump
    }
}
