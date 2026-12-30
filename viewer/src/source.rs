//! The source of the instruction each core is on. The PC and instruction come from
//! the pipeline, the file and line from the program's debug information.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use addr2line::Context;
use eframe::egui::{
    Align, Color32, Frame, Label, Layout, Panel, Rect, ScrollArea, Sense, Ui, vec2,
};
use gimli::{Dwarf, EndianRcSlice, LittleEndian};
use riscvalhalla::Elf;
use riscvalhalla::rtl::handover::ROM;
use riscvalhalla::rtl::probe::{End, Stage, Timeline, Traced};

use crate::app::{Palette, instruction, mono};
use crate::program::{Program, Source};
use crate::sim::Sim;

mod breakpoints;
mod debugger;
mod explorer;
mod highlight;
mod stack;
mod step;
mod tabs;
mod variables;
use tabs::*;

use breakpoints::{Breakpoints, Point};
use explorer::Explorer;
pub(crate) use step::{Command, Step};

/// One per ELF, including the symbol files for Linux. addr2line reads the line tables
/// of individual compilation units on demand.
pub(crate) struct Lines {
    context: Context<DebugReader>,
    unwind: stack::Unwind,
    directory: PathBuf,
}

type DebugReader = EndianRcSlice<LittleEndian>;

#[derive(Clone, PartialEq)]
struct Location {
    file: PathBuf,
    line: usize,
}

impl Lines {
    pub fn of(elf: &Elf, path: &Path) -> Option<Self> {
        elf.section(".debug_line")?;
        let dwarf = Dwarf::load(|id| {
            let bytes = elf.section(id.name()).map_or(&[][..], |s| &s.data);
            Ok::<_, gimli::Error>(EndianRcSlice::new(bytes.into(), LittleEndian))
        })
        .ok()?;
        Some(Self {
            context: Context::from_dwarf(dwarf).ok()?,
            unwind: stack::Unwind::new(elf),
            directory: std::path::absolute(path).ok()?.parent()?.to_owned(),
        })
    }

    fn visit(&self, mut visit: impl FnMut(&Path, usize, std::ops::Range<u64>)) {
        let Ok(rows) = self.context.find_location_range(0, u64::MAX) else {
            return;
        };
        for (pc, size, loc) in rows {
            if let (Some(file), Some(line)) = (loc.file, loc.line)
                && size > 0
                && line > 0
            {
                let path = Path::new(file);
                let full;
                let path = if path.is_absolute() {
                    path
                } else {
                    full = self.directory.join(path);
                    &full
                };
                visit(path, line as usize, pc..pc.saturating_add(size));
            }
        }
    }

    fn at(&self, pc: u64) -> Option<Location> {
        let location = self.context.find_location(pc).ok()??;
        Some(Location {
            file: self.directory.join(location.file?),
            line: location.line? as usize,
        })
    }
}

/// Commit agrees with Run to. Write may still have the instruction that just finished.
/// When the pipeline fills, show the oldest instruction still on its way. In a gap,
/// keep the last finished instruction, never one that was thrown away.
fn current(timeline: &Timeline) -> Option<(&Traced, Option<Stage>)> {
    use Stage::*;
    for stage in [Commit, Write, Memory, Execute, Decode] {
        if let Some(t) = timeline.at(stage)
            && t.end != Some(End::Dropped)
            && !ROM.contains(&t.pc)
        {
            return Some((t, Some(stage)));
        }
    }
    timeline
        .traced()
        .iter()
        .rev()
        .find(|t| matches!(t.end, Some(End::Retired | End::Trapped)) && !ROM.contains(&t.pc))
        .map(|t| (t, None))
}

#[derive(Default)]
pub(crate) struct SourceView {
    pub breaks: Breakpoints,
    pub expanded: bool,
    pub hide_debugger: bool,
    debugger: debugger::Debugger,
    hidden: bool,
    single: bool,
    explorer: Option<Explorer>,
    files: HashMap<PathBuf, Result<Vec<String>, String>>,
    panes: Vec<Pane>,
    center: Option<usize>,
}

#[derive(Default)]
struct Pane {
    tabs: Vec<PathBuf>,
    // None is the live, PC-following tab.
    active: Option<PathBuf>,
    jump: Option<usize>,
    cursor: Option<(PathBuf, usize)>,
    reveal: bool,
    find: String,
    found: Option<usize>,
    no_match: bool,
    last: Option<Location>,
    offset: f32,
}

fn name(path: &Path) -> String {
    path.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

fn read(path: &Path) -> Result<Vec<String>, String> {
    // The name comes from the ELF. Don't wait on a pipe or read a device.
    if !path.is_file() {
        return Err("File not found".into());
    }
    let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    Ok(text
        .lines()
        .map(|line| line.replace('\t', "    "))
        .collect())
}

impl SourceView {
    /// Show the result even if the user scrolled away from the same line.
    pub fn center(&mut self, hart: usize) {
        self.center = Some(hart);
    }

    pub fn reload(&mut self, program: &Program, source: &Source) {
        self.breaks.reload(program, source);
        if self.panes.is_empty() {
            self.hide_debugger = program.lines.is_empty();
        }
        self.debugger = debugger::Debugger::default();
        self.files.clear();
        self.explorer = None;
        self.center = None;
        for pane in &mut self.panes {
            pane.last = None;
            pane.found = None;
            pane.no_match = false;
        }
    }

    pub fn close_tabs(&mut self) {
        self.panes.clear();
    }

    pub fn show(
        &mut self,
        ui: &mut Ui,
        sim: &Sim,
        selected: &mut usize,
        writer: Option<(usize, Stage)>,
        running: bool,
    ) -> Option<Command> {
        let mut command = None;
        let count = sim.config.harts;
        self.panes.resize_with(count, Pane::default);
        ui.horizontal_wrapped(|ui| {
            ui.add_enabled_ui(!running && sim.ended.is_none(), |ui| {
                ui.horizontal(|ui| {
                    for (label, action, hint) in [
                        (
                            "Step into",
                            Command::Into,
                            "Next source line, entering calls (F11)",
                        ),
                        (
                            "Step over",
                            Command::Over,
                            "Next source line in this frame (F10)",
                        ),
                        ("Step out", Command::Out, "Return to the caller (Shift+F11)"),
                    ] {
                        if ui.button(label).on_hover_text(hint).clicked() {
                            command = Some(action);
                        }
                    }
                });
            });
            ui.separator();
            if ui
                .selectable_label(!self.hide_debugger, "Debugger")
                .clicked()
            {
                self.hide_debugger = !self.hide_debugger;
            }
            if ui.selectable_label(!self.hidden, "Explorer").clicked() {
                self.hidden = !self.hidden;
            }
            if ui
                .button(if self.expanded {
                    "Restore layout"
                } else {
                    "Expand source"
                })
                .clicked()
            {
                self.expanded = !self.expanded;
            }
            if count > 1 {
                ui.toggle_value(&mut self.single, "Selected core only");
            }
            ui.separator();
            if let Some((path, line)) = self.breaks.controls(ui) {
                self.panes[*selected].open(path, Some(line));
            }
        });
        if !self.hide_debugger {
            Panel::right("source debugger")
                .default_size(305.0)
                .size_range(210.0..=520.0)
                .show(ui, |ui| {
                    if let Some(at) = self.debugger.show(ui, sim, *selected, running) {
                        let pane = &mut self.panes[*selected];
                        pane.open(at.file, Some(at.line));
                        pane.found = Some(at.line);
                    }
                });
        }
        if !self.hidden {
            Panel::left("source explorer")
                .default_size(215.0)
                .size_range(145.0..=420.0)
                .show(ui, |ui| {
                    let explorer = self
                        .explorer
                        .get_or_insert_with(|| Explorer::new(&sim.program));
                    let pane = &mut self.panes[*selected];
                    let active = pane
                        .active
                        .as_deref()
                        .or_else(|| pane.last.as_ref().map(|l| l.file.as_path()));
                    if let Some(path) = explorer.show(ui, active, &self.breaks) {
                        pane.open(path, None);
                    }
                });
        }
        let visible = if self.single {
            *selected..*selected + 1
        } else {
            0..count
        };
        ui.columns(visible.len(), |columns| {
            for (hart, ui) in visible.zip(columns) {
                Frame::group(ui.style()).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    let stage = writer.filter(|(h, _)| *h == hart).map(|(_, stage)| stage);
                    ui.push_id(hart, |ui| self.pane(ui, sim, hart, selected, stage));
                    if let Some((path, line)) = self.panes[hart].cursor.take() {
                        *selected = hart;
                        command = Some(Command::Cursor(path, line));
                    }
                });
            }
        });
        command
    }

    fn pane(
        &mut self,
        ui: &mut Ui,
        sim: &Sim,
        hart: usize,
        selected: &mut usize,
        writer: Option<Stage>,
    ) {
        let timeline = sim.timeline(hart);
        // A register change is visible in Write even if the next instruction
        // is already in Commit.
        let now = writer
            .and_then(|stage| timeline.at(stage).map(|t| (t, Some(stage))))
            .or_else(|| current(timeline));
        let palette = Palette::of(ui);
        let mut center = self.center == Some(hart);
        if center {
            self.center = None;
        }
        let pane = &mut self.panes[hart];
        let mut color = ui.visuals().weak_text_color();
        let mut location = None;
        ui.horizontal(|ui| {
            ui.selectable_value(selected, hart, format!("Core {hart}"))
                .on_hover_text("Show this core's pipeline and registers and open files here");
            if let Some((t, stage)) = now {
                let label = match stage {
                    Some(stage) => {
                        color = palette.stage(stage);
                        ui.colored_label(color, stage.name())
                    }
                    None => ui.weak("Last finished"),
                };
                label.on_hover_text(if writer.is_some() {
                    "The instruction that wrote the selected value."
                } else {
                    "Follows commit, then write, then the oldest instruction still on its way."
                });
                location = sim.program.lines.iter().find_map(|lines| lines.at(t.pc));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    center |= ui
                        .small_button("Center")
                        .on_hover_text("Return to the current instruction")
                        .clicked();
                    if let Some(at) = &location {
                        let title = format!("{}:{}", name(&at.file), at.line);
                        if ui
                            .add(
                                Label::new(mono(title).strong())
                                    .truncate()
                                    .sense(Sense::click()),
                            )
                            .on_hover_text(format!("Open {} in a tab", at.file.display()))
                            .clicked()
                        {
                            pane.open(at.file.clone(), Some(at.line));
                            *selected = hart;
                        }
                    }
                });
            }
        });
        if let Some((t, _)) = now {
            let op = instruction(t.insn, t.fetched, t.pc);
            let mut place = format!("{:x}  {op}", t.pc);
            if let Some(symbol) = sim.program.symbols.at(t.pc) {
                place.push_str("  ");
                place.push_str(&symbol);
            }
            ui.add(Label::new(mono(&place)).truncate())
                .on_hover_text(mono(place));
        } else {
            ui.weak("Waiting for the first instruction.");
        }
        if center {
            pane.follow();
        }
        if pane.tabs(ui) {
            *selected = hart;
        }
        ui.separator();
        if let Some(path) = pane
            .active
            .clone()
            .or_else(|| location.as_ref().map(|l| l.file.clone()))
        {
            let file = self
                .files
                .entry(path.clone())
                .or_insert_with(|| read(&path));
            let line = location
                .as_ref()
                .filter(|at| at.file == path)
                .map_or(0, |at| at.line);
            let error = match file {
                Ok(lines) if pane.active.is_some() || (1..=lines.len()).contains(&line) => {
                    let at = Location { file: path, line };
                    if let Some(point) = pane.source(ui, lines, at, color, center, &self.breaks) {
                        self.breaks.toggle(point, &sim.program);
                    }
                    return;
                }
                Ok(_) => "Line outside file",
                Err(message) => message.as_str(),
            };
            ui.add(Label::new(format!("{}  ·  {error}", path.display())).truncate())
                .on_hover_text(path.display().to_string());
            if pane.active.is_some() {
                return;
            }
        } else if now.is_some() {
            let why = if sim.program.lines.is_empty() {
                "No line information. Build with debug info (-g)."
            } else {
                "No source line for this address."
            };
            ui.add(Label::new(format!("Recent instructions  ·  {why}")).truncate())
                .on_hover_text(why);
        }
        pane.last = None;
        if let Some((t, _)) = now
            && let Some(point) = assembly(ui, timeline, t, color, center, &self.breaks)
        {
            self.breaks.toggle(point, &sim.program);
        }
    }
}

const ROW: f32 = 20.0;
