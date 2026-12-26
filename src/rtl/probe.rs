//! The core's pipeline in one cycle, as `rtl/tb/probe.sv` sees it. The structs match those
//! in `rtl/tb/probe.h`.

use std::collections::VecDeque;

/// The stages that hold an instruction each. Fetch, before them, has a queue.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Stage {
    Decode,
    Execute,
    Memory,
    Commit,
    Write,
}

impl Stage {
    pub const ALL: [Self; 5] = [
        Self::Decode,
        Self::Execute,
        Self::Memory,
        Self::Commit,
        Self::Write,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Decode => "Decode",
            Self::Execute => "Execute",
            Self::Memory => "Memory",
            Self::Commit => "Commit",
            Self::Write => "Write",
        }
    }
}

/// Why a stage has nothing or keeps what it has: `reason_t` in `rtl/tb/cycles.sv`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    Retired,
    BranchWrong,
    BranchUnknown,
    JumpUnknown,
    ReturnWrong,
    IndirectWrong,
    Misplaced,
    Fetch,
    InstructionMiss,
    InstructionTlb,
    UseLoad,
    UseMultiply,
    UseBits,
    UseFloat,
    UseOther,
    Serial,
    Divide,
    Float,
    DataTlb,
    Misaligned,
    DataCacheBusy,
    LoadMiss,
    StoreMiss,
    Atomic,
    Device,
    System,
    Refetch,
    Trap,
    Sleep,
}

impl Reason {
    pub const ALL: [Self; 29] = [
        Self::Retired,
        Self::BranchWrong,
        Self::BranchUnknown,
        Self::JumpUnknown,
        Self::ReturnWrong,
        Self::IndirectWrong,
        Self::Misplaced,
        Self::Fetch,
        Self::InstructionMiss,
        Self::InstructionTlb,
        Self::UseLoad,
        Self::UseMultiply,
        Self::UseBits,
        Self::UseFloat,
        Self::UseOther,
        Self::Serial,
        Self::Divide,
        Self::Float,
        Self::DataTlb,
        Self::Misaligned,
        Self::DataCacheBusy,
        Self::LoadMiss,
        Self::StoreMiss,
        Self::Atomic,
        Self::Device,
        Self::System,
        Self::Refetch,
        Self::Trap,
        Self::Sleep,
    ];
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct StageProbe {
    /// It holds an instruction.
    pub valid: bool,
    /// Which leaves it at the end of this cycle, for the next stage unless `dropped`.
    pub moves: bool,
    /// Which is held up by the stage ahead, and by nothing of its own.
    pub ahead: bool,
    /// Which goes no further, as an older one sent the program elsewhere.
    pub dropped: bool,
    /// Which has trapped.
    pub trap: bool,
    reason: u8,
    /// Expanded, if it was compressed. 0 in the write stage.
    pub insn: u32,
    /// As it was fetched, or 0 if it could not be.
    pub fetched: u32,
    pub pc: u64,
    /// Execute's operands; the physical address and the data in memory; the address, or
    /// the result of execute, and the data in commit; the next pc in write.
    pub a: u64,
    pub b: u64,
    /// As far as it is known.
    pub result: u64,
}

impl StageProbe {
    /// Why the stage is empty, or keeps its instruction. Of no meaning for the write stage.
    pub fn reason(&self) -> Reason {
        Reason::ALL[self.reason as usize]
    }
}

/// An operand of the instruction in decode.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct OperandProbe {
    pub used: bool,
    /// It has not been worked out yet.
    pub waits: bool,
    source: u8,
    /// Of the register.
    pub number: u8,
    pub value: u64,
}

impl OperandProbe {
    /// The stage it is forwarded from, unless the registers have it.
    pub fn source(&self) -> Option<Stage> {
        let stage = (self.source as usize).checked_sub(1)?;
        Some(Stage::ALL[stage])
    }
}

#[repr(C)]
#[derive(Clone, Debug, Default)]
pub struct Probe {
    /// Doublewords in fetch's queue, those still to come included, and requests under way,
    /// those no longer wanted included.
    pub queued: u8,
    pub in_flight: u8,
    /// Fetch makes a request.
    pub asks: bool,
    /// It waits for its TLB.
    pub translates: bool,
    /// It has met a fault, and waits to be sent elsewhere.
    pub stopped: bool,
    /// It is sent to `restart_pc`.
    pub restarts: bool,
    pub privilege: u8,
    trap_irq: bool,
    trap_cause: u8,
    pub fetch_pc: u64,
    pub restart_pc: u64,
    trap_tval: u64,
    stages: [StageProbe; 5],
    /// Two integers, then three in floating point.
    pub operands: [OperandProbe; 5],
    /// The registers, as the instruction in the write stage leaves them.
    pub x: [u64; 32],
    pub f: [u64; 32],
}

impl Probe {
    pub fn stage(&self, stage: Stage) -> &StageProbe {
        &self.stages[stage as usize]
    }

    /// The trap that is in the write stage: whether it is an interrupt, cause and value.
    pub fn trap(&self) -> Option<(bool, u8, u64)> {
        let write = self.stage(Stage::Write);
        (write.valid && write.trap).then_some((self.trap_irq, self.trap_cause, self.trap_tval))
    }
}

/// How an instruction's way through the pipeline ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum End {
    Retired,
    Trapped,
    /// It was behind something that sent the program elsewhere.
    Dropped,
}

/// The cycles that an instruction spent in one stage. In all but the last it waited there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Span {
    pub stage: Stage,
    pub first: u64,
    pub last: u64,
    /// What it waited for last, if that was not the stage ahead.
    pub waited: Option<Reason>,
}

/// An instruction on its way through the pipeline, from decode on.
#[derive(Clone, Debug)]
pub struct Traced {
    /// Counts the instructions that got as far as decode.
    pub id: u64,
    pub pc: u64,
    pub insn: u32,
    pub fetched: u32,
    /// Registers read when decode issued, in the order of Probe::operands.
    pub sources: [Option<u8>; 5],
    pub spans: Vec<Span>,
    pub end: Option<End>,
}

/// Follows the instructions of a core from stage to stage, and remembers the last ones.
#[derive(Clone, Debug)]
pub struct Timeline {
    keep: usize,
    next_id: u64,
    traced: VecDeque<Traced>,
    /// The instruction in each stage.
    at: [Option<u64>; 5],
    /// The instructions that trapped in the last cycle and in the one before. A trap is
    /// entered in the cycle after it is found, when its instruction is in no stage.
    trapped: [Option<u64>; 2],
    /// What each stage has to hold in the next cycle.
    expected: [Option<u64>; 5],
}

impl Timeline {
    pub fn new(keep: usize) -> Self {
        Self {
            // Those in the pipeline must be among them.
            keep: keep.max(16),
            next_id: 0,
            traced: VecDeque::new(),
            at: [None; 5],
            trapped: [None; 2],
            expected: [None; 5],
        }
    }

    /// Oldest first.
    pub fn traced(&self) -> &VecDeque<Traced> {
        &self.traced
    }

    /// The instruction that is in a stage.
    pub fn at(&self, stage: Stage) -> Option<&Traced> {
        self.get(self.at[stage as usize]?)
    }

    pub fn get(&self, id: u64) -> Option<&Traced> {
        let first = self.traced.front()?.id;
        self.traced.get(id.checked_sub(first)? as usize)
    }

    fn get_mut(&mut self, id: u64) -> &mut Traced {
        let first = self.traced[0].id;
        &mut self.traced[(id - first) as usize]
    }

    /// Takes the next cycle. It is an error if a stage has not got what the cycle before
    /// said it would.
    pub fn observe(&mut self, cycle: u64, probe: &Probe) -> Result<(), String> {
        let mut next = [None; 5];
        let mut trapping = None;
        for stage in Stage::ALL {
            let i = stage as usize;
            let now = probe.stage(stage);
            let mut id = self.expected[i];
            if stage == Stage::Write && now.valid && now.trap {
                id = self.trapped[1];
            }
            if stage == Stage::Decode && now.valid && id.is_none() {
                id = Some(self.next_id);
                self.next_id += 1;
                if self.traced.len() == self.keep {
                    self.traced.pop_front();
                }
                self.traced.push_back(Traced {
                    id: self.next_id - 1,
                    pc: now.pc,
                    insn: now.insn,
                    fetched: now.fetched,
                    sources: [None; 5],
                    spans: Vec::with_capacity(5),
                    end: None,
                });
            }
            if id.is_some() != now.valid {
                return Err(format!(
                    "cycle {cycle}: {stage:?} should hold {id:?}: {now:x?}"
                ));
            }
            self.at[i] = id;
            let Some(id) = id else { continue };

            let traced = self.get_mut(id);
            if stage == Stage::Decode && now.moves {
                traced.sources = probe.operands.map(|op| op.used.then_some(op.number));
            }
            if traced.pc != now.pc {
                return Err(format!(
                    "cycle {cycle}: {stage:?} has {now:x?}, not {traced:x?}"
                ));
            }
            match traced.spans.last_mut() {
                Some(span) if span.stage == stage => span.last = cycle,
                _ => traced.spans.push(Span {
                    stage,
                    first: cycle,
                    last: cycle,
                    waited: None,
                }),
            }
            if !now.moves && !now.ahead && !now.trap {
                traced.spans.last_mut().unwrap().waited = Some(now.reason());
            }
            if stage == Stage::Write {
                traced.end = Some(if now.trap { End::Trapped } else { End::Retired });
            } else if stage == Stage::Commit && now.trap {
                trapping = Some(id);
            } else if now.dropped {
                traced.end = Some(End::Dropped);
            } else if now.moves {
                next[i + 1] = Some(id);
            } else {
                next[i] = Some(id);
            }
        }
        self.expected = next;
        self.trapped = [trapping, self.trapped[0]];
        Ok(())
    }
}
