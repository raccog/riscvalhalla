//! How each line has moved between the data caches, and why: what `rtl/tb/lines.sv` tells of
//! single cycles, put together. `LineEvent` matches the struct in `rtl/tb/probe.h`.

use std::collections::{HashMap, VecDeque};

use super::contents::LineState;

/// `kind_t` in lines.sv.
const SNOOP: u8 = 0;
const HIT: u8 = 1;
const SUPPLY: u8 = 2;
const DONE: u8 = 3;
const WRITTEN: u8 = 4;
const GRANT: u8 = 5;
const EVICT: u8 = 6;

/// So many happenings are remembered, some 60 MB. Then those of the older half of the time go.
const MOST: usize = 400_000;

/// Something that happens to a line in a cycle.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct LineEvent {
    kind: u8,
    hart: u8,
    from: u8,
    to: u8,
    extra: u8,
    by: u8,
    insn: u32,
    fetched: u32,
    addr: u64,
    pc: u64,
}

impl LineEvent {
    /// On whose behalf it is, if that is not known from what came before.
    pub fn access(&self) -> Option<Access> {
        matches!(self.kind, HIT | GRANT).then(|| Access {
            hart: self.hart as usize,
            by: By::ALL[self.by as usize],
            addr: self.addr,
            pc: self.pc,
            insn: self.insn,
            fetched: self.fetched,
        })
    }
}

/// What a core wants a line for: `by_t` in lines.sv.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum By {
    Load,
    Store,
    /// LR.
    Reserve,
    /// SC, and one that does not store.
    Conditional,
    Fails,
    Atomic,
    /// CBO.CLEAN and its like, which only ask whether they may.
    Ask,
    /// The page-table walker, for a fetch or a load or store.
    FetchWalk,
    DataWalk,
    /// The instruction cache.
    Fetch,
}

impl By {
    const ALL: [Self; 10] = [
        Self::Load,
        Self::Store,
        Self::Reserve,
        Self::Conditional,
        Self::Fails,
        Self::Atomic,
        Self::Ask,
        Self::FetchWalk,
        Self::DataWalk,
        Self::Fetch,
    ];

    /// Whether an instruction asks, rather than the core for itself.
    pub fn is_instruction(self) -> bool {
        !matches!(self, Self::FetchWalk | Self::DataWalk | Self::Fetch)
    }
}

/// On whose behalf something happens.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Access {
    pub hart: usize,
    pub by: By,
    /// The doubleword.
    pub addr: u64,
    /// Of the instruction, or else the address to translate or fetch.
    pub pc: u64,
    /// 0 if it is no instruction.
    pub insn: u32,
    pub fetched: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum What {
    /// The core stores to a line that no other has, which the others need not know.
    Alone,
    /// It asks the others for the line: to read it, or to write to it.
    Read,
    Write,
    /// It has the line, and has the others give theirs up.
    Upgrade,
    /// It fetches instructions from the line, which no data cache takes note of.
    Fetch,
    /// The line has to make room for the one that `access` wants.
    Evicted,
}

/// What another data cache did about a transaction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Snoop {
    pub cycle: u64,
    pub hart: usize,
    pub from: LineState,
    pub to: LineState,
    /// It has a reservation on the line, with or without the line itself.
    pub reserved: bool,
}

/// Where a line comes from that no data cache has modified.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Supply {
    Shared,
    /// The shared cache was reading it ahead already.
    Ahead,
    Memory,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Change {
    /// The one that leaves the line so.
    pub cycle: u64,
    pub hart: usize,
    pub from: LineState,
    pub to: LineState,
}

/// Something that happened to a line, from beginning to end.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Happening {
    /// When it began. A transaction does when the interconnect grants it.
    pub cycle: u64,
    pub what: What,
    pub access: Access,
    /// What the core's own data cache had.
    pub had: LineState,
    /// By each other data cache.
    pub snoops: Vec<Snoop>,
    pub supply: Option<(u64, Supply)>,
    /// When it was over for the core, and what its data cache has then.
    pub done: Option<(u64, LineState)>,
    /// There is no such memory.
    pub failed: bool,
    /// When the shared cache got the line back.
    pub written: Option<u64>,
}

impl Happening {
    fn is_transaction(&self) -> bool {
        !matches!(self.what, What::Alone | What::Evicted)
    }

    /// The core that sent the line, as it had it modified.
    pub fn sender(&self) -> Option<usize> {
        let mut snoops = self.snoops.iter();
        let found = snoops.find(|snoop| snoop.from == LineState::Modified);
        found.map(|snoop| snoop.hart)
    }

    /// Whether it changed what a core has because of another.
    pub fn is_between_cores(&self) -> bool {
        self.snoops.iter().any(|snoop| snoop.from != snoop.to)
    }

    /// In the order in which they came.
    pub fn changes(&self) -> impl Iterator<Item = Change> + '_ {
        let snoops = self.snoops.iter().map(|snoop| Change {
            cycle: snoop.cycle,
            hart: snoop.hart,
            from: snoop.from,
            to: snoop.to,
        });
        // To the instruction cache nothing changes that would show here.
        let own = self.done.filter(|_| self.what != What::Fetch);
        let own = own.map(|(cycle, to)| Change {
            cycle,
            hart: self.access.hart,
            from: self.had,
            to,
        });
        snoops.chain(own).filter(|change| change.from != change.to)
    }

    /// Forgets what came after a cycle.
    fn go_back(&mut self, cycle: u64) {
        self.snoops.retain(|snoop| snoop.cycle <= cycle);
        self.supply = self.supply.filter(|(at, _)| *at <= cycle);
        if self.done.is_some_and(|(at, _)| at > cycle) {
            self.done = None;
            self.failed = false;
        }
        self.written = self.written.filter(|at| *at <= cycle);
    }
}

/// What has happened to every line, by its address.
#[derive(Clone, Default)]
pub struct Lines {
    lines: HashMap<u64, VecDeque<Happening>>,
    count: usize,
    forgotten: u64,
}

impl Lines {
    pub const SIZE: u64 = 64;

    /// Oldest first. What is under way is the last.
    pub fn of(&self, line: u64) -> impl DoubleEndedIterator<Item = &Happening> + ExactSizeIterator {
        const NONE: &VecDeque<Happening> = &VecDeque::new();
        self.lines.get(&line).unwrap_or(NONE).iter()
    }

    /// Those that something has happened to.
    pub fn all(&self) -> impl Iterator<Item = (u64, &VecDeque<Happening>)> {
        self.lines.iter().map(|(&line, all)| (line, all))
    }

    /// What began up to this cycle is no longer known.
    pub fn forgotten(&self) -> u64 {
        self.forgotten
    }

    /// When a data cache last changed what it has of a line, before a cycle.
    pub fn last_change(&self, line: u64, before: u64) -> Option<u64> {
        let cycles = self.of(line).rev().flat_map(Happening::changes);
        cycles.map(|c| c.cycle).filter(|c| *c < before).max()
    }

    /// Whether one did so in this cycle, the last one there was.
    pub fn changed_in(&self, line: u64, cycle: u64) -> bool {
        let mut changes = self.of(line).rev().take(2).flat_map(Happening::changes);
        changes.any(|change| change.cycle == cycle)
    }

    /// Takes what happened in the next cycle.
    pub fn observe(&mut self, cycle: u64, events: &[LineEvent]) {
        let mut wanted = None;
        for event in events {
            let line = event.addr & !(Self::SIZE - 1);
            let (from, to) = (LineState::of(event.from), LineState::of(event.to));
            let begins = |what, access, had| Happening {
                cycle,
                what,
                access,
                had,
                snoops: Vec::new(),
                supply: None,
                done: None,
                failed: false,
                written: None,
            };
            match event.kind {
                HIT => {
                    let access = event.access().unwrap();
                    let mut new = begins(What::Alone, access, from);
                    new.done = Some((cycle, to));
                    let all = self.lines.entry(line).or_default();
                    // Another core may be asking for the line, and not have been heard yet.
                    let waits = |last: &Happening| last.done.is_none() && last.snoops.is_empty();
                    let at = all.len() - all.back().is_some_and(waits) as usize;
                    all.insert(at, new);
                    self.count += 1;
                }
                GRANT => {
                    let (what, had) = match event.extra {
                        0 => (What::Fetch, LineState::Invalid),
                        1 => (What::Read, LineState::Invalid),
                        2 => (What::Write, LineState::Invalid),
                        _ => (What::Upgrade, LineState::Shared),
                    };
                    let access = event.access().unwrap();
                    wanted = Some(access);
                    self.push(line, begins(what, access, had));
                }
                EVICT => {
                    let access = wanted.expect("a transaction that needs the room");
                    let mut new = begins(What::Evicted, access, from);
                    new.done = Some((cycle, to));
                    self.push(line, new);
                }
                WRITTEN => {
                    let last = self.lines.get_mut(&line).and_then(VecDeque::back_mut);
                    if let Some(last) = last {
                        last.written = Some(cycle);
                    }
                }
                _ => {
                    let mut all = self.lines.get_mut(&line).into_iter().flatten().rev();
                    let Some(under_way) = all.find(|h| h.is_transaction()) else {
                        continue;
                    };
                    match event.kind {
                        SNOOP => under_way.snoops.push(Snoop {
                            cycle,
                            hart: event.hart as usize,
                            from,
                            to,
                            reserved: event.extra != 0,
                        }),
                        SUPPLY => {
                            let supply = match event.extra {
                                0 => Supply::Shared,
                                1 => Supply::Ahead,
                                _ => Supply::Memory,
                            };
                            under_way.supply = Some((cycle, supply));
                        }
                        DONE => {
                            under_way.done = Some((cycle, to));
                            under_way.failed = event.extra != 0;
                        }
                        kind => panic!("no event of kind {kind}"),
                    }
                }
            }
        }
        while self.count > MOST {
            self.forgotten += (cycle - self.forgotten).div_ceil(2);
            let forgotten = self.forgotten;
            self.retain(|happening| happening.cycle > forgotten);
        }
    }

    fn push(&mut self, line: u64, new: Happening) {
        self.lines.entry(line).or_default().push_back(new);
        self.count += 1;
    }

    fn retain(&mut self, stays: impl Fn(&Happening) -> bool) {
        self.lines.retain(|_, all| {
            all.retain(&stays);
            !all.is_empty()
        });
        self.count = self.lines.values().map(VecDeque::len).sum();
    }

    /// Forgets what came after a cycle.
    pub fn go_back(&mut self, cycle: u64) {
        self.retain(|happening| happening.cycle <= cycle);
        let all = self.lines.values_mut().flatten();
        all.for_each(|happening| happening.go_back(cycle));
        self.forgotten = self.forgotten.min(cycle);
    }
}
