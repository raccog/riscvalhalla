//! What made a core trap, in words, and the view of its last traps, below the stages.

mod explain;

use eframe::egui::{
    Button, ComboBox, CursorIcon, Frame, Grid, Label, PopupCloseBehavior, RichText, ScrollArea,
    Sense, Shape, Ui, vec2,
};
use riscvalhalla::commit::Commit;
use riscvalhalla::csr::*;
use riscvalhalla::platform::{
    CLINT_BASE, PLIC_BASE, UART_BASE, UART_IRQ, UART_SIZE, VIRTIO0_BASE, VIRTIO0_IRQ, VIRTIO0_SIZE,
};
use riscvalhalla::plic::{PLIC_CONTEXT_M, PLIC_CONTEXT_S, PLIC_HART_CONTEXTS, Plic};
use riscvalhalla::rtl::probe::Traced;
use riscvalhalla::{Access, Bus, Clint};

use crate::app::{Palette, instruction, mono};
use crate::disasm::{csr_name, is_known};
use crate::paging::{Space, Table, Walk};
use crate::program::Program;
use crate::sim::{Registers, Sim};
use crate::words::{Status, cause_name, mode};

const USER: u8 = 0;
const SUPERVISOR: u8 = 1;
const MACHINE: u8 = 3;

const OPCODE_LOAD_FP: u32 = 0x07;
const OPCODE_MISC_MEM: u32 = 0x0f;
const OPCODE_STORE_FP: u32 = 0x27;
const OPCODE_SYSTEM: u32 = 0x73;
/// Multiplications with additions, and all else in floating point.
const OPCODES_FP: [u32; 5] = [0x43, 0x47, 0x4b, 0x4f, 0x53];

// ----------------------------------------------------------- what to stop at

/// What sort of trap it is, to choose which ones to run to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    PageFault,
    SystemCall,
    FirmwareCall,
    Interrupt,
    Other,
}

impl Kind {
    pub const ALL: [Self; 5] = [
        Self::PageFault,
        Self::SystemCall,
        Self::FirmwareCall,
        Self::Interrupt,
        Self::Other,
    ];

    pub fn of(interrupt: bool, cause: u8) -> Self {
        match (interrupt, cause) {
            (true, _) => Self::Interrupt,
            (_, 12 | 13 | 15) => Self::PageFault,
            (_, 8) => Self::SystemCall,
            (_, 9) => Self::FirmwareCall,
            _ => Self::Other,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::PageFault => "Page faults",
            Self::SystemCall => "System calls",
            Self::FirmwareCall => "Firmware calls",
            Self::Interrupt => "Interrupts",
            Self::Other => "Other exceptions",
        }
    }

    fn hint(self) -> &'static str {
        match self {
            Self::PageFault => "Of loads, stores and instructions",
            Self::SystemCall => "ECALL in user mode",
            Self::FirmwareCall => "ECALL in supervisor mode, as to OpenSBI",
            Self::Interrupt => "Of timers, devices and other cores",
            Self::Other => "Illegal instructions, breakpoints, access faults and the like",
        }
    }
}

/// Some of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Kinds([bool; Kind::ALL.len()]);

impl Kinds {
    pub const ANY: Self = Self([true; Kind::ALL.len()]);

    pub fn only(kind: Kind) -> Self {
        Self(Kind::ALL.map(|other| other == kind))
    }

    pub fn have(&self, interrupt: bool, cause: u8) -> bool {
        self.0[Kind::of(interrupt, cause) as usize]
    }

    fn is_empty(&self) -> bool {
        !self.0.contains(&true)
    }

    fn name(&self) -> String {
        let chosen = || Kind::ALL.iter().filter(|kind| self.0[**kind as usize]);
        match chosen().count() {
            0 => "No trap".into(),
            1 => chosen().next().unwrap().name().into(),
            all if all == self.0.len() => "Any trap".into(),
            some => format!("{some} kinds"),
        }
    }
}

// --------------------------------------------------------------- what it was

/// A trap that has just been taken, and the registers as it found them.
#[derive(Debug, Clone)]
pub struct Found {
    pub commit: Commit,
    pub registers: Registers,
}

#[derive(Debug, Clone)]
pub struct Trap {
    /// In which it is in the write stage.
    pub cycle: u64,
    /// The instruction that trapped, or the one that the interrupt came before.
    pub pc: u64,
    insn: u32,
    fetched: u32,
    pub interrupt: bool,
    pub cause: u8,
    /// As in `stval` or `mtval`.
    pub value: u64,
    /// The mode that it came from, and the one that takes it, at `handler`.
    pub from: u8,
    pub to: u8,
    pub handler: u64,
    /// What caused it, in whole sentences. It is worked out at once, as the page table that it
    /// may be about soon changes.
    pub why: String,
    /// What a call has in its registers.
    passed: Vec<(&'static str, u64)>,
}

impl Trap {
    pub fn new(cycle: u64, found: Found, traced: &Traced, program: &Program, bus: &Bus) -> Self {
        let Found { commit, registers } = found;
        let trap = commit.trap.expect("it is a trap");
        let (interrupt, cause) = (trap.interrupt, trap.cause as u8);
        let scene = Scene {
            registers: &registers,
            program,
            bus,
            hart: commit.hart,
            insn: traced.insn,
            fetched: traced.fetched,
            value: trap.tval,
        };
        let names: &[_] = match (interrupt, cause) {
            (false, 8) => &["a7", "a0", "a1", "a2", "a3", "a4", "a5"],
            (false, 9 | 11) => &["a7", "a6", "a0", "a1", "a2", "a3", "a4", "a5"],
            _ => &[],
        };
        let number = |name: &str| 10 + (name.as_bytes()[1] - b'0') as usize;
        Self {
            cycle,
            pc: commit.pc,
            insn: traced.insn,
            fetched: traced.fetched,
            interrupt,
            cause,
            value: trap.tval,
            from: commit.privilege,
            to: commit.next_privilege,
            handler: commit.next_pc,
            why: scene.why(interrupt, cause),
            passed: (names.iter())
                .map(|name| (*name, registers.x[number(name)]))
                .collect(),
        }
    }

    pub fn name(&self) -> &'static str {
        cause_name(self.interrupt, self.cause)
    }

    /// Whether its value is the address that an access was for.
    fn has_address(&self) -> bool {
        !self.interrupt && matches!(self.cause, 1 | 4..=7 | 12 | 13 | 15)
    }
}

/// What there was when a core trapped.
struct Scene<'a> {
    registers: &'a Registers,
    program: &'a Program,
    bus: &'a Bus,
    hart: usize,
    insn: u32,
    fetched: u32,
    value: u64,
}

/// Which traps to run to, and which one is shown.
pub struct Traps {
    pub kinds: Kinds,
    /// By its cycle. If there is none, it is the last one.
    selected: Option<u64>,
}

impl Default for Traps {
    fn default() -> Self {
        Self {
            kinds: Kinds::ANY,
            selected: None,
        }
    }
}

impl Traps {
    pub fn can_run(&self) -> bool {
        !self.kinds.is_empty()
    }

    pub fn show_last(&mut self) {
        self.selected = None;
    }

    pub fn choose(&mut self, ui: &mut Ui) {
        ComboBox::from_id_salt("kinds")
            .selected_text(self.kinds.name())
            .width(120.0)
            .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
            .show_ui(ui, |ui| {
                for kind in Kind::ALL {
                    let on = &mut self.kinds.0[kind as usize];
                    ui.checkbox(on, kind.name()).on_hover_text(kind.hint());
                }
            })
            .response
            .on_hover_text("Which traps to stop at");
    }

    /// Returns an address whose memory is to be shown.
    pub fn show(&mut self, ui: &mut Ui, sim: &Sim, hart: usize) -> Option<(u64, Space)> {
        let traps = sim.traps(hart);
        let selected = traps.iter().find(|trap| Some(trap.cycle) == self.selected);
        let Some(shown) = selected.or(traps.back()) else {
            ui.weak("This core has not trapped yet.");
            return None;
        };
        let clicked = details(ui, sim, shown);
        ui.add_space(6.0);
        ui.weak("The last traps, latest first. Click on one to see more of it.");
        // Without a name of its own it would begin where the diagram, shown in the same place, is.
        let scroll = ScrollArea::both().id_salt("traps").auto_shrink(false);
        scroll.show(ui, |ui| {
            let grid = Grid::new("traps").num_columns(4).striped(true);
            grid.spacing(vec2(16.0, 2.0)).show(ui, |ui| {
                for trap in traps.iter().rev() {
                    let behind = ui.painter().add(Shape::Noop);
                    let still = |text: RichText| Label::new(text).selectable(false);
                    let number = format!("{:>10}", sim.number(trap.cycle));
                    let first = ui.add(still(mono(number).weak()));
                    let is_shown = trap.cycle == shown.cycle;
                    let name = ui.selectable_label(is_shown, capital(trap.name()));
                    let pc = ui.add(still(mono(place(sim, trap.pc))));
                    let why = ui.add(still(RichText::new(&trap.why)));
                    // All of the row can be clicked, to the edge of the view.
                    let mut rect = first.rect.union(name.rect).union(pc.rect).union(why.rect);
                    rect.max.x = rect.max.x.max(ui.clip_rect().right());
                    let id = ui.scope_id().with(("trap", trap.cycle));
                    let row = ui.interact(rect, id, Sense::click());
                    if row.hovered() {
                        let fill = ui.visuals().widgets.hovered.weak_bg_fill;
                        ui.painter()
                            .set(behind, Shape::rect_filled(rect, 2.0, fill));
                    }
                    if row.on_hover_cursor(CursorIcon::PointingHand).clicked() || name.clicked() {
                        self.selected = Some(trap.cycle);
                    }
                    ui.end_row();
                }
            });
        });
        clicked
    }
}

fn capital(text: &str) -> String {
    text[..1].to_uppercase() + &text[1..]
}

/// With its name, if it has one.
fn place(sim: &Sim, addr: u64) -> String {
    match sim.program.symbols.at(addr) {
        Some(name) => format!("{name} {addr:x}"),
        None => format!("{addr:x}"),
    }
}

fn details(ui: &mut Ui, sim: &Sim, trap: &Trap) -> Option<(u64, Space)> {
    let mut clicked = None;
    let frame = Frame::new()
        .fill(ui.visuals().faint_bg_color)
        .corner_radius(4)
        .inner_margin(8);
    frame.show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal_wrapped(|ui| {
            let colour = Palette::of(ui).status(Status::Traps);
            let name = RichText::new(capital(trap.name())).color(colour).strong();
            ui.label(name.size(15.0));
            let from = mode(trap.from).to_lowercase();
            ui.weak(format!(
                "in {from} mode, in cycle {}",
                sim.number(trap.cycle)
            ));
        });
        ui.horizontal_wrapped(|ui| {
            if trap.interrupt {
                ui.label("Before");
            }
            let text = instruction(trap.insn, trap.fetched, trap.pc);
            ui.label(mono(text).strong());
            ui.label("at");
            ui.label(mono(place(sim, trap.pc)));
        });
        ui.horizontal_wrapped(|ui| {
            ui.label(&trap.why);
            if trap.has_address()
                && (ui.add(Button::new("Show in Memory").small()))
                    .on_hover_text("With the way through the page table")
                    .clicked()
            {
                let space = match trap.from {
                    MACHINE => Space::Physical,
                    _ => Space::Paged,
                };
                clicked = Some((trap.value, space));
            }
        });
        ui.horizontal_wrapped(|ui| {
            let to = mode(trap.to).to_lowercase();
            let list = if trap.interrupt { "mideleg" } else { "medeleg" };
            // A call to the firmware is for machine mode in any case.
            let is_kept = trap.to == MACHINE
                && trap.from < MACHINE
                && Kind::of(trap.interrupt, trap.cause) != Kind::FirmwareCall
                && !(trap.interrupt && matches!(trap.cause, 3 | 7 | 11));
            let why = match is_kept {
                true => format!(", as {list} does not pass it on to supervisor mode"),
                false => String::new(),
            };
            ui.label(format!("The core goes on in {to} mode{why}, at"));
            ui.label(mono(place(sim, trap.handler)));
        });
        let letter = if trap.to == SUPERVISOR { "s" } else { "m" };
        let cause = (trap.interrupt as u64) << 63 | trap.cause as u64;
        values(
            ui,
            &[
                (&format!("{letter}epc"), trap.pc),
                (&format!("{letter}cause"), cause),
                (&format!("{letter}tval"), trap.value),
            ],
        );
        if !trap.passed.is_empty() {
            values(ui, &trap.passed);
        }
    });
    clicked
}

fn values(ui: &mut Ui, values: &[(&str, u64)]) {
    ui.horizontal_wrapped(|ui| {
        for (name, value) in values {
            ui.horizontal(|ui| {
                ui.weak(*name);
                ui.label(mono(format!("{value:x}")));
            });
        }
    });
}
