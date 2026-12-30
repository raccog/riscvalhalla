use super::*;

/// Where an address is, and how the page table says so.
pub(super) fn translation(
    ui: &mut Ui,
    sim: &Sim,
    hart: usize,
    addr: u64,
    (now, before): (&Reader, &Reader),
) -> Option<Link> {
    let palette = Palette::of(ui);
    let mut place = format!("{addr:x}");
    if let Some(name) = sim.program.symbols.at_any(addr) {
        place += &format!(" ({name})");
    }
    let (table, walk) = match (now.table, now.walk(addr)) {
        (Ok(table), Ok(walk)) => (table, walk),
        (_, Err(why)) | (Err(why), _) => {
            ui.horizontal_wrapped(|ui| {
                ui.label(place);
                ui.weak(why);
            });
            return None;
        }
    };
    let summary = match &walk.end {
        Ok(page) => RichText::new(format!(
            "{place} is at {:x}, in a page of {}: {}",
            page.pa,
            page.size_name(),
            page.entry.permissions()
        )),
        Err(why) => RichText::new(format!("{place} is not mapped: {why}."))
            .color(palette.status(Status::Dropped)),
    };
    let mut link = None;
    let old = before.walk(addr).ok();
    CollapsingHeader::new(summary)
        .id_salt("translation")
        .show(ui, |ui| {
            Grid::new("walk").spacing(vec2(12.0, 1.0)).show(ui, |ui| {
                for step in &walk.steps {
                    ui.label(format!("Level {}", step.level));
                    ui.label(mono(format!("entry {:>3} at {:x}", step.index, step.addr)));
                    let Some(entry) = step.entry else {
                        ui.end_row();
                        continue;
                    };
                    let was = old.iter().flat_map(|old| &old.steps);
                    let same = was.clone().find(|old| old.addr == step.addr);
                    let changed = same.is_some_and(|old| old.entry != step.entry);
                    marked(ui, format!("{:016x}", entry.0), changed);
                    ui.label(mono(entry.describe()));
                    if ui.small_button("Show table").clicked() {
                        link = Some(Link::Go(step.addr, Some(Space::Physical), Format::Entries));
                    }
                    ui.end_row();
                }
            });
            ui.weak(
                "r, w, x: may read, write, execute. u: for user mode. g: in every address \
                 space. a, d: accessed, written to. The core sets neither, and faults instead.",
            );
        });
    for (name, entry) in table.outdated(addr, &walk, &sim.contents().harts[hart]) {
        let within = entry.size() - 1;
        let pa = entry.pa & !within | addr & within;
        let text = format!(
            "The {name} still has {pa:x} {} for it, from before the page table was changed. \
             SFENCE.VMA makes the core forget that.",
            entry.permissions()
        );
        ui.colored_label(palette.status(Status::Waits), text);
    }
    link
}
