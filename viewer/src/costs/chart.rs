use super::*;

/// The cycles that a graph shows: all of them until it is moved.
fn shown(plot: &egui_plot::PlotUi, now: u64) -> (u64, u64) {
    let bounds = plot.plot_bounds();
    if plot.auto_bounds().x || !bounds.is_valid() {
        return (0, now);
    }
    let within = |x: f64| (x.max(0.0) as u64).min(now);
    (within(bounds.min()[0]), within(bounds.max()[0].ceil()))
}

/// At most five marks from 0 on, as far apart as 1, 2 or 5 times a power of ten.
fn few_marks(top: f64) -> Vec<GridMark> {
    let least = (top / 5.0).max(0.1);
    let power = 10f64.powf(least.log10().floor());
    let step = [1.0, 2.0, 5.0, 10.0].map(|n| n * power);
    let step = step
        .into_iter()
        .find(|&step| step >= least)
        .unwrap_or(least);
    let marks = (0..=(top / step) as u32).map(|n| GridMark {
        value: step * n as f64,
        step_size: step,
    });
    marks.collect()
}

/// A number of cycles for an axis, such as 1.5M.
fn short(cycles: f64) -> String {
    match cycles {
        1e6.. => format!("{}M", cycles / 1e6),
        1e4.. => format!("{}K", cycles / 1e3),
        _ => format!("{cycles}"),
    }
}

fn percent(part: u64, all: u64) -> String {
    format!("{:.1}%", 100.0 * part as f64 / all.max(1) as f64)
}

/// Both graphs have the same cycles, and move together.
fn plot<'a>(ui: &Ui, name: &str, height: f32, now: u64) -> Plot<'a> {
    let linked = Id::unique("costs over time");
    Plot::new(name.to_string())
        .height(height)
        .link_axis(linked, [true, false])
        .link_cursor(linked, [true, false])
        .set_margin_fraction(vec2(0.0, 0.0))
        .allow_zoom([true, false])
        .allow_drag([true, false])
        .allow_scroll([true, false])
        .allow_boxed_zoom(false)
        .show_background(false)
        .show_x(false)
        .show_y(false)
        .show_grid([false, true])
        .grid_fade(0.0)
        .grid_color(
            ui.visuals()
                .widgets
                .noninteractive
                .bg_stroke
                .color
                .gamma_multiply(0.6),
        )
        .x_axis_formatter(|mark, _| short(mark.value))
        .y_axis_min_width(42.0)
        .include_x(0.0)
        .include_x(now as f64)
        .include_y(0.0)
}

pub fn show(ui: &mut Ui, sim: &Sim, hart: usize) {
    let now = sim.cycles() - sim.began;
    if now == 0 {
        ui.weak("Nothing has run yet.");
        return;
    }
    let harts = sim.config.harts;
    let height = ((ui.available_height() - 90.0) / 2.0).max(90.0);
    let width = ui.available_width() - LEGEND;
    let line = |ui: &Ui, i: usize| match i == hart {
        true => ui.visuals().strong_text_color(),
        false => ui.visuals().weak_text_color(),
    };

    ui.horizontal(|ui| {
        ui.strong("Cycles per instruction");
        ui.weak("Without the cycles asleep.");
        for i in 0..harts {
            ui.add_space(8.0);
            swatch(ui, line(ui, i), 3.0);
            let each = sim.costs(i).per_instruction();
            let each = each.map_or("nothing finished".into(), |each| {
                format!("{each:.2} on average")
            });
            ui.label(format!("Core {i}: {each}"));
        }
    });
    let colours: Vec<Color32> = (0..harts).map(|i| line(ui, i)).collect();
    let response = plot(ui, "cycles per instruction", height, now)
        .width(width)
        .y_grid_spacer(|input| few_marks(input.bounds.1))
        .show(ui, |plot| {
            let (from, to) = shown(plot, now);
            // The core that is shown is drawn last, over the others.
            let order = (0..harts).filter(|&i| i != hart).chain([hart]);
            for i in order {
                let parts = sim.cost_parts(i, from, to, BARS);
                for (n, steps) in steps(&parts).into_iter().enumerate() {
                    let line = Line::new(format!("Core {i}, {n}"), PlotPoints::from(steps));
                    plot.line(
                        line.color(colours[i])
                            .width(2.0)
                            .allow_hover(false)
                            .allow_band(false),
                    );
                }
            }
            (from, to)
        });
    tooltip(ui, &response, |ui, at| {
        for i in 0..harts {
            let part = part_at(sim, i, response.inner, at)?;
            if i == 0 {
                ui.strong(cycles(&part));
            }
            let costs = &part.costs;
            let each = costs.per_instruction();
            let text = match each {
                Some(each) => format!("{each:.2}, {} instructions", costs.finished),
                None if costs.awake() == 0 => "asleep".into(),
                None => "nothing finished".into(),
            };
            ui.label(format!("Core {i}: {text}"));
        }
        Some(())
    });

    ui.add_space(4.0);
    ui.horizontal(|ui| {
        ui.strong(match harts {
            1 => "Where the cycles went".to_string(),
            _ => format!("Where the cycles of core {hart} went"),
        });
        ui.weak("What is missing to 100% is sleep. Drag to move, Ctrl or Cmd and scroll to zoom, double-click for all.");
    });
    ui.horizontal_top(|ui| {
        let gap = Stroke::new(1.0, ui.visuals().panel_fill);
        let colours: Vec<Color32> = GROUPS.iter().map(|group| group.colour(ui)).collect();
        let response = plot(ui, "where the cycles went", height, now)
            .width(width)
            .include_y(100.0)
            .y_grid_spacer(|_| {
                let marks = (0..=4).map(|quarter| GridMark {
                    value: 25.0 * quarter as f64,
                    step_size: 25.0,
                });
                marks.collect()
            })
            .y_axis_formatter(|mark, _| format!("{:.0}%", mark.value))
            .show(ui, |plot| {
                let (from, to) = shown(plot, now);
                let parts = sim.cost_parts(hart, from, to, BARS);
                let mut below = vec![0.0; parts.len()];
                for (group, colour) in GROUPS.iter().zip(colours) {
                    let mut bars = Vec::new();
                    for (part, below) in parts.iter().zip(&mut below) {
                        let length = (part.end - part.start) as f64;
                        let share = 100.0 * part.costs.of_group(group) as f64 / length;
                        if share > 0.0 {
                            let middle = part.start as f64 + length / 2.0;
                            let bar = Bar::new(middle, share).width(length).base_offset(*below);
                            bars.push(bar.fill(colour).stroke(gap));
                        }
                        *below += share;
                    }
                    plot.bar_chart(BarChart::new(group.name, bars).allow_hover(false));
                }
                (from, to)
            });
        tooltip(ui, &response, |ui, at| {
            let part = part_at(sim, hart, response.inner, at)?;
            ui.strong(cycles(&part));
            shares(ui, &part.costs);
            Some(())
        });
        // The same for all that the graph shows.
        let (from, to) = response.inner;
        let all = sim.cost_parts(hart, from, to, 1);
        ui.vertical(|ui| {
            let mut sum = Costs::default();
            for part in &all {
                sum.cycles
                    .iter_mut()
                    .zip(part.costs.cycles)
                    .for_each(|(sum, n)| *sum += n);
                sum.finished += part.costs.finished;
            }
            shares(ui, &sum);
        });
    });
}

fn cycles(part: &Part) -> String {
    format!("Cycles {} to {}", part.start + 1, part.end)
}

/// The part under the mouse, cut as the graph has it.
fn part_at(sim: &Sim, hart: usize, (from, to): (u64, u64), at: f64) -> Option<Part> {
    let parts = sim.cost_parts(hart, from, to, BARS);
    parts
        .into_iter()
        .find(|part| at >= part.start as f64 && at < part.end as f64)
}

fn tooltip(
    ui: &Ui,
    plot: &PlotResponse<(u64, u64)>,
    contents: impl FnOnce(&mut Ui, f64) -> Option<()>,
) {
    let Some(mouse) = plot.response.hover_pos() else {
        return;
    };
    let at = plot.transform.value_from_position(mouse).x;
    let is_dragged = ui.input(|input| input.pointer.any_down());
    if at >= 0.0 && !is_dragged {
        Tooltip::for_widget(&plot.response)
            .at_pointer()
            .show(|ui| contents(ui, at));
    }
}

/// A line for each core, broken where nothing finished: the ends of each step.
fn steps(parts: &[Part]) -> Vec<Vec<[f64; 2]>> {
    let mut lines: Vec<Vec<[f64; 2]>> = vec![Vec::new()];
    for part in parts {
        match part.costs.per_instruction() {
            Some(each) => {
                let line = lines.last_mut().unwrap();
                line.extend([[part.start as f64, each], [part.end as f64, each]]);
            }
            None if lines.last().is_some_and(Vec::is_empty) => {}
            None => lines.push(Vec::new()),
        }
    }
    lines.retain(|line| !line.is_empty());
    lines
}

fn swatch(ui: &mut Ui, colour: Color32, height: f32) {
    let (rect, _) = ui.allocate_exact_size(vec2(12.0, 12.0), Sense::hover());
    let mark = Rect::from_center_size(rect.center(), vec2(12.0, height));
    ui.painter().rect_filled(mark, 2.0, colour);
}

/// The groups with their colours, from the top of the stack down, and what each is made of.
fn shares(ui: &mut Ui, costs: &Costs) {
    let all = costs.all();
    ui.spacing_mut().item_spacing.y = 2.0;
    Grid::new("shares")
        .num_columns(3)
        .min_col_width(0.0)
        .show(ui, |ui| {
            let right = |ui: &mut Ui, text: RichText| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| ui.label(text));
            };
            ui.label("");
            ui.label("Asleep");
            right(ui, percent(costs.of(Reason::Sleep), all).into());
            ui.end_row();
            for group in GROUPS.iter().rev() {
                swatch(ui, group.colour(ui), 12.0);
                ui.label(group.name).on_hover_ui(|ui| {
                    for &reason in group.reasons {
                        let part = percent(costs.of(reason), all);
                        match reason {
                            Reason::Retired => ui.label(format!("{} instructions", costs.finished)),
                            _ => ui.label(format!("{part} waiting for {}", words::reason(reason))),
                        };
                    }
                });
                right(ui, percent(costs.of_group(group), all).into());
                ui.end_row();
            }
        });
}
