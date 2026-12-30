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

mod trace;
mod watch;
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
    /// While it is on its way there. If it goes on from `sim`, that waits.
    pub skip: Option<Skip>,
    error: Option<String>,
    goal: Option<Goal>,
    step: Option<Step>,
    search: Option<Search>,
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
            skip: None,
            error: None,
            goal: None,
            step: None,
            search: None,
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
        self.goal = None;
        self.step = None;
        self.search = None;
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
                self.skip = Some(Skip::new(program, &self.config, &place)?);
                self.sim = None;
            }
            None => {
                self.sim = Some(Sim::new(program, &self.config)?);
                self.skip = None;
            }
        }
        Ok(())
    }

    /// Goes on in the simulator for the part of a frame, until it is there.
    fn advance_skip(&mut self, ui: &Ui) {
        let Some(skip) = &mut self.skip else { return };
        match skip.run(FRAME_SKIP) {
            Ok(false) => ui.ctx().request_repaint(),
            Ok(true) => self.begin(),
            Err(message) => {
                self.error = Some(message);
                let program = skip.program.clone();
                self.skip = None;
                if self.sim.is_none() {
                    self.place = None;
                    self.sim = Sim::new(program, &self.config).ok();
                }
            }
        }
    }

    /// The RTL cores go on where the simulator is.
    fn begin(&mut self) {
        let Some(mut skip) = self.skip.take() else {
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

    pub fn is_running(&self) -> bool {
        self.goal.is_some() || self.searching()
    }

    fn searching(&self) -> bool {
        self.search.is_some() || self.trace.as_ref().is_some_and(|p| !p.trace.ready())
    }

    fn has_ended(&self) -> bool {
        self.sim.as_ref().is_some_and(|sim| sim.ended.is_some())
    }

    fn start_step(&mut self, command: Command) {
        if self.goal.is_some() || self.skip.is_some() || self.searching() || self.has_ended() {
            return;
        }
        let Some(sim) = &self.sim else { return };
        match Step::new(sim, self.hart, command) {
            Ok(step) => {
                self.start(Goal::Forever);
                self.step = Some(step);
            }
            Err(message) => self.error = Some(message),
        }
    }

    fn start(&mut self, goal: Goal) {
        self.step = None;
        if let Some(sim) = &mut self.sim
            && sim.ended.is_none()
            && self.skip.is_none()
        {
            self.error = None;
            self.code.breaks.resume();
            self.report = None;
            self.trace = None;
            sim.mark();
            self.goal = Some(goal);
            self.owed = 0.0;
        }
    }

    fn start_back(&mut self, back: Back) {
        self.step = None;
        if let Some(sim) = &mut self.sim
            && sim.can_go_back()
            && self.skip.is_none()
        {
            self.error = None;
            self.code.breaks.resume();
            self.report = None;
            self.trace = None;
            match sim.go_back(back) {
                Ok(goal) => self.goal = Some(goal),
                Err(message) => self.error = Some(message),
            }
        }
    }

    fn run_to_target(&mut self) {
        let Some(sim) = &self.sim else { return };
        match sim.program.symbols.find(&self.target) {
            Ok(addr) => {
                self.target_error = None;
                self.start(Goal::Address {
                    hart: self.hart,
                    addr,
                });
            }
            Err(message) => self.target_error = Some(message),
        }
    }

    fn run_to_trap(&mut self) {
        if self.traps.can_run() {
            self.start(Goal::Trap {
                hart: self.hart,
                kinds: self.traps.kinds,
            });
        }
    }

    /// Takes the simulator on to the target.
    fn skip_to_target(&mut self) {
        let Some(sim) = &mut self.sim else { return };
        self.error = None;
        self.code.breaks.resume();
        self.report = None;
        self.trace = None;
        match Skip::onward(sim, &Place::Code(self.target.clone())) {
            Ok(skip) => self.skip = Some(skip),
            Err(message) => self.target_error = Some(message),
        }
    }

    /// Starts the program again, and takes the simulator to the target.
    fn skip_from_start(&mut self) {
        let place = Place::Code(self.target.clone());
        let Some(sim) = &self.sim else { return };
        match (sim.program.symbols.find(&self.target), self.source.clone()) {
            (Ok(_), Some(source)) => self.open(source, Some(place)),
            (Err(message), _) => self.target_error = Some(message),
            _ => {}
        }
    }

    fn restart(&mut self) {
        if let Some(source) = self.source.clone() {
            self.open(source, self.place.clone());
        }
    }

    /// Simulates for a part of the time until the next frame.
    fn advance(&mut self, ui: &Ui) {
        let (Some(goal), Some(sim)) = (self.goal, &mut self.sim) else {
            return;
        };
        let mut hit = None;
        let speed = if self.step.is_some() {
            None
        } else {
            self.speed
        };
        let mut stop = |sim: &Sim| {
            hit = self.code.breaks.hit(sim);
            hit.is_some() || self.step.as_mut().is_some_and(|step| step.stop(sim))
        };
        self.goal = match (goal, speed) {
            (Goal::Forever, Some(speed)) => {
                self.owed += ui.input(|i| i.stable_dt).min(0.5) * speed as f32;
                let cycles = self.owed as u64;
                if cycles > 0 {
                    self.owed -= cycles as f32;
                    // As if each were a step of its own.
                    sim.mark();
                    sim.run_until(Goal::Cycles(cycles), FRAME, &mut stop);
                }
                sim.ended.is_none().then_some(goal)
            }
            (Goal::Forever | Goal::Address { .. } | Goal::Trap { .. } | Goal::Line(_), _) => {
                sim.run_until(goal, FRAME, &mut stop)
            }
            _ if goal.is_back() => sim.run(goal, FRAME_BACK),
            _ => sim.run(goal, FRAME),
        };
        if self.goal.is_none()
            && let Some(step) = self.step.take()
        {
            hit.get_or_insert(step.hart);
            if step.timed_out {
                self.error = Some("Source step paused after one million cycles.".into());
            }
        }
        if let Some(hart) = hit {
            self.goal = None;
            self.hart = hart;
            self.view = View::Source;
            self.code.center(hart);
            return;
        }
        let has_trapped = matches!(goal, Goal::Trap { .. }) && sim.ended.is_none();
        if self.goal.is_some() {
            ui.ctx().request_repaint();
        } else if has_trapped {
            self.traps.show_last();
            self.view = View::Traps;
        }
    }

    fn keys(&mut self, ui: &Ui) {
        if ui.ctx().egui_wants_keyboard_input() {
            return;
        }
        let pressed = |key| ui.input(|i| i.key_pressed(key));
        if pressed(Key::Space) {
            self.toggle();
        }
        if self.goal.is_none() {
            if self.view == View::Source && pressed(Key::F10) {
                self.start_step(Command::Over);
            } else if self.view == View::Source && pressed(Key::F11) {
                self.start_step(if ui.input(|i| i.modifiers.shift) {
                    Command::Out
                } else {
                    Command::Into
                });
            } else if pressed(Key::ArrowRight) {
                self.start(Goal::Cycles(self.count));
            } else if pressed(Key::ArrowDown) {
                self.start(Goal::instructions(self.hart, self.count));
            } else if pressed(Key::ArrowLeft) {
                self.start_back(Back::Cycles(self.count));
            } else if pressed(Key::ArrowUp) {
                self.start_back(Back::Instructions {
                    hart: self.hart,
                    count: self.count,
                });
            } else if pressed(Key::T) {
                self.run_to_trap();
            }
        }
        if pressed(Key::R) {
            self.restart();
        }
    }

    fn toggle(&mut self) {
        match self.goal {
            Some(_) => {
                self.goal = None;
                self.step = None;
            }
            None => self.start(Goal::Forever),
        }
    }

    // ------------------------------------------------------------- panels

    fn toolbar(&mut self, ui: &mut Ui) {
        ui.horizontal_wrapped(|ui| {
            if ui.button("Open…").on_hover_text("An ELF file").clicked()
                && let Some(path) = rfd::FileDialog::new().pick_file()
            {
                self.open(Source::Elf(path), None);
            }
            let loaded = self.sim.is_some() && self.skip.is_none();
            let can_go = loaded && !self.has_ended();
            let running = self.goal.is_some();
            let restart = ui.add_enabled(self.source.is_some(), Button::new("Restart"));
            let from = match self.place {
                Some(_) => "From where the RTL core began (R)",
                None => "From the program's first instruction (R)",
            };
            if restart.on_hover_text(from).clicked() {
                self.restart();
            }
            ui.separator();

            // Of one width, so that what is next to it stays put.
            let run = Button::new(if running { "Pause" } else { "Run" }).min_size(vec2(56.0, 0.0));
            if ui.add_enabled(can_go, run).on_hover_text("Space").clicked() {
                self.toggle();
            }
            let step = |ui: &mut Ui, text: &str, hint: &str| {
                let button = ui.add_enabled(can_go && !running, Button::new(text));
                button.on_hover_text(hint).clicked()
            };
            if step(ui, "Step cycle", "One clock cycle (right arrow)") {
                self.start(Goal::Cycles(self.count));
            }
            let hint = "Until the next instruction or trap finishes (down arrow)";
            if step(ui, "Step instruction", hint) {
                self.start(Goal::instructions(self.hart, self.count));
            }
            let can_go_back = loaded && self.sim.as_ref().is_some_and(Sim::can_go_back);
            let back = |ui: &mut Ui, text: &str, hint: &str| {
                let button = ui.add_enabled(can_go_back && !running, Button::new(text));
                button.on_hover_text(hint).clicked()
            };
            let hint = "Undoes one clock cycle, or the skip to here (left arrow)";
            if back(ui, "Back cycle", hint) {
                self.start_back(Back::Cycles(self.count));
            }
            let hint = "To where the instruction or trap before had just finished, or to before \
                        the skip to here (up arrow)";
            if back(ui, "Back instruction", hint) {
                self.start_back(Back::Instructions {
                    hart: self.hart,
                    count: self.count,
                });
            }
            ui.label("by");
            let count = egui::DragValue::new(&mut self.count).range(1..=1_000_000_000);
            ui.add(count)
                .on_hover_text("How many to step at once, or to go back");
            let name = |speed| SPEEDS.iter().find(|(s, _)| *s == speed).unwrap().1;
            egui::ComboBox::from_id_salt("speed")
                .selected_text(name(self.speed))
                .show_ui(ui, |ui| {
                    for (speed, name) in SPEEDS {
                        ui.selectable_value(&mut self.speed, speed, name);
                    }
                })
                .response
                .on_hover_text("How fast Run goes");

            ui.separator();
            let edit = TextEdit::singleline(&mut self.target)
                .hint_text("Function or address")
                .desired_width(150.0);
            let edit = ui.add_enabled(loaded, edit);
            if edit.changed() {
                self.target_error = None;
            }
            let entered = edit.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            let can_run_to = can_go && !running && !self.target.trim().is_empty();
            let hint = "At full speed, until this core is about to finish the instruction there. \
                        Takes main, main+0x10 or 80000010.";
            let run_to = ui.add_enabled(can_run_to, Button::new("Run to"));
            if run_to.on_hover_text(hint).clicked() || (entered && can_run_to) {
                self.run_to_target();
            }
            let hint = "Lets the simulator take the program on from here until a core gets \
                        there. That is hundreds of times as fast as the RTL core, which goes on \
                        from there with empty caches.";
            let skip_to = ui.add_enabled(can_run_to && !self.config.zimt, Button::new("Skip to"));
            if skip_to.on_hover_text(hint).clicked() {
                self.skip_to_target();
            }
            let hint = "The same from the start of the program";
            let can_skip =
                loaded && !self.config.zimt && !running && !self.target.trim().is_empty();
            let skip = ui.add_enabled(can_skip, Button::new("Skip from start"));
            if skip.on_hover_text(hint).clicked() {
                self.skip_from_start();
            }

            ui.separator();
            let can_run = can_go && !running && self.traps.can_run();
            let hint = "At full speed, until this core has taken a trap, and says what caused it \
                        (T)";
            let run_to_trap = ui.add_enabled(can_run, Button::new("Run to trap"));
            if run_to_trap.on_hover_text(hint).clicked() {
                self.run_to_trap();
            }
            self.traps.choose(ui);

            if let Some(sim) = &self.sim
                && sim.config.harts > 1
            {
                ui.separator();
                for hart in 0..sim.config.harts {
                    ui.selectable_value(&mut self.hart, hart, format!("Core {hart}"));
                }
            }
        });
    }

    fn state_line(&mut self, ui: &mut Ui) {
        let palette = Palette::of(ui);
        if let Some(error) = &self.error {
            ui.colored_label(palette.status(Status::Dropped), error);
        }
        if let Some(error) = &self.target_error {
            ui.colored_label(palette.status(Status::Dropped), error);
        }
        if let Some(skip) = &self.skip {
            let (mut stop, mut cancel) = (false, false);
            ui.horizontal_wrapped(|ui| {
                ui.strong(&skip.program.name);
                ui.separator();
                let text = format!("The simulator is on its way to {}", skip.place());
                ui.colored_label(palette.status(Status::Waits), text);
                ui.separator();
                ui.label(format!("{} million steps", skip.steps / 1_000_000));
                stop = ui
                    .button("Begin here")
                    .on_hover_text("The RTL core goes on from where the simulator is now")
                    .clicked();
                cancel = self.sim.is_some()
                    && (ui.button("Cancel"))
                        .on_hover_text("Stays where the RTL core is")
                        .clicked();
            });
            if stop {
                self.begin();
            } else if cancel {
                self.skip = None;
            }
            return;
        }
        let Some(sim) = &self.sim else { return };
        ui.horizontal_wrapped(|ui| {
            ui.strong(&sim.program.name);
            ui.separator();
            ui.label(format!("Cycle {}", sim.number(sim.cycles())));
            ui.separator();
            let finished = sim.finished(self.hart);
            ui.label(format!("{finished} instructions finished"));
            let earlier = sim.earlier(self.hart);
            if earlier > 0 {
                ui.weak(format!("after {earlier} before cycle 0"))
                    .on_hover_text("The simulator brought the program to where the RTL core began");
            }
            let (cycles, slept) = (sim.cycles() - sim.began, sim.slept(self.hart));
            if finished > 0 {
                ui.separator();
                let each = (cycles - slept) as f64 / finished as f64;
                ui.label(format!("{each:.2} cycles each"))
                    .on_hover_text("Without the cycles in which the core slept");
            }
            if slept > 0 {
                ui.separator();
                let part = 100.0 * slept as f64 / cycles as f64;
                ui.label(format!("Asleep for {part:.0}% of the cycles"))
                    .on_hover_text("In a WFI, until an interrupt");
            }
            ui.separator();
            ui.label(format!(
                "{} mode",
                words::mode(sim.probe(self.hart).privilege)
            ));
            if let Some(Goal::Address { addr, .. }) = self.goal {
                ui.separator();
                let name = sim.program.symbols.at(addr).unwrap_or(format!("{addr:x}"));
                ui.colored_label(palette.status(Status::Waits), format!("Running to {name}"));
            }
            if let Some(Goal::Trap { .. }) = self.goal {
                ui.separator();
                ui.colored_label(palette.status(Status::Waits), "Running to the next trap");
            }
            if let Some(Goal::Line(line)) = self.goal {
                ui.separator();
                let text = format!("Running to the next change of the line at {line:x}");
                ui.colored_label(palette.status(Status::Waits), text);
            }
            if self.goal.is_some_and(|goal| goal.is_back()) {
                ui.separator();
                ui.colored_label(palette.status(Status::Waits), "Going back");
            }
            if let Some(ended) = &sim.ended {
                ui.separator();
                let (status, text) = match ended {
                    Ended::Passed => (Status::Moves, "The program passed.".to_string()),
                    Ended::Failed(code) => (
                        Status::Dropped,
                        format!("The program failed with code {code}."),
                    ),
                    Ended::PoweredOff => (Status::Moves, "The machine is off.".into()),
                    Ended::Reset => (Status::Waits, "The program asked for a reset.".into()),
                    Ended::Error(message) => (Status::Dropped, message.clone()),
                };
                ui.colored_label(palette.status(status), text);
            }
        });
    }

    /// While the simulator goes on, what is shown is where it began.
    fn fade(&self, ui: &mut Ui) {
        if self.skip.is_some() || self.searching() {
            ui.disable();
        }
    }

    fn stages(&self, ui: &mut Ui, sim: &Sim) {
        const GAP: f32 = 6.0;
        let probe = sim.probe(self.hart);
        let count = 1 + Stage::ALL.len();
        // Two rows where the cards would be too narrow for an instruction.
        let columns = if ui.available_width() < 960.0 {
            3
        } else {
            count
        };
        let width = (ui.available_width() - GAP * (columns - 1) as f32) / columns as f32;
        ui.spacing_mut().item_spacing = Vec2::splat(GAP);
        let mut cards: Vec<Option<Stage>> = vec![None];
        cards.extend(Stage::ALL.map(Some));
        for row in cards.chunks(columns) {
            ui.horizontal(|ui| {
                for card in row {
                    ui.allocate_ui(vec2(width, CARD_HEIGHT), |ui| match card {
                        None => fetch_card(ui, probe),
                        Some(stage) => stage_card(ui, sim, self.hart, *stage),
                    });
                }
            });
        }
    }

    fn registers(&mut self, ui: &mut Ui) -> Option<Action> {
        ui.horizontal(|ui| {
            ui.selectable_value(&mut self.tab, Tab::Integer, "Registers");
            ui.selectable_value(&mut self.tab, Tab::Float, "Floating point");
            ui.selectable_value(&mut self.tab, Tab::Csrs, "CSRs");
        });
        ui.separator();
        let sim = self.sim.as_ref()?;
        if self.tab != Tab::Csrs {
            ui.weak("Right-click to trace a value or find its last change.");
        }
        let (now, before) = (sim.registers(self.hart), sim.before(self.hart));
        // Name, number, value now and before.
        let rows: Vec<(String, String, u64, u64)> = match self.tab {
            Tab::Integer => (0..32)
                .map(|i| (REG_NAMES[i].into(), format!("x{i}"), now.x[i], before.x[i]))
                .collect(),
            Tab::Float => (0..32)
                .map(|i| {
                    (
                        FLOAT_NAMES[i].into(),
                        format!("f{i}"),
                        now.f[i],
                        before.f[i],
                    )
                })
                .collect(),
            Tab::Csrs => (now.csrs.iter())
                .map(|(&addr, &value)| {
                    let old = before.csrs.get(&addr).copied().unwrap_or(value);
                    (csr_name(addr as u32), format!("{addr:#05x}"), value, old)
                })
                .collect(),
        };
        let palette = Palette::of(ui);
        let is_float = self.tab == Tab::Float;
        // Which CSR each row has.
        let csrs: Vec<u16> = match self.tab {
            Tab::Csrs => now.csrs.keys().copied().collect(),
            _ => Vec::new(),
        };
        let mut clicked = None;
        let mut search = None;
        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            let grid = Grid::new(("registers", self.tab as u8)).num_columns(3);
            grid.spacing(vec2(12.0, 2.0)).show(ui, |ui| {
                for (i, (name, number, value, old)) in rows.into_iter().enumerate() {
                    let csr = csrs.get(i).copied();
                    let is_shown = self.view == View::Csr && csr == Some(self.csrs.selected);
                    let mut text = mono(format!("{value:016x}"));
                    if value != old {
                        text = text.background_color(palette.changed()).strong();
                    }
                    let mut title = mono(&name).strong();
                    if is_shown {
                        title = title.background_color(ui.visuals().selection.bg_fill);
                    }
                    // The name and number of a CSR can be clicked as its value can.
                    let mut label = |text: RichText| ui.add(Label::new(text).sense(Sense::click()));
                    let (title, number) = (label(title), label(mono(number).weak()));
                    let shown = label(text);
                    if !is_float && (shown.clicked() || title.clicked() || number.clicked()) {
                        clicked = Some((name, csr));
                    }
                    if csr.is_none() && (i != 0 || is_float) {
                        let hart = self.hart;
                        let watch = if is_float {
                            Watch::Float { hart, reg: i }
                        } else {
                            Watch::Integer { hart, reg: i }
                        };
                        for response in [&title, &number, &shown] {
                            if let Some(action) = watch_menu(response, watch) {
                                search = Some(action);
                            }
                        }
                    }
                    shown.on_hover_ui(|ui| {
                        if is_float {
                            let single = f32::from_bits(value as u32);
                            ui.label(mono(format!("double {}", f64::from_bits(value))));
                            if value >> 32 == 0xffff_ffff {
                                ui.label(mono(format!("single {single}")));
                            }
                        } else {
                            ui.label(mono(format!("{}", value as i64)));
                        }
                        if value != old {
                            ui.label(mono(format!("was {old:016x}")));
                        }
                        if csr.is_some() {
                            ui.weak("Click to see what its bits mean.");
                        } else if !is_float {
                            ui.weak("Click to see the memory there.");
                        }
                    });
                    ui.end_row();
                }
            });
        });
        match clicked {
            Some((_, Some(csr))) => {
                self.csrs.selected = csr;
                self.view = View::Csr;
            }
            Some((name, None)) => {
                self.memory.go_to_register(&name);
                self.view = View::Memory;
            }
            None => {}
        }
        search
    }

    fn console(&mut self, ui: &mut Ui) {
        let enabled = self.skip.is_none() && !self.searching();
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
        let console = self
            .skip
            .as_ref()
            .map_or(&sim.console, |skip| &skip.console);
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

fn card(ui: &mut Ui, title: &str, status: Status, contents: impl FnOnce(&mut Ui)) {
    let colour = Palette::of(ui).status(status);
    let size = ui.available_size();
    let frame = egui::Frame::new()
        .fill(ui.visuals().faint_bg_color)
        .stroke(Stroke::new(
            1.0,
            ui.visuals().widgets.noninteractive.bg_stroke.color,
        ))
        .corner_radius(CornerRadius::same(4))
        .inner_margin(8);
    frame.show(ui, |ui| {
        ui.set_width(size.x - 18.0);
        ui.set_height(CARD_HEIGHT - 18.0);
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing = vec2(6.0, 3.0);
            ui.horizontal(|ui| {
                ui.strong(title);
                ui.colored_label(colour, status.name());
            });
            contents(ui);
        });
    });
}

fn fetch_card(ui: &mut Ui, probe: &Probe) {
    let status = match probe {
        _ if probe.restarts => Status::Dropped,
        _ if probe.asks => Status::Moves,
        _ if probe.stopped => Status::Empty,
        _ => Status::Waits,
    };
    card(ui, "Fetch", status, |ui| {
        line(ui, mono(format!("{:x}", probe.fetch_pc))).on_hover_text("The next address to fetch");
        ui.label(words::fetch(probe));
        ui.weak(format!(
            "Queue {} of 4 full. Requests under way: {}.",
            probe.queued, probe.in_flight
        ));
    });
}

fn stage_card(ui: &mut Ui, sim: &Sim, hart: usize, stage: Stage) {
    let probe = sim.probe(hart);
    let now = probe.stage(stage);
    let status = Status::of(stage, now);
    card(ui, stage.name(), status, |ui| {
        if let Some(traced) = sim.timeline(hart).at(stage) {
            let text = instruction(traced.insn, traced.fetched, traced.pc);
            line(ui, mono(text).strong());
            // The name comes first, as there is often no room for both.
            let place = match sim.program.symbols.at(now.pc) {
                Some(name) => format!("{name} {:x}", now.pc),
                None => format!("{:x}", now.pc),
            };
            line(ui, mono(&place).weak()).on_hover_text(mono(&place));
        }
        ui.label(words::stage(stage, probe));
        for (name, value) in values(stage, probe) {
            ui.horizontal(|ui| {
                ui.weak(name);
                line(ui, mono(&value)).on_hover_text(mono(&value));
            });
        }
    });
}

pub(crate) fn instruction(insn: u32, fetched: u32, pc: u64) -> String {
    if fetched == 0 {
        "not fetched".into()
    } else {
        disassemble(insn, pc)
    }
}

/// The values that an instruction has with it in a stage.
fn values(stage: Stage, probe: &Probe) -> Vec<(String, String)> {
    const LOAD: u32 = 0x03;
    const LOAD_FP: u32 = 0x07;
    const STORE: u32 = 0x23;
    const STORE_FP: u32 = 0x27;
    const AMO: u32 = 0x2f;
    const BRANCH: u32 = 0x63;
    let now = probe.stage(stage);
    if !now.valid || now.trap {
        return Vec::new();
    }
    let opcode = now.insn & 0x7f;
    let writes = matches!(opcode, STORE | STORE_FP | AMO);
    let accesses = writes || matches!(opcode, LOAD | LOAD_FP);
    let has_result = !matches!(opcode, STORE | STORE_FP | BRANCH) && now.insn >> 7 & 31 != 0;
    let hex = |value: u64| format!("{value:x}");
    let mut out = Vec::new();
    let mut add = |name: &str, value: String| out.push((name.to_string(), value));
    match stage {
        Stage::Decode => {
            for (i, operand) in probe.operands.iter().enumerate().filter(|(_, o)| o.used) {
                let name = words::operand_name(i, operand);
                let value = if operand.waits {
                    "not ready".into()
                } else {
                    match operand.source() {
                        Some(from) => {
                            format!("{:x} from {}", operand.value, from.name().to_lowercase())
                        }
                        None => hex(operand.value),
                    }
                };
                add(name, value);
            }
        }
        Stage::Execute => {
            add("a", hex(now.a));
            add("b", hex(now.b));
            if now.moves || now.ahead {
                match accesses {
                    true => add("address", hex(now.result)),
                    false if has_result => add("result", hex(now.result)),
                    false => {}
                }
            }
        }
        Stage::Memory => {
            if accesses {
                add("virtual", hex(now.result));
                if now.moves {
                    add("physical", hex(now.a));
                }
            }
            if writes {
                add("data", hex(now.b));
            }
        }
        Stage::Commit => {
            if accesses {
                add("address", hex(now.a));
            }
            if writes {
                add("data", hex(now.b));
            }
            if now.moves && has_result {
                add("result", hex(now.result));
            }
        }
        Stage::Write => {}
    }
    out
}

/// Which instruction was where in each of the last cycles: a row for each instruction and
/// a column for each cycle.
fn diagram(ui: &mut Ui, sim: &Sim, hart: usize) {
    const ROW: f32 = 20.0;
    const CELL: f32 = 20.0;
    const TEXT: f32 = 340.0;
    let palette = Palette::of(ui);
    let last = sim.cycles();
    let columns = ((ui.available_width() - TEXT - 16.0) / CELL).max(4.0) as u64;
    let first = (last + 1).saturating_sub(columns).max(1);
    let shown: Vec<_> = (sim.timeline(hart).traced().iter())
        .filter(|t| t.spans.last().is_some_and(|span| span.last >= first))
        .filter(|t| !ROM.contains(&t.pc))
        .collect();

    ui.horizontal(|ui| {
        for stage in Stage::ALL {
            ui.colored_label(
                palette.stage(stage),
                format!("{} {}", letter(stage), stage.name()),
            );
        }
        ui.weak("Pale cells are cycles of waiting.");
    });
    // The scroll area counts on this for the height of the rows that it leaves out.
    ui.spacing_mut().item_spacing.y = 0.0;
    let scroll = ScrollArea::vertical()
        .stick_to_bottom(true)
        .auto_shrink(false);
    scroll.show_rows(ui, ROW, shown.len(), |ui, rows| {
        for traced in &shown[rows] {
            let size = vec2(TEXT + columns as f32 * CELL, ROW);
            let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
            let painter = ui.painter_at(rect);
            let dropped = traced.end == Some(End::Dropped);
            let colour = match traced.end {
                Some(End::Dropped) => ui.visuals().weak_text_color(),
                Some(End::Trapped) => palette.status(Status::Traps),
                _ => ui.visuals().text_color(),
            };
            let font = FontId::monospace(12.0);
            let text = format!(
                "{:>10x} {}",
                traced.pc,
                instruction(traced.insn, traced.fetched, traced.pc)
            );
            let clip = Rect::from_min_size(rect.min, vec2(TEXT - 8.0, ROW));
            let at = Pos2::new(rect.left(), rect.center().y);
            ui.painter_at(clip)
                .text(at, Align2::LEFT_CENTER, text, font.clone(), colour);

            for span in &traced.spans {
                for cycle in span.first.max(first)..=span.last {
                    let x = rect.left() + TEXT + (cycle - first) as f32 * CELL;
                    let min = Pos2::new(x, rect.top());
                    let cell = Rect::from_min_size(min, vec2(CELL, ROW)).shrink(1.0);
                    let still_here = cycle == last && !sim.probe(hart).stage(span.stage).moves;
                    let waits = cycle < span.last || still_here;
                    let strength = match (dropped, waits) {
                        (true, _) => 0.15,
                        (_, true) => 0.35,
                        _ => 1.0,
                    };
                    let fill = palette.stage(span.stage).gamma_multiply(strength);
                    painter.rect_filled(cell, 2.0, fill);
                    let ink = if strength == 1.0 {
                        Color32::WHITE
                    } else {
                        ui.visuals().text_color()
                    };
                    let letter = letter(span.stage);
                    painter.text(
                        cell.center(),
                        Align2::CENTER_CENTER,
                        letter,
                        font.clone(),
                        ink,
                    );
                }
            }
            // The present cycle.
            let x = rect.left() + TEXT + (last - first) as f32 * CELL;
            let now = Rect::from_min_size(Pos2::new(x, rect.top()), vec2(CELL, ROW));
            let edge = Stroke::new(1.0, ui.visuals().weak_text_color());
            painter.vline(now.right() - 0.5, now.y_range(), edge);

            response.on_hover_ui(|ui| {
                ui.label(mono(instruction(traced.insn, traced.fetched, traced.pc)).strong());
                if let Some(name) = sim.program.symbols.at(traced.pc) {
                    ui.label(mono(name));
                }
                for span in &traced.spans {
                    let waited = span.last - span.first;
                    let mut text =
                        format!("{}: cycle {}", span.stage.name(), sim.number(span.first));
                    if waited > 0 {
                        text += &format!(" to {}", sim.number(span.last));
                    }
                    if let Some(reason) = span.waited {
                        text += &format!(", waited for {}", words::reason(reason));
                    } else if waited > 0 {
                        text += ", waited for the stage ahead";
                    }
                    ui.label(text);
                }
                match traced.end {
                    Some(End::Dropped) => ui.label("Dropped: the program did not go this way."),
                    Some(End::Trapped) => ui.label("Trapped."),
                    Some(End::Retired) => ui.label("Finished."),
                    None => ui.label("Still in the pipeline."),
                };
            });
        }
    });
}

fn letter(stage: Stage) -> &'static str {
    match stage {
        Stage::Decode => "D",
        Stage::Execute => "X",
        Stage::Memory => "M",
        Stage::Commit => "C",
        Stage::Write => "W",
    }
}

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
            self.advance(ui);
            self.state_line(ui);
            self.watch_controls(ui);
            self.trace_progress(ui);
            ui.add_space(4.0);
        });
        let mut watch = None;
        let mut go = None;
        let mut command = None;
        let busy = self.is_running() || self.skip.is_some();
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
        CentralPanel::default().show(ui, |ui| match (&self.sim, &self.skip) {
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
        match go.filter(|_| self.goal.is_none()) {
            Some(Go::Next(line)) => self.start(Goal::Line(line)),
            Some(Go::To(cycle)) => {
                let now = self.sim.as_ref().map_or(cycle, Sim::cycles);
                self.start_back(Back::Cycles(now - cycle));
            }
            None => {}
        }
    }
}
