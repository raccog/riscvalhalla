//! The dependency tree stays open while visiting instructions in Source.

use eframe::egui::collapsing_header::CollapsingState;
use eframe::egui::text::{LayoutJob, TextFormat};
use eframe::egui::{Button, Key, ScrollArea, TextStyle, Ui};
use riscvalhalla::regs::REG_NAMES;

use super::{App, FRAME, Palette};
use crate::disasm::{FLOAT_NAMES, disassemble};
use crate::memory::View;
use crate::sim::trace::{Node, Trace};
use crate::sim::{Sim, Watch};

pub(super) struct Pane {
    pub trace: Trace,
    origin_hart: usize,
}

impl App {
    pub(super) fn start_trace(&mut self, ui: &Ui, watch: Watch) {
        let Some(sim) = &self.sim else { return };
        self.execution = super::Execution::Idle;
        self.code.breaks.resume();
        self.report = None;
        self.error = None;
        match Trace::new(sim, watch) {
            Ok(trace) => {
                self.trace = Some(Pane {
                    trace,
                    origin_hart: self.hart,
                })
            }
            Err(message) => self.error = Some(message),
        }
        ui.ctx().request_repaint();
    }

    pub(super) fn advance_trace(&mut self, ui: &Ui) {
        let (Some(pane), Some(sim)) = (&mut self.trace, &mut self.sim) else {
            return;
        };
        if pane.trace.ready() {
            return;
        }
        match pane.trace.advance(sim, FRAME) {
            Ok(false) => ui.ctx().request_repaint(),
            Ok(true) => {
                self.hart = pane.trace.writer().map_or(pane.origin_hart, |w| w.hart);
                if pane.trace.cancelled() {
                    self.trace = None;
                } else {
                    self.view = View::Source;
                    self.code.center(self.hart);
                }
            }
            Err(message) => {
                self.error = Some(message);
                self.trace = None;
            }
        }
    }

    pub(super) fn trace_progress(&mut self, ui: &mut Ui) {
        let Some(pane) = &mut self.trace else { return };
        if pane.trace.ready() {
            return;
        }
        ui.horizontal(|ui| {
            ui.spinner();
            if pane.trace.cancelled() {
                ui.label("Returning to the original cycle…");
            } else {
                ui.label(if pane.trace.selected.is_some() {
                    "Going to the writer…"
                } else {
                    "Replaying the value trace…"
                });
                if ui.button("Cancel").clicked() || ui.input(|i| i.key_pressed(Key::Escape)) {
                    pane.trace.cancel();
                }
            }
        });
    }

    pub(super) fn trace_panel(&mut self, ui: &mut Ui) {
        let (Some(pane), Some(sim)) = (&mut self.trace, &self.sim) else {
            return;
        };
        let trace = &mut pane.trace;
        let mut close = false;
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            ui.strong("Value trace");
            let origin = sim.number(trace.origin);
            if trace.selected.is_some() {
                if ui
                    .add_enabled(
                        trace.ready(),
                        Button::new(format!("Back to cycle {origin}")),
                    )
                    .clicked()
                {
                    trace.jump(None);
                    ui.ctx().request_repaint();
                }
            } else {
                ui.weak(format!("Cycle {origin}"));
            }
            close = ui
                .add_enabled(trace.ready(), Button::new("Close trace"))
                .clicked();
        });
        ui.separator();
        if close {
            self.trace = None;
            return;
        }
        if !trace.ready() {
            return;
        }
        ui.weak("Click a writer to see its source. Addresses are physical.");
        ui.add_space(5.0);
        ui.spacing_mut().indent = 15.0;
        let root = &trace.nodes[0];
        let id = ("value trace", trace.origin, root.watch);
        let mut jump = None;
        ScrollArea::vertical()
            .id_salt(id)
            .auto_shrink(false)
            .show(ui, |ui| {
                ui.push_id(id, |ui| branch(ui, sim, trace, 0, 0, &mut jump));
            });
        if let Some(i) = jump {
            trace.jump(Some(i));
            ui.ctx().request_repaint();
        }
    }
}

fn value(node: &Node) -> String {
    let name = match node.watch {
        Watch::Integer { reg, .. } => REG_NAMES[reg].to_string(),
        Watch::Float { reg, .. } => FLOAT_NAMES[reg].to_string(),
        Watch::Memory { pa, size } => format!("[{pa:x}] {size} B"),
    };
    let value = node.value;
    if matches!(node.watch, Watch::Integer { .. }) && (10..10000).contains(&value) {
        format!("{name} = {value:#x} ({value})")
    } else {
        format!("{name} = {value:#x}")
    }
}

fn branch(ui: &mut Ui, sim: &Sim, trace: &Trace, i: usize, depth: usize, jump: &mut Option<usize>) {
    let node = &trace.nodes[i];
    let selected = trace.selected == Some(i);
    let row = |ui: &mut Ui| {
        let mut text = LayoutJob::default();
        let mut append = |s: &str, style: TextStyle, color| {
            let font_id = style.resolve(ui.style());
            text.append(
                s,
                0.0,
                TextFormat {
                    font_id,
                    color,
                    ..Default::default()
                },
            );
        };
        append(
            &value(node),
            TextStyle::Monospace,
            ui.visuals().strong_text_color(),
        );
        if let Some(w) = node.writer {
            let cycle = sim.number(w.cycle);
            let label = format!("    Core {}  ·  Cycle {cycle}", w.hart);
            let color = if selected {
                ui.visuals().strong_text_color()
            } else {
                Palette::of(ui).stage(w.stage)
            };
            append(&label, TextStyle::Body, color);
            let op = disassemble(w.insn, w.pc);
            append(
                &format!("\n{:x}  {op}", w.pc),
                TextStyle::Monospace,
                if selected {
                    color
                } else {
                    ui.visuals().text_color()
                },
            );
        }
        if let Some(note) = node.note {
            append(
                &format!("    {note}"),
                TextStyle::Body,
                ui.visuals().weak_text_color(),
            );
        }
        if let Some(w) = node.writer {
            let button = Button::selectable(selected, text).wrap();
            let response = ui.add(button).on_hover_ui(|ui| {
                if let Some(name) = sim.program.symbols.at(w.pc) {
                    ui.strong(name);
                }
                ui.label(format!(
                    "Go to {} on core {} at cycle {}",
                    w.stage.name(),
                    w.hart,
                    sim.number(w.cycle)
                ));
                ui.monospace(format!("{:#018x}  ({})", node.value, node.value as i64));
            });
            response.clicked()
        } else {
            ui.label(text);
            false
        }
    };
    let clicked = if node.inputs.is_empty() {
        ui.horizontal(|ui| {
            ui.add_space(ui.spacing().indent);
            row(ui)
        })
        .inner
    } else {
        let id = ui.make_persistent_id(i);
        let state = CollapsingState::load_with_default_open(ui.ctx(), id, depth < 4);
        let (_, header, _) = state.show_header(ui, row).body(|ui| {
            for &child in &node.inputs {
                branch(ui, sim, trace, child, depth + 1, jump);
            }
        });
        header.inner
    };
    if clicked {
        *jump = Some(i);
    }
}
