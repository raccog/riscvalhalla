//! Trace the inputs of a particular value. Walk the saved intervals backwards,
//! replaying one at a time. A register has one known writer, a load can have
//! a different writer on each byte, on any core.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use riscvalhalla::rtl::handover::ROM;
use riscvalhalla::rtl::probe::Stage;

use super::{Back, Goal, Sim, Watch};

// Bound both the temporary replay log and the tree (loops can branch at every step).
const WINDOW: u64 = 8192;
const MAX_DEPTH: usize = 16;
const MAX_NODES: usize = 160;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Writer {
    pub hart: usize,
    pub cycle: u64,
    pub stage: Stage,
    pub pc: u64,
    pub insn: u32,
}

#[derive(Debug)]
pub struct Node {
    pub watch: Watch,
    pub value: u64,
    pub writer: Option<Writer>,
    pub inputs: Vec<usize>,
    pub note: Option<&'static str>,
    // Retirement cycle for a register, data response cycle for RAM.
    through: u64,
    depth: usize,
}

impl Node {
    fn new(watch: Watch, value: u64, through: u64, depth: usize) -> Self {
        Self {
            watch,
            value,
            writer: None,
            inputs: Vec::new(),
            note: None,
            through,
            depth,
        }
    }
}

struct Input {
    watch: Watch,
    value: u64,
    through: u64,
}

struct Instruction {
    writer: Writer,
    inputs: Vec<Input>,
}

fn part(word: u64, offset: usize, size: usize) -> u64 {
    (word >> (8 * offset)) & (u64::MAX >> (8 * (8 - size)))
}

impl Instruction {
    fn capture(sim: &Sim, hart: usize, stage: Stage) -> Option<Self> {
        let t = sim.timeline(hart).at(Stage::Commit)?;
        if ROM.contains(&t.pc) {
            return None;
        }
        let writer = Writer {
            hart,
            cycle: sim.cycles() + u64::from(stage == Stage::Write),
            stage,
            pc: t.pc,
            insn: t.insn,
        };
        let mut inputs = Vec::new();
        for access in sim.core.machine.made(hart) {
            let (req, response) = (access.request, access.response);
            if req.write || req.bytes == 0 || response.walk || response.tag || response.error {
                continue;
            }
            let offset = req.bytes.trailing_zeros() as usize;
            let size = req.bytes.count_ones() as usize;
            inputs.push(Input {
                watch: Watch::Memory {
                    pa: req.addr + offset as u64,
                    size,
                },
                value: part(response.data, offset, size),
                through: access.cycle,
            });
        }

        // At Commit every older instruction (including one in Write now) has
        // supplied its result. This also covers forwarding and rd == rs1.
        for (i, &reg) in t.sources.iter().enumerate() {
            let Some(reg) = reg.map(usize::from) else {
                continue;
            };
            let (watch, index) = if i < 2 {
                if reg == 0 {
                    continue;
                }
                (Watch::Integer { hart, reg }, reg)
            } else {
                (Watch::Float { hart, reg }, 32 + reg)
            };
            if inputs.iter().any(|input| input.watch == watch) {
                continue;
            }
            inputs.push(Input {
                watch,
                value: watch.value(sim).unwrap(),
                through: sim.harts[hart].writers[index],
            });
        }
        Some(Self { writer, inputs })
    }
}

#[derive(Default)]
struct Window {
    // Keyed by hart and retirement cycle.
    registers: HashMap<(usize, u64), Instruction>,
    // Keyed by the physical doubleword, in the order the stores took effect.
    stores: HashMap<u64, Vec<(u8, Instruction)>>,
}

impl Window {
    fn observe(&mut self, sim: &Sim) {
        for (hart, state) in sim.harts.iter().enumerate() {
            if state.next_writer.is_some()
                && let Some(insn) = Instruction::capture(sim, hart, Stage::Write)
            {
                self.registers.insert((hart, sim.cycles()), insn);
            }
        }
        for &(hart, store) in sim.core.machine.stores() {
            if let Some(insn) = Instruction::capture(sim, hart, Stage::Commit) {
                self.stores
                    .entry(store.addr)
                    .or_default()
                    .push((store.bytes, insn));
            }
        }
    }

    fn store(&self, pa: u64, through: u64) -> Option<&Instruction> {
        self.stores
            .get(&(pa & !7))?
            .iter()
            .rev()
            .find(|(mask, insn)| insn.writer.cycle <= through && mask & (1 << (pa & 7)) != 0)
            .map(|(_, insn)| insn)
    }

    /// Keep neighbouring bytes together if the same store supplied them.
    /// A run with no store here will be traced further back as one piece.
    fn pieces(&self, pa: u64, size: usize, node: &Node) -> Vec<Input> {
        let mut bytes = [None; 8];
        for (offset, byte) in bytes[..size].iter_mut().enumerate() {
            *byte = self
                .store(pa + offset as u64, node.through)
                .map(|s| s.writer);
        }
        let mut pieces = Vec::new();
        let mut offset = 0;
        for run in bytes[..size].chunk_by(|a, b| a == b) {
            if run.len() == size {
                break;
            }
            pieces.push(Input {
                watch: Watch::Memory {
                    pa: pa + offset as u64,
                    size: run.len(),
                },
                value: part(node.value, offset, run.len()),
                through: node.through,
            });
            offset += run.len();
        }
        pieces
    }
}

enum Phase {
    Earlier,
    Replay { start: u64, end: u64 },
    Seek(u64),
    Ready,
}

pub struct Trace {
    pub origin: u64,
    pub nodes: Vec<Node>,
    pub selected: Option<usize>,
    pending: Vec<usize>,
    window: Window,
    phase: Phase,
    cancelled: bool,
}

impl Trace {
    pub fn new(sim: &Sim, watch: Watch) -> Result<Self, String> {
        let value = watch
            .value(sim)
            .ok_or("Select a register or a value in RAM.")?;
        let through = match watch {
            Watch::Integer { hart, reg } => sim.harts[hart].writers[reg],
            Watch::Float { hart, reg } => sim.harts[hart].writers[32 + reg],
            Watch::Memory { .. } => sim.cycles(),
        };
        Ok(Self {
            origin: sim.cycles(),
            nodes: vec![Node::new(watch, value, through, 0)],
            selected: None,
            pending: vec![0],
            window: Window::default(),
            phase: Phase::Earlier,
            cancelled: false,
        })
    }

    pub fn ready(&self) -> bool {
        matches!(self.phase, Phase::Ready)
    }

    pub fn cancelled(&self) -> bool {
        self.cancelled
    }

    pub fn cancel(&mut self) {
        self.cancelled = true;
        self.selected = None;
        self.phase = Phase::Seek(self.origin);
    }

    pub fn jump(&mut self, index: Option<usize>) {
        if !self.ready() {
            return;
        }
        let target = match index {
            Some(i) => {
                let Some(writer) = self.nodes.get(i).and_then(|n| n.writer) else {
                    return;
                };
                writer.cycle
            }
            None => self.origin,
        };
        self.selected = index;
        self.phase = Phase::Seek(target);
    }

    pub fn writer(&self) -> Option<Writer> {
        self.nodes[self.selected?].writer
    }

    fn expand(&mut self, parent: usize, inputs: &[Input]) {
        let depth = self.nodes[parent].depth + 1;
        if inputs.is_empty() {
            return;
        }
        if depth > MAX_DEPTH || self.nodes.len() + inputs.len() > MAX_NODES {
            self.nodes[parent].note = Some("Trace limit");
            return;
        }
        for input in inputs {
            let index = self.nodes.len();
            self.nodes[parent].inputs.push(index);
            self.nodes
                .push(Node::new(input.watch, input.value, input.through, depth));
            self.pending.push(index);
        }
    }

    // Resolve all the inputs we can from this interval, including those just
    // discovered here, before going further back.
    fn resolve(&mut self, start: u64) {
        let window = std::mem::take(&mut self.window);
        let mut older = Vec::new();
        while let Some(i) = self.pending.pop() {
            let node = &self.nodes[i];
            let through = node.through;
            if through <= start {
                older.push(i);
                continue;
            }
            let insn = match node.watch {
                Watch::Integer { hart, .. } | Watch::Float { hart, .. } => {
                    window.registers.get(&(hart, through))
                }
                Watch::Memory { pa, size } => {
                    let pieces = window.pieces(pa, size, node);
                    if !pieces.is_empty() {
                        self.nodes[i].note = Some("Multiple sources");
                        self.expand(i, &pieces);
                        continue;
                    }
                    window.store(pa, through)
                }
            };
            if let Some(insn) = insn {
                self.nodes[i].writer = Some(insn.writer);
                self.expand(i, &insn.inputs);
            } else if matches!(node.watch, Watch::Memory { .. }) {
                self.nodes[i].through = start;
                older.push(i);
            } else {
                // The handover ROM may still be setting up another core.
                self.nodes[i].note = Some("At start of RTL run");
            }
        }
        self.pending = older;
    }

    fn next_interval(&mut self, sim: &mut Sim) -> Result<(), String> {
        let mut end = 0;
        self.pending.retain(|&i| {
            let node = &mut self.nodes[i];
            if let Watch::Memory { pa, .. } = node.watch {
                if sim.is_device(pa) {
                    node.note = Some("Device read");
                    return false;
                }
                node.through = sim.history.last_possible_write(&sim.core, pa, node.through);
            }
            if node.through <= sim.first() {
                node.note = Some("At start of RTL run");
                return false;
            }
            end = end.max(node.through);
            true
        });
        if self.pending.is_empty() {
            self.phase = Phase::Seek(self.origin);
        } else {
            sim.go_back(Back::Cycles(sim.cycles() - end + 1))?;
            let start = sim.cycles().max(end.saturating_sub(WINDOW));
            self.phase = Phase::Replay { start, end };
        }
        Ok(())
    }

    /// Give control back to the window between batches, including during a
    /// long replay to the original cycle or between branches of the tree.
    pub fn advance(&mut self, sim: &mut Sim, budget: Duration) -> Result<bool, String> {
        let began = Instant::now();
        loop {
            match self.phase {
                Phase::Earlier => self.next_interval(sim)?,
                Phase::Replay { start, end } => {
                    for _ in 0..64 {
                        if sim.cycles() == end {
                            self.resolve(start);
                            self.phase = Phase::Earlier;
                            break;
                        }
                        if sim.ended.is_some() {
                            return Err("The program ended early during value tracing.".into());
                        }
                        sim.cycle();
                        if sim.cycles() > start {
                            self.window.observe(sim);
                        }
                    }
                }
                Phase::Seek(target) => {
                    if sim.cycles() > target {
                        sim.go_back(Back::Cycles(sim.cycles() - target + 1))?;
                    }
                    if sim.cycles() < target {
                        let left = budget.saturating_sub(began.elapsed());
                        if sim.run_cycles(Goal::ToCycle(target - 1), left).is_some() {
                            break;
                        }
                        if sim.cycles() != target - 1 {
                            return Err("The program ended early during replay.".into());
                        }
                        sim.look_inside();
                        sim.mark();
                        sim.cycle();
                    }
                    self.phase = Phase::Ready;
                }
                Phase::Ready => break,
            }
            if began.elapsed() >= budget {
                break;
            }
        }
        sim.look_inside();
        Ok(self.ready())
    }
}
