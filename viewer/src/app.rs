//! The window.

use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use eframe::egui::{
    self, Align2, Button, CentralPanel, Color32, CornerRadius, FontId, Grid, Key, Label, Panel,
    Pos2, Rect, RichText, ScrollArea, Sense, Stroke, TextEdit, Ui, Vec2, vec2,
};
use riscvalhalla::regs::REG_NAMES;
use riscvalhalla::rtl::handover::ROM;
use riscvalhalla::rtl::probe::{End, Probe, Stage};

use crate::costs;
use crate::csrs::Csrs;
use crate::disasm::{FLOAT_NAMES, csr_name, disassemble};
use crate::lines::{Go, LineView};
use crate::memory::{self, Selected, View};
use crate::program::{Place, Program, Skip, Source};
use crate::ram::{Format, Memory};
use crate::sim::{Back, Config, Ended, Goal, Search, Sim, Watch};
use crate::source::{Command, SourceView, Step};
use crate::traps::Traps;
use crate::words::{self, Status};

mod controls;
mod execution;
mod pipeline;
mod registers;
mod trace;
mod watch;

use execution::Execution;
use pipeline::diagram;
pub(crate) use pipeline::instruction;
pub(crate) use watch::{Action, watch_menu};

/// How long to simulate before the window is drawn again.
const FRAME: Duration = Duration::from_millis(12);

/// The same on the way back, which is nearly always shorter than this. So what is shown is
/// where it leads to, and not what is on the way.
const FRAME_BACK: Duration = Duration::from_millis(150);

/// And in the simulator on the way to where to begin.
const FRAME_SKIP: Duration = Duration::from_millis(30);

/// Cycles per second to run at, or as many as there can be.
const SPEEDS: [(Option<u32>, &str); 4] = [
    (Some(2), "2 cycles/s"),
    (Some(10), "10 cycles/s"),
    (Some(60), "60 cycles/s"),
    (None, "Full speed"),
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Integer,
    Float,
    Csrs,
}

pub struct App {
    config: Config,
    /// What runs, and where to begin if not at its first instruction.
    source: Option<Source>,
    place: Option<Place>,
    pub sim: Option<Sim>,
    error: Option<String>,
    execution: Execution,
    trace: Option<trace::Pane>,
    report: Option<watch::Report>,
    speed: Option<u32>,
    /// Of a slow run, the time not yet simulated.
    owed: f32,
    hart: usize,
    count: u64,
    tab: Tab,
    view: View,
    os: crate::os::Pane,
    code: SourceView,
    selected: Selected,
    pub memory: Memory,
    pub traps: Traps,
    csrs: Csrs,
    pub line: LineView,
    input: String,
    /// The address or function to run to, as it was typed, and what is wrong with it.
    target: String,
    target_error: Option<String>,
}

/// The colours that carry a meaning, for a light or dark window.
pub(crate) struct Palette {
    dark: bool,
}

impl Palette {
    pub(crate) fn of(ui: &Ui) -> Self {
        Self {
            dark: ui.visuals().dark_mode,
        }
    }

    pub(crate) fn pick(&self, dark: u32, light: u32) -> Color32 {
        let [_, r, g, b] = if self.dark { dark } else { light }.to_be_bytes();
        Color32::from_rgb(r, g, b)
    }

    pub(crate) fn status(&self, status: Status) -> Color32 {
        match status {
            Status::Moves => self.pick(0x5fc98b, 0x1c7c45),
            Status::Waits => self.pick(0xf0b14a, 0x9a5b00),
            Status::Empty => self.pick(0x8a8f98, 0x6b7078),
            Status::Dropped => self.pick(0xf0807a, 0xb3322b),
            Status::Traps => self.pick(0xc79bf2, 0x7a3fb5),
        }
    }

    pub(crate) fn stage(&self, stage: Stage) -> Color32 {
        match stage {
            Stage::Decode => self.pick(0x4f86c6, 0x3b74b8),
            Stage::Execute => self.pick(0x3f9c8f, 0x23877a),
            Stage::Memory => self.pick(0xb07a35, 0xa56a1c),
            Stage::Commit => self.pick(0x9468b8, 0x8253a8),
            Stage::Write => self.pick(0x57915a, 0x3f8043),
        }
    }

    pub(crate) fn changed(&self) -> Color32 {
        self.pick(0x5a4a12, 0xffe79a)
    }
}

pub(crate) fn mono(text: impl Into<String>) -> RichText {
    RichText::new(text).monospace()
}

/// A line of monospace text that ends in "…" where there is no more room.
fn line(ui: &mut Ui, text: RichText) -> egui::Response {
    ui.add(Label::new(text).truncate())
}

impl App {
    pub fn new(config: Config, source: Option<Source>, place: Option<Place>) -> Self {
        let mut app = Self {
            config,
            source: None,
            place: None,
            sim: None,
            execution: Execution::Idle,
            error: None,
            trace: None,
            report: None,
            speed: None,
            owed: 0.0,
            hart: 0,
            count: 1,
            tab: Tab::Integer,
            view: View::Cycles,
            os: crate::os::Pane::default(),
            code: SourceView::default(),
            selected: [None; 2],
            memory: Memory::default(),
            traps: Traps::default(),
            csrs: Csrs::default(),
            line: LineView::default(),
            input: String::new(),
            target: String::new(),
            target_error: None,
        };
        if let Some(source) = source {
            app.open(source, place);
        }
        app
    }

    /// Set up persistent breakpoints before opening the first program.
    pub fn breakpoint_file(&mut self, path: PathBuf) {
        self.code.breaks.restore(path);
    }

    /// Loads a program and begins at its first instruction, or at a place that is some way
    /// on.
    pub fn open(&mut self, source: Source, place: Option<Place>) {
        self.execution = Execution::Idle;

        self.trace = None;
        self.report = None;
        self.target_error = None;
        self.error = None;
        // Whatever it was, it may be right after a restart.
        if self.source.as_ref() != Some(&source) {
            self.code.close_tabs();
            self.line = LineView::default();
        }
        self.source = Some(source.clone());
        self.place = place.clone();
        if let Err(message) = self.load(&source, place) {
            self.error = Some(message);
        }
    }

    fn load(&mut self, source: &Source, place: Option<Place>) -> Result<(), String> {
        let program = Rc::new(Program::load(source)?);
        self.code.reload(&program, source);
        match place {
            Some(place) => {
                self.execution =
                    Execution::Skipping(Box::new(Skip::new(program, &self.config, &place)?));
                self.sim = None;
            }
            None => {
                self.sim = Some(Sim::new(program, &self.config)?);
                self.execution = Execution::Idle;
            }
        }
        Ok(())
    }

    /// Goes on in the simulator for the part of a frame, until it is there.
    fn advance_skip(&mut self, ui: &Ui) {
        let Execution::Skipping(skip) = &mut self.execution else {
            return;
        };
        match skip.run(FRAME_SKIP) {
            Ok(false) => ui.ctx().request_repaint(),
            Ok(true) => self.begin(),
            Err(message) => {
                self.error = Some(message);
                let program = skip.program.clone();
                self.execution = Execution::Idle;
                if self.sim.is_none() {
                    self.place = None;
                    self.sim = Sim::new(program, &self.config).ok();
                }
            }
        }
    }

    /// The RTL cores go on where the simulator is.
    fn begin(&mut self) {
        let Some(mut skip) = self.take_skip() else {
            return;
        };
        let hart = skip.harts.current().id;
        match Sim::after(skip) {
            Ok(mut sim) => {
                if let Some(earlier) = self.sim.take() {
                    sim.keep_earlier(Box::new(earlier));
                }
                self.sim = Some(sim);
                // The core that is there is the one to look at.
                self.hart = hart;
            }
            Err(message) => self.error = Some(message),
        }
    }

    /// The core that is shown.
    pub fn hart(&self) -> usize {
        self.hart
    }

    fn console(&mut self, ui: &mut Ui) {
        let enabled = self.skip().is_none() && !self.searching();
        let Some(sim) = &mut self.sim else { return };
        ui.horizontal(|ui| {
            ui.strong("Console");
            let edit = TextEdit::singleline(&mut self.input)
                .hint_text("Type a line for the program")
                .desired_width(260.0);
            let response = ui.add_enabled(enabled, edit);
            if response.enabled()
                && response.lost_focus()
                && ui.input(|i| i.key_pressed(Key::Enter))
            {
                sim.send(&format!("{}\n", self.input));
                self.trace = None;
                self.input.clear();
                response.request_focus();
            }
        });
        let scroll = ScrollArea::vertical()
            .stick_to_bottom(true)
            .auto_shrink(false);
        let console = match &self.execution {
            Execution::Skipping(skip) => &skip.console,
            _ => &sim.console,
        };
        scroll.show(ui, |ui| written(ui, console));
    }
}

/// The end of what the program has written.
fn written(ui: &mut Ui, console: &str) {
    if console.is_empty() {
        ui.weak("The program has written nothing yet.");
        return;
    }
    // All of a long boot would take too long to lay out in every frame.
    const SHOWN: usize = 20_000;
    let mut from = console.len().saturating_sub(SHOWN);
    while !console.is_char_boundary(from) {
        from += 1;
    }
    ui.label(mono(&console[from..]));
}

const CARD_HEIGHT: f32 = 172.0;

impl eframe::App for App {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let dropped: Option<PathBuf> = ui.input(|i| {
            i.raw
                .dropped_files
                .first()
                .map(|file| file.path().to_path_buf())
        });
        if let Some(path) = dropped {
            self.open(Source::Elf(path), None);
        }
        if !self.searching() {
            self.keys(ui);
        }
        self.advance_skip(ui);
        self.advance_search(ui);
        self.advance_trace(ui);

        Panel::top("toolbar").show(ui, |ui| {
            ui.add_space(4.0);
            if !self.searching() {
                self.toolbar(ui);
            }
            // The step that a button has asked for is made before anything is shown.
            self.advance(ui.input(|i| i.stable_dt));
            if self.execution.goal().is_some() {
                ui.ctx().request_repaint();
            }
            self.state_line(ui);
            self.watch_controls(ui);
            self.trace_progress(ui);
            ui.add_space(4.0);
        });
        let mut watch = None;
        let mut go = None;
        let mut command = None;
        let busy = self.is_running() || self.skip().is_some();
        let expanded = self.view == View::Source && self.code.expanded && self.trace.is_none();
        if self.sim.is_some() && !expanded {
            if self.trace.is_some() {
                Panel::right("trace")
                    .default_size(390.0)
                    .size_range(270.0..=640.0)
                    .show(ui, |ui| self.trace_panel(ui));
            } else if self.view != View::Source || self.code.hide_debugger {
                let registers = Panel::right("registers")
                    .default_size(270.0)
                    .size_range(230.0..=420.0);
                registers.show(ui, |ui| {
                    ui.add_space(4.0);
                    self.fade(ui);
                    watch = self.registers(ui);
                });
            }
            let console = Panel::bottom("console").resizable(true).default_size(120.0);
            console.show(ui, |ui| {
                ui.add_space(4.0);
                self.console(ui);
            });
        }
        CentralPanel::default().show(ui, |ui| match (&self.sim, self.skip()) {
            (None, Some(skip)) => {
                let scroll = ScrollArea::vertical()
                    .stick_to_bottom(true)
                    .auto_shrink(false);
                scroll.show(ui, |ui| written(ui, &skip.console));
            }
            (Some(sim), _) => {
                self.fade(ui);
                if !expanded {
                    self.stages(ui, sim);
                    ui.add_space(6.0);
                }
                ui.spacing_mut().item_spacing = vec2(8.0, 3.0);
                ui.horizontal_wrapped(|ui| {
                    for (view, name) in View::ALL {
                        ui.selectable_value(&mut self.view, view, name);
                    }
                });
                ui.add_space(4.0);
                let is_cache = matches!(
                    self.view,
                    View::Data | View::Instructions | View::Shared | View::Line
                );
                match self.view {
                    _ if is_cache && !sim.config.caches => {
                        ui.weak("The core runs without its caches.");
                    }
                    View::Cycles => diagram(ui, sim, self.hart),
                    View::Source => {
                        let writer = self.writer();
                        command = self.code.show(ui, sim, &mut self.hart, writer, busy);
                    }
                    View::Traps => {
                        if let Some((addr, space)) = self.traps.show(ui, sim, self.hart) {
                            (self.memory).go_in(&format!("{addr:x}"), space, Format::Doublewords);
                            self.view = View::Memory;
                        }
                    }
                    View::Memory => {
                        watch = self.memory.show(ui, sim, self.hart).or(watch);
                    }
                    View::Csr => {
                        if self.csrs.show(ui, sim, self.hart) {
                            self.memory
                                .go_to_register(&csr_name(self.csrs.selected as u32));
                            self.view = View::Memory;
                        }
                    }
                    View::Data | View::Instructions => {
                        let which = (self.view == View::Data) as usize;
                        let wanted = memory::cache(ui, sim, self.hart, which, &mut self.selected);
                        watch = wanted.map(Action::Line).or(watch);
                    }
                    View::Line => go = self.line.show(ui, sim, self.hart),
                    View::Shared => memory::shared(ui, sim),
                    View::Tlbs => memory::tlbs(ui, sim, self.hart),
                    View::Predictor => memory::predictor(ui, sim, self.hart),
                    View::Os => match self.os.show(ui, sim, &mut self.hart) {
                        Some(crate::os::Link::Memory(pa, format)) => {
                            self.memory.go_in(
                                &format!("{pa:x}"),
                                crate::paging::Space::Physical,
                                format,
                            );
                            self.view = View::Memory;
                        }
                        Some(crate::os::Link::Cycle(cycle)) => go = Some(Go::To(cycle)),
                        None => {}
                    },
                    View::Performance => costs::show(ui, sim, self.hart),
                }
            }
            (None, None) => {
                ui.centered_and_justified(|ui| {
                    ui.label("Open an RV64 ELF file, or drop one here.");
                });
            }
        });
        if let Some(command) = command {
            self.start_step(command);
            ui.ctx().request_repaint();
        }
        match watch {
            Some(Action::Find(watch)) => self.start_search(ui, watch, false),
            Some(Action::Trace(watch)) => self.start_trace(ui, watch),
            Some(Action::Line(addr)) => {
                self.line.choose(addr);
                self.view = View::Line;
            }
            None => {}
        }
        match go.filter(|_| self.execution.goal().is_none()) {
            Some(Go::Next(line)) => self.start(Goal::Line(line)),
            Some(Go::To(cycle)) => {
                let now = self.sim.as_ref().map_or(cycle, Sim::cycles);
                self.start_back(Back::Cycles(now - cycle));
            }
            None => {}
        }
    }
}
