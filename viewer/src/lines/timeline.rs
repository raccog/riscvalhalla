use super::*;

fn legend(ui: &mut Ui, sim: &Sim, names: &Names, line: u64) {
    let palette = Palette::of(ui);
    ui.horizontal(|ui| {
        ui.label(mono(format!("{line:x} to {:x}", line + Lines::SIZE - 1)).strong());
        let wanted = wanted(names, sim.lines().of(line));
        if !wanted.is_empty() {
            let hint = "What the cores wanted of the line";
            (ui.add(Label::new(mono(wanted)).truncate())).on_hover_text(hint);
        }
    });
    ui.horizontal_wrapped(|ui| {
        for (state, text) in [
            (LineState::Modified, "Modified: only here, and newer"),
            (LineState::Exclusive, "Exclusive: only here"),
            (LineState::Shared, "Shared"),
        ] {
            key(ui, palette.line(state), text);
        }
        let ink = ui.visuals().strong_text_color();
        for (dashed, text) in [(false, "The line moves"), (true, "Only a request")] {
            ui.horizontal(|ui| {
                let (rect, _) = ui.allocate_exact_size(vec2(24.0, 11.0), Sense::hover());
                let (from, to) = (rect.left_center(), rect.right_center());
                arrow(ui.painter(), from, to, ink, dashed);
                ui.label(text);
            });
        }
    });
}

fn arrow(painter: &Painter, from: Pos2, to: Pos2, colour: Color32, dashed: bool) {
    const HEAD: f32 = 5.0;
    let stroke = Stroke::new(if dashed { 1.0 } else { 2.0 }, colour);
    if dashed {
        painter.extend(Shape::dashed_line(&[from, to], stroke, 4.0, 3.0));
    } else {
        painter.line_segment([from, to], stroke);
    }
    let back = if to.x > from.x { -HEAD } else { HEAD };
    for side in [-HEAD * 0.8, HEAD * 0.8] {
        painter.line_segment([to, to + vec2(back, side)], stroke);
    }
}

pub(super) fn timeline(ui: &mut Ui, sim: &Sim, line: u64) -> Option<Go> {
    let harts = sim.config.harts;
    let names = Names::of(sim);
    legend(ui, sim, &names, line);
    if !riscvalhalla::rtl::is_cacheable(line) {
        ui.weak("This is not in RAM, so no cache holds it.");
        return None;
    }
    let palette = Palette::of(ui);
    let text_at = TIME + LANE * (harts + 1) as f32;
    let middle = |left: f32, lane: usize| left + TIME + (lane as f32 + 0.5) * LANE;
    let (head, _) = ui.allocate_exact_size(vec2(ui.available_width(), 18.0), Sense::hover());
    let title_font = FontId::proportional(12.5);
    let strong = ui.visuals().strong_text_color();
    let weak = ui.visuals().weak_text_color();
    let titles = (0..harts).map(|hart| format!("Core {hart}"));
    for (lane, title) in titles.chain(["Shared cache, RAM".into()]).enumerate() {
        let at = pos2(middle(head.left(), lane), head.center().y);
        ui.painter()
            .text(at, Align2::CENTER_CENTER, title, title_font.clone(), strong);
    }
    let at = pos2(head.left(), head.center().y);
    ui.painter()
        .text(at, Align2::LEFT_CENTER, "Cycle", title_font.clone(), weak);

    let happenings: Vec<&Happening> = sim.lines().of(line).collect();
    let moments = moments(sim, line);
    let now = sim.cycles();
    let mut go = None;
    ui.spacing_mut().item_spacing.y = 0.0;
    let scroll = ScrollArea::vertical()
        .id_salt(("line", line))
        .stick_to_bottom(true)
        .auto_shrink(false);
    // The last row is the present.
    scroll.show_rows(ui, ROW, happenings.len() + 1, |ui, rows| {
        for row in rows {
            let happening = happenings.get(row).copied();
            let size = vec2(ui.available_width(), ROW);
            let (rect, response) = ui.allocate_exact_size(size, Sense::click());
            let painter = ui.painter_at(rect);
            let is_now = |h: &Happening| h.changes().any(|change| change.cycle == now);
            if happening.is_some_and(is_now) {
                let fill = palette.changed().gamma_multiply(0.6);
                painter.rect_filled(rect, 3.0, fill);
            } else if happening.is_some() && response.hovered() {
                painter.rect_filled(rect, 3.0, ui.visuals().faint_bg_color);
            }

            // What each has before and after.
            let before = &moments[row];
            let after = moments.get(row + 1).unwrap_or(before);
            let y = |offset: f32| rect.top() + offset;
            for lane in 0..=harts {
                let x = middle(rect.left(), lane);
                let look = |moment: &Moment| match moment.states.get(lane) {
                    Some(LineState::Invalid) => None,
                    Some(&state) => Some((palette.line(state), capital(state_name(state)))),
                    None => moment
                        .current
                        .then(|| (palette.pick(0x565b64, 0x868d98), "Current".into())),
                };
                let (was, is) = (look(before), look(after));
                let part = |look: &Option<(Color32, String)>, from: f32, to: f32| match look {
                    Some((colour, _)) => {
                        let bar =
                            Rect::from_x_y_ranges(x - BAR / 2.0..=x + BAR / 2.0, y(from)..=y(to));
                        painter.rect_filled(bar, CornerRadius::ZERO, *colour);
                    }
                    None => {
                        let edge = Stroke::new(1.0, weak.gamma_multiply(0.5));
                        painter.vline(x, y(from)..=y(to), edge);
                    }
                };
                part(&was, 0.0, MOVES);
                part(&is, MOVES, ROW);
                if row == 0 || was != is || happening.is_none() {
                    let (ink, text) = match &is {
                        Some((_, text)) => (Color32::WHITE, text.as_str()),
                        None if lane == harts => (weak, "Old"),
                        None => (weak, "Invalid"),
                    };
                    // Below the arrows, on the ground of its own where there is no bar.
                    let at = pos2(x, y(ROW - 12.0));
                    let font = FontId::proportional(11.5);
                    if is.is_none() {
                        let size = vec2(44.0, 14.0);
                        let ground = Rect::from_center_size(at, size);
                        painter.rect_filled(ground, 0.0, ui.visuals().panel_fill);
                    }
                    painter.text(at, Align2::CENTER_CENTER, text, font, ink);
                }
            }

            let number = |cycle| sim.number(cycle).to_string();
            let font = FontId::monospace(12.0);
            let Some(happening) = happening else {
                let at = pos2(rect.left(), y(MOVES));
                painter.text(at, Align2::LEFT_CENTER, number(now), font, strong);
                let at = pos2(rect.left() + text_at + 8.0, y(MOVES));
                let text = match (sim.lines().forgotten(), happenings.is_empty()) {
                    (0, true) => "Now. No data cache has asked for the line yet.",
                    (_, true) => "Now. Nothing is known to have happened to the line.",
                    _ => "Now.",
                };
                let font = FontId::proportional(13.0);
                painter.text(at, Align2::LEFT_CENTER, text, font, weak);
                continue;
            };
            arrows(&painter, happening, harts, strong, |lane, offset| {
                pos2(middle(rect.left(), lane), y(offset))
            });

            let shown = happening.changes().last();
            let cycle = shown.map_or(happening.cycle, |change| change.cycle);
            let at = pos2(rect.left(), y(MOVES));
            painter.text(at, Align2::LEFT_CENTER, number(cycle), font.clone(), strong);

            let mut job = LayoutJob {
                wrap: TextWrapping {
                    max_width: rect.width() - text_at - 16.0,
                    max_rows: 4,
                    ..TextWrapping::default()
                },
                ..LayoutJob::default()
            };
            let mut add = |text: String, font: FontId, colour| {
                job.append(&text, 0.0, TextFormat::simple(font, colour));
            };
            add(title(&names, happening), FontId::proportional(13.5), strong);
            let behalf = on_behalf(&happening.access);
            add(format!("   {behalf}\n"), font, weak);
            let ink = ui.visuals().text_color();
            add(explanation(happening), FontId::proportional(13.0), ink);
            let text = Rect::from_min_max(
                pos2(rect.left() + text_at + 8.0, rect.top() + 4.0),
                rect.right_bottom(),
            );
            let mut child = ui.new_child(eframe::egui::UiBuilder::new().max_rect(text));
            child.add(Label::new(job).selectable(false));

            let response = response.on_hover_cursor(CursorIcon::PointingHand);
            if response.clicked() && cycle < now {
                go = Some(Go::To(cycle));
            }
            response.on_hover_ui_at_pointer(|ui| details(ui, sim, &names, happening, cycle < now));
        }
    });
    if sim.lines().forgotten() > 0 {
        let cycle = sim.number(sim.lines().forgotten());
        ui.weak(format!("What happened up to cycle {cycle} is not kept."));
    }
    go
}

/// Who asked whom, and where the line went. The lane after the cores' is the shared cache's.
fn arrows(
    painter: &Painter,
    happening: &Happening,
    harts: usize,
    colour: Color32,
    at: impl Fn(usize, f32) -> Pos2,
) {
    let hart = happening.access.hart;
    let draw = |from: usize, to: usize, offset: f32, dashed: bool| {
        let (from, to) = (at(from, offset), at(to, offset));
        // From edge to edge of the bars.
        let inset = vec2((to.x - from.x).signum() * BAR / 2.0, 0.0);
        arrow(painter, from + inset, to - inset, colour, dashed);
    };
    for snoop in &happening.snoops {
        if snoop.from != LineState::Invalid || snoop.reserved {
            draw(hart, snoop.hart, ASKS, true);
        }
    }
    if let Some(sender) = happening.sender() {
        draw(sender, hart, MOVES, false);
    } else if happening.supply.is_some() && !happening.failed {
        draw(harts, hart, MOVES, false);
    }
    if happening.written.is_some() {
        let from = happening.sender().unwrap_or(hart);
        draw(from, harts, WRITES, false);
    }
}

fn details(ui: &mut Ui, sim: &Sim, names: &Names, happening: &Happening, before: bool) {
    let access = &happening.access;
    ui.strong(title(names, happening));
    if access.by.is_instruction() {
        let pc = sim.program.symbols.at_any(access.pc);
        let pc = pc.unwrap_or_else(|| format!("{:x}", access.pc));
        let text = format!("{pc}  {}", on_behalf(access));
        ui.label(mono(text));
    }
    let offset = access.addr % Lines::SIZE;
    if happening.what != What::Evicted {
        ui.label(format!("Bytes {offset} to {} of the line", offset + 7));
    }
    ui.label(explanation(happening));
    for (cycle, text) in steps(happening) {
        ui.label(format!("Cycle {}: {text}", sim.number(cycle)));
    }
    if before {
        ui.label(RichText::new("Click to go back to it.").weak());
    }
}
