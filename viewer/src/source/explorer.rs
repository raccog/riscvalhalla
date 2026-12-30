//! Files named by the loaded executable, grouped by their source directory.
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use eframe::egui::{Button, CollapsingHeader, Label, RichText, ScrollArea, TextEdit, Ui, vec2};

use super::{Breakpoints, name};
use crate::app::Palette;
use crate::program::Program;

#[derive(Default)]
pub(super) struct Explorer {
    groups: Vec<Group>,
    filter: String,
}

struct Group {
    dir: PathBuf,
    label: String,
    files: Vec<PathBuf>,
    external: bool,
}

impl Explorer {
    pub fn new(program: &Program) -> Self {
        let mut dirs = BTreeMap::<PathBuf, BTreeSet<PathBuf>>::new();
        for lines in &program.lines {
            let mut paths = BTreeSet::new();
            lines.visit(|file, _, _| {
                if !paths.contains(file) {
                    paths.insert(file.to_owned());
                }
            });
            for path in paths {
                if let Some(dir) = path.parent() {
                    dirs.entry(dir.to_owned()).or_default().insert(path);
                }
            }
        }
        let mut groups = Vec::new();
        for (dir, files) in dirs {
            let external =
                dir.starts_with("/rustc") || dir.iter().any(|p| p == ".rustup" || p == ".cargo");
            let parent = dir.parent().and_then(Path::parent);
            let short = parent
                .and_then(|p| dir.strip_prefix(p).ok())
                .unwrap_or(&dir);
            let label = short.display().to_string();
            groups.push(Group {
                dir,
                label,
                files: files.into_iter().collect(),
                external,
            });
        }
        groups.sort_by_key(|g| (g.external, g.dir.components().count(), g.label.clone()));
        Self {
            groups,
            ..Self::default()
        }
    }

    pub fn show(
        &mut self,
        ui: &mut Ui,
        active: Option<&Path>,
        breaks: &Breakpoints,
    ) -> Option<PathBuf> {
        let mut opened = None;
        ui.horizontal(|ui| {
            ui.strong("Files");
            ui.weak(
                self.groups
                    .iter()
                    .map(|g| g.files.len())
                    .sum::<usize>()
                    .to_string(),
            );
            ui.with_layout(
                eframe::egui::Layout::right_to_left(eframe::egui::Align::Center),
                |ui| {
                    if ui.small_button("Open file…").clicked() {
                        opened = rfd::FileDialog::new().pick_file();
                    }
                },
            );
        });
        ui.add(
            TextEdit::singleline(&mut self.filter)
                .hint_text("Filter files")
                .desired_width(f32::INFINITY),
        );
        let filter = self.filter.to_lowercase();
        ui.separator();
        ScrollArea::both()
            .id_salt("file list")
            .auto_shrink(false)
            .show(ui, |ui| {
                if self.groups.is_empty() {
                    ui.add(Label::new("No files in debug info.").wrap());
                    return;
                }
                let mut any = false;
                let palette = Palette::of(ui);
                for group in &self.groups {
                    let matches = |path: &Path| {
                        filter.is_empty() || path.to_string_lossy().to_lowercase().contains(&filter)
                    };
                    if !group.files.iter().any(|f| matches(f)) {
                        continue;
                    }
                    any = true;
                    let folder = RichText::new(&group.label)
                        .strong()
                        .color(palette.pick(0x94c5fb, 0x1b578d));
                    CollapsingHeader::new(folder)
                        .id_salt((&group.dir, !filter.is_empty()))
                        .default_open(!group.external || !filter.is_empty())
                        .show(ui, |ui| {
                            for file in group.files.iter().filter(|f| matches(f)) {
                                let marked = breaks.has_file(file);
                                let selected = active == Some(file);
                                let response = ui.add_sized(
                                    vec2(ui.available_width().max(80.0), 21.0),
                                    Button::selectable(selected, name(file)).right_text(" "),
                                );
                                if marked {
                                    let dot = response.rect.right_center() - vec2(12.0, 0.0);
                                    ui.painter().circle_filled(
                                        dot,
                                        3.5,
                                        palette.pick(0xff6868, 0xc32635),
                                    );
                                }
                                if response.on_hover_text(file.display().to_string()).clicked() {
                                    opened = Some(file.clone());
                                }
                            }
                        })
                        .header_response
                        .on_hover_text(group.dir.display().to_string());
                }
                if !any {
                    ui.weak("No matching files");
                }
            });
        opened
    }
}
