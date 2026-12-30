//! RV64 unwinding. Keep the registers for each physical frame, and use the
//! call site (inside the call instruction) to look up a suspended caller.
use gimli::{
    BaseAddresses, CfaRule, DebugFrame, EhFrame, RegisterRule, UnitOffset, UnwindContext,
    UnwindSection,
};
use riscvalhalla::Elf;
use riscvalhalla::decode::{Instr, OPCODE_JAL, OPCODE_JALR};

use super::{DebugReader, Lines, Location};
use crate::paging::Space;
use crate::ram::Reader;
use crate::sim::Sim;

pub(super) struct Unwind {
    debug: DebugFrame<DebugReader>,
    eh: EhFrame<DebugReader>,
    bases: BaseAddresses,
}

type Regs = [Option<u64>; 64];

impl Unwind {
    pub fn new(elf: &Elf) -> Self {
        let bytes = |name| {
            DebugReader::new(
                elf.section(name).map_or(&[][..], |s| &s.data).into(),
                gimli::LittleEndian,
            )
        };
        let mut debug = DebugFrame::from(bytes(".debug_frame"));
        let mut eh = EhFrame::from(bytes(".eh_frame"));
        debug.set_address_size(8);
        eh.set_address_size(8);
        let mut bases = BaseAddresses::default();
        if let Some(section) = elf.section(".eh_frame") {
            bases = bases.set_eh_frame(section.header.addr);
        }
        Self { debug, eh, bases }
    }

    fn caller(&self, pc: u64, regs: &Regs, memory: &Reader) -> Option<Regs> {
        let mut ctx = UnwindContext::new();
        let row = match self.debug.unwind_info_for_address(
            &self.bases,
            &mut ctx,
            pc,
            DebugFrame::cie_from_offset,
        ) {
            Ok(row) => row,
            Err(_) => self
                .eh
                .unwind_info_for_address(&self.bases, &mut ctx, pc, EhFrame::cie_from_offset)
                .ok()?,
        };
        let CfaRule::RegisterAndOffset { register, offset } = *row.cfa() else {
            return None;
        };
        let cfa = regs
            .get(register.0 as usize)?
            .as_ref()?
            .wrapping_add_signed(offset);
        let mut caller = [None; 64];
        // The ABI preserves these registers unless an unwind rule restores
        // them from the stack. Leaf functions can leave the return PC in ra.
        for i in [
            0, 1, 3, 4, 8, 9, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27, 40, 41, 50, 51, 52, 53, 54,
            55, 56, 57, 58, 59,
        ] {
            caller[i] = regs[i];
        }
        for &(reg, ref rule) in row.registers() {
            let i = reg.0 as usize;
            if i >= caller.len() {
                continue;
            }
            caller[i] = match *rule {
                RegisterRule::Offset(n) => memory.word(cfa.wrapping_add_signed(n), 8),
                RegisterRule::ValOffset(n) => Some(cfa.wrapping_add_signed(n)),
                RegisterRule::SameValue => regs[i],
                RegisterRule::Register(other) => regs.get(other.0 as usize).copied().flatten(),
                _ => None,
            };
        }
        caller[2] = Some(cfa);
        Some(caller)
    }
}

pub(super) struct Frame {
    pub pc: u64,
    pub function: String,
    pub location: Option<Location>,
    pub inline: bool,
    pub die: Option<UnitOffset>,
    pub root: Option<UnitOffset>,
    pub regs: Regs,
    pub cfa: Option<u64>,
    pub return_to: Option<u64>,
}

pub(super) fn lines_at(sim: &Sim, pc: u64) -> Option<&Lines> {
    sim.program
        .lines
        .iter()
        .find(|l| l.context.find_dwarf_and_unit(pc).skip_all_loads().is_some())
}

/// For code without unwind tables, accept the live link register only
/// when it points right after an actual RV64 call (including c.jalr).
fn call_site(memory: &Reader, ra: u64) -> Option<u64> {
    if ra < 4 || ra & 1 != 0 {
        return None;
    }
    let half = memory.word(ra - 2, 2)?;
    if half & 0xf07f == 0x9002 && half != 0x9002 {
        return Some(ra - 2);
    }
    let call = Instr(memory.word(ra - 4, 4)? as u32);
    (matches!(call.opcode(), OPCODE_JAL | OPCODE_JALR) && call.rd() == 1).then_some(ra - 4)
}

pub(super) fn frames(sim: &Sim, hart: usize, mut pc: u64) -> Vec<Frame> {
    let registers = sim.registers(hart);
    let memory = Reader::new(sim, &registers, Space::Core, false);
    let mut regs = std::array::from_fn(|i| {
        Some(if i < 32 {
            registers.x[i]
        } else {
            registers.f[i - 32]
        })
    });
    let mut stack = Vec::new();
    for depth in 0..48 {
        let lines = lines_at(sim, pc);
        let caller = lines.and_then(|l| l.unwind.caller(pc, &regs, &memory));
        let cfa = caller.as_ref().and_then(|r| r[2]);
        let return_to = match &caller {
            Some(r) => r[1].filter(|&ra| ra >= 2 && ra & 1 == 0),
            None if depth == 0 => regs[1].filter(|&ra| call_site(&memory, ra).is_some()),
            _ => None,
        };
        let mut physical = Frame {
            pc,
            function: sim
                .program
                .symbols
                .at(pc)
                .unwrap_or_else(|| format!("0x{pc:x}")),
            location: lines.and_then(|l| l.at(pc)),
            inline: false,
            die: None,
            root: None,
            regs,
            cfa,
            return_to,
        };
        let start = stack.len();
        if let Some(lines) = lines
            && let Ok(mut iter) = lines.context.find_frames(pc).skip_all_loads()
        {
            while let Ok(Some(item)) = iter.next() {
                if let Some(raw) = item.function.as_ref().and_then(|f| f.raw_name().ok()) {
                    physical.function = format!("{:#}", rustc_demangle::demangle(&raw));
                }
                if let Some(loc) = item.location
                    && let (Some(path), Some(line)) = (loc.file, loc.line)
                {
                    physical.location = Some(Location {
                        file: lines.directory.join(path),
                        line: line as usize,
                    });
                }
                physical.die = item.dw_die_offset;
                stack.push(Frame {
                    function: physical.function.clone(),
                    location: physical.location.clone(),
                    ..physical
                });
                if stack.len() >= 64 {
                    break;
                }
            }
        }
        if stack.len() == start {
            stack.push(physical);
        }
        let last = stack.len() - 1;
        let root = stack[last].die;
        for (i, frame) in stack[start..].iter_mut().enumerate() {
            frame.root = root;
            frame.inline = start + i != last;
        }
        let Some(ra) = return_to else { break };
        // Don't propagate the link register into the caller as its own return PC.
        regs = caller.unwrap_or([None; 64]);
        regs[1] = None;
        // If the caller's code cannot be read, the last halfword is
        // still inside the call for both compressed and full instructions.
        pc = call_site(&memory, ra).unwrap_or(ra - 2);
        if stack.len() >= 64 || stack.iter().any(|f| f.pc == pc && f.regs[2] == regs[2]) {
            break;
        }
    }
    stack
}
