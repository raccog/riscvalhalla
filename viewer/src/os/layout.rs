//! Rust can reorder even private fields between builds. Read their locations
//! from the kernel's own DWARF, once, without putting a debug ABI in the kernel.

use std::collections::HashMap;

use gimli::{self as g, Dwarf, EndianSlice, LittleEndian};
use riscvalhalla::Elf;

use crate::symbols::Symbols;

#[derive(Default)]
struct Fields {
    offsets: HashMap<String, u64>,
    variants: HashMap<u64, String>,
    states: HashMap<u64, String>,
}

impl Fields {
    fn read(elf: &Elf) -> Result<Self, g::Error> {
        let dwarf = Dwarf::load(|id| {
            let bytes = elf.section(id.name()).map_or(&[][..], |s| &s.data);
            Ok::<_, g::Error>(EndianSlice::new(bytes, LittleEndian))
        })?;
        let mut fields = Self::default();
        let mut units = dwarf.units();
        while let Some(header) = units.next()? {
            let unit = dwarf.unit(header)?;
            let mut entries = unit.entries();
            let mut path = Vec::new();
            let mut depth = 0;
            let mut variant = None;
            while let Some((delta, entry)) = entries.next_dfs()? {
                depth += delta;
                path.truncate(depth as usize);
                let tag = entry.tag();
                let name = match tag {
                    g::DW_TAG_namespace
                    | g::DW_TAG_structure_type
                    | g::DW_TAG_member
                    | g::DW_TAG_enumeration_type
                    | g::DW_TAG_enumerator => match entry.attr_value(g::DW_AT_name)? {
                        Some(value) => dwarf.attr_string(&unit, value)?.to_string()?,
                        None => "",
                    },
                    _ => "",
                };
                let number =
                    |key| Ok::<_, g::Error>(entry.attr(key)?.and_then(|a| a.udata_value()));
                // Rust represents an enum with data as a variant part and
                // one nested struct per variant. The tuple fields can swap.
                match &path[..] {
                    [_, "capability", "objects", "Object", ""] if tag == g::DW_TAG_variant => {
                        variant = number(g::DW_AT_discr_value)?;
                    }
                    [_, "capability", "objects", "Object", "", ""] if tag == g::DW_TAG_member => {
                        if let Some(value) = variant.take() {
                            fields.variants.insert(value, name.to_owned());
                        }
                    }
                    [_, "capability", "thread", "State"] if tag == g::DW_TAG_enumerator => {
                        if let Some(value) = number(g::DW_AT_const_value)? {
                            fields.states.insert(value, name.to_owned());
                        }
                    }
                    [_, "capability", ty]
                    | [
                        _,
                        "capability",
                        "thread" | "memory" | "objects" | "tree",
                        ty,
                    ]
                    | [_, "kernel", "cores", ty @ "Lock"]
                        if tag == g::DW_TAG_member =>
                    {
                        if let Some(offset) = number(g::DW_AT_data_member_location)? {
                            let ty = ty.split('<').next().unwrap();
                            fields.offsets.insert(format!("{ty}.{name}"), offset);
                        }
                    }
                    [_, "capability", "objects", "Object", ty] if tag == g::DW_TAG_member => {
                        if let Some(offset) = number(g::DW_AT_data_member_location)? {
                            fields.offsets.insert(format!("Object.{ty}.{name}"), offset);
                        }
                    }
                    [_, "capability", "thread"] if name == "Core" => {
                        if let Some(size) = number(g::DW_AT_byte_size)? {
                            fields.offsets.insert("Core.size".into(), size);
                        }
                    }
                    _ => {}
                }
                path.push(name);
            }
        }
        Ok(fields)
    }
}

// Require the whole layout before following any pointer. Cell<T> has
// T's representation, Option<&T> is a nullable pointer. The kernel has
// 64 slots per page and uses the unused Object discriminant for None.
macro_rules! layout {
    ($($field:ident: $key:literal),* $(,)?) => {
        pub(crate) struct Layout {
            pub scheduler: u64,
            pub lock: u64,
            pub states: HashMap<u64, String>,
            pub objects: HashMap<u64, (String, u64)>,
            $(pub $field: u64,)*
        }

        impl Layout {
            pub fn load(elf: &Elf, symbols: &Symbols) -> Option<Self> {
                let symbol = |name| symbols.find_any(name, |_| None).ok();
                let scheduler = symbol("kernel::user::SCHEDULER")?;
                let lock = symbol("kernel::cores::LOCK")?;
                let fields = Fields::read(elf).ok()?;
                let mut objects = HashMap::new();
                for (value, name) in fields.variants {
                    let offset = *fields.offsets.get(&format!("Object.{name}.__0"))?;
                    if offset >= 64 { return None; }
                    objects.insert(value, (name, offset));
                }
                if objects.is_empty() || fields.states.is_empty() {
                    return None;
                }
                // Every object inspected here fits in one kernel page.
                let offset = |key: &str| fields.offsets.get(key).copied().filter(|&n| n < 4096);
                Some(Self {
                    scheduler, lock, states: fields.states, objects,
                    $($field: offset($key)?,)*
                })
            }
        }
    };
}

layout! {
    serving: "Lock.serving", ticket: "Lock.next",
    cores: "Scheduler.cores", stride: "Core.size", running: "Core.running",
    ready: "Scheduler.ready", urgent: "Scheduler.urgent", first: "Queue.first",
    threads: "Scheduler.threads", spaces: "Scheduler.spaces",
    id: "Thread.id", table: "Thread.table", space: "Thread.space",
    context: "Thread.context", pc: "Context.pc", registers: "Context.registers",
    state: "Thread.state", left: "Thread.left", priority: "Thread.urgent",
    through: "Thread.through", answer: "Thread.answered_by", notification: "Thread.notification",
    next: "Thread.next", all: "Thread.next_of_all",
    satp: "Space.satp", number: "Space.number", more: "Space.next",
    callers: "Endpoint.callers", receivers: "Endpoint.receivers", ways: "Endpoint.ways_to_receive",
    slots: "Table.slots", capability: "Node.capability", previous: "Node.previous", child: "Node.next", depth: "Node.depth",
    rights: "Capability.rights", object: "Capability.object",
    label: "Object.Endpoint.__1", pages: "Frame.pages",
    base: "Untyped.first", count: "Untyped.pages", used: "Untyped.used",
}
