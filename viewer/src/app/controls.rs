use super::*;

impl App {
    pub(super) fn keys(&mut self, ui: &Ui) {
        if ui.ctx().egui_wants_keyboard_input() {
            return;
        }
        let pressed = |key| ui.input(|i| i.key_pressed(key));
        if pressed(Key::Space) {
            self.toggle();
        }
        if self.execution.goal().is_none() {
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
        match self.execution.goal() {
            Some(_) => {
                self.execution = Execution::Idle;
            }
            None => self.start(Goal::Forever),
        }
    }

    // ------------------------------------------------------------- panels

    /// While the simulator goes on, what is shown is where it began.

    pub(super) fn toolbar(&mut self, ui: &mut Ui) {
        ui.horizontal_wrapped(|ui| {
            if ui.button("Open…").on_hover_text("An ELF file").clicked()
                && let Some(path) = rfd::FileDialog::new().pick_file()
            {
                self.open(Source::Elf(path), None);
            }
            let loaded = self.sim.is_some() && self.skip().is_none();
            let can_go = loaded && !self.has_ended();
            let running = self.execution.goal().is_some();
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

    pub(super) fn state_line(&mut self, ui: &mut Ui) {
        let palette = Palette::of(ui);
        if let Some(error) = &self.error {
            ui.colored_label(palette.status(Status::Dropped), error);
        }
        if let Some(error) = &self.target_error {
            ui.colored_label(palette.status(Status::Dropped), error);
        }
        if let Some(skip) = self.skip() {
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
                self.execution = Execution::Idle;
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
            if let Some(Goal::Address { addr, .. }) = self.execution.goal() {
                ui.separator();
                let name = sim.program.symbols.at(addr).unwrap_or(format!("{addr:x}"));
                ui.colored_label(palette.status(Status::Waits), format!("Running to {name}"));
            }
            if let Some(Goal::Trap { .. }) = self.execution.goal() {
                ui.separator();
                ui.colored_label(palette.status(Status::Waits), "Running to the next trap");
            }
            if let Some(Goal::Line(line)) = self.execution.goal() {
                ui.separator();
                let text = format!("Running to the next change of the line at {line:x}");
                ui.colored_label(palette.status(Status::Waits), text);
            }
            if self.execution.goal().is_some_and(|goal| goal.is_back()) {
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
}
