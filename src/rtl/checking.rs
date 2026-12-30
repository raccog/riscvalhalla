use super::*;

impl RtlCore {
    /// The doublewords that a half of this instruction may have come from.
    fn fetched_from(&self, commit: &Commit, half: u64) -> impl Iterator<Item = Fetched> + '_ {
        let pc = commit.pc.wrapping_add(2 * half);
        let ran = (commit.insn >> (16 * half)) as u16;
        // Pages keep the lower 12 bits of an address.
        let fetched = self.machine.fetched(commit.hart).iter().copied();
        fetched.filter(move |fetched| {
            (pc ^ fetched.addr) & 0xff8 == 0 && (fetched.data >> (8 * (pc & 6))) as u16 == ran
        })
    }

    /// The doublewords that this instruction came from, where the core runs what was
    /// there before a store. That is allowed until the next FENCE.I, and `Machine`
    /// has checked that the code was there since the last one.
    fn stale_code(&self, commit: &Commit) -> Vec<Fetched> {
        let bus = &self.machine.system.bus;
        let halves = if commit.insn & 3 == 3 { 2 } else { 1 };
        let came_from = |half: u64| {
            let at = commit.pc.wrapping_add(2 * half) & 6;
            let ran = (commit.insn >> (16 * half)) as u16;
            self.fetched_from(commit, half).find(|fetched| {
                let now = bus.fetch_half(fetched.addr + at);
                now.is_ok_and(|now| now != ran)
            })
        };
        (0..halves).filter_map(came_from).collect()
    }

    /// What the core got from the page tables for this instruction, as far as it can be
    /// seen from outside.
    fn translations(&self, commit: &Commit) -> Vec<Translation> {
        let mut all = Vec::new();
        let mut add = |vaddr: u64, access: Access, outcome: Outcome| {
            all.push(Translation {
                vaddr,
                access,
                outcome,
            });
        };
        let next_page = |vaddr: u64| page(vaddr).wrapping_add(PAGE_SIZE);

        // An `insn` of 0 can also be an illegal instruction that was fetched.
        let fetched = commit
            .trap
            .is_none_or(|trap| !trap.interrupt && !matches!(trap.cause, 1 | 12));
        if fetched {
            // The rest of an instruction may be on another page.
            let crosses =
                commit.insn & 3 == 3 && page(commit.pc.wrapping_add(2)) != page(commit.pc);
            for half in 0..=crosses as u64 {
                let pages = self
                    .fetched_from(commit, half)
                    .map(|f| page(f.addr))
                    .collect();
                add(
                    commit.pc.wrapping_add(2 * half),
                    Access::Fetch,
                    Outcome::Page(pages),
                );
            }
        }

        // The CBOs but CBO.ZERO report the faults of stores, and ask whether they could
        // write, but need only read permission.
        let is_cbo = commit.insn & 0x7fff == 0x200f;
        let store_access = if is_cbo && commit.insn & CBO_MASK != CBO_ZERO {
            Access::Load
        } else {
            Access::Store
        };
        let addr = self.machine.harts_out(commit.hart).retire_store_addr;
        // For SETTAG that is the address of the tags.
        let settag = is_settag(commit.insn);
        let made = self.machine.made(commit.hart);
        let mut tags = made.iter().filter(|m| m.response.tag);
        if let Some(first) = tags.next() {
            let page_of = |m: &Made| Outcome::Page(vec![page(m.request.addr)]);
            let svittu = self.cores[commit.hart].csrs.get(&SVITTU);
            // Of a cache block all tags are in one doubleword.
            let vaddr = svittu.map_or(0, |svittu| svittu.wrapping_add(addr >> 5));
            add(vaddr, Access::Load, page_of(first));
            if let Some(second) = tags.next() {
                add((vaddr | 7).wrapping_add(1), Access::Load, page_of(second));
            }
            // The access itself was translated before that.
            if commit.trap.is_some() {
                add(addr, Access::Load, Outcome::Mapped);
                add(addr, Access::Store, Outcome::Mapped);
            }
        }
        if let Some(trap) = commit.trap {
            let (access, outcome) = match trap.cause {
                _ if trap.interrupt => return Vec::new(),
                1 => (Access::Fetch, Outcome::AccessFault),
                5 => (Access::Load, Outcome::AccessFault),
                7 => (store_access, Outcome::AccessFault),
                12 => (Access::Fetch, Outcome::PageFault),
                13 => (Access::Load, Outcome::PageFault),
                15 => (store_access, Outcome::PageFault),
                _ => return all,
            };
            // It got further than the first page if that is not where it stopped.
            let start = match access {
                Access::Fetch => commit.pc,
                _ => addr,
            };
            if page(start) != page(trap.tval) {
                add(start, access, Outcome::Mapped);
            }
            // The table for all of the lower half of Sv39's addresses.
            const TABLE_SIZE: u64 = 1 << 33;
            let svittu = self.cores[commit.hart].csrs.get(&SVITTU);
            let of_tag = svittu.is_some_and(|&svittu| trap.tval.wrapping_sub(svittu) < TABLE_SIZE);
            let outcome = match outcome {
                Outcome::AccessFault if of_tag && access != Access::Fetch => Outcome::NoTags,
                outcome => outcome,
            };
            add(trap.tval, access, outcome);
            return all;
        }

        let mut made = made.iter().filter(|m| !m.response.tag).peekable();
        if let Some(&first) = made.peek() {
            let made: Vec<&Made> = made.collect();
            let last = made[made.len() - 1];
            let writes = |m: &Made| {
                (m.request.write || m.request.op == DMEM_AMO) && store_access == Access::Store
            };
            let access = if made.iter().any(|m| writes(m)) {
                Access::Store
            } else {
                Access::Load
            };
            let page_of = |m: &Made| Outcome::Page(vec![page(m.request.addr)]);
            add(addr, access, page_of(first));
            // Of two doublewords, the second begins the next page.
            let is_atomic = first.request.op != DMEM_PLAIN;
            if (!is_atomic || settag)
                && !is_cbo
                && made.len() > 1
                && page(addr | 7).wrapping_add(PAGE_SIZE) == (addr | 7) + 1
            {
                add(next_page(addr), access, page_of(last));
            }
        }
        all
    }

    /// An SFENCE.VMA that a core is about to retire: from here on it must not go by PTEs
    /// that it read before.
    fn sfence(&mut self, commit: &Commit) {
        let core = &mut self.cores[commit.hart];
        let Some(checker) = &mut core.checker else {
            return;
        };
        let walked = self.machine.walked(commit.hart);
        let (rs1, rs2) = (commit.insn >> 15 & 31, commit.insn >> 20 & 31);
        if rs1 == 0 && rs2 == 0 {
            walked.clear();
        } else if rs1 != 0 {
            // Only leaves, and with an ASID only those of that address space. What this
            // does not see fenced it goes on tolerating.
            let satp = core.csrs[&SATP];
            let same_space = checker.x(rs2 as usize) & 0xffff == satp >> 44 & 0xffff;
            let vaddr = checker.x(rs1 as usize);
            const GLOBAL: u64 = 1 << 5;
            for (pte, value) in checker.reference().leaf_ptes(vaddr, walked) {
                // It may have been a pointer too, which other addresses still go by.
                if (rs2 == 0 || (same_space && value & GLOBAL == 0))
                    && let Some(values) = walked.get_mut(&pte)
                {
                    values.retain(|&old| old != value);
                }
            }
        }
    }

    pub(super) fn check(&mut self, commit: &Commit) -> Result<(), String> {
        let hart = commit.hart;
        let stale = self.stale_code(commit);
        let several = self.cores.len() > 1;
        let translations = if several {
            self.translations(commit)
        } else {
            Vec::new()
        };
        // This comes after the search, since the FENCE.I may itself be old code.
        const FENCE_I: u32 = 0x100f;
        if commit.insn & 0x707f == FENCE_I && commit.trap.is_none() {
            self.machine.fence_i(hart);
        }
        let Some(checker) = &mut self.cores[hart].checker else {
            return Ok(());
        };

        if several {
            let walked = self.machine.walked(hart);
            checker.reference().translate_as_hart(&translations, walked);
        }
        // What the reference must find for this step only. Afterwards it gets what is in
        // memory now.
        let mut restore: Vec<u64> = Vec::new();
        // The reference has no fetch queue, so it gets the old code. That is wrong in one
        // rare case: an instruction that loads the very doubleword it is in.
        for old in &stale {
            checker.write_memory(old.addr, &old.data.to_le_bytes());
            restore.push(old.addr);
        }
        // Nor does it make an access in two parts, between which others can write. They
        // must not do that to an AMO, so that gets nothing but what is in memory.
        for made in self.machine.made(hart) {
            // SETTAG is two of them if its tags cross a doubleword.
            let is_load =
                !made.request.write && (made.request.op == DMEM_PLAIN || is_settag(commit.insn));
            if made.overwritten && is_load && !made.response.error {
                checker.write_memory(made.request.addr, &made.response.data.to_le_bytes());
                restore.push(made.request.addr);
            }
        }
        checker.check(commit).map_err(|d| d.to_string())?;

        const SFENCE_VMA: u32 = 0x1200_0073;
        const SINVAL_VMA: u32 = 0x1600_0073;
        let fences = matches!(commit.insn & 0xfe00_7fff, SFENCE_VMA | SINVAL_VMA);
        if several && fences && commit.trap.is_none() {
            self.sfence(commit);
        }

        let made: Vec<Made> = self.machine.made(hart).to_vec();
        let bus = &mut self.machine.system.bus;
        let checker = self.cores[hart].checker.as_mut().unwrap();
        for made in made.iter().filter(|m| m.is_store()) {
            let addr = made.request.addr;
            if made.overwritten {
                // The reference has only now made a store that others came after.
                restore.push(addr);
            } else if !restore.contains(&addr)
                && let Some(reference) = checker.reference().read_memory(addr)
            {
                let now = bus.read(addr, 8, Access::Load).map_err(|t| t.to_string())?;
                if now != reference {
                    return Err(format!(
                        "after a store to {addr:#x} it holds {now:#x}, but in the reference \
                         {reference:#x}: {commit}"
                    ));
                }
            }
        }
        for addr in restore {
            let now = bus.read(addr, 8, Access::Load);
            let now = now.map_err(|t| t.to_string())?;
            checker.write_memory(addr, &now.to_le_bytes());
        }
        Ok(())
    }

    /// Makes the stores of this cycle in the references of the other cores.
    pub(super) fn share_stores(&mut self) {
        for &(hart, store) in self.machine.stores() {
            for (other, core) in self.cores.iter_mut().enumerate() {
                if other != hart
                    && let Some(checker) = &mut core.checker
                {
                    let reference = checker.reference();
                    reference.write_from_other_hart(store.addr, store.bytes, store.data);
                }
            }
        }
    }
}
