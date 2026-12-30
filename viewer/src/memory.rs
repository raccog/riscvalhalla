//! What the caches, the TLBs and the branch predictor hold: a view for each, below the
//! stages. Those of memory itself and of traps are in `ram.rs` and `traps.rs`. It is what the
//! last cycle left, and what has changed since the last step stands out.

use eframe::egui::{
    Align2, Color32, FontId, Grid, Pos2, Rect, RichText, ScrollArea, Sense, Stroke, StrokeKind, Ui,
    vec2,
};
use riscvalhalla::rtl::contents::{
    Branch, Count, Flow, HartContents, Line, LineState, SharedCount, SharedLine, Translation,
};

use crate::app::{Palette, mono};
use crate::sim::Sim;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum View {
    Cycles,
    Source,
    Traps,
    Memory,
    Csr,
    Data,
    Instructions,
    Shared,
    Line,
    Tlbs,
    Predictor,
    Performance,
    Os,
}

impl View {
    pub const ALL: [(Self, &str); 13] = [
        (Self::Cycles, "Last cycles"),
        (Self::Source, "Source"),
        (Self::Traps, "Traps"),
        (Self::Memory, "Memory"),
        (Self::Csr, "CSR"),
        (Self::Data, "Data cache"),
        (Self::Instructions, "Instruction cache"),
        (Self::Shared, "Shared cache"),
        (Self::Line, "Line between cores"),
        (Self::Tlbs, "TLBs"),
        (Self::Predictor, "Branch predictor"),
        (Self::Performance, "Performance"),
        (Self::Os, "OS inspection"),
    ];
}

/// The set and way of the line that was clicked on, in each of the core's caches.
pub type Selected = [Option<(usize, usize)>; 2];

pub(crate) fn state_name(state: LineState) -> &'static str {
    match state {
        LineState::Invalid => "empty",
        LineState::Shared => "shared",
        LineState::Exclusive => "exclusive",
        LineState::Modified => "modified",
    }
}

impl Palette {
    pub(crate) fn line(&self, state: LineState) -> Color32 {
        match state {
            LineState::Invalid => self.pick(0x2c2e33, 0xe4e6ea),
            LineState::Shared => self.pick(0x3f74b5, 0x3b74b8),
            LineState::Exclusive => self.pick(0x3c8a5c, 0x2f8050),
            LineState::Modified => self.pick(0xb07a35, 0xa5640f),
        }
    }

    fn edge(&self) -> Color32 {
        self.pick(0xffd84a, 0xd00000)
    }
}

/// `12 fetches (+3)`: how many, and how many of them since the last step.
fn counted(ui: &mut Ui, now: u64, before: u64, what: &str) {
    let mut text = RichText::new(format!("{now} {what}"));
    if now != before {
        text = RichText::new(format!("{now} {what} (+{})", now - before)).strong();
    }
    ui.label(text);
}

fn share(ui: &mut Ui, part: u64, all: u64, what: &str) {
    if all > 0 {
        ui.label(format!("{:.1}% {what}", 100.0 * part as f64 / all as f64));
    }
}

/// A coloured square with what it stands for, which stay together where a line ends.
pub(crate) fn key(ui: &mut Ui, colour: Color32, text: &str) {
    ui.horizontal(|ui| {
        let (rect, _) = ui.allocate_exact_size(vec2(11.0, 11.0), Sense::hover());
        ui.painter().rect_filled(rect, 2.0, colour);
        ui.label(text);
    });
}

fn outline_key(ui: &mut Ui) {
    ui.horizontal(|ui| {
        let (rect, _) = ui.allocate_exact_size(vec2(11.0, 11.0), Sense::hover());
        let edge = Stroke::new(2.0, Palette::of(ui).edge());
        ui.painter()
            .rect_stroke(rect, 2.0, edge, StrokeKind::Inside);
        ui.label("changed in the last step");
    });
}

/// The caches of the cores that have the line at an address, in words.
pub(crate) fn held_by(sim: &Sim, addr: u64) -> Vec<String> {
    let mut out = Vec::new();
    for (hart, contents) in sim.contents().harts.iter().enumerate() {
        for (cache, name) in contents.caches.iter().zip(["instruction", "data"]) {
            let same = |l: &&Line| l.is_valid() && l.addr == addr;
            if let Some(found) = cache.iter().flatten().find(same) {
                let state = match name {
                    "data" => format!(", {}", state_name(found.state())),
                    _ => String::new(),
                };
                out.push(format!("In core {hart}'s {name} cache{state}."));
            }
        }
    }
    out
}

/// A text that stands out if it is about something that has changed.
pub(crate) fn marked(ui: &mut Ui, text: String, changed: bool) {
    let mut text = mono(text);
    if changed {
        text = text.background_color(Palette::of(ui).changed()).strong();
    }
    ui.label(text);
}

// ------------------------------------------------------------ a core's caches

/// `which` is 0 for the instruction cache and 1 for the data cache. Returns the address of a
/// line whose way between the cores someone wants to see.
pub fn cache(
    ui: &mut Ui,
    sim: &Sim,
    hart: usize,
    which: usize,
    selected: &mut Selected,
) -> Option<u64> {
    let palette = Palette::of(ui);
    let (now, before) = (
        &sim.contents().harts[hart],
        &sim.contents_before().harts[hart],
    );
    let is_data = which == 1;
    ui.horizontal_wrapped(|ui| {
        let mut count = |count, what: &str| {
            counted(ui, now.count(count), before.count(count), what);
            ui.separator();
        };
        let (asked, missed) = if is_data {
            count(Count::Accesses, "accesses");
            count(Count::AccessMisses, "misses");
            count(Count::Upgrades, "lines taken from sharers");
            count(Count::Writebacks, "modified lines written back");
            (Count::Accesses, Count::AccessMisses)
        } else {
            count(Count::Fetches, "fetches of 8 bytes");
            count(Count::FetchMisses, "misses");
            (Count::Fetches, Count::FetchMisses)
        };
        let (asked, missed) = (now.count(asked), now.count(missed));
        share(ui, asked.saturating_sub(missed), asked, "hits");
    });
    ui.horizontal_wrapped(|ui| {
        if is_data {
            key(
                ui,
                palette.line(LineState::Modified),
                "Modified: newer than memory",
            );
            key(ui, palette.line(LineState::Exclusive), "Exclusive");
            key(ui, palette.line(LineState::Shared), "Shared");
        } else {
            key(ui, palette.line(LineState::Shared), "Has a line");
        }
        key(ui, palette.line(LineState::Invalid), "Empty");
        outline_key(ui);
        ui.weak("A dot is on the way that goes next.");
    });
    ui.add_space(4.0);

    let lines = &now.caches[which];
    let old = &before.caches[which];
    lines_map(ui, sim, lines, old, is_data, &mut selected[which]);
    ui.add_space(6.0);

    let changed: Vec<(usize, usize)> = (0..64)
        .flat_map(|set| (0..4).map(move |way| (set, way)))
        .filter(|&(set, way)| differs(&lines[set][way], &old[set][way]))
        .collect();
    let mut wanted = None;
    ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        if let Some((set, way)) = selected[which] {
            let line = &lines[set][way];
            line_details(ui, sim, (set, way), line, &old[set][way]);
            if is_data && line.is_valid() {
                let button = ui.small_button("Show how it moved");
                if button.on_hover_text("Between the cores' caches").clicked() {
                    wanted = Some(line.addr);
                }
            }
            ui.add_space(6.0);
        }
        // Of a long run nearly all have changed, and a list of them says nothing.
        const LISTED: usize = 6;
        for &(set, way) in changed.iter().take(LISTED) {
            if selected[which] != Some((set, way)) {
                line_details(ui, sim, (set, way), &lines[set][way], &old[set][way]);
                ui.add_space(6.0);
            }
        }
        if changed.len() > LISTED {
            ui.weak(format!(
                "{} more lines have changed.",
                changed.len() - LISTED
            ));
        } else if changed.is_empty() && selected[which].is_none() {
            ui.weak("No line changed in the last step. Click on one to see what is in it.");
        }
    });
    wanted
}

/// Whether two are of any difference to the program: not in which way goes next, nor in what
/// an empty line had.
fn differs(now: &Line, old: &Line) -> bool {
    let same = now.state() == old.state() && now.addr == old.addr && now.data == old.data;
    !same && (now.is_valid() || old.is_valid())
}

fn lines_map(
    ui: &mut Ui,
    sim: &Sim,
    lines: &[[Line; 4]; 64],
    old: &[[Line; 4]; 64],
    is_data: bool,
    selected: &mut Option<(usize, usize)>,
) {
    const LABEL: f32 = 50.0;
    let palette = Palette::of(ui);
    let cell = ((ui.available_width() - LABEL) / 64.0)
        .clamp(8.0, 20.0)
        .floor();
    let size = vec2(LABEL + 64.0 * cell, 4.0 * cell + 14.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    let painter = ui.painter_at(rect);
    let font = FontId::proportional(11.0);
    let weak = ui.visuals().weak_text_color();
    let origin = rect.min + vec2(LABEL, 14.0);
    for set in (0..64).step_by(8) {
        let at = Pos2::new(origin.x + set as f32 * cell, rect.top());
        let text = if set == 0 {
            "Set 0".into()
        } else {
            set.to_string()
        };
        painter.text(at, Align2::LEFT_TOP, text, font.clone(), weak);
    }
    for way in 0..4 {
        let at = Pos2::new(rect.left(), origin.y + (way as f32 + 0.5) * cell);
        painter.text(
            at,
            Align2::LEFT_CENTER,
            format!("Way {way}"),
            font.clone(),
            weak,
        );
    }
    for (set, ways) in lines.iter().enumerate() {
        for (way, line) in ways.iter().enumerate() {
            let min = origin + vec2(set as f32 * cell, way as f32 * cell);
            let square = Rect::from_min_size(min, vec2(cell, cell)).shrink(1.0);
            painter.rect_filled(square, 2.0, palette.line(line.state()));
            if is_data && line.is_valid() && cell >= 14.0 {
                let letter = match line.state() {
                    LineState::Modified => "M",
                    LineState::Exclusive => "E",
                    _ => "S",
                };
                let at = square.center();
                painter.text(
                    at,
                    Align2::CENTER_CENTER,
                    letter,
                    font.clone(),
                    Color32::WHITE,
                );
            }
            if line.victim {
                let at = square.right_top() + vec2(-3.0, 3.0);
                let ink = if line.is_valid() {
                    Color32::WHITE
                } else {
                    weak
                };
                painter.circle_filled(at, 1.5, ink);
            }
            if differs(line, &old[set][way]) {
                let edge = Stroke::new(2.0, palette.edge());
                painter.rect_stroke(square, 2.0, edge, StrokeKind::Inside);
            }
            if *selected == Some((set, way)) {
                let edge = Stroke::new(2.0, ui.visuals().strong_text_color());
                painter.rect_stroke(square, 2.0, edge, StrokeKind::Outside);
            }
        }
    }

    let under = |at: Pos2| {
        let offset = (at - origin) / cell;
        let inside = offset.x >= 0.0 && offset.y >= 0.0 && offset.x < 64.0 && offset.y < 4.0;
        inside.then_some((offset.x as usize, offset.y as usize))
    };
    if response.clicked() {
        let hit = response.interact_pointer_pos().and_then(under);
        *selected = if hit == *selected { None } else { hit };
    }
    if let Some((set, way)) = response.hover_pos().and_then(under) {
        response.on_hover_ui_at_pointer(|ui| {
            line_details(ui, sim, (set, way), &lines[set][way], &old[set][way]);
        });
    }
}

/// Where a line is, its state and its data, with what there was before.
fn line_details(ui: &mut Ui, sim: &Sim, at: (usize, usize), now: &Line, old: &Line) {
    let describe = |line: &Line| match line.state() {
        LineState::Invalid => "empty".to_string(),
        state => format!("{:x}, {}", line.addr, state_name(state)),
    };
    let mut text = format!("Set {}, way {}: {}", at.0, at.1, describe(now));
    if (now.state(), now.addr) != (old.state(), old.addr) && describe(now) != describe(old) {
        text += &format!(" (was {})", describe(old));
    }
    if let Some(name) = sim.program.symbols.at(now.addr).filter(|_| now.is_valid()) {
        text += &format!(", {name}");
    }
    ui.strong(text);
    if !now.is_valid() {
        return;
    }
    let was_here = old.is_valid() && old.addr == now.addr;
    Grid::new(("line", at, now.addr))
        .num_columns(5)
        .spacing(vec2(12.0, 1.0))
        .show(ui, |ui| {
            for (row, words) in now.data.chunks(4).enumerate() {
                ui.label(mono(format!("{:x}", now.addr + 32 * row as u64)).weak());
                for (i, word) in words.iter().enumerate() {
                    let changed = was_here && old.data[4 * row + i] != *word;
                    marked(ui, format!("{word:016x}"), changed);
                }
                ui.end_row();
            }
        });
}

// ----------------------------------------------------------- the shared cache

pub fn shared(ui: &mut Ui, sim: &Sim) {
    const COLUMNS: usize = 128;
    let palette = Palette::of(ui);
    let (now, before) = (sim.contents().shared(), sim.contents_before().shared());
    ui.horizontal_wrapped(|ui| {
        for (count, what) in [
            (SharedCount::Reads, "lines read by the cores"),
            (SharedCount::ReadMisses, "misses"),
            (SharedCount::ReadsAhead, "read ahead"),
            (SharedCount::Writes, "lines written by the cores"),
        ] {
            counted(ui, now.count(count), before.count(count), what);
            ui.separator();
        }
        let (reads, misses) = (
            now.count(SharedCount::Reads),
            now.count(SharedCount::ReadMisses),
        );
        share(ui, reads.saturating_sub(misses), reads, "hits");
    });
    let colour = |line: &SharedLine| match line {
        SharedLine { valid: false, .. } => palette.line(LineState::Invalid),
        SharedLine { dirty: true, .. } => palette.line(LineState::Modified),
        SharedLine { ahead: true, .. } => palette.pick(0x8a5fb0, 0x8253a8),
        _ => palette.line(LineState::Shared),
    };
    ui.horizontal_wrapped(|ui| {
        let line = |valid, dirty, ahead| SharedLine {
            valid,
            dirty,
            ahead,
            ..SharedLine::default()
        };
        key(ui, colour(&line(true, true, false)), "Newer than memory");
        key(ui, colour(&line(true, false, false)), "As in memory");
        key(
            ui,
            colour(&line(true, false, true)),
            "Read ahead, not used yet",
        );
        key(ui, colour(&line(false, false, false)), "Empty");
        outline_key(ui);
        ui.weak("Each block of 4 rows has the ways of 128 sets.");
    });
    ui.add_space(4.0);

    ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        const LABEL: f32 = 50.0;
        const GAP: f32 = 6.0;
        let cell = ((ui.available_width() - LABEL) / COLUMNS as f32)
            .clamp(4.0, 10.0)
            .floor();
        let blocks = now.lines().len().div_ceil(COLUMNS);
        let block = 4.0 * cell + GAP;
        let size = vec2(LABEL + COLUMNS as f32 * cell, blocks as f32 * block);
        let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
        let painter = ui.painter_at(rect);
        let weak = ui.visuals().weak_text_color();
        for i in 0..blocks {
            let at = rect.min + vec2(0.0, i as f32 * block + 2.0 * cell);
            let text = format!("Set {}", i * COLUMNS);
            painter.text(
                at,
                Align2::LEFT_CENTER,
                text,
                FontId::proportional(11.0),
                weak,
            );
        }
        for (set, ways) in now.lines().iter().enumerate() {
            for (way, line) in ways.iter().enumerate() {
                let x = LABEL + (set % COLUMNS) as f32 * cell;
                let y = (set / COLUMNS) as f32 * block + way as f32 * cell;
                let square = Rect::from_min_size(rect.min + vec2(x, y), vec2(cell, cell));
                painter.rect_filled(square.shrink(0.5), 1.0, colour(line));
                let old = &before.lines()[set][way];
                let state = |line: &SharedLine| (line.valid, line.dirty, line.ahead);
                if state(line) != state(old) || (line.valid && line.addr != old.addr) {
                    let edge = Stroke::new(1.5, palette.edge());
                    painter.rect_stroke(square, 1.0, edge, StrokeKind::Inside);
                }
            }
        }

        let under = |at: Pos2| {
            let (x, y) = (
                (at.x - rect.left() - LABEL) / cell,
                (at.y - rect.top()) / block,
            );
            let way = ((at.y - rect.top()) % block / cell) as usize;
            let set = y as usize * COLUMNS + x as usize;
            let inside = x >= 0.0 && x < COLUMNS as f32 && y >= 0.0 && way < 4;
            (inside && set < now.lines().len()).then_some((set, way))
        };
        if let Some((set, way)) = response.hover_pos().and_then(under) {
            let line = &now.lines()[set][way];
            response.on_hover_ui_at_pointer(|ui| {
                ui.strong(format!("Set {set}, way {way}"));
                if !line.valid {
                    ui.label("Empty.");
                    return;
                }
                ui.label(mono(format!("{:x}", line.addr)));
                if let Some(name) = sim.program.symbols.at(line.addr) {
                    ui.label(mono(name));
                }
                ui.label(match line {
                    SharedLine { dirty: true, .. } => "Newer than memory.",
                    SharedLine { ahead: true, .. } => "Read ahead, not used yet.",
                    _ => "As in memory.",
                });
                for holder in held_by(sim, line.addr) {
                    ui.label(holder);
                }
            });
        }
    });
}

// ----------------------------------------------------------------------- TLBs

pub fn tlbs(ui: &mut Ui, sim: &Sim, hart: usize) {
    let (now, before) = (
        &sim.contents().harts[hart],
        &sim.contents_before().harts[hart],
    );
    ui.horizontal_wrapped(|ui| {
        for (count, what) in [
            (Count::ItlbFills, "instruction TLB misses"),
            (Count::DtlbFills, "data TLB misses"),
            (Count::L2TlbHits, "found in the second level"),
            (Count::Walks, "walks through the page table"),
        ] {
            counted(ui, now.count(count), before.count(count), what);
            ui.separator();
        }
    });
    ui.weak("may: read, write, execute, user, dirty. space: the number of the address space, or * for all.");
    ui.add_space(4.0);
    ScrollArea::both().auto_shrink(false).show(ui, |ui| {
        ui.horizontal_top(|ui| {
            let tables = [
                ("Instructions", &now.tlbs[0][..], &before.tlbs[0][..]),
                ("Data", &now.tlbs[1][..], &before.tlbs[1][..]),
                ("Second level", &now.l2_tlb[..], &before.l2_tlb[..]),
            ];
            for (name, entries, old) in tables {
                ui.vertical(|ui| translations(ui, name, entries, old));
                ui.add_space(16.0);
            }
        });
    });
}

fn translations(ui: &mut Ui, name: &str, entries: &[Translation], old: &[Translation]) {
    /// The second level can have 512, and all that would do is to make the window slow.
    const SHOWN: usize = 64;
    let valid = || entries.iter().zip(old).filter(|(entry, _)| entry.valid);
    let count = valid().count();
    ui.strong(format!("{name}: {count} of {}", entries.len()));
    if count == 0 {
        ui.weak("Nothing has been translated.");
        return;
    }
    Grid::new(name)
        .num_columns(5)
        .spacing(vec2(10.0, 1.0))
        .show(ui, |ui| {
            for title in ["virtual", "physical", "size", "may", "space"] {
                ui.weak(title);
            }
            ui.end_row();
            // The changed ones first, as the others may fill the list.
            let mut shown: Vec<_> = valid().collect();
            if count > SHOWN {
                shown.sort_by_key(|(entry, old)| entry == old);
            }
            for (entry, old) in shown.into_iter().take(SHOWN) {
                let size = ["4 KiB", "2 MiB", "1 GiB"][entry.level.min(2) as usize];
                let space = if entry.global {
                    "*".into()
                } else {
                    entry.asid.to_string()
                };
                // The TLB keeps the rest of the address of what missed, and does not look at it.
                let start = entry.va & !(entry.size() - 1);
                marked(ui, format!("{start:x}"), entry != old);
                ui.label(mono(format!("{:x}", entry.pa)));
                ui.label(mono(size));
                ui.label(mono(entry.permissions()));
                ui.label(mono(space));
                ui.end_row();
            }
        });
    if count > SHOWN {
        ui.weak(format!("and {} more", count - SHOWN));
    }
}

// ---------------------------------------------------------- branch predictor

pub fn predictor(ui: &mut Ui, sim: &Sim, hart: usize) {
    let (now, before) = (
        &sim.contents().harts[hart],
        &sim.contents_before().harts[hart],
    );
    ui.horizontal_wrapped(|ui| {
        for (all, wrong, what) in [
            (Count::Branches, Count::BranchesWrong, "branches"),
            (Count::Jumps, Count::JumpsWrong, "jumps"),
        ] {
            let (count, misses) = (now.count(all), now.count(wrong));
            counted(ui, count, before.count(all), what);
            counted(ui, misses, before.count(wrong), "predicted wrong");
            share(ui, count - misses, count, "right");
            ui.separator();
        }
    });
    ui.add_space(4.0);
    ui.horizontal_top(|ui| {
        ui.vertical(|ui| {
            ui.set_width(270.0);
            let scroll = ScrollArea::vertical()
                .id_salt("past")
                .auto_shrink([false, true]);
            scroll.show(ui, |ui| past(ui, sim, now, before));
        });
        ui.add_space(12.0);
        ui.vertical(|ui| branches(ui, sim, now, before));
    });
}

/// The counters, the last branches and the return addresses.
fn past(ui: &mut Ui, sim: &Sim, now: &HartContents, before: &HartContents) {
    const COLUMNS: usize = 64;
    const CELL: f32 = 4.0;
    let palette = Palette::of(ui);
    ui.strong("Last 8 branches fetched");
    let taken = |i: u32| if now.history >> i & 1 != 0 { "T" } else { "n" };
    let history: Vec<&str> = (0..8).rev().map(taken).collect();
    marked(ui, history.join(" "), now.history != before.history);
    ui.weak("T for taken, n for not. The last is on the right.");
    ui.add_space(6.0);

    ui.strong("Return addresses");
    // The one that is used next is on top.
    for i in 0..8 {
        let index = (now.return_top as usize + 8 - i) % 8;
        let addr = now.returns[index];
        let name = sim.program.symbols.at(addr).unwrap_or_default();
        let text = if addr == 0 {
            "none".into()
        } else {
            format!("{addr:x} {name}")
        };
        marked(ui, text, addr != before.returns[index]);
    }
    ui.add_space(6.0);

    ui.strong("Counters");
    let colour = |counter: u8| match counter {
        0 => palette.pick(0x35589a, 0x2f5fb0),
        1 => palette.pick(0x2c3a55, 0xb9cbea),
        2 => palette.pick(0x5c4424, 0xf0d2a4),
        _ => palette.pick(0xc98a35, 0xb86a0c),
    };
    let rows = now.counters.len() / COLUMNS;
    let size = vec2(COLUMNS as f32 * CELL, rows as f32 * CELL);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let painter = ui.painter_at(rect);
    for (i, &counter) in now.counters.iter().enumerate() {
        let at = vec2((i % COLUMNS) as f32, (i / COLUMNS) as f32) * CELL;
        let square = Rect::from_min_size(rect.min + at, vec2(CELL, CELL));
        let changed = counter != before.counters[i];
        let fill = if changed {
            palette.edge()
        } else {
            colour(counter)
        };
        painter.rect_filled(square.shrink(0.25), 0.0, fill);
    }
    ui.horizontal_wrapped(|ui| {
        key(ui, colour(0), "not taken");
        key(ui, colour(1), "perhaps not");
        key(ui, colour(2), "perhaps");
        key(ui, colour(3), "taken");
        key(ui, palette.edge(), "changed");
    });
}

fn branches(ui: &mut Ui, sim: &Sim, now: &HartContents, before: &HartContents) {
    let place = |addr: u64| match sim.program.symbols.at(addr) {
        Some(name) => format!("{addr:x} {name}"),
        None => format!("{addr:x}"),
    };
    let mut known: Vec<(&Branch, &Branch)> = (now.branches.iter().zip(&before.branches))
        .filter(|(branch, _)| branch.valid)
        .collect();
    // The changed ones first, or they would be lost among the others.
    known.sort_by_key(|(branch, old)| (branch == old, branch.likely_addr()));
    ui.strong(format!(
        "Knows {} branches and jumps, of at most 512",
        known.len()
    ));
    ui.weak(
        "Where each ends, as far as the predictor knows; what it would say of it now, after \
         the last 8 branches; and where it goes.",
    );
    const ROW: f32 = 17.0;
    ui.spacing_mut().item_spacing.y = 0.0;
    let scroll = ScrollArea::vertical().auto_shrink(false);
    scroll.show_rows(ui, ROW, known.len(), |ui, rows| {
        for (branch, old) in &known[rows] {
            let addr = branch.likely_addr();
            let says = match branch.flow() {
                Flow::Jump => "jump",
                Flow::Call => "call",
                Flow::Return => "return",
                // After what has been fetched so far.
                Flow::Branch => match now.counters[now.counter_index(addr)] {
                    0 => "branch, not taken",
                    1 => "branch, perhaps not",
                    2 => "branch, perhaps",
                    _ => "branch, taken",
                },
            };
            let target = match branch.flow() {
                Flow::Return => "the return address".into(),
                _ => place(branch.target),
            };
            ui.horizontal(|ui| {
                ui.set_height(ROW);
                marked(ui, format!("{:<40}", place(addr)), branch != old);
                ui.label(mono(format!("{says:<20} {target}")));
            });
        }
    });
}
