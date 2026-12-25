//! What made a core trap, in words, and the view of its last traps, below the stages.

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

impl Scene<'_> {
    fn why(&self, interrupt: bool, cause: u8) -> String {
        match (interrupt, cause) {
            (true, _) => self.interrupt(cause),
            (_, 1) => self.access_fault(Access::Fetch),
            (_, 5) => self.access_fault(Access::Load),
            (_, 7) => self.access_fault(Access::Store),
            (_, 12) => self.page_fault(Access::Fetch),
            (_, 13) => self.page_fault(Access::Load),
            (_, 15) => self.page_fault(Access::Store),
            (_, 2) => self.illegal(),
            (_, 3) => "The program has an EBREAK here.".into(),
            (_, 4 | 6) => {
                let size = 1 << (self.insn >> 12 & 3);
                let value = self.value;
                format!(
                    "Atomic accesses need a multiple of {size} for their address, not {value:x}."
                )
            }
            (_, 8) => self.system_call(),
            (_, 9) => self.firmware_call(),
            (_, 11) => "Machine mode calls itself.".into(),
            _ => String::new(),
        }
    }

    fn mode(&self) -> String {
        mode(self.registers.privilege).to_lowercase()
    }

    // ------------------------------------------------------------- memory

    /// None if addresses are physical.
    fn walk(&self, access: Access, va: u64) -> Option<Walk> {
        // Machine mode may borrow another's page table for its loads and stores.
        let space = match access {
            Access::Fetch if self.registers.privilege == MACHINE => return None,
            Access::Fetch => Space::Paged,
            _ => Space::Core,
        };
        let table = Table::of(self.registers, space).ok()?;
        Some(table.walk(va, |addr| self.read(addr)))
    }

    fn read(&self, pa: u64) -> Option<u64> {
        let mut bytes = [0; 8];
        self.bus.dma_read_bytes(pa, &mut bytes).ok()?;
        Some(u64::from_le_bytes(bytes))
    }

    fn page_fault(&self, access: Access) -> String {
        const NEAR_NULL: u64 = 0x1000;
        let va = self.value;
        // CBO.CLEAN and the like need only what a load does, but have the faults of a store.
        let is_cbo = self.insn & 0x7f == OPCODE_MISC_MEM;
        let access = match access {
            Access::Store if is_cbo && self.insn >> 20 != 4 => Access::Load,
            _ => access,
        };
        let mut why = match self.walk(access, va).map(|walk| walk.end) {
            Some(Err(wrong)) => format!("{va:x} is not mapped: {wrong}."),
            Some(Ok(page)) => match page.entry.refuses(access, self.registers) {
                Some(refusal) => format!("{va:x} is mapped to {:x}, but {refusal}.", page.pa),
                None => format!(
                    "The page table does map {va:x} by now, to {:x}. The entry has changed since the \
                     core looked: another core did that, or this one without an SFENCE.VMA after it.",
                    page.pa
                ),
            },
            None => String::new(),
        };
        if va < NEAR_NULL {
            why += " So close to 0, it may come from a null pointer.";
        }
        why
    }

    fn access_fault(&self, access: Access) -> String {
        let pa = match self.walk(access, self.value).map(|walk| walk.end) {
            Some(Ok(page)) => page.pa,
            Some(Err(wrong)) => return format!("{:x} cannot be translated: {wrong}.", self.value),
            None => self.value,
        };
        if !self.bus.is_mmio(pa) {
            return format!("There is neither memory nor a device at the physical address {pa:x}.");
        }
        match access {
            Access::Fetch => format!("{pa:x} is {}, which has no code.", device_at(pa)),
            _ => format!("{pa:x} is {}, which refuses this access.", device_at(pa)),
        }
    }

    // ------------------------------------------------------------- calls

    fn system_call(&self) -> String {
        let number = self.registers.x[17];
        // The name is that of the function that Linux has for it.
        let function = self.program.system_calls.and_then(|table| {
            let entry = table.checked_add(number.checked_mul(8)?)?;
            let pa = match self.walk(Access::Fetch, entry) {
                Some(walk) => walk.end.ok()?.pa,
                None => entry,
            };
            let name = self.program.symbols.at(self.read(pa)?)?;
            let prefixes = ["__riscv_", "sys_"];
            let short = prefixes.iter().fold(&name[..], |name, prefix| {
                name.strip_prefix(prefix).unwrap_or(name)
            });
            (!short.contains('+')).then(|| short.to_string())
        });
        match function {
            Some(name) => format!("The program asks the kernel for {name}, system call {number}."),
            None => format!("The program asks the kernel for system call {number}, as a7 says."),
        }
    }

    fn firmware_call(&self) -> String {
        let (extension, function) = (self.registers.x[17], self.registers.x[16]);
        match sbi_function(extension, function) {
            Some(name) => format!("The kernel asks the firmware for the SBI's {name}."),
            None => format!(
                "The kernel asks the firmware for function {function:#x} (a6) of the SBI's \
                 extension {extension:#x} (a7)."
            ),
        }
    }

    // --------------------------------------------------------- interrupts

    fn interrupt(&self, cause: u8) -> String {
        let clint = self.bus.device::<Clint>(CLINT_BASE);
        let now = clint.map_or(0, Clint::mtime);
        match cause {
            1 => "sip.SSIP is on. It is how the firmware passes on what another core wants.".into(),
            3 => "Another core, or this one, has set its msip in the CLINT.".into(),
            5 if self.registers.csr(MENVCFG) & MENVCFG_STCE != 0 => {
                let until = self.registers.csr(STIMECMP);
                format!("The time has got to {until:x}, which is in stimecmp. It is {now:x} now.")
            }
            5 => "mip.STIP is on, which the firmware sets when the time has come.".into(),
            7 => {
                let until = clint.map_or(0, |clint| clint.mtimecmp(self.hart));
                format!(
                    "The time has got to {until:x}, which is in this core's mtimecmp in the \
                     CLINT. It is {now:x} now."
                )
            }
            9 | 11 => {
                let context = match cause {
                    9 => PLIC_CONTEXT_S,
                    _ => PLIC_CONTEXT_M,
                };
                let plic = self.bus.device::<Plic>(PLIC_BASE);
                let source = plic.map_or(0, |plic| {
                    plic.highest_pending(self.hart * PLIC_HART_CONTEXTS + context)
                });
                let who = match source {
                    0 => return "The PLIC has nothing for this core any more.".into(),
                    UART_IRQ => ", the UART",
                    VIRTIO0_IRQ => ", the virtio disk",
                    _ => "",
                };
                format!("The PLIC has source {source}{who}, for this core to claim.")
            }
            13 => "An event counter has overflowed.".into(),
            _ => String::new(),
        }
    }

    // ----------------------------------------------- illegal instructions

    fn illegal(&self) -> String {
        const NO_FP: &str = "Floating point is off, as mstatus.FS is 0.";
        let insn = self.insn;
        let funct3 = insn >> 12 & 7;
        let fp_off = self.registers.csr(MSTATUS) & MSTATUS_FS_MASK == 0;
        if self.fetched & 0xffff == 0 {
            return "There are only zeros here, which is no instruction. The program may have run \
                    into data or empty memory."
                .into();
        }
        if !is_known(insn) {
            return "The core has no such instruction.".into();
        }
        match insn & 0x7f {
            OPCODE_SYSTEM if funct3 != 0 => {
                let addr = (insn >> 20) as u16;
                match addr {
                    FFLAGS | FRM | FCSR if fp_off => NO_FP.into(),
                    _ => self.no_csr(addr, funct3 & 3 == 1 || insn >> 15 & 31 != 0),
                }
            }
            OPCODE_SYSTEM => self.no_system(),
            OPCODE_MISC_MEM => format!(
                "menvcfg or senvcfg does not let {} mode use it.",
                self.mode()
            ),
            opcode if OPCODES_FP.contains(&opcode) && !fp_off => {
                "Its rounding mode, or the one in frm, is reserved.".into()
            }
            opcode
                if OPCODES_FP.contains(&opcode)
                    || matches!(opcode, OPCODE_LOAD_FP | OPCODE_STORE_FP) =>
            {
                NO_FP.into()
            }
            _ => "The core has no such instruction.".into(),
        }
    }

    /// By the rules of `rtl/csr.sv`.
    fn no_csr(&self, addr: u16, writes: bool) -> String {
        let name = csr_name(addr as u32);
        let privilege = self.registers.privilege;
        let needs = (addr >> 8 & 3) as u8;
        let mode = self.mode();
        match addr {
            // No mode has the number 2.
            _ if needs > privilege && needs != 2 => {
                let needs = self::mode(needs).to_lowercase();
                format!("{name} is for {needs} mode, and this is {mode} mode.")
            }
            _ if writes && addr >> 10 == 3 => format!("{name} can only be read."),
            SATP if self.registers.csr(MSTATUS) & MSTATUS_TVM != 0 => {
                "mstatus.TVM keeps satp for machine mode.".into()
            }
            STIMECMP if privilege != MACHINE => {
                "menvcfg.STCE or mcounteren.TM does not let supervisor mode use stimecmp.".into()
            }
            CYCLE..=HPMCOUNTER31 if privilege != MACHINE => {
                let bit = addr - CYCLE;
                match self.registers.csr(MCOUNTEREN) >> bit & 1 {
                    0 => format!("Bit {bit} of mcounteren does not let {mode} mode read {name}."),
                    _ => format!("Bit {bit} of scounteren does not let user mode read {name}."),
                }
            }
            _ => format!("The core has no CSR {name}."),
        }
    }

    /// Instructions for the kernel or the firmware.
    fn no_system(&self) -> String {
        const SRET: u32 = 0x1020_0073;
        const MRET: u32 = 0x3020_0073;
        const WFI: u32 = 0x1050_0073;
        let mode = self.mode();
        match (self.insn, self.registers.privilege) {
            (MRET, _) => format!("It is for machine mode, and this is {mode} mode."),
            (_, USER) => "It is for the kernel, and this is user mode.".into(),
            (SRET, _) => "mstatus.TSR keeps it for machine mode.".into(),
            (WFI, _) => "mstatus.TW keeps it for machine mode.".into(),
            _ => "mstatus.TVM keeps it for machine mode.".into(),
        }
    }
}

fn device_at(pa: u64) -> &'static str {
    if (UART_BASE..UART_BASE + UART_SIZE).contains(&pa) {
        "the UART"
    } else if (VIRTIO0_BASE..VIRTIO0_BASE + VIRTIO0_SIZE).contains(&pa) {
        "the virtio disk"
    } else {
        "a device"
    }
}

/// As the RISC-V Supervisor Binary Interface calls it.
fn sbi_function(extension: u64, function: u64) -> Option<String> {
    let (extension, functions): (_, &[&str]) = match extension {
        // Those of the first version have no functions.
        0..=8 => {
            let names = [
                "set_timer",
                "console_putchar",
                "console_getchar",
                "clear_ipi",
                "send_ipi",
                "remote_fence_i",
                "remote_sfence_vma",
                "remote_sfence_vma_asid",
                "shutdown",
            ];
            return Some(format!("{} (legacy)", names[extension as usize]));
        }
        0x10 => (
            "BASE",
            &[
                "get_spec_version",
                "get_impl_id",
                "get_impl_version",
                "probe_extension",
                "get_mvendorid",
                "get_marchid",
                "get_mimpid",
            ],
        ),
        0x5449_4d45 => ("TIME", &["set_timer"]),
        0x73_5049 => ("IPI", &["send_ipi"]),
        0x5246_4e43 => (
            "RFENCE",
            &[
                "remote_fence_i",
                "remote_sfence_vma",
                "remote_sfence_vma_asid",
            ],
        ),
        0x48_534d => (
            "HSM",
            &["hart_start", "hart_stop", "hart_get_status", "hart_suspend"],
        ),
        0x5352_5354 => ("SRST", &["system_reset"]),
        0x4442_434e => (
            "DBCN",
            &["console_write", "console_read", "console_write_byte"],
        ),
        0x50_4d55 => (
            "PMU",
            &[
                "num_counters",
                "counter_get_info",
                "counter_config_matching",
                "counter_start",
                "counter_stop",
                "counter_fw_read",
            ],
        ),
        _ => return None,
    };
    let name = functions.get(function as usize)?;
    Some(format!("{name} (extension {extension})"))
}

// ------------------------------------------------------------------ the view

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
