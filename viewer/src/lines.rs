//! How one line of memory moves between the cores' data caches: a view below the stages. Time
//! goes down. Each core has a lane that shows what its cache has of the line, and each row
//! says what happened to it, who wanted that, and why the others did what they did.

mod timeline;

use timeline::*;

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
    let shown: Vec<_> = found
        .iter()
        .take(NAMED)
        .map(|(name, _)| &name[..])
        .collect();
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
                .on_hover_text(
                    "Goes back to when a data cache last changed what it has of the line",
                )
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
