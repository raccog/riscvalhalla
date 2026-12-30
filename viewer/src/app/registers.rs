use super::*;

impl App {
    pub(super) fn registers(&mut self, ui: &mut Ui) -> Option<Action> {
        ui.horizontal(|ui| {
            ui.selectable_value(&mut self.tab, Tab::Integer, "Registers");
            ui.selectable_value(&mut self.tab, Tab::Float, "Floating point");
            ui.selectable_value(&mut self.tab, Tab::Csrs, "CSRs");
        });
        ui.separator();
        let sim = self.sim.as_ref()?;
        if self.tab != Tab::Csrs {
            ui.weak("Right-click to trace a value or find its last change.");
        }
        let (now, before) = (sim.registers(self.hart), sim.before(self.hart));
        // Name, number, value now and before.
        let rows: Vec<(String, String, u64, u64)> = match self.tab {
            Tab::Integer => (0..32)
                .map(|i| (REG_NAMES[i].into(), format!("x{i}"), now.x[i], before.x[i]))
                .collect(),
            Tab::Float => (0..32)
                .map(|i| {
                    (
                        FLOAT_NAMES[i].into(),
                        format!("f{i}"),
                        now.f[i],
                        before.f[i],
                    )
                })
                .collect(),
            Tab::Csrs => (now.csrs.iter())
                .map(|(&addr, &value)| {
                    let old = before.csrs.get(&addr).copied().unwrap_or(value);
                    (csr_name(addr as u32), format!("{addr:#05x}"), value, old)
                })
                .collect(),
        };
        let palette = Palette::of(ui);
        let is_float = self.tab == Tab::Float;
        // Which CSR each row has.
        let csrs: Vec<u16> = match self.tab {
            Tab::Csrs => now.csrs.keys().copied().collect(),
            _ => Vec::new(),
        };
        let mut clicked = None;
        let mut search = None;
        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            let grid = Grid::new(("registers", self.tab as u8)).num_columns(3);
            grid.spacing(vec2(12.0, 2.0)).show(ui, |ui| {
                for (i, (name, number, value, old)) in rows.into_iter().enumerate() {
                    let csr = csrs.get(i).copied();
                    let is_shown = self.view == View::Csr && csr == Some(self.csrs.selected);
                    let mut text = mono(format!("{value:016x}"));
                    if value != old {
                        text = text.background_color(palette.changed()).strong();
                    }
                    let mut title = mono(&name).strong();
                    if is_shown {
                        title = title.background_color(ui.visuals().selection.bg_fill);
                    }
                    // The name and number of a CSR can be clicked as its value can.
                    let mut label = |text: RichText| ui.add(Label::new(text).sense(Sense::click()));
                    let (title, number) = (label(title), label(mono(number).weak()));
                    let shown = label(text);
                    if !is_float && (shown.clicked() || title.clicked() || number.clicked()) {
                        clicked = Some((name, csr));
                    }
                    if csr.is_none() && (i != 0 || is_float) {
                        let hart = self.hart;
                        let watch = if is_float {
                            Watch::Float { hart, reg: i }
                        } else {
                            Watch::Integer { hart, reg: i }
                        };
                        for response in [&title, &number, &shown] {
                            if let Some(action) = watch_menu(response, watch) {
                                search = Some(action);
                            }
                        }
                    }
                    shown.on_hover_ui(|ui| {
                        if is_float {
                            let single = f32::from_bits(value as u32);
                            ui.label(mono(format!("double {}", f64::from_bits(value))));
                            if value >> 32 == 0xffff_ffff {
                                ui.label(mono(format!("single {single}")));
                            }
                        } else {
                            ui.label(mono(format!("{}", value as i64)));
                        }
                        if value != old {
                            ui.label(mono(format!("was {old:016x}")));
                        }
                        if csr.is_some() {
                            ui.weak("Click to see what its bits mean.");
                        } else if !is_float {
                            ui.weak("Click to see the memory there.");
                        }
                    });
                    ui.end_row();
                }
            });
        });
        match clicked {
            Some((_, Some(csr))) => {
                self.csrs.selected = csr;
                self.view = View::Csr;
            }
            Some((name, None)) => {
                self.memory.go_to_register(&name);
                self.view = View::Memory;
            }
            None => {}
        }
        search
    }
}
