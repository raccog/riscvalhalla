use super::*;

impl Memory {
    /// What to show, and how.
    pub(super) fn choose(&mut self, ui: &mut Ui) {
        ui.horizontal_wrapped(|ui| {
            ui.label("At");
            let edit = TextEdit::singleline(&mut self.typed)
                .hint_text("Register, variable or address")
                .desired_width(200.0);
            let hint = "Such as sp, a0+18, a variable, a function or 80001000. Numbers are \
                        hexadecimal. If it is a register, what is shown moves with it.";
            if ui.add(edit).on_hover_text(hint).lost_focus() && self.typed.trim() != self.at.text {
                self.go(&self.typed.clone());
            }
            let name = |space| SPACES.iter().find(|(s, _)| *s == space).unwrap().1;
            ComboBox::from_id_salt("space")
                .selected_text(name(self.at.space))
                .width(165.0)
                .show_ui(ui, |ui| {
                    for (space, name) in SPACES {
                        ui.selectable_value(&mut self.at.space, space, name);
                    }
                })
                .response
                .on_hover_text(
                    "Whether addresses are those that the program uses. In machine mode these \
                     are physical, unless you ask for the page table that satp has.",
                );
            for (format, name) in Format::ALL {
                if ui
                    .selectable_label(self.at.format == format, name)
                    .clicked()
                    && self.at.format != format
                {
                    self.at.format = format;
                    self.at.rows = 0;
                }
            }
            ui.separator();
            let keys = !ui.ctx().egui_wants_keyboard_input() && ui.is_enabled();
            let pressed = |key| keys && ui.input(|i| i.key_pressed(key));
            let (up, down) = (pressed(Key::PageUp), pressed(Key::PageDown));
            let page = (self.room - 1).max(1);
            if ui.button("Page up").clicked() || up {
                self.at.rows -= page;
            }
            if ui.button("Page down").clicked() || down {
                self.at.rows += page;
            }
            let unscroll = ui.add_enabled(self.at.rows != 0, Button::new("Unscroll"));
            if unscroll.on_hover_text("To the address again").clicked() {
                self.at.rows = 0;
            }
            let back = ui.add_enabled(!self.trail.is_empty(), Button::new("Previous place"));
            if back.on_hover_text("To where this was before").clicked() {
                self.go_back();
            }
            ui.separator();
            let changed = Palette::of(ui).changed();
            let key = ui.label(RichText::new("changed").background_color(changed));
            key.on_hover_text(
                "In the last step. Memory is as this cycle leaves it. A store is made while it is in commit, so \
                 it can be here a cycle before its instruction finishes.",
            );
            ui.weak("Right-click to trace a value or find its last change.");
        });
    }

    pub(super) fn rows(
        &mut self,
        ui: &mut Ui,
        sim: &Sim,
        addr: u64,
        (now, before): (&Reader, &Reader),
    ) -> Option<Link> {
        const GAP: f32 = 2.0;
        let format = self.at.format;
        let height = ui.text_style_height(&TextStyle::Monospace) + GAP;
        let grid = Grid::new(("memory", format as u8))
            .spacing(vec2(if format == Format::Bytes { 5.0 } else { 12.0 }, GAP))
            .min_col_width(0.0)
            .min_row_height(height - GAP);
        let cell = |at: u64| Cell {
            at,
            now: now.value(at, format.size()),
            before: before.value(at, format.size()),
        };
        let entries = (format == Format::Entries).then(|| {
            let table = addr & !(PAGE_SIZE - 1);
            let cells = (0..PAGE_SIZE / 8).map(|i| cell(table + 8 * i));
            cells.collect::<Vec<_>>()
        });
        if let Some(entries) = &entries {
            let empty = entries.iter().filter(|cell| cell.now == Ok(0)).count();
            match entries[0].now {
                Ok(_) => ui.weak(format!("{empty} of the 512 entries are 0, and left out.")),
                Err(why) => ui.weak(format!("There is no page table: {why}.")),
            };
        }
        let area = Rect::from_min_size(ui.cursor().min, ui.available_size());
        self.room = ((area.height() / height) as i64).max(1);
        if ui.is_enabled() && ui.rect_contains_pointer(area) {
            self.scrolled -= ui.input(|i| i.smooth_scroll_delta().y) / height;
            self.at.rows += self.scrolled.trunc() as i64;
            self.scrolled = self.scrolled.fract();
        }
        let mut link = None;
        if let Some(entries) = entries {
            // One that has just been cleared is of interest too.
            let is_used = |cell: &Cell| cell.now.is_ok_and(|now| now != 0) || cell.changed() != 0;
            let used: Vec<_> = entries.into_iter().filter(is_used).collect();
            let rows: Vec<_> = used.chunks(format.columns() as usize).collect();
            self.at.rows = self.at.rows.min(rows.len() as i64 - self.room).max(0);
            let shown = rows.iter().skip(self.at.rows as usize);
            grid.show(ui, |ui| {
                for row in shown.take(self.room as usize) {
                    for cell in row.iter() {
                        link = cell.show(ui, sim, format, now).or(link.take());
                    }
                    ui.end_row();
                }
            });
            return link;
        }
        let in_row = format.columns() * format.size();
        let start =
            (addr & !(format.size() - 1)).wrapping_add((self.at.rows as u64).wrapping_mul(in_row));
        let mut show = |ui: &mut Ui| {
            for row in 0..self.room as u64 {
                let at = start.wrapping_add(row * in_row);
                let here = ui.label(mono(format!("{at:x} ")).weak());
                if let Some(name) = sim.program.symbols.at_any(at) {
                    here.on_hover_text(mono(name));
                }
                let mut text = LayoutJob::default();
                let mut why = None;
                for column in 0..format.columns() {
                    let at = at.wrapping_add(column * format.size());
                    let cell = cell(at);
                    link = cell.show(ui, sim, format, now).or(link.take());
                    if let Err(reason) = cell.now {
                        why.get_or_insert(reason);
                    }
                    cell.add_text(ui, format.size(), &mut text);
                }
                match why {
                    Some(why) => ui.weak(why),
                    None => ui.label(text),
                };
                ui.end_row();
            }
        };
        ScrollArea::horizontal()
            .auto_shrink(false)
            .show(ui, |ui| grid.show(ui, &mut show));
        link
    }
}
