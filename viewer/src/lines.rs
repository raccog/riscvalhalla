//! How one line of memory moves between the cores' data caches: a view below the stages. Time
//! goes down. Each core has a lane that shows what its cache has of the line, and each row
//! says what happened to it, who wanted that, and why the others did what they did.

use std::collections::BTreeMap;

use eframe::egui::text::{LayoutJob, TextFormat, TextWrapping};
use eframe::egui::{
    Align2, Button, Color32, CornerRadius, CursorIcon, FontId, Grid, Key, Label, Painter, Pos2,
    Rect, RichText, ScrollArea, Sense, Shape, Stroke, TextEdit, Ui, pos2, vec2,
};
use riscvalhalla::rtl::contents::LineState;
use riscvalhalla::rtl::lines::{Access, By, Happening, Lines, Supply, What};

use crate::app::{Palette, instruction, mono};
use crate::memory::{key, state_name};
use crate::names::Names;
use crate::ram::physical;
use crate::sim::Sim;
use crate::words::Status;

/// Where to go from what is shown.
pub enum Go {
    /// Back to a cycle.
    To(u64),
    /// On to the next change of the line.
    Next(u64),
}

#[derive(Default)]
pub struct LineView {
    /// The physical address of the line that is shown, or none for a list to choose from.
    line: Option<u64>,
    typed: String,
    error: Option<String>,
}

/// The line that an address is in.
fn line_of(addr: u64) -> u64 {
    addr & !(Lines::SIZE - 1)
}

/// What the cores wanted of a line, by name, and the most wanted first. What starts the line
/// may be something else.
fn wanted<'a>(names: &Names, all: impl Iterator<Item = &'a Happening>) -> String {
    const NAMED: usize = 3;
    let mut addrs: BTreeMap<u64, usize> = BTreeMap::new();
    for happening in all.filter(|happening| happening.what != What::Evicted) {
        *addrs.entry(happening.access.addr).or_default() += 1;
    }
    // Each with the first place in it that was wanted.
    let mut found: Vec<(String, usize)> = Vec::new();
    for (addr, count) in addrs {
        let Some(name) = names.at(addr) else { continue };
        let variable = |name: &str| name.rsplit_once("+0x").map_or(name, |(name, _)| name).len();
        let is_same = |known: &str| known[..variable(known)] == name[..variable(&name)];
        match found.iter_mut().find(|(known, _)| is_same(known)) {
            Some((_, all)) => *all += count,
            None => found.push((name, count)),
        }
    }
    found.sort_by_key(|(_, count)| std::cmp::Reverse(*count));
    let shown: Vec<_> = found.iter().take(NAMED).map(|(name, _)| &name[..]).collect();
    match found.len() - shown.len() {
        0 => shown.join(", "),
        more => format!("{} and {more} more", shown.join(", ")),
    }
}

// -------------------------------------------------------------------- words

fn capital(text: &str) -> String {
    let (first, rest) = text.split_at(1);
    first.to_uppercase() + rest
}

fn title(names: &Names, happening: &Happening) -> String {
    let Access { hart, by, addr, .. } = happening.access;
    let at = names.at(addr).unwrap_or_else(|| format!("{addr:x}"));
    match (happening.what, by) {
        (What::Evicted, _) => format!("Core {hart} makes room for {at}"),
        (_, By::Load) => format!("Core {hart} loads from {at}"),
        (_, By::Store) => format!("Core {hart} stores to {at}"),
        (_, By::Reserve) => format!("Core {hart} loads from {at} and reserves it"),
        (_, By::Conditional) => format!("Core {hart} stores to {at}, which it had reserved"),
        (_, By::Fails) => format!("Core {hart} has lost its reservation of {at}"),
        (_, By::Atomic) => format!("Core {hart} changes {at} atomically"),
        (_, By::Ask) => format!("Core {hart} asks whether it may write to {at}"),
        (_, By::FetchWalk | By::DataWalk) => format!("Core {hart} reads the page table at {at}"),
        (_, By::Fetch) => format!("Core {hart} fetches instructions from {at}"),
    }
}

/// The instruction, or what else it is for.
fn on_behalf(access: &Access) -> String {
    match access.by {
        By::FetchWalk => format!("to fetch from page {:x}", access.pc),
        By::DataWalk => format!("to load or store in page {:x}", access.pc),
        By::Fetch => String::new(),
        _ => instruction(access.insn, access.fetched, access.pc),
    }
}

/// What the caches did, and why.
fn explanation(happening: &Happening) -> String {
    let hart = happening.access.hart;
    let mut says: Vec<String> = Vec::new();
    // The others that had the line, and those that only have a reservation on it.
    let holders = || {
        let snoops = happening.snoops.iter();
        snoops.filter(|snoop| snoop.from != LineState::Invalid)
    };
    let reserved = || {
        let snoops = happening.snoops.iter().filter(|snoop| snoop.reserved);
        snoops.map(|snoop| snoop.hart)
    };
    let was_heard = !happening.snoops.is_empty() || happening.done.is_some();
    let from = happening.supply.map(|(_, supply)| match supply {
        Supply::Shared => "It comes from the shared cache.",
        Supply::Ahead => "It comes from the shared cache, which was reading it ahead.",
        Supply::Memory => "It comes from memory, as the shared cache does not have it either.",
    });
    match happening.what {
        What::Alone => says.push(
            "It has the line exclusive: no other core has it, so it can store without asking \
             anyone."
                .into(),
        ),
        What::Evicted => {
            let set = happening.access.addr >> 6 & 63;
            says.push(format!("All four ways of set {set} are in use."));
            says.push(match happening.had {
                LineState::Modified => {
                    "This line has to go. It is modified, so the shared cache gets it back.".into()
                }
                had => format!(
                    "This line has to go. It is {}, so nothing is lost, and nobody is told.",
                    state_name(had)
                ),
            });
        }
        What::Read => {
            says.push("It does not have the line, and asks to read it.".into());
            for snoop in holders() {
                let other = snoop.hart;
                says.push(match snoop.from {
                    LineState::Modified => format!(
                        "Core {other} has it modified, so it sends the line and keeps it as \
                         shared. The shared cache gets a copy too."
                    ),
                    LineState::Exclusive => {
                        format!("Core {other} had it exclusive, and has to share it from now on.")
                    }
                    _ => format!("Core {other} has it shared, and keeps it."),
                });
            }
            says.extend(from.map(String::from));
            if holders().next().is_none() && was_heard && !happening.failed {
                match reserved().next() {
                    Some(other) => says.push(format!(
                        "No other core has it, but core {other} has reserved it. If core {hart} \
                         had it exclusive, core {other} would not hear of a store. So it is shared."
                    )),
                    None => says.push("No other core has it, so it is exclusive.".into()),
                }
            }
        }
        What::Write => {
            says.push("It does not have the line, and asks for it to write.".into());
            for snoop in holders() {
                let other = snoop.hart;
                says.push(match snoop.from {
                    LineState::Modified => format!(
                        "Core {other} has it modified, so it sends the line and gives it up."
                    ),
                    from => format!("Core {other} had it {}, and gives it up.", state_name(from)),
                });
            }
            if holders().next().is_none() && was_heard {
                says.push("No other core has it.".into());
            }
            says.extend(from.map(String::from));
        }
        What::Upgrade => {
            says.push(
                "It has the line, but shared, and only one core may write to a line at a time."
                    .into(),
            );
            for snoop in holders() {
                says.push(format!("Core {} gives it up.", snoop.hart));
            }
            if holders().next().is_none() && was_heard {
                says.push(
                    "No other core has it any more, but it cannot know: a shared line goes \
                     without a word."
                        .into(),
                );
            }
            says.push("No data moves.".into());
        }
        What::Fetch => {
            says.push("Instruction caches have no part in this, so no state changes.".into());
            if let Some(other) = happening.sender() {
                says.push(format!(
                    "Core {other}'s data cache sends the line, as it has it modified."
                ));
            }
            says.extend(from.map(String::from));
        }
    }
    if matches!(happening.what, What::Write | What::Upgrade) {
        for other in reserved() {
            says.push(format!("Core {other} loses its reservation."));
        }
    }
    if happening.failed {
        says.push("There is no memory there.".into());
    } else if happening.done.is_none() {
        says.push("This is still under way.".into());
    }
    says.join(" ")
}

/// What was done in which cycle.
fn steps(happening: &Happening) -> Vec<(u64, String)> {
    let hart = happening.access.hart;
    let mut steps = Vec::new();
    let between = |from, to| match from == to {
        true => format!("still {}", held(to)),
        false => format!("from {} to {}", held(from), held(to)),
    };
    if !matches!(happening.what, What::Alone | What::Evicted) {
        let text = format!("the interconnect takes core {hart}'s request");
        steps.push((happening.cycle, text));
        for snoop in &happening.snoops {
            let text = format!("core {}: {}", snoop.hart, between(snoop.from, snoop.to));
            steps.push((snoop.cycle, text));
        }
        if let Some((cycle, _)) = happening.supply {
            steps.push((cycle, "the shared cache takes the request".into()));
        }
    }
    if let Some((cycle, to)) = happening.done {
        let text = match happening.what {
            What::Fetch => format!("core {hart}'s instruction cache has it"),
            _ => format!("core {hart}: {}", between(happening.had, to)),
        };
        steps.push((cycle, text));
    }
    if let Some(cycle) = happening.written {
        steps.push((cycle, "the shared cache takes the line".into()));
    }
    steps.sort_by_key(|(cycle, _)| *cycle);
    steps
}

fn held(state: LineState) -> &'static str {
    match state {
        LineState::Invalid => "nothing",
        state => state_name(state),
    }
}

// --------------------------------------------------------------- the states

/// What there is of a line between two rows.
#[derive(Clone, Debug, PartialEq)]
struct Moment {
    /// In the data cache of each core.
    states: Vec<LineState>,
    /// The shared cache or memory has what programs see.
    current: bool,
}

/// Before the first row, and after each.
fn moments(sim: &Sim, line: u64) -> Vec<Moment> {
    let holds = |hart: usize| {
        let mut lines = sim.contents().harts[hart].caches[1].iter().flatten();
        let found = lines.find(|l| l.is_valid() && l.addr == line);
        found.map_or(LineState::Invalid, |l| l.state())
    };
    let mut states: Vec<_> = (0..sim.config.harts).map(holds).collect();
    // What the caches have now is sure, and what was before the first row is not known.
    let mut all = vec![states.clone()];
    for happening in sim.lines().of(line).rev() {
        for change in happening.changes() {
            states[change.hart] = change.from;
        }
        all.push(states.clone());
    }
    all.reverse();
    let mut current = !all[0].contains(&LineState::Modified);
    let mut out = Vec::with_capacity(all.len());
    let mut happenings = sim.lines().of(line);
    for (row, states) in all.into_iter().enumerate() {
        if row > 0
            && let Some(happening) = happenings.next()
        {
            current &= !happening.changes().any(|c| c.to == LineState::Modified);
            current |= happening.written.is_some();
        }
        out.push(Moment { states, current });
    }
    out
}

// -------------------------------------------------------------------- view

const ROW: f32 = 68.0;
const TIME: f32 = 92.0;
const LANE: f32 = 112.0;
const BAR: f32 = 68.0;
/// Where in a row the request goes out, the line moves, and it goes to the shared cache.
const ASKS: f32 = 13.0;
const MOVES: f32 = 25.0;
const WRITES: f32 = 37.0;

impl LineView {
    /// Shows the line that a physical address is in.
    pub fn choose(&mut self, addr: u64) {
        self.line = Some(line_of(addr));
        self.typed = format!("{:x}", line_of(addr));
        self.error = None;
    }

    pub(crate) fn show(&mut self, ui: &mut Ui, sim: &Sim, hart: usize) -> Option<Go> {
        let go = self.controls(ui, sim, hart);
        if let Some(error) = &self.error {
            ui.colored_label(Palette::of(ui).status(Status::Dropped), error);
        }
        match self.line {
            Some(line) => timeline(ui, sim, line).or(go),
            None => {
                if let Some(line) = busiest(ui, sim) {
                    self.choose(line);
                }
                go
            }
        }
    }

    fn controls(&mut self, ui: &mut Ui, sim: &Sim, hart: usize) -> Option<Go> {
        let mut go = None;
        ui.horizontal_wrapped(|ui| {
            ui.label("Line at");
            let edit = TextEdit::singleline(&mut self.typed)
                .hint_text("Register, variable or address")
                .desired_width(200.0);
            let hint = "Such as sp, a0+18, a variable or 80001000. Numbers are hexadecimal. It \
                        stays with the line that is there now.";
            let edit = ui.add(edit).on_hover_text(hint);
            if edit.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                match physical(sim, hart, &self.typed) {
                    Ok(addr) => {
                        self.line = Some(line_of(addr));
                        self.error = None;
                    }
                    Err(message) => self.error = Some(message),
                }
            }
            let list = ui.add_enabled(self.line.is_some(), Button::new("Choose a line"));
            if list
                .on_hover_text("The lines that have moved the most")
                .clicked()
            {
                *self = Self::default();
            }
            let Some(line) = self.line else { return };
            ui.separator();
            let last = sim.lines().last_change(line, sim.cycles());
            let back = ui.add_enabled(last.is_some(), Button::new("Previous change"));
            if back
                .on_hover_text("Goes back to when a data cache last changed what it has of the line")
                .clicked()
            {
                go = last.map(Go::To);
            }
            let next = ui.add_enabled(sim.ended.is_none(), Button::new("Next change"));
            if next
                .on_hover_text("Runs until a data cache changes what it has of the line")
                .clicked()
            {
                go = Some(Go::Next(line));
            }
        });
        go
    }
}

/// The lines that went from core to core the most. Returns the one that was clicked on.
fn busiest(ui: &mut Ui, sim: &Sim) -> Option<u64> {
    const SHOWN: usize = 100;
    let several = sim.config.harts > 1;
    let mut all: Vec<_> = (sim.lines().all())
        .map(|(line, all)| {
            let moves = all.iter().filter(|h| h.is_between_cores()).count();
            (moves, all.len(), line)
        })
        .filter(|(moves, ..)| *moves > 0 || !several)
        .collect();
    all.sort_by_key(|&(moves, count, line)| (std::cmp::Reverse((moves, count)), line));
    if all.is_empty() {
        ui.weak(match several {
            true => "No core has taken a line from the other yet, or made it share one.",
            false => "No line has been in a cache yet.",
        });
        return None;
    }
    ui.weak(
        "Lines that one core took from the other, or made it share. Click on one to see how it \
         went.",
    );
    let mut clicked = None;
    let names = Names::of(sim);
    ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        let grid = Grid::new("lines").num_columns(4).striped(true);
        grid.spacing(vec2(20.0, 4.0)).show(ui, |ui| {
            for title in ["Line", "Between cores", "In all", "What the cores wanted"] {
                ui.weak(title);
            }
            ui.end_row();
            for &(moves, count, line) in all.iter().take(SHOWN) {
                if ui.link(mono(format!("{line:x}"))).clicked() {
                    clicked = Some(line);
                }
                ui.label(moves.to_string());
                ui.label(count.to_string());
                ui.label(mono(wanted(&names, sim.lines().of(line))));
                ui.end_row();
            }
        });
        if all.len() > SHOWN {
            ui.weak(format!("and {} more", all.len() - SHOWN));
        }
    });
    clicked
}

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

fn timeline(ui: &mut Ui, sim: &Sim, line: u64) -> Option<Go> {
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
                        let bar = Rect::from_x_y_ranges(
                            x - BAR / 2.0..=x + BAR / 2.0,
                            y(from)..=y(to),
                        );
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
