use super::*;

impl Sim {
    /// As it was at the last `mark`.
    pub fn read_ram_before(&self, addr: u64, bytes: &mut [u8]) -> bool {
        match &self.ram_before {
            Some(bus) => bus.dma_read_bytes(addr, bytes).is_ok(),
            None => self.core.machine.read_marked(addr, bytes),
        }
    }

    /// The devices of the machine, to look at.
    pub fn bus(&self) -> &Bus {
        &self.core.machine.system.bus
    }

    /// Whether there is a device, which a read could change.
    pub fn is_device(&self, addr: u64) -> bool {
        self.core.machine.system.bus.is_mmio(addr)
    }

    /// Puts another in its place, which shows what has changed since this one's last `mark`.
    fn replace(&mut self, with: Self) {
        let old = std::mem::replace(self, with);
        self.before = old.before;
        self.contents_before = old.contents_before;
        self.ram_before = Some(old.core.machine.system.bus);
    }

    /// Types something at the machine's console. What was typed later, before going back, is
    /// forgotten.
    pub fn send(&mut self, text: &str) {
        self.typed.truncate(self.typed_given);
        self.typed.push((self.cycles(), text.into()));
        self.give_typed();
    }

    fn give_typed(&mut self) {
        while let Some((cycle, text)) = self.typed.get(self.typed_given)
            && *cycle <= self.core.cycles()
        {
            if let Some(uart) = self.core.machine.system.bus.uart_mut() {
                text.bytes().for_each(|byte| uart.push_rx(byte));
            }
            self.typed_given += 1;
        }
    }

    /// Keeps the present state, to go back to.
    pub(super) fn keep(&mut self) {
        if self.ended.is_none() && self.core.can_save() {
            let view = View {
                harts: self.harts.clone(),
                console: self.console.len(),
                typed: self.typed_given,
            };
            self.history.keep(&mut self.core, view);
        }
    }

    pub fn can_go_back(&self) -> bool {
        self.cycles() > self.first() || matches!(self.way, Way::From(Some(_), _))
    }

    /// The first cycle that it can go back to. That is where it began, if it can do so again.
    pub(super) fn first(&self) -> u64 {
        match self.way {
            Way::From(None, _) => self.history.first().map_or(self.cycles(), |first| first.0),
            _ => self.began,
        }
    }

    /// Goes back to a state from before the place to go to, or to the start. The goal that it
    /// returns leads from there to that place. If it is at the start already, that is before
    /// the skip there. Changes are changes from what there is now.
    pub fn go_back(&mut self, back: Back) -> Result<Goal, String> {
        self.mark();
        let first = self.first();
        if self.cycles() <= first {
            if let Way::From(earlier, _) = &mut self.way
                && let Some(earlier) = earlier.take()
            {
                self.replace(*earlier);
            }
            return Ok(Goal::ToCycle(self.cycles()));
        }
        let goal = match back {
            Back::Cycles(count) => {
                let target = self.cycles().saturating_sub(count);
                Goal::ToCycle(target.max(first))
            }
            Back::Instructions { hart, count } => {
                // If none finishes just now, the last one that did is the first on the way.
                let finishes = self.probe(hart).stage(Stage::Write).valid;
                let next = self.harts[hart].written + !finishes as u64;
                let nth = next.saturating_sub(count);
                let is_lost = |(_, view): (u64, &View)| view.harts[hart].written >= nth;
                let can_restart = !matches!(self.way, Way::From(None, _));
                if nth == 0 || (!can_restart && self.history.first().is_none_or(is_lost)) {
                    Goal::ToCycle(first)
                } else {
                    Goal::ToFinish { hart, nth }
                }
            }
        };
        let is_before = |cycle: u64, view: &View| match goal {
            Goal::ToFinish { hart, nth } => view.harts[hart].written < nth,
            Goal::ToCycle(target) => cycle <= target,
            _ => unreachable!("not a way back"),
        };
        if let Some(view) = self.history.go_back(&mut self.core, is_before) {
            self.harts.clone_from(&view.harts);
            self.console.truncate(view.console);
            self.typed_given = view.typed;
            self.ended = None;
            self.lines.go_back(self.core.cycles());
            let now = self.core.cycles() - self.began;
            self.records
                .iter_mut()
                .for_each(|record| record.go_back(now));
        } else {
            let program = self.program.clone();
            let mut start = match &mut self.way {
                Way::Start => Self::new(program, &self.config)?,
                Way::Steps(steps) => Self::after(Skip::again(program, &self.config, *steps)?)?,
                Way::From(earlier, steps) => {
                    let from = earlier.as_mut().expect("the history goes back this far");
                    let mut start = Self::after(Skip::onward_again(from, *steps)?)?;
                    start.keep_earlier(earlier.take().unwrap());
                    start
                }
            };
            start.typed = std::mem::take(&mut self.typed);
            self.replace(start);
        }
        Ok(goal)
    }

    /// Whether a goal on the way back has been reached.
    fn is_back_at(&self, goal: &Goal) -> bool {
        match *goal {
            Goal::ToCycle(cycle) => self.cycles() >= cycle,
            Goal::ToFinish { hart, nth } => self.harts[hart].written >= nth,
            _ => false,
        }
    }

    /// One clock cycle.
    pub(super) fn cycle(&mut self) {
        self.give_typed();
        for hart in &mut self.harts {
            hart.csrs.extend(hart.next_csrs.drain(..));
        }
        if let Err(message) = self.core.cycle() {
            self.ended = Some(Ended::Error(message));
        }
        let cycle = self.core.cycles();
        self.lines.observe(cycle, self.core.machine.model.lines());
        for (i, hart) in self.harts.iter_mut().enumerate() {
            if let Some(reg) = hart.next_writer.take() {
                hart.writers[reg] = cycle - 1;
            }
            let probe = self.core.machine.model.probe(i);
            if let Err(message) = hart.timeline.observe(cycle, probe) {
                self.ended = Some(Ended::Error(message));
            }
            if let Some(found) = hart.next_trap.take()
                && let Some(traced) = hart.timeline.at(Stage::Write)
            {
                if hart.traps.len() == TRAPS {
                    hart.traps.pop_front();
                }
                let bus = &self.core.machine.system.bus;
                let trap = Trap::new(cycle, found, traced, &self.program, bus);
                hart.traps.push_back(Rc::new(trap));
            }
            let write = probe.stage(Stage::Write);
            let finishes = write.valid && !write.trap && !ROM.contains(&write.pc);
            hart.costs.finished += finishes as u64;
            hart.written += write.valid as u64;
            hart.costs.add(probe.stage(Stage::Commit).reason());
            if self.began > 0 {
                self.records[i].observe(cycle - self.began, &hart.costs);
            }
        }
        let mut stored = false;
        while let Some(commit) = self.core.take_retired() {
            // What the program says to a device is not among its stores to memory.
            stored |= !commit.stores.is_empty() || !commit.io.is_empty();
            let probe = self.core.machine.model.probe(commit.hart);
            let hart = &mut self.harts[commit.hart];
            if let Some(kernel) = &self.program.kernel {
                hart.events
                    .observe(kernel, &self.core.machine.system.bus, cycle, &commit, probe);
            }
            for &(reg, value) in &commit.x_writes {
                hart.next_writer = Some(reg as usize);
                if probe.x[reg as usize] != value {
                    hart.changed_x[reg as usize] = cycle + 1;
                }
            }
            for &(reg, value) in &commit.f_writes {
                hart.next_writer = Some(32 + reg as usize);
                if probe.f[reg as usize] != value {
                    hart.changed_f[reg as usize] = cycle + 1;
                }
            }
            hart.next_csrs.extend(&commit.csr_writes);
            if commit.trap.is_some() {
                let registers = Registers {
                    x: probe.x,
                    f: probe.f,
                    csrs: hart.csrs.clone(),
                    privilege: commit.privilege,
                };
                hart.next_trap = Some(Found { commit, registers });
            }
        }
        if stored {
            self.look_outside();
        }
        // There is nothing to go back to before the first instruction.
        if self.began > 0 && self.history.is_due(&self.core) {
            self.keep();
        }
    }

    /// Sees what a store has done to the console, `tohost` and the power control.
    pub(super) fn look_outside(&mut self) {
        let bus = &mut self.core.machine.system.bus;
        if let Some(ended) = look_outside(bus, self.program.tohost, &mut self.console) {
            self.ended.get_or_insert(ended);
        }
    }

    /// Runs towards a goal for a limited time. Returns what is left of it, or None when it
    /// has been reached or the program has ended.
    pub fn run(&mut self, goal: Goal, budget: Duration) -> Option<Goal> {
        self.run_until(goal, budget, |_| false)
    }

    pub(crate) fn run_until(
        &mut self,
        goal: Goal,
        budget: Duration,
        stop: impl FnMut(&Self) -> bool,
    ) -> Option<Goal> {
        let left = self.run_checking(goal, budget, stop);
        self.look_inside();
        left
    }

    pub(super) fn run_cycles(&mut self, goal: Goal, budget: Duration) -> Option<Goal> {
        self.run_checking(goal, budget, |_| false)
    }

    fn run_checking(
        &mut self,
        mut goal: Goal,
        budget: Duration,
        mut stop: impl FnMut(&Self) -> bool,
    ) -> Option<Goal> {
        // Asking for the time costs about as much as a few cycles.
        const BETWEEN_LOOKS: u64 = 64;
        let start = Instant::now();
        for n in 1.. {
            let nothing = matches!(goal, Goal::Cycles(0) | Goal::Instructions { count: 0, .. });
            if self.ended.is_some() || nothing || self.is_back_at(&goal) {
                return None;
            }
            // An instruction that waits in commit has been reached already.
            let stays = |sim: &Self, hart: usize| {
                let commit = sim.probe(hart).stage(Stage::Commit);
                commit.valid && !commit.moves
            };
            let stayed = matches!(goal, Goal::Address { hart, .. } if stays(self, hart));
            self.cycle();
            if stop(self) {
                return None;
            }
            match &mut goal {
                Goal::Forever | Goal::ToCycle(_) | Goal::ToFinish { .. } => {}
                Goal::Address { hart, addr } => {
                    let commit = self.probe(*hart).stage(Stage::Commit);
                    if commit.valid && !commit.dropped && commit.pc == *addr && !stayed {
                        return None;
                    }
                }
                Goal::Trap { hart, kinds } => {
                    let trap = self.probe(*hart).trap();
                    if trap.is_some_and(|(interrupt, cause, _)| kinds.have(interrupt, cause)) {
                        return None;
                    }
                }
                Goal::Line(line) => {
                    if self.lines.changed_in(*line, self.cycles()) {
                        return None;
                    }
                }
                Goal::Cycles(left) => *left -= 1,
                Goal::Instructions { hart, count, since } => {
                    *since += 1;
                    if self.probe(*hart).stage(Stage::Write).valid {
                        *since = 0;
                        *count -= 1;
                    }
                    if *count == 0 || *since > STEP_LIMIT {
                        return None;
                    }
                }
            }
            if n % BETWEEN_LOOKS == 0 && start.elapsed() > budget {
                break;
            }
        }
        (goal != Goal::Cycles(0) && !self.is_back_at(&goal)).then_some(goal)
    }
}
