//! What a CSR is for, and what each of its bits means now. The fields are those that
//! `rtl/csr.sv` has: the bits that it always reads as 0 are left out.

mod descriptions;
mod fields;

use descriptions::CSRS;
use fields::*;

use eframe::egui::{
    Align2, Button, FontId, Frame, Grid, Pos2, Rect, RichText, ScrollArea, Sense, Stroke, Ui, vec2,
};
use riscvalhalla::Clint;
use riscvalhalla::csr::*;
use riscvalhalla::platform::CLINT_BASE;

use crate::app::{Palette, mono};
use crate::disasm::{csr_name, disassemble};
use crate::sim::{Registers, Sim};
use crate::words::{cause_name, mode};

/// A field and what it can depend on.
pub struct Now<'a> {
    csr: u16,
    /// Of the field, and of all of the CSR.
    field: u64,
    whole: u64,
    registers: &'a Registers,
    /// `mtime` in the CLINT.
    time: u64,
    name_of: &'a dyn Fn(u64) -> Option<String>,
}

impl Now<'_> {
    /// With the function that it is in, if there is one.
    fn place(&self, addr: u64) -> String {
        match (self.name_of)(addr) {
            Some(name) => format!("{addr:x}, {name}"),
            None => format!("{addr:x}"),
        }
    }

    fn is_supervisors(&self) -> bool {
        self.csr >> 8 & 3 == 1
    }

    /// The mode whose trap CSRs these are.
    fn owner(&self) -> &'static str {
        match self.is_supervisors() {
            true => "supervisor mode",
            false => "machine mode",
        }
    }

    /// The modes that an environment or counter CSR is about.
    fn governed(&self) -> &'static str {
        match self.is_supervisors() {
            true => "user mode",
            false => "supervisor and user mode",
        }
    }
}

#[derive(Clone, Copy)]
enum Meaning {
    /// Of one bit: when it is off, and when it is on.
    Flag(&'static str, &'static str),
    Of(fn(&Now) -> String),
}
use Meaning::{Flag, Of};

pub struct Field {
    pub low: u32,
    pub width: u32,
    pub name: &'static str,
    title: &'static str,
    meaning: Meaning,
}

impl Field {
    pub fn mask(&self) -> u64 {
        u64::MAX >> (64 - self.width) << self.low
    }

    /// Such as 12:11, or 7.
    pub fn bits(&self) -> String {
        match self.width {
            1 => self.low.to_string(),
            width => format!("{}:{}", self.low + width - 1, self.low),
        }
    }
}

const fn bits(
    low: u32,
    width: u32,
    name: &'static str,
    title: &'static str,
    meaning: fn(&Now) -> String,
) -> Field {
    Field {
        low,
        width,
        name,
        title,
        meaning: Of(meaning),
    }
}

const fn flag(
    low: u32,
    name: &'static str,
    title: &'static str,
    off: &'static str,
    on: &'static str,
) -> Field {
    Field {
        low,
        width: 1,
        name,
        title,
        meaning: Flag(off, on),
    }
}

pub struct Csr {
    pub addr: u16,
    pub title: &'static str,
    pub text: &'static str,
    pub fields: &'static [Field],
}

pub fn describe(addr: u16) -> Option<&'static Csr> {
    CSRS.iter().find(|csr| csr.addr == addr)
}

// ------------------------------------------------------------------- view

/// The CSR as it is now. For `mip` that includes what the devices ask for.
pub fn value(sim: &Sim, hart: usize, registers: &Registers, csr: u16) -> u64 {
    let stored = registers.csr(csr);
    if csr != MIP {
        return stored;
    }
    let mut pending = stored;
    if registers.csr(MENVCFG) & MENVCFG_STCE != 0 {
        let is_due = time(sim) >= registers.csr(STIMECMP);
        pending = pending & !MIP_STIP | if is_due { MIP_STIP } else { 0 };
    }
    if sim.has_overflowed(hart) {
        pending |= MIP_LCOFIP;
    }
    pending | sim.bus().hart_lines(hart)
}

fn time(sim: &Sim) -> u64 {
    let clint = sim.bus().device::<Clint>(CLINT_BASE);
    clint.map_or(0, Clint::mtime)
}

/// What each field means now, in the order of `Csr::fields`.
pub fn meanings(sim: &Sim, hart: usize, csr: &Csr) -> Vec<(u64, String)> {
    let registers = &sim.registers(hart);
    let whole = value(sim, hart, registers, csr.addr);
    let time = time(sim);
    let name_of = |addr| sim.program.symbols.at(addr);
    let mean = |field: &Field| {
        let now = Now {
            csr: csr.addr,
            field: (whole & field.mask()) >> field.low,
            whole,
            registers,
            time,
            name_of: &name_of,
        };
        let text = match field.meaning {
            Flag(off, _) if now.field == 0 => off.into(),
            Flag(_, on) => on.into(),
            Of(meaning) => meaning(&now),
        };
        (now.field, text)
    };
    csr.fields.iter().map(mean).collect()
}

/// Whether software often keeps an address there.
fn is_address(csr: u16) -> bool {
    matches!(
        csr,
        STVEC | SSCRATCH | SEPC | STVAL | SATP | MTVEC | MSCRATCH | MEPC | MTVAL
    )
}

/// The CSR that was clicked on, and the field that the mouse was on in the last frame.
pub struct Csrs {
    pub selected: u16,
    hovered: Option<usize>,
}

impl Default for Csrs {
    fn default() -> Self {
        Self {
            selected: MSTATUS,
            hovered: None,
        }
    }
}

impl Csrs {
    /// Returns whether the memory that it points to is to be shown.
    pub fn show(&mut self, ui: &mut Ui, sim: &Sim, hart: usize) -> bool {
        let name = csr_name(self.selected as u32);
        let Some(csr) = describe(self.selected) else {
            ui.weak(format!("There is no description of {name}."));
            return false;
        };
        let whole = value(sim, hart, &sim.registers(hart), csr.addr);
        // What the devices asked for then is not known.
        let old = match csr.addr {
            MIP => whole,
            addr => sim.before(hart).csr(addr),
        };
        let mut wants_memory = false;
        let mut hovered = None;
        ScrollArea::both()
            .id_salt("csr")
            .auto_shrink(false)
            .show(ui, |ui| {
                let frame = Frame::new()
                    .fill(ui.visuals().faint_bg_color)
                    .corner_radius(4)
                    .inner_margin(8);
                frame.show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal_wrapped(|ui| {
                        ui.label(mono(&name).strong().size(15.0));
                        ui.label(RichText::new(csr.title).size(15.0));
                        ui.weak(mono(format!("{:#05x}", csr.addr)));
                    });
                    ui.label(csr.text);
                    ui.horizontal_wrapped(|ui| {
                        ui.label(mono(format!("{whole:016x}")).strong());
                        if whole != old {
                            ui.weak("was");
                            ui.label(mono(format!("{old:016x}")));
                        }
                        if is_address(csr.addr) {
                            let button = ui.add(Button::new("Show in Memory").small());
                            wants_memory = button.clicked();
                        }
                    });
                    ui.add_space(4.0);
                    hovered = self.map(ui, csr, whole, old);
                });
                ui.add_space(6.0);
                hovered = self.table(ui, sim, hart, csr, old).or(hovered);
            });
        self.hovered = hovered;
        wants_memory
    }

    /// All 64 bits, in two rows, with each field in a frame. Returns the field under the mouse.
    fn map(&self, ui: &mut Ui, csr: &Csr, whole: u64, old: u64) -> Option<usize> {
        const NUMBERS: f32 = 14.0;
        const CELL: f32 = 20.0;
        const ROW: f32 = NUMBERS + CELL + 4.0;
        let palette = Palette::of(ui);
        let cell = ((ui.available_width() - 32.0) / 32.0).clamp(14.0, 30.0);
        // A little space between bytes makes them easier to count.
        let left = |bit: u32| (31 - bit % 32) as f32 * cell + ((31 - bit % 32) / 8) as f32 * 6.0;
        let size = vec2(left(0) + cell, 2.0 * ROW);
        let (area, response) = ui.allocate_exact_size(size, Sense::hover());
        let painter = ui.painter_at(area.expand(1.0));
        let rect = |bit: u32| {
            let top = area.top() + (1 - bit / 32) as f32 * ROW + NUMBERS;
            Rect::from_min_size(Pos2::new(area.left() + left(bit), top), vec2(cell, CELL))
        };
        let field_of =
            |bit: u32| (csr.fields.iter()).position(|field| field.mask() >> bit & 1 != 0);
        let mouse = response.hover_pos();
        let mut hovered = None;
        for bit in 0..64 {
            let rect = rect(bit);
            let field = field_of(bit);
            if field.is_some() && mouse.is_some_and(|mouse| rect.contains(mouse)) {
                hovered = field;
            }
            let is_on = whole >> bit & 1 != 0;
            let fill = match field {
                None => None,
                Some(_) if field == self.hovered => Some(ui.visuals().selection.bg_fill),
                Some(_) if (whole ^ old) >> bit & 1 != 0 => Some(palette.changed()),
                Some(_) => Some(ui.visuals().widgets.inactive.weak_bg_fill),
            };
            if let Some(fill) = fill {
                painter.rect_filled(rect, 0.0, fill);
            }
            let ink = match (field, is_on) {
                (Some(_), true) => ui.visuals().strong_text_color(),
                (Some(_), false) => ui.visuals().text_color(),
                (None, _) => ui.visuals().weak_text_color().gamma_multiply(0.6),
            };
            let digit = if is_on { "1" } else { "0" };
            let font = FontId::monospace(12.0);
            painter.text(rect.center(), Align2::CENTER_CENTER, digit, font, ink);
            // Where a field ends, and where a byte does.
            let edge = Stroke::new(1.0, ui.visuals().text_color());
            let is_last = bit == 63 || field_of(bit + 1) != field;
            let is_first = bit == 0 || field_of(bit - 1) != field;
            if field.is_some() {
                painter.hline(rect.x_range(), rect.top(), edge);
                painter.hline(rect.x_range(), rect.bottom(), edge);
                if is_last {
                    painter.vline(rect.left(), rect.y_range(), edge);
                }
                if is_first {
                    painter.vline(rect.right(), rect.y_range(), edge);
                }
            }
            if (field.is_some() && (is_first || is_last)) || bit % 8 == 0 || bit % 8 == 7 {
                let at = Pos2::new(rect.center().x, rect.top() - 1.0);
                let font = FontId::proportional(9.0);
                let ink = ui.visuals().weak_text_color();
                painter.text(at, Align2::CENTER_BOTTOM, bit, font, ink);
            }
        }
        if let Some(field) = hovered.map(|i| &csr.fields[i]) {
            response.on_hover_ui_at_pointer(|ui| {
                ui.label(format!("{} {}", field.name, field.title));
            });
        }
        hovered
    }

    fn table(&self, ui: &mut Ui, sim: &Sim, hart: usize, csr: &Csr, old: u64) -> Option<usize> {
        let palette = Palette::of(ui);
        let mut hovered = None;
        let grid = Grid::new(("csr", csr.addr)).num_columns(5).striped(true);
        grid.spacing(vec2(16.0, 3.0)).show(ui, |ui| {
            for heading in ["Bits", "Field", "", "Value", "What it means now"] {
                ui.weak(heading);
            }
            ui.end_row();
            let rows = csr.fields.iter().zip(meanings(sim, hart, csr));
            for (i, (field, (now, text))) in rows.enumerate() {
                let bits = ui.label(mono(field.bits()).weak());
                let mut name = mono(field.name).strong();
                if self.hovered == Some(i) {
                    name = name.background_color(ui.visuals().selection.bg_fill);
                }
                ui.label(name);
                ui.label(field.title);
                let mut value = mono(format!("{now:x}"));
                if csr.addr != MIP && now != (old & field.mask()) >> field.low {
                    value = value.background_color(palette.changed()).strong();
                }
                ui.label(value);
                let means = ui.label(text);
                let mut row = bits.rect.union(means.rect);
                row.max.x = row.max.x.max(ui.clip_rect().right());
                if ui.rect_contains_pointer(row) {
                    hovered = Some(i);
                }
                ui.end_row();
            }
        });
        hovered
    }
}
