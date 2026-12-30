use super::*;

impl Pane {
    pub(super) fn open(&mut self, path: PathBuf, line: Option<usize>) {
        if !self.tabs.contains(&path) {
            self.tabs.push(path.clone());
        }
        self.found = None;
        self.no_match = false;
        self.active = Some(path);
        self.jump = line;
        self.reveal = true;
    }

    pub(super) fn follow(&mut self) {
        self.active = None;
        self.jump = None;
        self.last = None;
        self.reveal = true;
    }

    // Add just enough parent directories to distinguish e.g. two lib.rs tabs.
    pub(super) fn title(&self, path: &Path) -> String {
        for parent in path.ancestors().skip(1) {
            let suffix = path.strip_prefix(parent).unwrap();
            if !self.tabs.iter().any(|p| p != path && p.ends_with(suffix)) {
                return suffix.display().to_string();
            }
        }
        path.display().to_string()
    }

    pub(super) fn tabs(&mut self, ui: &mut Ui) -> bool {
        let mut changed = false;
        let mut close = None;
        ScrollArea::horizontal().id_salt("tabs").show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 3.0;
                let live = ui
                    .selectable_label(self.active.is_none(), "Live")
                    .on_hover_text("Follow this core's current instruction");
                if live.clicked() {
                    self.follow();
                    changed = true;
                }
                if self.reveal && self.active.is_none() {
                    live.scroll_to_me(None);
                }
                for (i, path) in self.tabs.iter().enumerate() {
                    ui.separator();
                    let active = self.active.as_ref() == Some(path);
                    let label = self.title(path);
                    let tab = ui
                        .selectable_label(active, label)
                        .on_hover_text(path.display().to_string());
                    if active && self.reveal {
                        tab.scroll_to_me(None);
                    }
                    if tab.clicked() {
                        self.found = None;
                        self.no_match = false;
                        self.active = Some(path.clone());
                        self.jump = None;
                        changed = true;
                    }
                    if ui.small_button("×").on_hover_text("Close tab").clicked()
                        || tab.middle_clicked()
                    {
                        close = Some(i);
                    }
                }
            });
        });
        self.reveal = false;
        if let Some(i) = close {
            let path = self.tabs.remove(i);
            if self.active.as_ref() == Some(&path) {
                if self.tabs.is_empty() {
                    self.follow();
                } else {
                    self.open(self.tabs[i.min(self.tabs.len() - 1)].clone(), None);
                }
            }
            changed = true;
        }
        changed
    }

    fn search(&mut self, ui: &mut Ui, lines: &[String]) {
        use eframe::egui::{Key, TextEdit};
        ui.horizontal(|ui| {
            let edit = ui.add(
                TextEdit::singleline(&mut self.find)
                    .hint_text("Find text or :line")
                    .desired_width((ui.available_width() - 165.0).clamp(70.0, 220.0)),
            );
            if edit.changed() {
                self.found = None;
                self.no_match = false;
            }
            let enter = edit.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            if enter {
                edit.request_focus();
            }
            let prev = ui.small_button("Prev").clicked();
            let next = ui.small_button("Next").clicked();
            if (prev || next || enter) && !self.find.is_empty() {
                self.found = if let Some(n) = self.find.strip_prefix(':') {
                    n.parse()
                        .ok()
                        .filter(|line| (1..=lines.len()).contains(line))
                } else {
                    let end = lines.len();
                    let matches = |&i: &usize| lines[i].contains(&self.find);
                    if prev {
                        let start = self.found.unwrap_or(1) - 1;
                        (0..start).rev().chain((start..end).rev()).find(matches)
                    } else {
                        let start = self.found.unwrap_or(0);
                        (start..end).chain(0..start).find(matches)
                    }
                    .map(|i| i + 1)
                };
                self.no_match = self.found.is_none();
                self.jump = self.found;
            }
            if self.no_match {
                ui.weak("No match");
            } else if let Some(n) = self.found {
                ui.weak(format!("Line {n} / {}", lines.len()));
            } else {
                ui.weak(format!("{} lines", lines.len()));
            }
        });
    }

    pub(super) fn source(
        &mut self,
        ui: &mut Ui,
        lines: &[String],
        at: Location,
        color: Color32,
        center: bool,
        breaks: &Breakpoints,
    ) -> Option<Point> {
        let live = self.active.is_none();
        if !live {
            self.search(ui, lines);
        }
        ui.spacing_mut().item_spacing.y = 0.0;
        let mut scroll = ScrollArea::both()
            .id_salt(("source", &at.file, live))
            .auto_shrink(false);
        let target = self.jump.take();
        let y = target.unwrap_or(at.line).saturating_sub(1) as f32 * ROW;
        let height = ui.available_height();
        let changed_file = self.last.as_ref().is_none_or(|last| last.file != at.file);
        // Keep neighbouring lines still while stepping, and allow browsing while paused.
        let outside = y < self.offset + ROW || y + 2.0 * ROW > self.offset + height;
        if target.is_some()
            || (live && (center || changed_file || (self.last.as_ref() != Some(&at) && outside)))
        {
            let top = (y + (ROW - height) / 2.0).max(0.0);
            scroll = scroll.scroll_offset(vec2(0.0, top));
        }
        let mut clicked = None;
        let shown = scroll.show_rows(ui, ROW, lines.len(), |ui, rows| {
            for i in rows {
                let found = !live && self.found == Some(i + 1);
                let response = row(
                    ui,
                    i + 1 == at.line || found,
                    if found {
                        Palette::of(ui).pick(0xffcb69, 0xb96b00)
                    } else {
                        color
                    },
                    format!("{:>4}", i + 1),
                    &lines[i],
                    breaks.marked(&at.file, i + 1),
                );
                response
                    .clone()
                    .on_hover_text("Right-click to run to this line.");
                response.context_menu(|ui| {
                    if ui.button("Run to cursor").clicked() {
                        self.cursor = Some((at.file.clone(), i + 1));
                        ui.close();
                    }
                });
                if response.clicked() {
                    clicked = Some(Point::Line(at.file.clone(), i + 1));
                }
            }
        });
        if live {
            self.offset = shown.state.clamped_offset().y;
            self.last = Some(at);
        }
        clicked
    }
}

/// The instructions seen by this core, including any younger ones still in flight.
/// In particular this works for compressed instructions and for code only in RAM.
pub(super) fn assembly(
    ui: &mut Ui,
    timeline: &Timeline,
    now: &Traced,
    color: Color32,
    center: bool,
    breaks: &Breakpoints,
) -> Option<Point> {
    let shown: Vec<_> = timeline
        .traced()
        .iter()
        .filter(|t| t.end != Some(End::Dropped) && !ROM.contains(&t.pc))
        .collect();
    ui.spacing_mut().item_spacing.y = 0.0;
    let mut scroll = ScrollArea::both()
        .id_salt("instructions")
        .stick_to_bottom(true)
        .auto_shrink(false);
    if center {
        scroll = scroll.scroll_offset(vec2(
            0.0,
            (shown.len() as f32 * ROW - ui.available_height()).max(0.0),
        ));
    }
    let mut clicked = None;
    scroll.show_rows(ui, ROW, shown.len(), |ui, rows| {
        for t in &shown[rows] {
            let op = instruction(t.insn, t.fetched, t.pc);
            if row(
                ui,
                t.id == now.id,
                color,
                format!("{:x}", t.pc),
                &op,
                breaks.address(t.pc),
            )
            .clicked()
            {
                clicked = Some(Point::Address(t.pc));
            }
        }
    });
    clicked
}

pub(super) fn row(
    ui: &mut Ui,
    active: bool,
    color: Color32,
    number: String,
    text: &str,
    marked: bool,
) -> eframe::egui::Response {
    if active {
        let y = ui.next_widget_position().y;
        let rect = Rect::from_x_y_ranges(ui.clip_rect().x_range(), y..=y + ROW);
        ui.painter()
            .rect_filled(rect, 0.0, color.gamma_multiply(0.22));
        ui.painter()
            .rect_filled(Rect::from_min_size(rect.min, vec2(3.0, ROW)), 0.0, color);
    }
    let line = ui.horizontal(|ui| {
        ui.set_height(ROW);
        ui.add_space(18.0);
        let number = mono(number);
        let number = if active {
            number.color(color)
        } else {
            number.weak()
        };
        ui.add(Label::new(number).selectable(false));
        ui.add(
            Label::new(highlight::code(ui, text, active))
                .selectable(false)
                .extend(),
        );
    });
    let dot = line.response.rect.left_center() + vec2(11.0, 0.0);
    let response = line
        .response
        .interact(Sense::click())
        .on_hover_cursor(eframe::egui::CursorIcon::PointingHand);
    let red = Palette::of(ui).pick(0xff6868, 0xc32635);
    if marked {
        ui.painter().circle_filled(dot, 4.5, red);
    } else if response.hovered() {
        ui.painter().circle_stroke(dot, 4.5, (1.5, red));
    }
    response.on_hover_text(if marked {
        "Remove breakpoint"
    } else {
        "Break here on any core"
    })
}
