use super::*;

impl Checker {
    /// `state` and `csrs` are what the hart starts with, and the reference must
    /// start with the same.
    pub fn new(
        state: ArchState,
        csrs: impl IntoIterator<Item = (u16, u64)>,
        reference: Box<dyn Reference>,
    ) -> Self {
        Self {
            reference,
            expected: state.clone(),
            hart: state,
            csrs: csrs.into_iter().collect(),
            history: VecDeque::with_capacity(HISTORY),
            steps: 0,
            resyncs: 0,
            check_csrs: true,
        }
    }

    /// For a core that does not report `Commit::csr_writes` yet. Trap causes,
    /// and every CSR value the program reads, are still compared.
    pub fn ignore_csr_writes(&mut self) {
        self.check_csrs = false;
    }

    /// Commits compared so far.
    pub fn steps(&self) -> u64 {
        self.steps
    }

    /// Steps after which the reference took the hart's state
    /// (`Reference::may_differ`).
    pub fn resyncs(&self) -> u64 {
        self.resyncs
    }

    /// Tells the reference about a write to RAM made outside the hart.
    pub fn write_memory(&mut self, paddr: u64, data: &[u8]) {
        self.reference.write_memory(paddr, data);
    }

    /// The model itself, for what a machine of several harts has to tell it.
    pub fn reference(&mut self) -> &mut dyn Reference {
        self.reference.as_mut()
    }

    /// A register of the hart, after the commits so far.
    pub fn x(&self, reg: usize) -> u64 {
        self.hart.x[reg]
    }

    pub fn check(&mut self, commit: &Commit) -> Result<(), Box<Divergence>> {
        let mut diff = String::new();
        if (commit.pc, commit.privilege) != (self.hart.pc, self.hart.privilege) {
            let _ = writeln!(
                diff,
                "  the step began at {:#x} in {}, but the one before it ended at {:#x} in {}",
                commit.pc,
                mode_name(commit.privilege),
                self.hart.pc,
                mode_name(self.hart.privilege),
            );
            return Err(self.diverged(commit, &diff));
        }

        self.hart.apply(commit);
        if self.check_csrs {
            self.csrs.extend(commit.csr_writes.iter().copied());
        }

        let io = self.reference.step(commit);
        self.take_hart_only_values(commit);
        self.reference.read_state(&mut self.expected);

        if let Err(error) = io {
            let _ = writeln!(diff, "  {error}");
        }
        self.compare_state(&mut diff);
        self.compare_trap(commit, &mut diff);
        self.compare_stores(commit, &mut diff);
        if self.check_csrs {
            let mut touched = self.reference.csr_writes();
            touched.extend(commit.csr_writes.iter().map(|w| w.0));
            // Counting is not reported as a write.
            touched.push(MINSTRET);
            if self.steps.is_multiple_of(FULL_CSR_CHECK_INTERVAL) {
                touched.extend(self.csrs.keys());
            }
            touched.sort_unstable();
            touched.dedup();
            self.compare_csrs(&touched, &mut diff);
        }

        if !diff.is_empty() {
            if !self.reference.may_differ(commit) {
                return Err(self.diverged(commit, &diff));
            }
            self.resync();
        }
        for write in &commit.dma {
            self.reference.write_memory(write.paddr, &write.data);
        }

        self.steps += 1;
        if self.history.len() == HISTORY {
            self.history.pop_front();
        }
        self.history.push_back(Past {
            pc: commit.pc,
            insn: commit.insn,
            privilege: commit.privilege,
            trap: commit.trap,
        });
        Ok(())
    }

    /// A read of a counter that only the hart can know, or of a CSR in which a
    /// difference is tolerated, gives the reference's `rd` the hart's value.
    fn take_hart_only_values(&mut self, commit: &Commit) {
        let Some(addr) = commit.csr_operand() else {
            return;
        };
        let rd = commit.rd();
        if commit.trap.is_some() || rd == 0 {
            return;
        }
        self.reference.read_state(&mut self.expected);
        let (hart, reference) = (self.hart.x[rd], self.expected.x[rd]);
        if hart == reference {
            return;
        }
        let known = (is_free_running(addr) && addr != TIME)
            || (hart ^ reference) & !self.reference.tolerated(addr, hart, reference) == 0;
        if known {
            self.expected.x[rd] = hart;
            self.reference.write_state(&self.expected);
        }
    }

    fn compare_state(&self, diff: &mut String) {
        let (hart, reference) = (&self.hart, &self.expected);
        if hart == reference {
            return;
        }
        if hart.pc != reference.pc {
            let _ = writeln!(
                diff,
                "  next pc: hart {:#x}, reference {:#x}",
                hart.pc, reference.pc
            );
        }
        if hart.privilege != reference.privilege {
            let _ = writeln!(
                diff,
                "  mode: hart {}, reference {}",
                mode_name(hart.privilege),
                mode_name(reference.privilege)
            );
        }
        for i in 0..NUM_REGS {
            if hart.x[i] != reference.x[i] {
                differ(diff, &format!("x{i}"), hart.x[i], reference.x[i]);
            }
        }
        for i in 0..NUM_REGS {
            if hart.f[i] != reference.f[i] {
                differ(diff, &format!("f{i}"), hart.f[i], reference.f[i]);
            }
        }
    }

    /// A trap's cause and value, for a hart whose CSR writes are not reported.
    /// The program counter and mode already show whether the reference trapped.
    fn compare_trap(&self, commit: &Commit, diff: &mut String) {
        let Some(trap) = commit.trap else {
            return;
        };
        let (cause_csr, tval_csr) = match commit.next_privilege {
            p if p == Privilege::Machine as u8 => (MCAUSE, MTVAL),
            _ => (SCAUSE, STVAL),
        };
        let cause = trap.cause | (trap.interrupt as u64) << 63;
        for (addr, hart) in [(cause_csr, cause), (tval_csr, trap.tval)] {
            if let Some(reference) = self.reference.csr(addr)
                && hart != reference
            {
                differ(
                    diff,
                    &format!("{} of the trap", csr_name(addr)),
                    hart,
                    reference,
                );
            }
        }
    }

    /// Compares bytes rather than accesses, since harts split misaligned ones
    /// differently.
    fn compare_stores(&self, commit: &Commit, diff: &mut String) {
        let reference = self.reference.stores();
        if commit.stores == reference {
            return;
        }
        let hart = store_bytes(&commit.stores);
        let reference = store_bytes(&reference);
        if hart == reference {
            return;
        }
        let _ = writeln!(
            diff,
            "  stores: hart {}, reference {}",
            describe_bytes(&hart),
            describe_bytes(&reference)
        );
    }

    fn compare_csrs(&mut self, addrs: &[u16], diff: &mut String) {
        for &addr in addrs {
            // A CSR that only the reference has cannot be reached by a program:
            // the access would trap on one side.
            let (Some(&hart), Some(reference)) = (self.csrs.get(&addr), self.reference.csr(addr))
            else {
                continue;
            };
            let mut differing = hart ^ reference;
            if addr == MIP {
                differing &= self.comparable_mip_bits();
            }
            if differing == 0 {
                continue;
            }
            let tolerated = self.reference.tolerated(addr, hart, reference);
            if differing & !tolerated == 0 {
                self.reference
                    .set_csr(addr, (reference & !tolerated) | (hart & tolerated));
                continue;
            }
            differ(diff, &csr_name(addr), hart, reference);
        }
    }

    /// The bits of `mip` that are stored rather than driven from outside.
    fn comparable_mip_bits(&self) -> u64 {
        let stce = self
            .csrs
            .get(&MENVCFG)
            .is_some_and(|v| v & MENVCFG_STCE != 0);
        MIP_SSIP | if stce { 0 } else { MIP_STIP }
    }

    fn resync(&mut self) {
        self.reference.write_state(&self.hart);
        // Which values the others can take depends on these two.
        let first = [MISA, MSTATUS].into_iter();
        for addr in first.chain(self.csrs.keys().copied()) {
            if addr != MIP
                && let Some(&value) = self.csrs.get(&addr)
                && self.reference.csr(addr).is_some_and(|v| v != value)
            {
                self.reference.set_csr(addr, value);
            }
        }
        self.resyncs += 1;
    }

    fn disassemble(&self, insn: u32) -> String {
        self.reference
            .disassemble(insn)
            .map_or(String::new(), |text| format!("  {text}"))
    }

    fn diverged(&self, commit: &Commit, diff: &str) -> Box<Divergence> {
        let mut report = format!(
            "lockstep: mismatch at step {}, pc {:#x}{}\n{diff}  hart: {commit}\n",
            commit.order,
            commit.pc,
            self.disassemble(commit.insn),
        );
        if commit.irq != 0 {
            let _ = writeln!(report, "  interrupt lines: {:#x}", commit.irq);
        }
        for access in &commit.io {
            let _ = writeln!(report, "  device: {access}");
        }
        if !self.history.is_empty() {
            report.push_str("the steps before it, which agreed:\n");
        }
        for past in &self.history {
            let _ = write!(
                report,
                "  {:<2} {:#018x} ({:08x}){}",
                mode_name(past.privilege),
                past.pc,
                past.insn,
                self.disassemble(past.insn)
            );
            if let Some(trap) = past.trap {
                let kind = if trap.interrupt {
                    "interrupt"
                } else {
                    "exception"
                };
                let _ = write!(report, "  -> {kind} {}", trap.cause);
            }
            report.push('\n');
        }
        Box::new(Divergence {
            order: commit.order,
            pc: commit.pc,
            report,
        })
    }
}

fn mode_name(privilege: u8) -> &'static str {
    match privilege {
        0 => "U",
        1 => "S",
        3 => "M",
        _ => "?",
    }
}

fn differ(diff: &mut String, what: &str, hart: u64, reference: u64) {
    let _ = writeln!(
        diff,
        "  {what}: hart {hart:#018x}, reference {reference:#018x}"
    );
}

fn store_bytes(stores: &[Store]) -> BTreeMap<u64, u8> {
    let mut bytes = BTreeMap::new();
    for store in stores {
        for i in 0..store.len {
            bytes.insert(store.vaddr.wrapping_add(i), (store.data >> (8 * i)) as u8);
        }
    }
    bytes
}

fn describe_bytes(bytes: &BTreeMap<u64, u8>) -> String {
    let Some((first, _)) = bytes.first_key_value() else {
        return "none".to_string();
    };
    let hex: String = bytes.values().map(|b| format!("{b:02x}")).collect();
    format!("[{hex}] from {first:#x}")
}
