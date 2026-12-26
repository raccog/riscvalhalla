//! What the caches, the TLBs and the branch predictors hold, as `rtl/tb/contents.sv` sees
//! them between two cycles. The structs match those in `rtl/tb/probe.h`.

/// Of `HartContents::counts`: how often what has happened since reset.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Count {
    /// Doublewords that the instruction cache gave to fetch, wanted or not.
    Fetches,
    /// Lines that it asked for.
    FetchMisses,
    /// Loads, stores and page-table reads that the data cache answered.
    Accesses,
    /// Lines that it asked for.
    AccessMisses,
    /// Stores to a line that others had too, and had to give up.
    Upgrades,
    /// Modified lines that left to make room.
    Writebacks,
    ItlbFills,
    DtlbFills,
    /// Of those fills, the ones that the second-level TLB had, and those from the page table.
    L2TlbHits,
    Walks,
    /// Branches that reached execute, and those among them that were predicted wrong.
    Branches,
    BranchesWrong,
    Jumps,
    JumpsWrong,
}

/// Of `SharedContents::counts`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SharedCount {
    Reads,
    ReadMisses,
    /// Lines read from memory before anyone asked.
    ReadsAhead,
    Writes,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineState {
    Invalid,
    Shared,
    Exclusive,
    Modified,
}

impl LineState {
    /// `line_state_t` in riscv_pkg.sv.
    pub(super) fn of(state: u8) -> Self {
        match state {
            0 => Self::Invalid,
            1 => Self::Shared,
            2 => Self::Exclusive,
            _ => Self::Modified,
        }
    }
}

/// A line of a core's cache.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Line {
    pub addr: u64,
    /// 0 or 1 in the instruction cache.
    state: u8,
    /// It goes next, if all of the set are in use.
    pub victim: bool,
    pub data: [u64; 8],
}

impl Line {
    pub fn state(&self) -> LineState {
        LineState::of(self.state)
    }

    pub fn is_valid(&self) -> bool {
        self.state != 0
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Translation {
    pub va: u64,
    pub pa: u64,
    pub asid: u16,
    pub valid: bool,
    /// It holds in every address space.
    pub global: bool,
    /// 0 for a page of 4 KiB, 1 for 2 MiB, 2 for 1 GiB.
    pub level: u8,
    may: u8,
}

impl Translation {
    pub fn size(&self) -> u64 {
        4096 << (9 * self.level as u32)
    }

    /// Such as `rwxud`, with `-` for what the page is not.
    pub fn permissions(&self) -> String {
        [(0, 'r'), (1, 'w'), (2, 'x'), (3, 'u'), (4, 'd')]
            .map(|(bit, letter)| {
                if self.may >> bit & 1 != 0 {
                    letter
                } else {
                    '-'
                }
            })
            .iter()
            .collect()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flow {
    Branch,
    Jump,
    Call,
    Return,
}

/// A branch or jump that the predictor knows.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Branch {
    pub target: u64,
    /// The low `Branch::KNOWN` bits of where its last halfword is.
    pub addr: u32,
    pub valid: bool,
    flow: u8,
}

impl Branch {
    pub const KNOWN: u32 = 22;

    pub fn flow(&self) -> Flow {
        match self.flow {
            0 => Flow::Branch,
            1 => Flow::Jump,
            2 => Flow::Call,
            _ => Flow::Return,
        }
    }

    /// Where its last halfword is, if that is as near to the target as it can be. The
    /// predictor itself does not know.
    pub fn likely_addr(&self) -> u64 {
        let period = 1u64 << Self::KNOWN;
        let same = self.target & !(period - 1) | self.addr as u64;
        [same, same.wrapping_sub(period), same.wrapping_add(period)]
            .into_iter()
            .min_by_key(|addr| addr.abs_diff(self.target))
            .unwrap()
    }
}

#[repr(C)]
#[derive(Clone, Debug, PartialEq)]
pub struct HartContents {
    counts: [u64; 14],
    /// Of instructions, then of data: 64 sets of 4 ways.
    pub caches: [[[Line; 4]; 64]; 2],
    /// Of instructions, then of data.
    pub tlbs: [[Translation; 16]; 2],
    pub l2_tlb: [Translation; 512],
    pub branches: [Branch; 512],
    /// 0 to 3. From 2 on, a branch is predicted to be taken.
    pub counters: [u8; 2048],
    pub returns: [u64; 8],
    /// Of the last 8 branches that were fetched, which were taken. The last is in bit 0.
    pub history: u32,
    /// The return address that is used next.
    pub return_top: u32,
}

impl HartContents {
    pub fn count(&self, count: Count) -> u64 {
        self.counts[count as usize]
    }

    /// The counter that a branch in the doubleword at `addr` is predicted with.
    pub fn counter_index(&self, addr: u64) -> usize {
        ((addr >> 3) as usize & 0x7ff) ^ (self.history as usize) << 3
    }
}

/// A line of the shared cache.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SharedLine {
    pub addr: u64,
    pub valid: bool,
    /// Newer than memory.
    pub dirty: bool,
    /// Read ahead, and not asked for yet.
    pub ahead: bool,
    pub victim: bool,
}

#[repr(C)]
#[derive(Clone, Debug, PartialEq)]
pub struct SharedContents {
    counts: [u64; 4],
    sets: u32,
    lines: [[SharedLine; 4]; 1024],
}

impl SharedContents {
    pub fn count(&self, count: SharedCount) -> u64 {
        self.counts[count as usize]
    }

    pub fn lines(&self) -> &[[SharedLine; 4]] {
        &self.lines[..self.sets as usize]
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Contents {
    pub harts: Vec<HartContents>,
    /// There is one.
    pub(super) shared: Vec<SharedContents>,
}

impl Contents {
    pub fn shared(&self) -> &SharedContents {
        &self.shared[0]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn branches_are_near_their_targets() {
        let near = |addr, target| {
            let branch = Branch {
                target,
                addr,
                ..Branch::default()
            };
            branch.likely_addr()
        };
        assert_eq!(near(0x1234, 0x8000_1000), 0x8000_1234);
        assert_eq!(near(0x3f_fff0, 0x8040_0010), 0x803f_fff0);
        assert_eq!(near(0x10, 0x803f_fff0), 0x8040_0010);
    }
}
