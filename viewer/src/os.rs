//! The microkernel, as seen from outside at the current cycle.

use std::collections::BTreeSet;

use eframe::egui::{Grid, ScrollArea, Ui, vec2};
use riscvalhalla::Bus;
use riscvalhalla::csr::{PAGE_SIZE as PAGE, PTE_MTAG};

use crate::app::{Palette, mono};
use crate::paging::root;
use crate::ram::Format;
use crate::sim::Sim;
use crate::words::Status;

mod events;
mod layout;
mod snapshot;

pub(crate) use events::Events;
pub(crate) use layout::Layout as Kernel;
use snapshot::{Cap, Snapshot};

const TAGS: u64 = abi::PROGRAMS.end as u64;

fn word(bus: &Bus, address: u64) -> u64 {
    let mut bytes = [0; 8];
    if bus.dma_read_bytes(address, &mut bytes).is_err() {
        return 0;
    }
    u64::from_le_bytes(bytes)
}

impl Kernel {
    fn running(&self, bus: &Bus, hart: usize) -> u64 {
        if hart >= 2 {
            return 0;
        }
        word(
            bus,
            self.scheduler
                .wrapping_add(self.cores + self.stride * hart as u64 + self.running),
        )
    }

    fn thread_id(&self, bus: &Bus, thread: u64) -> u64 {
        word(bus, thread.wrapping_add(self.id))
    }
}

#[cfg(test)]
mod tests;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub(crate) enum Pane {
    #[default]
    Threads,
    Spaces,
    Capabilities,
    Ipc,
    Scheduler,
    Tags,
}

pub(crate) enum Link {
    Memory(u64, Format),
    Cycle(u64),
}

fn headings(ui: &mut Ui, titles: &[&str]) {
    for title in titles {
        ui.strong(*title);
    }
    ui.end_row();
}

fn thread(id: u64) -> String {
    if id == 0 {
        "Idle".into()
    } else {
        format!("T{id}")
    }
}

fn queue(s: &Snapshot, at: u64, field: u64) -> String {
    let all = s.queue(at, field);
    if all.is_empty() {
        return "-".into();
    }
    all.iter()
        .map(|&t| thread(s.id(t)))
        .collect::<Vec<_>>()
        .join(" > ")
}

fn physical(ui: &mut Ui, pa: u64, format: Format, link: &mut Option<Link>) {
    if ui
        .link(mono(format!("{pa:08x}")))
        .on_hover_text("Open physical memory")
        .clicked()
    {
        *link = Some(Link::Memory(pa, format));
    }
}

impl Pane {
    pub fn show(&mut self, ui: &mut Ui, sim: &Sim, hart: &mut usize) -> Option<Link> {
        let Some(k) = &sim.program.kernel else {
            ui.weak("OS inspection needs a microkernel ELF with debug information. Build and open it with make viewer-kernel.");
            return None;
        };
        let s = Snapshot::new(k, sim.bus());
        ui.horizontal_wrapped(|ui| {
            for i in 0..sim.config.harts.min(2) {
                let name = thread(s.id(s.running(i)));
                ui.selectable_value(hart, i, format!("Core {i}   {name}"))
                    .on_hover_text("Show this core's pipeline and registers");
            }
            ui.separator();
            ui.label(format!("Ready   {}", queue(&s, k.scheduler, k.ready)));
            ui.label(format!("Urgent   {}", queue(&s, k.scheduler, k.urgent)));
            if s.locked() {
                ui.colored_label(Palette::of(ui).status(Status::Waits), "Kernel updating")
                    .on_hover_text(
                        "The kernel lock is held. Lists and assignments may be changing.",
                    );
            }
        });
        ui.horizontal_wrapped(|ui| {
            for (pane, name) in [
                (Self::Threads, "Threads"),
                (Self::Spaces, "Address spaces"),
                (Self::Capabilities, "Capabilities"),
                (Self::Ipc, "IPC"),
                (Self::Scheduler, "Scheduler"),
                (Self::Tags, "Memory tags and allocations"),
            ] {
                ui.selectable_value(self, pane, name);
            }
        });
        ui.separator();
        let mut link = None;
        ScrollArea::both().id_salt(("os", *self)).show(ui, |ui| {
            ui.spacing_mut().item_spacing = vec2(20.0, 5.0);
            if s.threads.is_empty() && s.spaces.is_empty() {
                ui.weak("Waiting for the kernel to load its programs.");
            }
            match self {
                Self::Threads => threads(ui, &s, &mut link),
                Self::Spaces => spaces(ui, &s, &mut link),
                Self::Capabilities => capabilities(ui, &s, &mut link),
                Self::Ipc => ipc(ui, &s, &mut link),
                Self::Scheduler | Self::Tags => history(ui, sim, *self, &mut link),
            }
            if s.partial.get() {
                ui.weak("Partial view. A list or page table is incomplete or exceeds the inspection limit.");
            }
        });
        link
    }
}

fn threads(ui: &mut Ui, s: &Snapshot, link: &mut Option<Link>) {
    let k = s.k;
    Grid::new("threads").striped(true).show(ui, |ui| {
        headings(
            ui,
            &[
                "Thread",
                "State",
                "Core / wait object",
                "Space",
                "Cap table",
                "Ticks left",
            ],
        );
        for &t in &s.threads {
            let state = s.state(t);
            let (status, detail) = match state {
                "Running" => (
                    Status::Moves,
                    (0..2)
                        .find(|&i| s.running(i) == t)
                        .map(|i| format!("Core {i}")),
                ),
                "Ready" => (Status::Moves, None),
                "Calling" | "Receiving" => (
                    Status::Waits,
                    s.cap(s.get(t, k.through))
                        .map(|c| format!("Endpoint {:x}", c.target)),
                ),
                "AwaitingReply" => (
                    Status::Waits,
                    Some(format!("Reply in {}", s.slot_name(s.get(t, k.answer)))),
                ),
                "Waiting" => (
                    Status::Waits,
                    Some(format!("Notification {:x}", s.get(t, k.notification))),
                ),
                _ => (Status::Empty, None),
            };
            let priority = if s.get(t, k.priority) & 1 != 0 {
                " urgent"
            } else {
                ""
            };
            ui.strong(format!("T{}{priority}", s.id(t)))
                .on_hover_text(format!("Thread object {t:x}"));
            let label = match state {
                "AwaitingReply" => "Awaiting reply",
                "Calling" => "Blocked on call",
                "Receiving" => "Blocked on receive",
                "Waiting" => "Blocked on signal",
                other => other,
            };
            ui.colored_label(Palette::of(ui).status(status), label);
            ui.label(detail.unwrap_or_else(|| "-".into()));
            let space = s.get(t, k.space);
            if space != 0 {
                ui.monospace(format!("S{}", s.get(space, k.number)));
            } else {
                ui.weak("-");
            }
            let table = s.get(t, k.table);
            if table != 0 {
                physical(ui, table, Format::Doublewords, link);
            } else {
                ui.weak("-");
            }
            ui.monospace(s.get(t, k.left).to_string())
                .on_hover_text("Remaining own turn at the last scheduler update");
            ui.end_row();
        }
    });
}

fn spaces(ui: &mut Ui, s: &Snapshot, link: &mut Option<Link>) {
    let k = s.k;
    let ranges = s.mappings();
    ui.weak("Each row groups consecutive 4 KiB pages. Owners share the same physical range.");
    for &space in &s.spaces {
        let satp = s.get(space, k.satp);
        ui.horizontal(|ui| {
            ui.strong(format!(
                "S{}    ASID {}",
                s.get(space, k.number),
                satp >> 44 & 0xffff
            ));
            ui.weak("Root");
            physical(ui, root(satp), Format::Entries, link);
            for &t in &s.threads {
                if s.get(t, k.space) == space {
                    ui.label(thread(s.id(t)));
                }
            }
        });
        Grid::new(("mappings", space)).striped(true).show(ui, |ui| {
            headings(
                ui,
                &[
                    "Virtual start",
                    "Physical start",
                    "Pages",
                    "Access",
                    "Owners",
                    "Use",
                ],
            );
            for m in ranges.iter().filter(|m| m.space == space) {
                ui.monospace(format!("{:x}", m.va));
                physical(ui, m.pa, Format::Doublewords, link);
                ui.monospace(m.pages.to_string());
                ui.monospace(m.entry.permissions());
                ui.label(
                    m.owners
                        .iter()
                        .map(|n| format!("S{n}"))
                        .collect::<Vec<_>>()
                        .join(", "),
                );
                ui.label(if m.va >= TAGS {
                    "Tag table"
                } else if m.entry.0 & PTE_MTAG != 0 {
                    "Tagged"
                } else if m.pa < 0x8000_0000 {
                    "Device"
                } else if m.owners.len() > 1 {
                    "Shared"
                } else {
                    "Private"
                });
                ui.end_row();
            }
        });
        ui.add_space(6.0);
    }
    ui.strong("Physical memory capabilities");
    Grid::new("frames").striped(true).show(ui, |ui| {
        headings(
            ui,
            &["Holder", "Kind", "Physical start", "Pages", "Allocated"],
        );
        for c in s.capabilities().iter().filter(|c| c.pages != 0) {
            ui.monospace(s.slot_name(c.slot));
            ui.label(c.kind);
            physical(ui, c.target, Format::Doublewords, link);
            ui.monospace(c.pages.to_string());
            ui.monospace(if c.kind == "Untyped" {
                c.used.to_string()
            } else {
                "-".into()
            });
            ui.end_row();
        }
    });
}

fn rights(c: &Cap) -> String {
    let names: &[&str] = match c.kind {
        "Frame" | "CapTable" => &["Read", "Write", "Execute"],
        "Endpoint" | "Reply" => &["Send", "Receive"],
        "Thread" | "Irq" => &["Control"],
        "Notification" => &["Signal", "Wait"],
        "AddressSpace" => &["Map"],
        "Untyped" => &["Retype"],
        _ => &[],
    };
    let rights = names
        .iter()
        .enumerate()
        .filter(|(bit, _)| c.rights & (1 << bit) != 0)
        .map(|(_, name)| *name)
        .collect::<Vec<_>>();
    if rights.is_empty() {
        "-".into()
    } else {
        rights.join("  |  ")
    }
}

fn capabilities(ui: &mut Ui, s: &Snapshot, link: &mut Option<Link>) {
    ui.weak("Derivation trees by thread and slot. Indented slots descend from the nearest slot one level above.");
    Grid::new("tree").striped(true).show(ui, |ui| {
        headings(
            ui,
            &["Holder [slot]", "Object", "Physical", "Rights", "Details"],
        );
        for c in s.capabilities() {
            ui.horizontal(|ui| {
                ui.add_space(16.0 * c.depth.min(24) as f32);
                if c.depth != 0 {
                    ui.weak("+");
                }
                let name = mono(s.slot_name(c.slot));
                ui.label(if c.depth == 0 { name.strong() } else { name })
                    .on_hover_text(format!("Slot {:x}  |  depth {}", c.slot, c.depth));
            });
            ui.label(c.kind);
            physical(ui, c.target, Format::Doublewords, link);
            ui.label(rights(&c));
            ui.monospace(match c.kind {
                "Thread" | "Reply" => thread(s.id(c.target)),
                "AddressSpace" => format!("S{}", s.get(c.target, s.k.number)),
                "Endpoint" => format!("Label {}", c.label),
                "Frame" | "Untyped" => format!("{} pages", c.pages),
                _ => String::new(),
            });
            ui.end_row();
        }
    });
}

fn ipc(ui: &mut Ui, s: &Snapshot, link: &mut Option<Link>) {
    let caps = s.capabilities();
    let endpoints: BTreeSet<_> = caps
        .iter()
        .filter(|c| c.kind == "Endpoint")
        .map(|c| c.target)
        .collect();
    ui.strong("Endpoints");
    Grid::new("queues").striped(true).show(ui, |ui| {
        headings(
            ui,
            &[
                "Endpoint",
                "Waiting callers",
                "Waiting receivers",
                "Receive rights",
                "Receive slots",
            ],
        );
        for at in endpoints {
            physical(ui, at, Format::Doublewords, link);
            ui.monospace(queue(s, at, s.k.callers));
            ui.monospace(queue(s, at, s.k.receivers));
            ui.monospace(s.get(at, s.k.ways).to_string());
            let slots = caps.iter().filter(|c| {
                c.kind == "Endpoint" && c.target == at && c.rights & abi::right::RECEIVE != 0
            });
            ui.monospace(
                slots
                    .map(|c| s.slot_name(c.slot))
                    .collect::<Vec<_>>()
                    .join(", "),
            );
            ui.end_row();
        }
    });
    ui.add_space(6.0);
    ui.strong("Awaiting replies");
    let mut any = false;
    for c in caps.iter().filter(|c| c.kind == "Reply") {
        any = true;
        ui.monospace(format!(
            "T{}   <-   {}",
            s.id(c.target),
            s.slot_name(c.slot)
        ));
    }
    if !any {
        ui.weak("No outstanding replies.");
    }
}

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

fn history(ui: &mut Ui, sim: &Sim, pane: Pane, link: &mut Option<Link>) {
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
        ui.label("Memory tagging is off. Start the viewer with --zimt to record tag faults and heap activity.");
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
