use super::*;

impl RtlCore {
    pub(super) fn commit(&mut self, hart: usize) -> Commit {
        const OPCODE_SYSTEM: u32 = 0x73;
        const OPCODE_OP_FP: u32 = 0x53;
        let io = self.machine.take_device_accesses(hart);
        let dma = self.machine.take_dma();
        let core = &mut self.cores[hart];
        let out = self.machine.harts_out(hart);
        let line = |bit: u32, mip: u64| {
            if out.retire_irq_lines >> bit & 1 != 0 {
                mip
            } else {
                0
            }
        };
        let mut commit = Commit {
            hart,
            order: core.retired,
            pc: out.retire_pc,
            next_pc: out.retire_next_pc,
            insn: out.retire_insn,
            privilege: out.retire_priv,
            next_privilege: out.retire_next_priv,
            trap: out.retire_trap.then_some(CommitTrap {
                interrupt: out.retire_trap_irq,
                cause: out.retire_trap_cause as u64,
                tval: out.retire_trap_tval,
            }),
            irq: line(0, MIP_MSIP)
                | line(1, MIP_MTIP)
                | line(2, MIP_MEIP)
                | line(3, MIP_SEIP)
                | line(5, MIP_LCOFIP),
            time: out.retire_mtime,
            stimecmp_line: Some(out.retire_irq_lines >> 4 & 1 != 0),
            io,
            dma,
            ..Commit::default()
        };
        if out.retire_rd_we && out.retire_rd != 0 {
            commit.x_writes.push((out.retire_rd, out.retire_rd_data));
        }
        if out.retire_frd_we {
            commit.f_writes.push((out.retire_rd, out.retire_frd_data));
        }
        if out.retire_store && commit.insn & CBO_MASK == CBO_ZERO {
            let block = out.retire_store_addr & !(CACHE_BLOCK_SIZE - 1);
            let words = (0..CACHE_BLOCK_SIZE).step_by(8);
            commit
                .stores
                .extend(words.map(|offset| Store::new(block + offset, 8, 0)));
        } else if out.retire_store && is_settag(commit.insn) {
            let written = self.machine.made(hart).iter().filter(|m| m.is_store());
            let writes: Vec<(u8, u64)> =
                written.map(|m| (m.request.bytes, m.request.data)).collect();
            for (i, (bytes, data)) in writes.into_iter().enumerate() {
                let start = (out.retire_store_addr & !7).wrapping_add(8 * i as u64);
                for byte in (0..8).filter(|byte| bytes >> byte & 1 != 0) {
                    let tags = data >> (8 * byte) & 0xff;
                    let vaddr = start.wrapping_add(byte);
                    commit.stores.push(Store::new(vaddr, 1, tags));
                }
            }
        } else if out.retire_store {
            commit.stores.push(Store::new(
                out.retire_store_addr,
                out.retire_store_len as u64,
                out.retire_store_data,
            ));
        }

        if commit.trap.is_some()
            || matches!(commit.insn & 0x7f, OPCODE_SYSTEM | OPCODE_OP_FP)
            || out.retire_frd_we
            || core.retired.is_multiple_of(CSR_SCAN_INTERVAL)
        {
            for (addr, value) in self.machine.model.csrs(hart) {
                if core.csrs.insert(addr, value) != Some(value) {
                    commit.csr_writes.push((addr, value));
                }
            }
        } else if commit.trap.is_none() && core.csrs[&MCOUNTINHIBIT] & 4 == 0 {
            // The checker looks at minstret on every step.
            let minstret = core.csrs.get_mut(&MINSTRET).unwrap();
            *minstret = minstret.wrapping_add(1);
            commit.csr_writes.push((MINSTRET, *minstret));
        }
        core.state.apply(&commit);
        core.retired += 1;
        commit
    }
}
