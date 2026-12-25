//! The way back: what a core was like at some of the cycles gone by.
//!
//! A core cannot run backwards, but it does the same again from the same state. So to go back
//! is to put back a state from before, and to run from there. RAM is too large to keep whole:
//! each state has instead what the doublewords written since it, up to the next one, held.

use std::collections::HashMap;

use super::{RtlCore, SavedCore};

/// Cycles from one state to the next, at first.
const INTERVAL: u64 = 1000;

/// Of the states from long ago fewer are kept: they are this part of the way back apart.
const PART: u64 = 8;

/// Doublewords that may be kept: some 200 MB of them.
const MOST_OVERWRITTEN: usize = 4 << 20;

/// What doublewords held before they were first written, in some time: as programs see them,
/// and in the memory behind the caches.
#[derive(Default)]
pub struct Overwritten {
    pub(super) seen: HashMap<u64, u64>,
    pub(super) behind: HashMap<u64, u64>,
}

impl Overwritten {
    /// Takes in the time that came next.
    fn extend(&mut self, later: Self) {
        for (addr, old) in later.seen {
            self.seen.entry(addr).or_insert(old);
        }
        for (addr, old) in later.behind {
            self.behind.entry(addr).or_insert(old);
        }
    }

    fn len(&self) -> usize {
        self.seen.len() + self.behind.len()
    }
}

struct Point<T> {
    cycle: u64,
    core: SavedCore,
    /// Until the next point, or until now.
    overwritten: Overwritten,
    with: T,
}

/// States of a core, oldest first, each with something of the caller's.
pub struct History<T> {
    points: Vec<Point<T>>,
}

impl<T> Default for History<T> {
    fn default() -> Self {
        Self { points: Vec::new() }
    }
}

impl<T> History<T> {
    /// Whether it is time to keep the core's state again.
    pub fn is_due(&self, core: &RtlCore) -> bool {
        let last = self.points.last();
        last.is_none_or(|last| core.cycles() - last.cycle >= INTERVAL)
    }

    /// Keeps the core's state, which it must be possible to save: see `RtlCore::can_save`.
    pub fn keep(&mut self, core: &mut RtlCore, with: T) {
        let (saved, overwritten) = core.save();
        if let Some(last) = self.points.last_mut() {
            last.overwritten = overwritten;
        }
        self.points.push(Point {
            cycle: core.cycles(),
            core: saved,
            overwritten: Overwritten::default(),
            with,
        });
        self.thin();
    }

    fn thin(&mut self) {
        let now = self.points.last().unwrap().cycle;
        for i in (1..self.points.len() - 1).rev() {
            let (before, after) = (self.points[i - 1].cycle, self.points[i + 1].cycle);
            if after - before <= (now - before) / PART {
                let point = self.points.remove(i);
                self.points[i - 1].overwritten.extend(point.overwritten);
            }
        }
        let mut kept: usize = self.points.iter().map(|p| p.overwritten.len()).sum();
        while kept > MOST_OVERWRITTEN && self.points.len() > 1 {
            kept -= self.points.remove(0).overwritten.len();
        }
    }

    /// Puts the core back to the last state of which `is_before` is true, which it must be of
    /// all the states before that too. It is told the cycle, and what was kept with the state.
    /// Returns the latter, or None if there is no such state.
    pub fn go_back(
        &mut self,
        core: &mut RtlCore,
        is_before: impl Fn(u64, &T) -> bool,
    ) -> Option<&T> {
        let found = (self.points.iter()).rposition(|point| is_before(point.cycle, &point.with))?;
        let mut later = self.points.drain(found..);
        let mut point = later.next().unwrap();
        for next in later {
            point.overwritten.extend(next.overwritten);
        }
        point.overwritten.extend(core.take_overwritten());
        core.restore(&point.core, &point.overwritten);
        point.overwritten = Overwritten::default();
        self.points.push(point);
        self.points.last().map(|point| &point.with)
    }

    /// The first state that it can go back to, with its cycle.
    pub fn first(&self) -> Option<(u64, &T)> {
        self.points.first().map(|point| (point.cycle, &point.with))
    }

    /// Skip intervals in which no hart wrote to the doubleword containing `addr`.
    /// Returns an upper bound on the last change at or before `through`. The
    /// caller still has to replay to check the bytes and whether they changed.
    pub fn last_possible_write(&self, core: &RtlCore, addr: u64, through: u64) -> u64 {
        let addr = addr & !7;
        let mut end = core.cycles();
        for (i, point) in self.points.iter().enumerate().rev() {
            let written = if i + 1 == self.points.len() {
                core.machine.wrote_since_save(addr)
            } else {
                point.overwritten.seen.contains_key(&addr)
            };
            if point.cycle < through && written {
                break;
            }
            end = point.cycle;
        }
        // Before the oldest checkpoint, or without any, we know nothing.
        end.min(through)
    }

    /// The cycles that it can go back to at once.
    pub fn cycles(&self) -> impl Iterator<Item = u64> + '_ {
        self.points.iter().map(|point| point.cycle)
    }
}
