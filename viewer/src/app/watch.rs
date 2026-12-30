//! Finding a writer from a register or memory cell.

use eframe::egui::{Key, Response, Ui};
use riscvalhalla::regs::REG_NAMES;
use riscvalhalla::rtl::probe::Stage;

use super::{App, FRAME, Palette, mono};
use crate::disasm::FLOAT_NAMES;
use crate::memory::View;
use crate::sim::{Change, Search, Watch};
use crate::words::Status;

fn name(watch: Watch) -> String {
    match watch {
        Watch::Integer { hart, reg } => format!("Core {hart} · {} (x{reg})", REG_NAMES[reg]),
        Watch::Float { hart, reg } => format!("Core {hart} · {} (f{reg})", FLOAT_NAMES[reg]),
        Watch::Memory { pa, size: 1 } => format!("Physical {pa:x} · 1 byte"),
        Watch::Memory { pa, size } => format!("Physical {pa:x} · {size} bytes"),
    }
}

#[derive(Clone, Copy)]
pub(crate) enum Action {
    Find(Watch),
    Trace(Watch),
    /// Show how the line of this physical address moved between the caches.
    Line(u64),
}

pub(crate) fn watch_menu(response: &Response, watch: Watch) -> Option<Action> {
    let mut action = None;
    response.context_menu(|ui| {
        ui.weak(name(watch));
        if ui.button("Find last change").clicked() {
            action = Some(Action::Find(watch));
            ui.close();
        }
        if ui.button("Trace value").clicked() {
            action = Some(Action::Trace(watch));
            ui.close();
        }
        if let Watch::Memory { pa, .. } = watch
            && ui.button("Show how its line moved").clicked()
        {
            action = Some(Action::Line(pa));
            ui.close();
        }
    });
    action
}

#[derive(Clone, Copy)]
pub(super) struct Report {
    watch: Watch,
    change: Option<Change>,
    earliest: bool,
}

impl App {
    pub(super) fn writer(&self) -> Option<(usize, Stage)> {
        if let Some(pane) = &self.trace {
            let writer = pane.trace.writer().filter(|_| pane.trace.ready())?;
            return Some((writer.hart, writer.stage));
        }
        let report = self
            .report
            .filter(|_| !matches!(self.execution, super::Execution::Searching(_)))?;
        Some((report.change?.hart, report.watch.stage()))
    }

    pub(super) fn start_search(&mut self, ui: &Ui, watch: Watch, previous: bool) {
        let Some(sim) = &self.sim else { return };
        self.execution = super::Execution::Idle;
        self.code.breaks.resume();
        self.trace = None;
        self.error = None;
        if !previous {
            self.report = None;
        }
        match Search::new(sim, watch, previous) {
            Ok(search) => self.execution = super::Execution::Searching(Box::new(search)),
            Err(message) => self.error = Some(message),
        }
        ui.ctx().request_repaint();
    }

    pub(super) fn advance_search(&mut self, ui: &Ui) {
        let (super::Execution::Searching(search), Some(sim)) = (&mut self.execution, &mut self.sim)
        else {
            return;
        };
        match search.advance(sim, FRAME) {
            Ok(false) => {
                ui.ctx().request_repaint();
                return;
            }
            Ok(true) if search.cancelled() => {}
            Ok(true) => {
                // At the earliest change keep showing its instruction and values.
                let previous = self.report.and_then(|r| r.change);
                self.report = Some(Report {
                    watch: search.watch,
                    change: search.change().or(previous),
                    earliest: search.change().is_none(),
                });
                if let Some(change) = search.change() {
                    self.hart = change.hart;
                    self.view = View::Source;
                    self.code.center(change.hart);
                }
            }
            Err(message) => {
                self.report = None;
                self.error = Some(message);
            }
        }
        self.execution = super::Execution::Idle;
    }

    pub(super) fn watch_controls(&mut self, ui: &mut Ui) {
        if let super::Execution::Searching(search) = &mut self.execution {
            ui.horizontal_wrapped(|ui| {
                ui.spinner();
                if search.cancelled() {
                    ui.label("Returning to the original cycle…");
                } else {
                    ui.label(format!("Finding the last change to {}", name(search.watch)));
                    if ui.button("Cancel").clicked() || ui.input(|i| i.key_pressed(Key::Escape)) {
                        search.cancel();
                    }
                }
            });
            return;
        }
        let Some(Report {
            watch,
            change,
            earliest,
        }) = self.report
        else {
            return;
        };
        ui.horizontal_wrapped(|ui| {
            ui.strong(name(watch));
            if let Some(change) = change {
                let width = match watch {
                    Watch::Memory { size, .. } => size * 2,
                    _ => 16,
                };
                ui.label(mono(format!(
                    "{:0width$x} → {:0width$x}",
                    change.before, change.after
                )));
                let stage = watch.stage();
                let hart = change.hart;
                if let Some(t) = self
                    .sim
                    .as_ref()
                    .and_then(|sim| sim.timeline(hart).at(stage))
                {
                    ui.separator();
                    ui.colored_label(Palette::of(ui).stage(stage), stage.name());
                    ui.label(mono(format!(
                        "Core {hart} · {:x}  {}",
                        t.pc,
                        super::instruction(t.insn, t.fetched, t.pc)
                    )));
                }
            }
            if earliest {
                ui.colored_label(
                    Palette::of(ui).status(Status::Empty),
                    "No earlier change in this RTL run.",
                );
            } else if ui.button("Previous change").clicked() {
                self.start_search(ui, watch, true);
            }
            if ui.button("Dismiss").clicked() {
                self.report = None;
            }
        });
    }
}
