//! The source of the instruction each core is on. The PC and instruction come from
//! the pipeline, the file and line from the program's debug information.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use addr2line::Context;
use eframe::egui::{Align, Color32, Frame, Label, Layout, Rect, ScrollArea, Sense, Ui, vec2};
use gimli::{Dwarf, EndianRcSlice, LittleEndian};
use riscvalhalla::Elf;
use riscvalhalla::rtl::handover::ROM;
use riscvalhalla::rtl::probe::{End, Stage, Timeline, Traced};

use crate::app::{Palette, instruction, mono};
use crate::sim::Sim;

mod breakpoints;
use breakpoints::{Breakpoints, Point};

/// One per ELF, including the symbol files for Linux. addr2line reads the line tables
/// of individual compilation units on demand.
pub(crate) struct Lines {
    context: Context<EndianRcSlice<LittleEndian>>,
    directory: PathBuf,
}

#[derive(PartialEq)]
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
            directory: path.parent()?.to_owned(),
        })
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
    files: HashMap<PathBuf, Result<Vec<String>, String>>,
    panes: Vec<Pane>,
    center: Option<usize>,
}

#[derive(Default)]
struct Pane {
    last: Option<Location>,
    offset: f32,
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

    pub fn show(
        &mut self,
        ui: &mut Ui,
        sim: &Sim,
        selected: &mut usize,
        writer: Option<(usize, Stage)>,
    ) {
        self.breaks.controls(ui);
        let count = sim.config.harts;
        self.panes.resize_with(count, Pane::default);
        ui.columns(count, |columns| {
            for (hart, ui) in columns.iter_mut().enumerate() {
                Frame::group(ui.style()).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    let stage = writer.filter(|(h, _)| *h == hart).map(|(_, stage)| stage);
                    ui.push_id(hart, |ui| self.pane(ui, sim, hart, selected, stage));
                });
            }
        });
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
        ui.horizontal(|ui| {
            ui.selectable_value(selected, hart, format!("Core {hart}"))
                .on_hover_text("Show this core's pipeline and registers");
            if let Some((_, stage)) = now {
                let label = match stage {
                    Some(stage) => ui.colored_label(palette.stage(stage), stage.name()),
                    None => ui.weak("Last finished"),
                };
                label.on_hover_text(if writer.is_some() {
                    "The instruction that wrote the selected value."
                } else {
                    "Follows commit, then write, then the oldest instruction still on its way."
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    center |= ui
                        .small_button("Center")
                        .on_hover_text("Return to the current instruction")
                        .clicked();
                });
            }
        });
        let Some((t, stage)) = now else {
            ui.weak("Waiting for the first instruction.");
            return;
        };
        let color = stage.map_or(ui.visuals().weak_text_color(), |s| palette.stage(s));
        let op = instruction(t.insn, t.fetched, t.pc);
        let mut place = format!("{:x}  {op}", t.pc);
        if let Some(symbol) = sim.program.symbols.at(t.pc) {
            place.push_str("  ");
            place.push_str(&symbol);
        }
        ui.add(Label::new(mono(&place)).truncate())
            .on_hover_text(mono(place));

        let pane = &mut self.panes[hart];
        let location = sim.program.lines.iter().find_map(|lines| lines.at(t.pc));
        if let Some(at) = location {
            let file = self
                .files
                .entry(at.file.clone())
                .or_insert_with(|| read(&at.file));
            let name = at.file.file_name().unwrap_or_default().to_string_lossy();
            let title = format!("{name}:{}", at.line);
            let error = match file {
                Ok(lines) if at.line <= lines.len() => {
                    ui.add(Label::new(mono(title).strong()).truncate())
                        .on_hover_text(at.file.display().to_string());
                    ui.separator();
                    if let Some(point) = pane.source(ui, lines, at, color, center, &self.breaks) {
                        self.breaks.toggle(point, &sim.program);
                    }
                    return;
                }
                Ok(_) => "Line outside file",
                Err(message) => message.as_str(),
            };
            ui.add(Label::new(format!("{title}  ·  {error}")).truncate())
                .on_hover_text(at.file.display().to_string());
        } else {
            let why = if sim.program.lines.is_empty() {
                "No line information. Build with debug info (-g)."
            } else {
                "No source line for this address."
            };
            ui.add(Label::new(format!("Recent instructions  ·  {why}")).truncate())
                .on_hover_text(why);
        }
        ui.separator();
        pane.last = None;
        if let Some(point) = assembly(ui, timeline, t, color, center, &self.breaks) {
            self.breaks.toggle(point, &sim.program);
        }
    }
}

const ROW: f32 = 20.0;

impl Pane {
    fn source(
        &mut self,
        ui: &mut Ui,
        lines: &[String],
        at: Location,
        color: Color32,
        center: bool,
        breaks: &Breakpoints,
    ) -> Option<Point> {
        ui.spacing_mut().item_spacing.y = 0.0;
        let mut scroll = ScrollArea::both().id_salt("source").auto_shrink(false);
        let y = (at.line - 1) as f32 * ROW;
        let height = ui.available_height();
        let changed_file = self.last.as_ref().is_none_or(|last| last.file != at.file);
        // Keep neighbouring lines still while stepping, and allow browsing while paused.
        let outside = y < self.offset + ROW || y + 2.0 * ROW > self.offset + height;
        if center || changed_file || (self.last.as_ref() != Some(&at) && outside) {
            let top = (y + (ROW - height) / 2.0).max(0.0);
            scroll = scroll.scroll_offset(vec2(0.0, top));
        }
        let mut clicked = None;
        let shown = scroll.show_rows(ui, ROW, lines.len(), |ui, rows| {
            for i in rows {
                if row(
                    ui,
                    i + 1 == at.line,
                    color,
                    format!("{:>4}", i + 1),
                    &lines[i],
                    breaks.marked(&at.file, i + 1),
                ) {
                    clicked = Some(Point::Line(at.file.clone(), i + 1));
                }
            }
        });
        self.offset = shown.state.clamped_offset().y;
        self.last = Some(at);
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
            ) {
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
) -> bool {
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
        let code = mono(text);
        ui.add(
            Label::new(if active { code.strong() } else { code })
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
    response
        .on_hover_text(if marked {
            "Remove breakpoint"
        } else {
            "Break here on any core"
        })
        .clicked()
}
