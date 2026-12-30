use super::*;

/// Device accesses the reference has yet to make this step, and the first way
/// it departed from them.
#[derive(Default)]
struct Replay {
    pending: VecDeque<DeviceAccess>,
    error: Option<String>,
}

impl Replay {
    fn next(&mut self, paddr: u64, len: u64, store: Option<u64>) -> Result<u64, BusError> {
        // With nothing left to replay, the hart's own access must have faulted.
        // If it did not, the comparison after the step says so.
        let expected = self.pending.pop_front().ok_or(BusError)?;
        let actual = DeviceAccess::new(paddr, len, store.unwrap_or(expected.data), store.is_some());
        if actual != expected {
            self.error
                .get_or_insert_with(|| format!("device: hart {expected}, reference {actual}"));
            return Err(BusError);
        }
        Ok(expected.data)
    }
}

/// Stands where a device would be, answering with what the hart's device said.
struct ReplayDevice {
    base: u64,
    replay: Rc<RefCell<Replay>>,
}

impl Device for ReplayDevice {
    fn read(&mut self, offset: u64, len: u64) -> Result<u64, BusError> {
        let paddr = self.base + offset;
        self.replay.borrow_mut().next(paddr, len, None)
    }

    fn write(&mut self, offset: u64, len: u64, value: u64) -> Result<(), BusError> {
        let paddr = self.base + offset;
        let mut replay = self.replay.borrow_mut();
        replay.next(paddr, len, Some(value)).map(|_| ())
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

/// This simulator as the reference, for checking an RTL core.
pub struct HartReference {
    hart: SingleHart,
    recorder: Recorder,
    replay: Rc<RefCell<Replay>>,
    csr_writes: Vec<u16>,
    stores: Vec<Store>,
}

impl HartReference {
    /// Copies the state and RAM of `hart`, with its devices replaced by replays
    /// of what the commits say. For an RTL core, load the program into a `Hart`
    /// whose bus has the core's memory map and pass that.
    pub fn new(hart: &SingleHart) -> Self {
        let mut copy = SingleHart::new();
        for (base, size) in hart.bus.ram_ranges() {
            copy.bus.add_ram(base, size);
        }
        for_each_used_page(hart, |paddr, data| {
            let _ = copy.bus.dma_write_bytes(paddr, data);
        });
        let replay = Rc::new(RefCell::new(Replay::default()));
        for (base, size) in hart.bus.device_ranges() {
            let device = ReplayDevice {
                base,
                replay: replay.clone(),
            };
            copy.bus.attach(base, size, Box::new(device));
        }
        copy.pc = hart.pc;
        copy.regs = hart.regs.clone();
        copy.fregs = hart.fregs.clone();
        copy.csrs = hart.csrs.clone();
        copy.tag_random = hart.tag_random;
        copy.reservation = hart.reservation;
        Self {
            recorder: Recorder::new(&copy),
            hart: copy,
            replay,
            csr_writes: Vec::new(),
            stores: Vec::new(),
        }
    }
}

impl HartReference {
    /// The page or fault that the page tables give, if that is what the hart got.
    fn gives(&mut self, made: &Translation) -> Option<Result<(u64, u16), Trap>> {
        const ACCESS_FAULTS: [Exception; 3] = [
            Exception::InstrAccess,
            Exception::LoadAccess,
            Exception::StoreAccess,
        ];
        const PAGE_FAULTS: [Exception; 3] = [
            Exception::InstrPage,
            Exception::LoadPage,
            Exception::StorePage,
        ];
        let one_of =
            |trap: &Trap, faults: [Exception; 3]| faults.iter().any(|&f| trap.code == f as u64);
        let result = self.hart.translate_flags(made.vaddr, made.access);
        let exists = result.is_ok_and(|(paddr, _)| self.hart.bus.contains(paddr, 1));
        let result = result.map(|(paddr, flags)| (paddr & !(PAGE_SIZE - 1), flags));
        let agrees = match (&made.outcome, &result) {
            (Outcome::Page(pages), Ok((page, _))) => pages.contains(page),
            (Outcome::Mapped, Ok(_)) => true,
            (Outcome::AccessFault, Ok(_)) => !exists,
            (Outcome::NoTags, Ok((page, flags))) => {
                flags & LEAF_IO != 0 || !self.hart.bus.is_ram_range(*page, 1)
            }
            (Outcome::AccessFault | Outcome::NoTags, Err(trap)) => one_of(trap, ACCESS_FAULTS),
            (Outcome::PageFault, Err(trap)) => one_of(trap, PAGE_FAULTS),
            _ => false,
        };
        agrees.then_some(result)
    }

    /// The walks for an address, each a list of PTEs and their values, that a hart could
    /// make if every PTE has either its present value or one in `walked`. The first is
    /// the one that memory gives now.
    fn paths(&mut self, vaddr: u64, walked: &HashMap<u64, Vec<u64>>) -> Vec<Vec<(u64, u64)>> {
        const PPN: u64 = (1 << 44) - 1;
        let satp = self.hart.csrs.regs[SATP as usize];
        let mut done = Vec::new();
        let mut open = vec![(Vec::new(), (satp & PPN) << 12)];
        for level in (0..3).rev() {
            for (path, table) in std::mem::take(&mut open) {
                let pte = table + (vaddr >> (12 + 9 * level) & 0x1ff) * 8;
                let Some(now) = self.read_memory(pte) else {
                    done.push(path);
                    continue;
                };
                let old = walked.get(&pte).into_iter().flatten().copied();
                let mut values = vec![now];
                values.extend(old.filter(|&value| value != now));
                for value in values {
                    let mut path: Vec<(u64, u64)> = path.clone();
                    path.push((pte, value));
                    // Valid, and neither readable, writable nor executable.
                    if value & 0xf == 1 && level > 0 {
                        open.push((path, (value >> 10 & PPN) << 12));
                    } else {
                        done.push(path);
                    }
                }
            }
        }
        done
    }
}

/// An SC that failed without trapping. It may do so for reasons only the hart
/// knows, so the reference's must fail too.
pub(crate) fn is_failed_sc(commit: &Commit) -> bool {
    const OPCODE_AMO: u32 = 0x2f;
    const FUNCT5_SC: u32 = 0b00011;
    commit.insn & 0x7f == OPCODE_AMO
        && commit.insn >> 27 == FUNCT5_SC
        && commit.trap.is_none()
        && commit.stores.is_empty()
}

impl Reference for HartReference {
    fn step(&mut self, commit: &Commit) -> Result<(), String> {
        {
            let mut replay = self.replay.borrow_mut();
            replay.pending.clear();
            replay.pending.extend(&commit.io);
            replay.error = None;
        }
        self.hart.bus.drive_irqs(BusIrqState {
            mip: commit.irq & HW_MIP_MASK,
            mtime: Some(commit.time),
        });
        let mip = &mut self.hart.csrs.regs[MIP as usize];
        *mip = (*mip & !MIP_LCOFIP) | (commit.irq & MIP_LCOFIP);
        self.hart.csrs.stimecmp_line = commit.stimecmp_line;
        if is_failed_sc(commit) {
            self.hart.reservation = None;
        }

        let pbmte = |hart: &SingleHart| hart.csrs.regs[MENVCFG as usize] & MENVCFG_PBMTE;
        let old_pbmte = pbmte(&self.hart);
        let own = self.recorder.step_without_waiting(&mut self.hart);
        // Software must fence after this. The RTL core does not need it to.
        if pbmte(&self.hart) != old_pbmte {
            self.hart.tlb.flush_all();
        }
        self.hart.pinned.clear();
        self.csr_writes.clear();
        self.csr_writes.extend(own.csr_writes.iter().map(|w| w.0));
        self.stores.clone_from(&own.stores);

        let replay = self.replay.borrow();
        match (&replay.error, replay.pending.front()) {
            (Some(error), _) => Err(error.clone()),
            (None, Some(access)) => Err(format!("device: only the hart made a {access}")),
            (None, None) => Ok(()),
        }
    }

    fn read_state(&self, state: &mut ArchState) {
        *state = ArchState::of(&self.hart);
    }

    fn write_state(&mut self, state: &ArchState) {
        self.hart.pc = state.pc;
        self.hart.csrs.privilege =
            Privilege::from_bits(state.privilege as u64).unwrap_or(Privilege::Machine);
        for i in 0..NUM_REGS {
            self.hart.regs.set(i, state.x[i]);
            self.hart.fregs.set(i, state.f[i]);
        }
    }

    fn csr(&self, addr: u16) -> Option<u64> {
        self.hart.csrs.peek(addr)?;
        Some(reported_value(&self.hart.csrs, addr))
    }

    fn set_csr(&mut self, addr: u16, value: u64) {
        self.hart.csrs.regs[addr as usize] = value;
    }

    fn csr_writes(&self) -> Vec<u16> {
        self.csr_writes.clone()
    }

    fn stores(&self) -> Vec<Store> {
        self.stores.clone()
    }

    fn write_memory(&mut self, paddr: u64, data: &[u8]) {
        for (i, &byte) in data.iter().enumerate() {
            let _ = self
                .hart
                .bus
                .write(paddr + i as u64, 1, byte as u64, Access::Store);
        }
    }

    fn read_memory(&mut self, paddr: u64) -> Option<u64> {
        if !self.hart.bus.is_ram_range(paddr, 8) {
            return None;
        }
        self.hart.bus.read(paddr, 8, Access::Load).ok()
    }

    fn write_from_other_hart(&mut self, paddr: u64, bytes: u8, data: u64) {
        const LINE: u64 = 64;
        for i in (0..8).filter(|i| bytes >> i & 1 != 0) {
            self.write_memory(paddr + i, &[(data >> (8 * i)) as u8]);
        }
        self.hart.invalidate_reservation(paddr, LINE);
    }

    fn translate_as_hart(&mut self, made: &[Translation], walked: &HashMap<u64, Vec<u64>>) {
        // Twice, since the walk for one can replace the TLB entry that another used.
        if (0..2).all(|_| made.iter().all(|made| self.gives(made).is_some())) {
            return;
        }
        // The TLB may be what is out of date.
        self.hart.tlb.flush_all();
        let mut pinned = Vec::new();
        for translation in made {
            for path in self.paths(translation.vaddr, walked) {
                let mut old = Vec::new();
                for (pte, value) in path {
                    old.extend(self.read_memory(pte).map(|now| (pte, now)));
                    self.write_memory(pte, &value.to_le_bytes());
                }
                let result = self.gives(translation);
                for (pte, value) in old.into_iter().rev() {
                    self.write_memory(pte, &value.to_le_bytes());
                }
                self.hart.tlb.flush_all();
                if let Some(result) = result {
                    pinned.push(Pinned {
                        vaddr: translation.vaddr,
                        access: translation.access,
                        result,
                    });
                    break;
                }
            }
        }
        self.hart.pinned = pinned;
    }

    fn leaf_ptes(&mut self, vaddr: u64, walked: &HashMap<u64, Vec<u64>>) -> Vec<(u64, u64)> {
        let paths = self.paths(vaddr, walked);
        paths
            .iter()
            .filter_map(|path| path.last().copied())
            .collect()
    }

    fn tolerated(&self, addr: u16, _hart: u64, _reference: u64) -> u64 {
        // Counters that count cycles overflow when the hart's do.
        match addr {
            MHPMEVENT3..=MHPMEVENT31 => MHPMEVENT_OF,
            SCOUNTOVF => u64::MAX,
            MIP => IRQ_LINES,
            _ => 0,
        }
    }
}
