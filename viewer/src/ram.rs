//! What is in memory at an address, or where a register points, and how the address gets
//! there through the page table: a view below the stages.

mod rows;
mod translation;

use translation::translation;

use std::cell::RefCell;
use std::collections::HashMap;

use eframe::egui::text::{LayoutJob, TextFormat};
use eframe::egui::{
    self, Button, CollapsingHeader, Color32, ComboBox, Grid, Key, Label, Rect, Response, RichText,
    ScrollArea, Sense, TextEdit, TextStyle, Ui, vec2,
};
use riscvalhalla::csr::{PAGE_SIZE, SATP};
use riscvalhalla::regs::REG_NAMES;

use crate::app::{Action, Palette, mono, watch_menu};
use crate::disasm::csr_name;
use crate::memory::{held_by, marked};
use crate::names::Names;
use crate::paging::{Entry, Space, Table, Walk, root};
use crate::sim::{Registers, Sim, Watch};
use crate::words::Status;

/// What memory is shown as.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    /// With what each points to.
    Doublewords,
    Words,
    Bytes,
    /// Those of a page table that are not empty.
    Entries,
}

impl Format {
    const ALL: [(Self, &str); 4] = [
        (Self::Doublewords, "8 bytes"),
        (Self::Words, "4 bytes"),
        (Self::Bytes, "Bytes"),
        (Self::Entries, "Page table"),
    ];

    fn size(self) -> u64 {
        match self {
            Self::Doublewords | Self::Entries => 8,
            Self::Words => 4,
            Self::Bytes => 1,
        }
    }

    fn columns(self) -> u64 {
        match self {
            Self::Doublewords => 2,
            Self::Entries => 4,
            Self::Words => 8,
            Self::Bytes => 16,
        }
    }
}

const SPACES: [(Space, &str); 3] = [
    (Space::Core, "As the core sees it"),
    (Space::Paged, "Through the page table"),
    (Space::Physical, "Physical"),
];

#[derive(Debug, Clone, PartialEq)]
struct Place {
    /// As it was typed. If it is a register, this goes where that goes.
    text: String,
    space: Space,
    format: Format,
    /// How far it has been scrolled.
    rows: i64,
}

pub struct Memory {
    at: Place,
    /// In the field, until Enter is pressed.
    typed: String,
    /// Where it was before each click on an address.
    trail: Vec<Place>,
    /// Of a row, not enough to scroll by one.
    scrolled: f32,
    /// How many rows there was room for.
    room: i64,
}

impl Default for Memory {
    fn default() -> Self {
        let text = "sp".to_string();
        Self {
            typed: text.clone(),
            at: Place {
                text,
                space: Space::Core,
                format: Format::Doublewords,
                rows: 0,
            },
            trail: Vec::new(),
            scrolled: 0.0,
            room: 1,
        }
    }
}

impl Memory {
    /// Goes to an address, register or variable, as if it had been typed.
    pub fn go(&mut self, text: &str) {
        self.go_in(text, self.at.space, self.at.format);
    }

    /// To where a register points. That of `satp` is a page table.
    pub fn go_to_register(&mut self, name: &str) {
        if name == csr_name(SATP as u32) {
            self.go_in(name, Space::Physical, Format::Entries);
        } else {
            self.go(name);
        }
    }

    pub fn go_in(&mut self, text: &str, space: Space, format: Format) {
        let place = Place {
            text: text.trim().into(),
            space,
            format,
            rows: 0,
        };
        if place != self.at {
            self.trail.push(std::mem::replace(&mut self.at, place));
        }
        self.typed.clone_from(&self.at.text);
    }

    fn go_back(&mut self) {
        if let Some(place) = self.trail.pop() {
            self.typed.clone_from(&place.text);
            self.at = place;
        }
    }

    pub(crate) fn show(&mut self, ui: &mut Ui, sim: &Sim, hart: usize) -> Option<Action> {
        let registers = sim.registers(hart);
        self.choose(ui);
        let found = (sim.program.symbols).find_any(&self.at.text, |name| value(&registers, name));
        let addr = match found {
            Ok(addr) => addr,
            Err(message) => {
                ui.colored_label(Palette::of(ui).status(Status::Dropped), message);
                return None;
            }
        };
        let now = Reader::new(sim, &registers, self.at.space, false);
        let before = Reader::new(sim, sim.before(hart), self.at.space, true);
        let table = translation(ui, sim, hart, addr, (&now, &before));
        ui.add_space(4.0);
        let clicked = self.rows(ui, sim, addr, (&now, &before));
        match table.or(clicked)? {
            Link::Go(addr, space, format) => {
                self.go_in(&format!("{addr:x}"), space.unwrap_or(self.at.space), format);
                None
            }
            Link::Watch(watch) => Some(watch),
        }
    }
}

enum Link {
    /// Follow a pointer, possibly into a different address space.
    Go(u64, Option<Space>, Format),
    /// Find the instruction that changed the cell itself.
    Watch(Action),
}

/// The value of a register or CSR.
fn value(registers: &Registers, name: &str) -> Option<u64> {
    let named = REG_NAMES.iter().position(|known| *known == name);
    let numbered = || name.strip_prefix('x')?.parse().ok().filter(|i| *i < 32);
    let s0 = || (name == "fp").then_some(8);
    if let Some(i) = named.or_else(numbered).or_else(s0) {
        return Some(registers.x[i]);
    }
    let mut csrs = registers.csrs.iter();
    let (&addr, &value) = csrs.find(|(addr, _)| csr_name(**addr as u32) == name)?;
    Some(if addr == SATP { root(value) } else { value })
}

/// Where in memory a register points, or a variable or address is, for a core. An address
/// that is not mapped is taken to be physical.
pub(crate) fn physical(sim: &Sim, hart: usize, text: &str) -> Result<u64, String> {
    let registers = sim.registers(hart);
    let addr = (sim.program.symbols).find_any(text, |name| value(&registers, name))?;
    if let Some(pa) = Names::of(sim).physical(hart, addr) {
        return Ok(pa);
    }
    let reader = Reader::new(sim, &registers, Space::Core, false);
    Ok(reader.physical(addr).unwrap_or(addr))
}

/// Where a virtual address is by the page table of the first core that has one for it,
/// whatever the mode is.
pub(crate) fn through_table(sim: &Sim, va: u64) -> Option<u64> {
    (0..sim.config.harts).find_map(|hart| {
        let reader = Reader::new(sim, &sim.registers(hart), Space::Paged, false);
        reader.walk(va).ok()?.end.ok().map(|page| page.pa)
    })
}

/// Reads memory now, or as it was at the last mark, by the addresses that a core uses, or
/// used then.
pub(crate) struct Reader<'a> {
    sim: &'a Sim,
    table: Result<Table, &'static str>,
    before: bool,
    /// Where the pages looked at so far are, or None if nowhere.
    pages: RefCell<HashMap<u64, Option<u64>>>,
}

impl<'a> Reader<'a> {
    pub(crate) fn new(sim: &'a Sim, registers: &Registers, space: Space, before: bool) -> Self {
        Self {
            sim,
            table: Table::of(registers, space),
            before,
            pages: RefCell::default(),
        }
    }

    /// `size` bytes at a multiple of that.
    fn read(&self, pa: u64, size: u64) -> Option<u64> {
        let mut bytes = [0; 8];
        let part = &mut bytes[..size as usize];
        let is_there = if self.before {
            self.sim.read_ram_before(pa, part)
        } else {
            self.sim.read_ram(pa, part)
        };
        is_there.then_some(u64::from_le_bytes(bytes))
    }

    /// None where addresses are physical, or why.
    fn walk(&self, va: u64) -> Result<Walk, &'static str> {
        Ok(self.table?.walk(va, |addr| self.read(addr, 8)))
    }

    fn physical(&self, va: u64) -> Option<u64> {
        let page = va & !(PAGE_SIZE - 1);
        let find = || match self.walk(page) {
            Ok(walk) => walk.end.ok().map(|page| page.pa),
            Err(_) => Some(page),
        };
        let found = *self.pages.borrow_mut().entry(page).or_insert_with(find);
        Some(found? + va % PAGE_SIZE)
    }

    /// Debug information can describe unaligned values spanning two virtual pages.
    pub(crate) fn word(&self, va: u64, size: u64) -> Option<u64> {
        if !(1..=8).contains(&size) {
            return None;
        }
        let first = size.min(PAGE_SIZE - va % PAGE_SIZE);
        let low = self.read(self.physical(va)?, first)?;
        if first == size {
            return Some(low);
        }
        let high = self.read(self.physical(va.checked_add(first)?)?, size - first)?;
        Some(low | (high << (8 * first)))
    }

    /// Or why there is none to show.
    fn value(&self, va: u64, size: u64) -> Result<u64, &'static str> {
        let pa = self.physical(va).ok_or("not mapped")?;
        self.read(pa, size).ok_or(if self.sim.is_device(pa) {
            "a device, which reading could change"
        } else {
            "no memory"
        })
    }
}

struct Cell {
    at: u64,
    now: Result<u64, &'static str>,
    before: Result<u64, &'static str>,
}

impl Cell {
    /// The bits that are not as they were. If there was nothing before, it is the page table
    /// that has changed.
    fn changed(&self) -> u64 {
        match (self.now, self.before) {
            (Ok(now), Ok(before)) => now ^ before,
            _ => 0,
        }
    }

    fn show(&self, ui: &mut Ui, sim: &Sim, format: Format, now: &Reader) -> Option<Link> {
        let size = format.size() as usize;
        let Ok(value) = self.now else {
            ui.label(mono("-".repeat(2 * size)).weak());
            if format == Format::Doublewords {
                ui.label("");
            }
            return None;
        };
        let symbols = &sim.program.symbols;
        let (text, link) = match format {
            Format::Entries => {
                let entry = Entry(value);
                let to = |format| Link::Go(entry.pa(), Some(Space::Physical), format);
                let link = match entry {
                    _ if !entry.is_valid() => None,
                    _ if entry.is_page() => Some(to(Format::Doublewords)),
                    _ => Some(to(Format::Entries)),
                };
                let mut text = LayoutJob::default();
                let index = self.at % PAGE_SIZE / 8;
                add(ui, &mut text, &format!("{index:>3} "), false, true);
                add(
                    ui,
                    &mut text,
                    &entry.describe(),
                    self.changed() != 0,
                    value == 0,
                );
                (text, link)
            }
            _ => {
                let mut text = LayoutJob::default();
                for byte in (0..size).rev() {
                    let changed = self.changed() >> (8 * byte) & 0xff != 0;
                    let digits = format!("{:02x}", value >> (8 * byte) & 0xff);
                    add(ui, &mut text, &digits, changed, value == 0);
                }
                let is_pointer = format == Format::Doublewords && now.value(value & !7, 8).is_ok();
                (text, is_pointer.then_some(Link::Go(value, None, format)))
            }
        };
        let mut response = ui.add(Label::new(text).sense(Sense::click()));
        if link.is_some() {
            response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
        }
        let clicked = response.clicked();
        let watch = Watch::Memory {
            pa: now.physical(self.at)?,
            size,
        };
        let search = watch_menu(&response, watch);
        self.details(response, sim, format, now, link.is_some());
        if format == Format::Doublewords {
            // Of one width, so that the columns stay where they are.
            const WIDTH: usize = 26;
            let mut name = (symbols.at_any(value).filter(|_| value != 0)).unwrap_or_default();
            if name.chars().count() > WIDTH {
                name = name.chars().take(WIDTH - 1).chain(['…']).collect();
            }
            ui.label(mono(format!("{name:WIDTH$}")).weak());
        }
        if let Some(action) = search {
            Some(Link::Watch(action))
        } else {
            link.filter(|_| clicked)
        }
    }

    fn details(&self, response: Response, sim: &Sim, format: Format, now: &Reader, link: bool) {
        response.on_hover_ui(|ui| {
            let symbols = &sim.program.symbols;
            let mut place = format!("{:x}", self.at);
            if let Some(name) = symbols.at_any(self.at) {
                place += &format!(" {name}");
            }
            ui.label(mono(place).strong());
            let pa = now.physical(self.at).unwrap_or(self.at);
            if pa != self.at {
                ui.label(mono(format!("physical {pa:x}")));
            }
            let width = 2 * format.size() as usize;
            if let (Format::Entries, Ok(value)) = (format, self.now) {
                ui.label(mono(format!("{value:0width$x}")));
            }
            match self.before {
                Ok(old) if self.changed() != 0 => {
                    ui.label(mono(format!("was {old:0width$x}")));
                }
                Err(why) => {
                    ui.label(format!("Before the last step: {why}."));
                }
                _ => {}
            }
            if let Ok(value) = self.now
                && format == Format::Doublewords
                && let Some(name) = symbols.at_any(value).filter(|_| value != 0)
            {
                ui.label(mono(name));
            }
            for holder in held_by(sim, pa & !63) {
                ui.label(holder);
            }
            if link {
                ui.weak("Click to go there.");
            }
        });
    }

    /// The bytes as ASCII.
    fn add_text(&self, ui: &Ui, size: u64, text: &mut LayoutJob) {
        for byte in 0..size {
            let (letter, changed) = match self.now {
                Ok(value) => {
                    let letter = (value >> (8 * byte)) as u8;
                    (letter, self.changed() >> (8 * byte) & 0xff != 0)
                }
                Err(_) => (0, false),
            };
            let is_text = letter.is_ascii_graphic() || letter == b' ';
            let letter = if is_text { letter as char } else { '.' };
            add(ui, text, &letter.to_string(), changed, !is_text);
        }
    }
}

fn add(ui: &Ui, job: &mut LayoutJob, text: &str, changed: bool, weak: bool) {
    let visuals = ui.visuals();
    let format = TextFormat {
        font_id: TextStyle::Monospace.resolve(ui.style()),
        color: match (changed, weak) {
            (true, _) => visuals.strong_text_color(),
            (_, true) => visuals.weak_text_color(),
            _ => visuals.text_color(),
        },
        background: if changed {
            Palette::of(ui).changed()
        } else {
            Color32::TRANSPARENT
        },
        ..TextFormat::default()
    };
    job.append(text, 0.0, format);
}
