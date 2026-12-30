//! The kernel maps its objects at their physical addresses. Read only RAM,
//! including dirty cache lines. At a cycle inside the lock even a list can
//! be half updated, so bound every traversal independently of guest counts.

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};

use riscvalhalla::Bus;
use riscvalhalla::csr::{PTE_PPN_MASK, PTE_PPN_SHIFT, PTE_U};

use super::{Kernel, PAGE, word};
use crate::paging::{Entry, root};

pub(super) struct Snapshot<'a> {
    pub k: &'a Kernel,
    bus: &'a Bus,
    pub partial: Cell<bool>,
    pub threads: Vec<u64>,
    pub spaces: Vec<u64>,
}

pub(super) struct Cap<'a> {
    pub slot: u64,
    pub depth: u32,
    previous: u64,
    next: u64,
    pub kind: &'a str,
    pub rights: u8,
    pub target: u64,
    pub label: u64,
    pub pages: u64,
    pub used: u64,
}

pub(super) struct Mapping {
    pub space: u64,
    pub va: u64,
    pub pa: u64,
    pub pages: u64,
    pub entry: Entry,
    pub owners: BTreeSet<u64>,
}

impl<'a> Snapshot<'a> {
    pub fn new(k: &'a Kernel, bus: &'a Bus) -> Self {
        let mut s = Self {
            k,
            bus,
            partial: Cell::new(false),
            threads: Vec::new(),
            spaces: Vec::new(),
        };
        s.threads = s.list(s.get(k.scheduler, k.threads), k.all);
        s.threads.sort_by_key(|&t| k.thread_id(bus, t));
        s.spaces = s.list(s.get(k.scheduler, k.spaces), k.more);
        s.spaces
            .sort_by_key(|&a| word(bus, a.wrapping_add(k.number)));
        s
    }

    pub fn locked(&self) -> bool {
        self.get(self.k.lock, self.k.ticket) != self.get(self.k.lock, self.k.serving)
    }

    pub fn get(&self, at: u64, field: u64) -> u64 {
        word(self.bus, at.wrapping_add(field))
    }

    pub fn running(&self, hart: usize) -> u64 {
        self.k.running(self.bus, hart)
    }

    pub fn id(&self, thread: u64) -> u64 {
        self.k.thread_id(self.bus, thread)
    }

    pub fn state(&self, thread: u64) -> &str {
        let state = self.get(thread, self.k.state) & 255;
        self.k.states.get(&state).map_or("Unknown", String::as_str)
    }

    fn list(&self, mut at: u64, next: u64) -> Vec<u64> {
        let mut seen = BTreeSet::new();
        let mut list = Vec::new();
        while at != 0 {
            if !at.is_multiple_of(PAGE) || !seen.insert(at) || list.len() == 1024 {
                self.partial.set(true);
                break;
            }
            list.push(at);
            at = self.get(at, next);
        }
        list
    }

    pub fn queue(&self, at: u64, field: u64) -> Vec<u64> {
        self.list(self.get(at, field + self.k.first), self.k.next)
    }

    /// The address of a slot, of which 1 is the first.
    pub fn slot_at(&self, table: u64, index: u64) -> u64 {
        table.wrapping_add(self.k.slots + (index - 1) * 64)
    }

    pub fn slot_name(&self, slot: u64) -> String {
        let table = slot & !(PAGE - 1);
        let index = (slot % PAGE).wrapping_sub(self.k.slots) / 64 + 1;
        let owners = self
            .threads
            .iter()
            .filter(|&&t| self.get(t, self.k.table) == table)
            .map(|&t| format!("T{}", self.id(t)))
            .collect::<Vec<_>>();
        if owners.is_empty() {
            format!("{table:x}[{index}]")
        } else {
            format!("{}[{index}]", owners.join("/"))
        }
    }

    pub fn cap(&self, slot: u64) -> Option<Cap<'a>> {
        if slot == 0 || !slot.is_multiple_of(64) {
            return None;
        }
        let k = self.k;
        let at = slot.wrapping_add(k.capability);
        let object = at.wrapping_add(k.object);
        let mut bytes = [0; 8];
        if self.bus.dma_read_bytes(object, &mut bytes).is_err() {
            self.partial.set(true);
            return None;
        }
        let (kind, offset) = k.objects.get(&u64::from_le_bytes(bytes))?;
        let payload = object.wrapping_add(*offset);
        let mut target = word(self.bus, payload);
        let mut pages = 0;
        let mut used = 0;
        if kind == "Frame" {
            let packed = self.get(payload, k.pages);
            target = packed & !(PAGE - 1);
            pages = packed % PAGE;
        } else if kind == "Untyped" {
            let part = |field| self.get(payload, field) & 0xffff_ffff;
            target = part(k.base) * PAGE;
            pages = part(k.count);
            used = part(k.used);
        }
        Some(Cap {
            slot,
            kind,
            target,
            pages,
            used,
            label: self.get(object, k.label),
            rights: self.get(at, k.rights) as u8,
            depth: self.get(slot, k.depth) as u32,
            previous: self.get(slot, k.previous),
            next: self.get(slot, k.child),
        })
    }

    // The next link follows preorder, across table boundaries. A root may
    // itself have a predecessor after the common parent was deleted.
    pub fn capabilities(&self) -> Vec<Cap<'a>> {
        let mut pending: BTreeSet<_> = self
            .threads
            .iter()
            .map(|&t| self.get(t, self.k.table))
            .collect();
        let mut tables = BTreeSet::new();
        let mut caps = BTreeMap::new();
        while let Some(table) = pending.pop_first() {
            if table == 0 || !tables.insert(table) {
                continue;
            }
            if !table.is_multiple_of(PAGE) || tables.len() > 256 {
                self.partial.set(true);
                break;
            }
            for index in 1..64 {
                let slot = self.slot_at(table, index);
                if let Some(cap) = self.cap(slot) {
                    if cap.kind == "CapTable" {
                        pending.insert(cap.target);
                    }
                    for other in [cap.previous, cap.next] {
                        pending.insert(other & !(PAGE - 1));
                    }
                    caps.insert(slot, cap);
                }
            }
        }
        let heads: Vec<_> = caps
            .values()
            .filter(|c| !caps.contains_key(&c.previous))
            .map(|c| c.slot)
            .collect();
        let mut ordered = Vec::new();
        for mut at in heads {
            while let Some(cap) = caps.remove(&at) {
                at = cap.next;
                ordered.push(cap);
            }
        }
        if !caps.is_empty() {
            self.partial.set(true);
            ordered.extend(caps.into_values());
        }
        ordered
    }

    // The microkernel maps user memory in 4 KiB leaves. Ignore the two
    // kernel subtrees shared by all roots. Group only contiguous pages
    // whose permissions and complete set of mapping spaces agree.
    pub fn mappings(&self) -> Vec<Mapping> {
        let mut pages = Vec::new();
        let mut owners = BTreeMap::<u64, BTreeSet<u64>>::new();
        let mut budget = 2048;
        'spaces: for &space in &self.spaces {
            let satp = self.get(space, self.k.satp);
            let mut pending = vec![(root(satp), 2, 0)];
            while let Some((table, level, start)) = pending.pop() {
                if budget == 0 || pages.len() >= 65536 {
                    self.partial.set(true);
                    break 'spaces;
                }
                budget -= 1;
                let mut data = [0; PAGE as usize];
                if self.bus.dma_read_bytes(table, &mut data).is_err() {
                    self.partial.set(true);
                    continue;
                }
                for (i, bytes) in data.as_chunks::<8>().0.iter().enumerate() {
                    let entry = Entry(u64::from_le_bytes(*bytes));
                    if !entry.is_valid() || level == 2 && !(4..256).contains(&i) {
                        continue;
                    }
                    let va = start | (i as u64) << (12 + level * 9);
                    if !entry.is_page() && level > 0 {
                        pending.push((entry.pa(), level - 1, va));
                    } else if level == 0 && entry.is_page() && entry.0 & PTE_U != 0 {
                        owners
                            .entry(entry.pa())
                            .or_default()
                            .insert(self.get(space, self.k.number));
                        pages.push((space, va, entry));
                    } else {
                        self.partial.set(true);
                    }
                }
            }
        }
        pages.sort_by_key(|&(space, va, _)| (space, va));
        let mut ranges = Vec::<Mapping>::new();
        for (space, va, entry) in pages {
            let pa = entry.pa();
            let held = &owners[&pa];
            if let Some(last) = ranges.last_mut()
                && last.space == space
                && last.va + last.pages * PAGE == va
                && last.pa + last.pages * PAGE == pa
                && (last.entry.0 ^ entry.0) & !(PTE_PPN_MASK << PTE_PPN_SHIFT) == 0
                && last.owners == *held
            {
                last.pages += 1;
            } else {
                ranges.push(Mapping {
                    space,
                    va,
                    pa,
                    pages: 1,
                    entry,
                    owners: held.clone(),
                });
            }
        }
        ranges
    }
}
