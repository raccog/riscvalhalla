//! What the caches, the TLBs and the branch predictor hold: a view for each, below the
//! stages. Those of memory itself and of traps are in `ram.rs` and `traps.rs`. It is what the
//! last cycle left, and what has changed since the last step stands out.

mod caches;

pub use caches::*;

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
