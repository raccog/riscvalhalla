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
mod variables;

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

impl Pane {
    fn open(&mut self, path: PathBuf, line: Option<usize>) {
        if !self.tabs.contains(&path) {
            self.tabs.push(path.clone());
        }
        self.found = None;
        self.no_match = false;
        self.active = Some(path);
        self.jump = line;
        self.reveal = true;
    }

    fn follow(&mut self) {
        self.active = None;
        self.jump = None;
        self.last = None;
        self.reveal = true;
    }

    // Add just enough parent directories to distinguish e.g. two lib.rs tabs.
    fn title(&self, path: &Path) -> String {
        for parent in path.ancestors().skip(1) {
            let suffix = path.strip_prefix(parent).unwrap();
            if !self.tabs.iter().any(|p| p != path && p.ends_with(suffix)) {
                return suffix.display().to_string();
            }
        }
        path.display().to_string()
    }

    fn tabs(&mut self, ui: &mut Ui) -> bool {
        let mut changed = false;
        let mut close = None;
        ScrollArea::horizontal().id_salt("tabs").show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 3.0;
                let live = ui
                    .selectable_label(self.active.is_none(), "Live")
                    .on_hover_text("Follow this core's current instruction");
                if live.clicked() {
                    self.follow();
                    changed = true;
                }
                if self.reveal && self.active.is_none() {
                    live.scroll_to_me(None);
                }
                for (i, path) in self.tabs.iter().enumerate() {
                    ui.separator();
                    let active = self.active.as_ref() == Some(path);
                    let label = self.title(path);
                    let tab = ui
                        .selectable_label(active, label)
                        .on_hover_text(path.display().to_string());
                    if active && self.reveal {
                        tab.scroll_to_me(None);
                    }
                    if tab.clicked() {
                        self.found = None;
                        self.no_match = false;
                        self.active = Some(path.clone());
                        self.jump = None;
                        changed = true;
                    }
                    if ui.small_button("×").on_hover_text("Close tab").clicked()
                        || tab.middle_clicked()
                    {
                        close = Some(i);
                    }
                }
            });
        });
        self.reveal = false;
        if let Some(i) = close {
            let path = self.tabs.remove(i);
            if self.active.as_ref() == Some(&path) {
                if self.tabs.is_empty() {
                    self.follow();
                } else {
                    self.open(self.tabs[i.min(self.tabs.len() - 1)].clone(), None);
                }
            }
            changed = true;
        }
        changed
    }

    fn search(&mut self, ui: &mut Ui, lines: &[String]) {
        use eframe::egui::{Key, TextEdit};
        ui.horizontal(|ui| {
            let edit = ui.add(
                TextEdit::singleline(&mut self.find)
                    .hint_text("Find text or :line")
                    .desired_width((ui.available_width() - 165.0).clamp(70.0, 220.0)),
            );
            if edit.changed() {
                self.found = None;
                self.no_match = false;
            }
            let enter = edit.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            if enter {
                edit.request_focus();
            }
            let prev = ui.small_button("Prev").clicked();
            let next = ui.small_button("Next").clicked();
            if (prev || next || enter) && !self.find.is_empty() {
                self.found = if let Some(n) = self.find.strip_prefix(':') {
                    n.parse()
                        .ok()
                        .filter(|line| (1..=lines.len()).contains(line))
                } else {
                    let end = lines.len();
                    let matches = |&i: &usize| lines[i].contains(&self.find);
                    if prev {
                        let start = self.found.unwrap_or(1) - 1;
                        (0..start).rev().chain((start..end).rev()).find(matches)
                    } else {
                        let start = self.found.unwrap_or(0);
                        (start..end).chain(0..start).find(matches)
                    }
                    .map(|i| i + 1)
                };
                self.no_match = self.found.is_none();
                self.jump = self.found;
            }
            if self.no_match {
                ui.weak("No match");
            } else if let Some(n) = self.found {
                ui.weak(format!("Line {n} / {}", lines.len()));
            } else {
                ui.weak(format!("{} lines", lines.len()));
            }
        });
    }

    fn source(
        &mut self,
        ui: &mut Ui,
        lines: &[String],
        at: Location,
        color: Color32,
        center: bool,
        breaks: &Breakpoints,
    ) -> Option<Point> {
        let live = self.active.is_none();
        if !live {
            self.search(ui, lines);
        }
        ui.spacing_mut().item_spacing.y = 0.0;
        let mut scroll = ScrollArea::both()
            .id_salt(("source", &at.file, live))
            .auto_shrink(false);
        let target = self.jump.take();
        let y = target.unwrap_or(at.line).saturating_sub(1) as f32 * ROW;
        let height = ui.available_height();
        let changed_file = self.last.as_ref().is_none_or(|last| last.file != at.file);
        // Keep neighbouring lines still while stepping, and allow browsing while paused.
        let outside = y < self.offset + ROW || y + 2.0 * ROW > self.offset + height;
        if target.is_some()
            || (live && (center || changed_file || (self.last.as_ref() != Some(&at) && outside)))
        {
            let top = (y + (ROW - height) / 2.0).max(0.0);
            scroll = scroll.scroll_offset(vec2(0.0, top));
        }
        let mut clicked = None;
        let shown = scroll.show_rows(ui, ROW, lines.len(), |ui, rows| {
            for i in rows {
                let found = !live && self.found == Some(i + 1);
                let response = row(
                    ui,
                    i + 1 == at.line || found,
                    if found {
                        Palette::of(ui).pick(0xffcb69, 0xb96b00)
                    } else {
                        color
                    },
                    format!("{:>4}", i + 1),
                    &lines[i],
                    breaks.marked(&at.file, i + 1),
                );
                response
                    .clone()
                    .on_hover_text("Right-click to run to this line.");
                response.context_menu(|ui| {
                    if ui.button("Run to cursor").clicked() {
                        self.cursor = Some((at.file.clone(), i + 1));
                        ui.close();
                    }
                });
                if response.clicked() {
                    clicked = Some(Point::Line(at.file.clone(), i + 1));
                }
            }
        });
        if live {
            self.offset = shown.state.clamped_offset().y;
            self.last = Some(at);
        }
        clicked
    }
}

/// The instructions seen by this core, including any younger ones still in flight.
/// In particular this works for compressed instructions and for code only in RAM.
fn assembly(
    ui: &mut Ui,
    timeline: &Timeline,
    now: &Traced,
    color: Color32,
    center: bool,
    breaks: &Breakpoints,
) -> Option<Point> {
    let shown: Vec<_> = timeline
        .traced()
        .iter()
        .filter(|t| t.end != Some(End::Dropped) && !ROM.contains(&t.pc))
        .collect();
    ui.spacing_mut().item_spacing.y = 0.0;
    let mut scroll = ScrollArea::both()
        .id_salt("instructions")
        .stick_to_bottom(true)
        .auto_shrink(false);
    if center {
        scroll = scroll.scroll_offset(vec2(
            0.0,
            (shown.len() as f32 * ROW - ui.available_height()).max(0.0),
        ));
    }
    let mut clicked = None;
    scroll.show_rows(ui, ROW, shown.len(), |ui, rows| {
        for t in &shown[rows] {
            let op = instruction(t.insn, t.fetched, t.pc);
            if row(
                ui,
                t.id == now.id,
                color,
                format!("{:x}", t.pc),
                &op,
                breaks.address(t.pc),
            )
            .clicked()
            {
                clicked = Some(Point::Address(t.pc));
            }
        }
    });
    clicked
}

fn row(
    ui: &mut Ui,
    active: bool,
    color: Color32,
    number: String,
    text: &str,
    marked: bool,
) -> eframe::egui::Response {
    if active {
        let y = ui.next_widget_position().y;
        let rect = Rect::from_x_y_ranges(ui.clip_rect().x_range(), y..=y + ROW);
        ui.painter()
            .rect_filled(rect, 0.0, color.gamma_multiply(0.22));
        ui.painter()
            .rect_filled(Rect::from_min_size(rect.min, vec2(3.0, ROW)), 0.0, color);
    }
    let line = ui.horizontal(|ui| {
        ui.set_height(ROW);
        ui.add_space(18.0);
        let number = mono(number);
        let number = if active {
            number.color(color)
        } else {
            number.weak()
        };
        ui.add(Label::new(number).selectable(false));
        ui.add(
            Label::new(highlight::code(ui, text, active))
                .selectable(false)
                .extend(),
        );
    });
    let dot = line.response.rect.left_center() + vec2(11.0, 0.0);
    let response = line
        .response
        .interact(Sense::click())
        .on_hover_cursor(eframe::egui::CursorIcon::PointingHand);
    let red = Palette::of(ui).pick(0xff6868, 0xc32635);
    if marked {
        ui.painter().circle_filled(dot, 4.5, red);
    } else if response.hovered() {
        ui.painter().circle_stroke(dot, 4.5, (1.5, red));
    }
    response.on_hover_text(if marked {
        "Remove breakpoint"
    } else {
        "Break here on any core"
    })
}
