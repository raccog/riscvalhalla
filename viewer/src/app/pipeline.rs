use super::*;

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
pub(super) fn diagram(ui: &mut Ui, sim: &Sim, hart: usize) {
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
impl App {
    pub(super) fn fade(&self, ui: &mut Ui) {
        if self.skip().is_some() || self.searching() {
            ui.disable();
        }
    }

    pub(super) fn stages(&self, ui: &mut Ui, sim: &Sim) {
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
}
