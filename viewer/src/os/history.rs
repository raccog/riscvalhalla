use super::*;

fn when(sim: &Sim, ui: &mut Ui, hart: usize, cycle: u64, link: &mut Option<Link>) {
    let n = sim.number(cycle);
    if sim.can_go_back() && cycle < sim.cycles() {
        if ui
            .link(mono(n.to_string()))
            .on_hover_text("Go back to this cycle")
            .clicked()
        {
            *link = Some(Link::Cycle(cycle));
        }
    } else {
        ui.monospace(n.to_string());
    }
    ui.label(format!("Core {hart}"));
}

pub(super) fn history(ui: &mut Ui, sim: &Sim, pane: Pane, link: &mut Option<Link>) {
    let cores = 0..sim.config.harts.min(2);
    ui.weak(
        "Most recent first  |  Up to 256 events of each kind per core since RTL execution began.",
    );
    if pane == Pane::Scheduler {
        let mut choices: Vec<_> = cores
            .flat_map(|h| sim.events(h).choices.iter().map(move |e| (h, e)))
            .collect();
        choices.sort_by_key(|(_, e)| std::cmp::Reverse(e.cycle));
        if choices.is_empty() {
            ui.weak("Waiting for the first scheduler decision.");
        }
        Grid::new("choices").striped(true).show(ui, |ui| {
            headings(ui, &["Cycle", "Core", "From", "To", "Decision", "Trigger"]);
            for (h, e) in choices {
                when(sim, ui, h, e.cycle, link);
                ui.monospace(e.from.map_or_else(|| "-".into(), thread));
                ui.monospace(thread(e.to));
                let decision = match e.from {
                    _ if e.to == 0 => "Idle",
                    Some(id) if id == e.to => "Continue",
                    Some(0) | None => "Dispatch",
                    _ => "Switch",
                };
                let suffix = if e.urgent { "  |  urgent" } else { "" };
                let status = if decision == "Switch" {
                    Status::Moves
                } else {
                    Status::Empty
                };
                ui.colored_label(
                    Palette::of(ui).status(status),
                    format!("{decision}{suffix}"),
                );
                ui.label(&e.reason);
                ui.end_row();
            }
        });
        return;
    }
    let mut allocations: Vec<_> = cores
        .flat_map(|h| sim.events(h).allocations.iter().map(move |e| (h, e)))
        .collect();
    allocations.sort_by_key(|(_, e)| std::cmp::Reverse(e.cycle));
    if !sim.config.zimt {
        ui.label("Memory tagging is off (--no-zimt). Restart without --no-zimt to record tag faults and heap activity.");
    } else {
        tagged_history(ui, sim, link);
    }
    ui.add_space(6.0);
    ui.strong("Physical allocations from untyped memory");
    if allocations.is_empty() {
        ui.weak("No successful retypes recorded.");
    }
    Grid::new("allocations").striped(true).show(ui, |ui| {
        headings(
            ui,
            &[
                "Cycle",
                "Core",
                "Holder [slot]",
                "Object",
                "Physical start",
                "Pages",
            ],
        );
        for (h, e) in allocations {
            when(sim, ui, h, e.cycle, link);
            ui.monospace(format!("T{}[{}]", e.thread, e.slot));
            ui.label(&e.kind);
            physical(ui, e.pa, Format::Doublewords, link);
            ui.monospace(e.pages.to_string());
            ui.end_row();
        }
    });
}

fn tagged_history(ui: &mut Ui, sim: &Sim, link: &mut Option<Link>) {
    let cores = 0..sim.config.harts.min(2);
    let mut faults: Vec<_> = cores
        .clone()
        .flat_map(|h| sim.events(h).faults.iter().map(move |e| (h, e)))
        .collect();
    faults.sort_by_key(|(_, e)| std::cmp::Reverse(e.cycle));
    ui.strong("Memory-tag faults");
    if faults.is_empty() {
        ui.weak("No tag mismatch recorded.");
    }
    for (h, e) in faults {
        ui.horizontal(|ui| {
            when(sim, ui, h, e.cycle, link);
            ui.colored_label(
                Palette::of(ui).status(Status::Dropped),
                format!("T{}   PC {:x}", e.thread, e.pc),
            );
            if let Some(p) = e.pointer {
                ui.monospace(format!(
                    "Access {:x}   pointer tag {:x}",
                    p & ((1 << 57) - 1),
                    p >> 60
                ));
            }
            if let Some((address, tag)) = e.mismatch {
                ui.monospace(format!("Memory tag {tag:x} at {address:x}"));
            }
        });
    }
    ui.add_space(6.0);
    ui.strong("Tagged allocation history");
    ui.weak("Consecutive SETTAG ranges. The heap uses nonzero tags for allocations and clears tags on free. Programs can also set tags directly.");
    let mut tags: Vec<_> = cores
        .flat_map(|h| sim.events(h).tags.iter().map(move |e| (h, e)))
        .collect();
    tags.sort_by_key(|(_, e)| std::cmp::Reverse(e.cycle));
    if tags.is_empty() {
        ui.weak("No tagged ranges recorded.");
    }
    Grid::new("tag history").striped(true).show(ui, |ui| {
        headings(
            ui,
            &[
                "Cycle",
                "Core",
                "Thread",
                "Operation",
                "Virtual start",
                "Bytes",
                "Tag",
            ],
        );
        for (h, e) in tags {
            when(sim, ui, h, e.cycle, link);
            ui.monospace(thread(e.thread));
            ui.label(if e.tag == 0 {
                "Free / clear"
            } else {
                "Allocate / set"
            });
            ui.monospace(format!("{:x}", e.address));
            ui.monospace(e.bytes.to_string());
            ui.monospace(format!("{:x}", e.tag));
            ui.end_row();
        }
    });
}
