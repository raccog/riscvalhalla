//! What the cycles of a core went to, over time, and the graphs of it. Each cycle finishes an
//! instruction, or is charged to the one thing that kept commit from it: see
//! `rtl/tb/cycles.sv`.

use eframe::egui::{
    Align, Color32, Grid, Id, Layout, Rect, RichText, Sense, Stroke, Tooltip, Ui, vec2,
};
use egui_plot::{Bar, BarChart, GridMark, Line, Plot, PlotPoints, PlotResponse};
use riscvalhalla::rtl::probe::Reason;

use crate::app::Palette;
use crate::sim::Sim;
use crate::words;

// ------------------------------------------------------------------- record

/// Cycles by what they went to, since the core began.
#[derive(Debug, Clone, PartialEq)]
pub struct Costs {
    cycles: [u64; Reason::ALL.len()],
    /// Instructions, traps not included.
    pub finished: u64,
}

impl Default for Costs {
    fn default() -> Self {
        Self {
            cycles: [0; Reason::ALL.len()],
            finished: 0,
        }
    }
}

impl Costs {
    pub fn add(&mut self, reason: Reason) {
        self.cycles[reason as usize] += 1;
    }

    pub fn of(&self, reason: Reason) -> u64 {
        self.cycles[reason as usize]
    }

    pub fn all(&self) -> u64 {
        self.cycles.iter().sum()
    }

    /// Those in which the core did not sleep.
    pub fn awake(&self) -> u64 {
        self.all() - self.of(Reason::Sleep)
    }

    /// Without the cycles asleep. None if nothing finished.
    pub fn per_instruction(&self) -> Option<f64> {
        (self.finished > 0).then(|| self.awake() as f64 / self.finished as f64)
    }

    /// What was added since.
    fn since(&self, before: &Self) -> Self {
        let mut costs = self.clone();
        for (now, before) in costs.cycles.iter_mut().zip(before.cycles) {
            *now -= before;
        }
        costs.finished -= before.finished;
        costs
    }

    fn of_group(&self, group: &Group) -> u64 {
        group.reasons.iter().map(|&reason| self.of(reason)).sum()
    }
}

/// How many points a record has at most. Then every second one goes.
const MOST: usize = 4096;
const FIRST_WIDTH: u64 = 64;

/// What the sums were after every so many cycles. As they are sums, those from after the
/// place that a core goes back to can just be dropped: the rest is still right, and the core
/// makes the same ones again.
#[derive(Debug, Clone)]
pub struct Record {
    width: u64,
    sums: Vec<Costs>,
}

impl Default for Record {
    fn default() -> Self {
        Self {
            width: FIRST_WIDTH,
            sums: Vec::new(),
        }
    }
}

impl Record {
    /// To be told of every cycle, which are counted from 1.
    pub fn observe(&mut self, cycle: u64, costs: &Costs) {
        if !cycle.is_multiple_of(self.width) {
            return;
        }
        self.sums.push(costs.clone());
        if self.sums.len() == MOST {
            let mut n = 0;
            self.sums.retain(|_| {
                n += 1;
                n % 2 == 0
            });
            self.width *= 2;
        }
    }

    pub fn go_back(&mut self, cycle: u64) {
        self.sums.truncate((cycle / self.width) as usize);
    }

    /// The cycles from `from` to `to` in at most about this many parts of the same length.
    /// The last ends at `now`, where the sums are `costs`, if it gets that far.
    pub fn parts(&self, from: u64, to: u64, most: u64, now: u64, costs: &Costs) -> Vec<Part> {
        let to = to.min(now);
        let points = to.saturating_sub(from) / self.width;
        // Powers of two, so that the parts stay where they are as more come.
        let length = self.width * points.div_ceil(most.max(1)).max(1).next_power_of_two();
        let zero = Costs::default();
        let sum_at = |cycle: u64| match (cycle / self.width) as usize {
            _ if cycle >= now => costs,
            0 => &zero,
            n => self.sums.get(n - 1).unwrap_or(costs),
        };
        let mut parts = Vec::new();
        let mut start = from / length * length;
        while start < to {
            let end = (start + length).min(now);
            parts.push(Part {
                start,
                end,
                costs: sum_at(end).since(sum_at(start)),
            });
            start += length;
        }
        parts
    }
}

#[derive(Debug, Clone)]
pub struct Part {
    pub start: u64,
    pub end: u64,
    pub costs: Costs,
}

// ------------------------------------------------------------------- groups

pub struct Group {
    pub name: &'static str,
    pub reasons: &'static [Reason],
    /// In dark mode and in light. The order of the colours is one in which neighbours can be
    /// told apart by those who do not see all colours.
    colour: (u32, u32),
}

/// In the order in which they are stacked. What is missing to 100% is sleep.
pub const GROUPS: &[Group] = &[
    Group {
        name: "Finished an instruction",
        reasons: &[Reason::Retired],
        colour: (0x55585e, 0xc9ccd1),
    },
    Group {
        name: "Data cache",
        reasons: &[
            Reason::LoadMiss,
            Reason::StoreMiss,
            Reason::DataCacheBusy,
            Reason::Atomic,
            Reason::Misaligned,
        ],
        colour: (0x338ced, 0x257de0),
    },
    Group {
        name: "Fetching instructions",
        reasons: &[Reason::InstructionMiss, Reason::Fetch],
        colour: (0xe76624, 0xf47230),
    },
    Group {
        name: "TLB misses",
        reasons: &[Reason::InstructionTlb, Reason::DataTlb],
        colour: (0x00a888, 0x00b894),
    },
    Group {
        name: "Wrong branch guesses",
        reasons: &[
            Reason::BranchWrong,
            Reason::BranchUnknown,
            Reason::JumpUnknown,
            Reason::ReturnWrong,
            Reason::IndirectWrong,
            Reason::Misplaced,
        ],
        colour: (0xd28e05, 0xf2a600),
    },
    Group {
        name: "Results not ready",
        reasons: &[
            Reason::UseLoad,
            Reason::UseMultiply,
            Reason::UseBits,
            Reason::UseFloat,
            Reason::UseOther,
            Reason::Serial,
            Reason::Divide,
            Reason::Float,
        ],
        colour: (0xe24d8b, 0xee7fac),
    },
    Group {
        name: "Devices",
        reasons: &[Reason::Device],
        colour: (0x0aac23, 0x008a17),
    },
    Group {
        name: "Traps and restarts",
        reasons: &[Reason::Trap, Reason::Refetch, Reason::System],
        colour: (0x9887ef, 0x6a4ce2),
    },
];

impl Group {
    fn colour(&self, ui: &Ui) -> Color32 {
        Palette::of(ui).pick(self.colour.0, self.colour.1)
    }
}

// --------------------------------------------------------------------- view

/// Bars across the graph.
const BARS: u64 = 110;
const LEGEND: f32 = 250.0;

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_have_each_reason_once() {
        let mut grouped: Vec<_> = GROUPS.iter().flat_map(|group| group.reasons).collect();
        grouped.push(&Reason::Sleep);
        grouped.sort_by_key(|&&reason| reason as usize);
        assert_eq!(grouped, Reason::ALL.iter().collect::<Vec<_>>());
    }

    /// Long enough that points have been dropped, and with a way back over that.
    #[test]
    fn parts_add_up() {
        let mut record = Record::default();
        let mut costs = Costs::default();
        let reason = |cycle: u64| Reason::ALL[(cycle / 1000 % 29) as usize];
        let end = FIRST_WIDTH * MOST as u64 * 3 + 17;
        let mut kept = None;
        for cycle in 1..=end {
            costs.add(reason(cycle));
            costs.finished += cycle % 3 / 2;
            record.observe(cycle, &costs);
            if cycle == end / 5 {
                kept = Some((cycle, costs.clone()));
            }
        }
        let check = |record: &Record, now: u64, costs: &Costs| {
            for (from, to, most) in [(0, now, 100), (0, now, 1), (now / 3, now / 2, 40)] {
                let parts = record.parts(from, to, most, now, costs);
                assert!(parts[0].start <= from && parts.last().unwrap().end >= to);
                assert!(parts.len() as u64 <= most + 2);
                for (part, next) in parts.iter().zip(&parts[1..]) {
                    assert_eq!(part.end, next.start);
                }
                for part in &parts {
                    let mut there = Costs::default();
                    for cycle in part.start + 1..=part.end {
                        there.add(reason(cycle));
                        there.finished += cycle % 3 / 2;
                    }
                    assert_eq!(part.costs, there);
                }
            }
        };
        check(&record, end, &costs);
        let (now, costs) = kept.unwrap();
        record.go_back(now);
        check(&record, now, &costs);
    }
}
