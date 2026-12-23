use super::*;
use crate::Access;
use crate::decode::OPCODE_LOAD_FP;

impl Config {
    fn memory_group(self, ins: Instr, mode: MemoryMode, eew: usize) -> Option<Group> {
        let fields = ins.vector_fields();
        let width = if mode == MemoryMode::Indexed {
            self.sew
        } else {
            eew
        };
        let data = self.group(ins.rd(), width)?;
        if fields * data.count > 8
            || data.reg + fields * data.count > 32
            || ins.masked() && data.reg == 0
        {
            return None;
        }
        if mode == MemoryMode::Indexed {
            let index = self.group(ins.rs2(), eew)?;
            if ins.masked() && index.reg == 0 {
                return None;
            }
            for f in 0..fields {
                let field = Group {
                    reg: data.reg + f * data.count,
                    ..data
                };
                // Indexed segment loads cannot destroy any index before
                // the last field has completed, even for equal EEWs.
                let legal = match (ins.opcode(), fields) {
                    (OPCODE_LOAD_FP, 1) => field.can_write_over(index),
                    (OPCODE_LOAD_FP, _) => !field.overlaps(index),
                    _ => field.compatible_source(index),
                };
                if !legal {
                    return None;
                }
            }
        }
        Some(data)
    }
}

impl Hart {
    pub(super) fn vector_memory(
        &mut self,
        ins: Instr,
        cfg: Option<Config>,
        start: usize,
        vl: usize,
    ) -> Result<(), Trap> {
        let illegal = Trap::exception(Exception::IllegalInstr, ins.0 as u64);
        let load = ins.opcode() == OPCODE_LOAD_FP;
        let mode = ins.vector_memory_mode().ok_or(illegal)?;
        let eew = ins.vector_width().ok_or(illegal)?;
        let reg = ins.rd();
        let (data, fields, evl) = if mode == MemoryMode::Whole {
            // Whole-register spills and restores work even with vill set.
            let count = ins.vector_fields();
            let evl = count * VLEN / eew;
            if !count.is_power_of_two()
                || !reg.is_multiple_of(count)
                || (!load && eew != 8)
                || start >= evl
            {
                return Err(illegal);
            }
            (Group::single(reg, eew), 1, evl)
        } else {
            let cfg = cfg.ok_or(illegal)?;
            if start >= cfg.max {
                return Err(illegal);
            }
            if mode == MemoryMode::Mask {
                (Group::single(reg, 8), 1, vl.div_ceil(8))
            } else {
                (
                    cfg.memory_group(ins, mode, eew).ok_or(illegal)?,
                    ins.vector_fields(),
                    vl,
                )
            }
        };
        let base = self.regs.get(ins.rs1());
        let size = (data.width / 8) as u64;
        let stride = if mode == MemoryMode::Strided {
            self.regs.get(ins.rs2())
        } else {
            fields as u64 * size
        };
        for i in start..evl {
            if !self.enabled_lane(ins, i) {
                continue;
            }
            let offset = if mode == MemoryMode::Indexed {
                self.vregs.get(ins.rs2(), i, eew)
            } else {
                (i as u64).wrapping_mul(stride)
            };
            // Commit a loaded segment as a unit. A fault records the segment
            // index in vstart, including when it occurs on a later field.
            let mut values = [0; 8];
            for (f, value) in values.iter_mut().take(fields).enumerate() {
                let addr = base.wrapping_add(offset).wrapping_add(size * f as u64);
                let access = if load {
                    self.load(addr, size, Access::Load).map(|v| *value = v)
                } else {
                    self.store(
                        addr,
                        size,
                        self.vregs.get(reg + f * data.count, i, data.width),
                    )
                };
                if let Err(trap) = access {
                    if mode == MemoryMode::FaultOnlyFirst && i != 0 {
                        self.csrs.mark_vector_dirty();
                        self.csrs.regs[VL as usize] = i as u64;
                        return Ok(());
                    }
                    if i != start {
                        self.csrs.regs[VSTART as usize] = i as u64;
                        self.csrs.mark_vector_dirty();
                    }
                    return Err(trap);
                }
            }
            if load {
                for (f, &value) in values.iter().take(fields).enumerate() {
                    self.vregs.set(reg + f * data.count, i, data.width, value);
                }
                self.csrs.mark_vector_dirty();
            }
        }
        Ok(())
    }
}
