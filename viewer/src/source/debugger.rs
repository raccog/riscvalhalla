//! The selected core's stack, and the arguments and locals of one frame.
use eframe::egui::{Align, Button, Label, Layout, RichText, ScrollArea, Ui, vec2};

use super::{
    Location, current, name, stack,
    variables::{Scope, Variable},
};
use crate::app::{Palette, mono};
use crate::paging::Space;
use crate::ram::Reader;
use crate::sim::Sim;

#[derive(Default)]
pub(super) struct Debugger {
    selected: usize,
    key: Option<(usize, u64, u64)>,
    stack: Vec<stack::Frame>,
    variables: Vec<Variable>,
}

// Omit generic arguments before shortening a qualified Rust function name.
// Otherwise a type parameter such as Option<&thread::Thread> hides the name.
fn short_name(function: &str) -> &str {
    let mut depth = 0;
    let mut end = function.len();
    for (i, c) in function.char_indices().rev() {
        match c {
            '>' => depth += 1,
            '<' if depth > 0 => {
                depth -= 1;
                if depth == 0 && function.ends_with('>') {
                    end = i;
                    break;
                }
            }
            ':' if depth == 0 => break,
            _ => {}
        }
    }
    let name = function[..end]
        .trim_end_matches(':')
        .rsplit("::")
        .next()
        .unwrap_or_default();
    if name.is_empty() { function } else { name }
}

impl Debugger {
    pub fn show(&mut self, ui: &mut Ui, sim: &Sim, hart: usize, running: bool) -> Option<Location> {
        let palette = Palette::of(ui);
        ui.horizontal(|ui| {
            ui.strong("Call stack");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.colored_label(palette.pick(0x84c9ff, 0x165582), format!("Core {hart}"));
            });
        });
        ui.separator();
        if running {
            ui.weak("Pause to inspect frames and variables.");
            return None;
        }
        let Some((t, _)) = current(sim.timeline(hart)) else {
            ui.weak("Waiting for an instruction.");
            return None;
        };
        let key = (hart, sim.cycles(), t.pc);
        let mut changed = self.key != Some(key);
        if changed {
            self.stack = stack::frames(sim, hart, t.pc);
            self.key = Some(key);
            self.selected = 0;
        }
        let mut jump = None;
        let mut stack_scroll = ScrollArea::vertical().id_salt("stack");
        if changed {
            stack_scroll = stack_scroll.vertical_scroll_offset(0.0);
        }
        stack_scroll
            .max_height(ui.available_height() * 0.40)
            .show(ui, |ui| {
                for (i, frame) in self.stack.iter().enumerate() {
                    let function = short_name(&frame.function);
                    let title = format!("#{i}   {function}");
                    let response = ui.add_sized(
                        vec2(ui.available_width(), 21.0),
                        Button::selectable(self.selected == i, title)
                            .right_text(if frame.inline { "inline" } else { " " })
                            .truncate(),
                    );
                    if response
                        .on_hover_text(format!("{}\n0x{:x}", frame.function, frame.pc))
                        .clicked()
                    {
                        self.selected = i;
                        changed = true;
                        jump = frame.location.clone();
                    }
                    if let Some(at) = &frame.location {
                        ui.horizontal(|ui| {
                            ui.add_space(20.0);
                            ui.add(
                                Label::new(
                                    RichText::new(format!(
                                        "{}  ·  line {}",
                                        name(&at.file),
                                        at.line
                                    ))
                                    .size(12.0)
                                    .color(palette.pick(0xa5adba, 0x536270)),
                                )
                                .truncate(),
                            )
                            .on_hover_text(at.file.display().to_string());
                        });
                    }
                }
            });
        let frame = &self.stack[self.selected];
        if changed {
            self.variables.clear();
            if let Some(lines) = stack::lines_at(sim, frame.pc)
                && let Some(unit) = lines.context.find_dwarf_and_unit(frame.pc).skip_all_loads()
            {
                let memory = Reader::new(sim, &sim.registers(hart), Space::Core, false);
                self.variables = Scope {
                    unit,
                    frame,
                    memory: &memory,
                }
                .variables();
            }
        }
        ui.separator();
        ui.horizontal(|ui| {
            ui.strong("Variables");
            ui.weak(format!("Frame #{}", self.selected));
        });
        ScrollArea::vertical()
            .id_salt(("variables", hart, self.selected))
            .auto_shrink(false)
            .show(ui, |ui| {
                if self.variables.is_empty() {
                    ui.weak("No arguments or locals in the debug information for this location.");
                }
                for (argument, title) in [(true, "Arguments"), (false, "Locals")] {
                    let mut vars = self
                        .variables
                        .iter()
                        .filter(|v| v.argument == argument)
                        .peekable();
                    if vars.peek().is_none() {
                        continue;
                    }
                    ui.add_space(4.0);
                    ui.colored_label(palette.pick(0x94c5fb, 0x1b578d), title);
                    for (i, var) in vars.enumerate() {
                        ui.push_id((frame.die, argument, i), |ui| variable(ui, var));
                    }
                }
            });
        jump
    }
}

fn variable(ui: &mut Ui, var: &Variable) {
    let palette = Palette::of(ui);
    let value = if var.value.contains("unavailable") {
        RichText::new(&var.value).small().weak()
    } else {
        mono(&var.value).color(palette.pick(0x74d9bb, 0x00634d))
    };
    let row = ui.horizontal(|ui| {
        ui.add(Label::new(mono(&var.name).strong()).truncate());
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.add(Label::new(value).truncate());
        });
    });
    row.response.on_hover_text(format!(
        "{}  {}\n{}  {}",
        var.name, var.kind, var.value, var.storage
    ));
    let detail = if var.storage.is_empty() {
        var.kind.clone()
    } else {
        format!("{}  ·  {}", var.storage, var.kind)
    };
    if !var.children.is_empty() {
        eframe::egui::CollapsingHeader::new(
            RichText::new(&detail)
                .size(12.0)
                .color(palette.pick(0xa5adba, 0x536270)),
        )
        .id_salt("members")
        .show(ui, |ui| {
            for (i, child) in var.children.iter().enumerate() {
                ui.push_id(i, |ui| variable(ui, child));
            }
        })
        .header_response
        .on_hover_text(detail);
    } else if !detail.is_empty() {
        ui.add(
            Label::new(
                RichText::new(&detail)
                    .size(12.0)
                    .color(palette.pick(0xa5adba, 0x536270)),
            )
            .truncate(),
        )
        .on_hover_text(detail);
    }
    ui.add_space(3.0);
}
