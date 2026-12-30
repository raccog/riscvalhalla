use super::*;

#[derive(Default)]
pub(super) enum Execution {
    #[default]
    Idle,
    Running(Goal),
    Stepping(Step),
    Skipping(Box<Skip>),
    Searching(Box<Search>),
}

impl Execution {
    pub(super) fn goal(&self) -> Option<Goal> {
        match self {
            Self::Running(goal) => Some(*goal),
            Self::Stepping(_) => Some(Goal::Forever),
            _ => None,
        }
    }
}

impl App {
    pub fn skip(&self) -> Option<&Skip> {
        match &self.execution {
            Execution::Skipping(skip) => Some(skip),
            _ => None,
        }
    }
    pub fn take_skip(&mut self) -> Option<Skip> {
        if self.skip().is_none() {
            return None;
        }
        let Execution::Skipping(skip) = std::mem::take(&mut self.execution) else {
            unreachable!()
        };
        Some(*skip)
    }
    pub fn is_running(&self) -> bool {
        self.execution.goal().is_some() || self.searching()
    }

    pub(super) fn searching(&self) -> bool {
        matches!(self.execution, Execution::Searching(_))
            || self.trace.as_ref().is_some_and(|p| !p.trace.ready())
    }

    pub(super) fn has_ended(&self) -> bool {
        self.sim.as_ref().is_some_and(|sim| sim.ended.is_some())
    }

    pub(super) fn start_step(&mut self, command: Command) {
        if self.execution.goal().is_some()
            || self.skip().is_some()
            || self.searching()
            || self.has_ended()
        {
            return;
        }
        let Some(sim) = &self.sim else { return };
        match Step::new(sim, self.hart, command) {
            Ok(step) => {
                self.start_execution(Execution::Stepping(step));
            }
            Err(message) => self.error = Some(message),
        }
    }

    pub(super) fn start(&mut self, goal: Goal) {
        self.start_execution(Execution::Running(goal));
    }
    fn start_execution(&mut self, execution: Execution) {
        if let Some(sim) = &mut self.sim
            && sim.ended.is_none()
            && !matches!(self.execution, Execution::Skipping(_))
        {
            self.error = None;
            self.code.breaks.resume();
            self.report = None;
            self.trace = None;
            sim.mark();
            self.execution = execution;
            self.owed = 0.0;
        }
    }

    pub(super) fn start_back(&mut self, back: Back) {
        if let Some(sim) = &mut self.sim
            && sim.can_go_back()
            && !matches!(self.execution, Execution::Skipping(_))
        {
            self.error = None;
            self.code.breaks.resume();
            self.report = None;
            self.trace = None;
            match sim.go_back(back) {
                Ok(goal) => self.execution = Execution::Running(goal),
                Err(message) => self.error = Some(message),
            }
        }
    }

    pub(super) fn run_to_target(&mut self) {
        let Some(sim) = &self.sim else { return };
        match sim.program.symbols.find(&self.target) {
            Ok(addr) => {
                self.target_error = None;
                self.start(Goal::Address {
                    hart: self.hart,
                    addr,
                });
            }
            Err(message) => self.target_error = Some(message),
        }
    }

    pub(super) fn run_to_trap(&mut self) {
        if self.traps.can_run() {
            self.start(Goal::Trap {
                hart: self.hart,
                kinds: self.traps.kinds,
            });
        }
    }

    /// Takes the simulator on to the target.
    pub(super) fn skip_to_target(&mut self) {
        let Some(sim) = &mut self.sim else { return };
        self.error = None;
        self.code.breaks.resume();
        self.report = None;
        self.trace = None;
        match Skip::onward(sim, &Place::Code(self.target.clone())) {
            Ok(skip) => self.execution = Execution::Skipping(Box::new(skip)),
            Err(message) => self.target_error = Some(message),
        }
    }

    /// Starts the program again, and takes the simulator to the target.
    pub(super) fn skip_from_start(&mut self) {
        let place = Place::Code(self.target.clone());
        let Some(sim) = &self.sim else { return };
        match (sim.program.symbols.find(&self.target), self.source.clone()) {
            (Ok(_), Some(source)) => self.open(source, Some(place)),
            (Err(message), _) => self.target_error = Some(message),
            _ => {}
        }
    }

    pub(super) fn restart(&mut self) {
        if let Some(source) = self.source.clone() {
            self.open(source, self.place.clone());
        }
    }

    /// Simulates for a part of the time until the next frame.
    pub(super) fn advance(&mut self, elapsed: f32) {
        let (Some(goal), Some(sim)) = (self.execution.goal(), &mut self.sim) else {
            return;
        };
        let mut hit = None;
        let mut step = match std::mem::take(&mut self.execution) {
            Execution::Stepping(step) => Some(step),
            _ => None,
        };
        let speed = if step.is_some() { None } else { self.speed };
        let mut stop = |sim: &Sim| {
            hit = self.code.breaks.hit(sim);
            hit.is_some() || step.as_mut().is_some_and(|step| step.stop(sim))
        };
        let next = match (goal, speed) {
            (Goal::Forever, Some(speed)) => {
                self.owed += elapsed.min(0.5) * speed as f32;
                let cycles = self.owed as u64;
                if cycles > 0 {
                    self.owed -= cycles as f32;
                    // As if each were a step of its own.
                    sim.mark();
                    sim.run_until(Goal::Cycles(cycles), FRAME, &mut stop);
                }
                sim.ended.is_none().then_some(goal)
            }
            (Goal::Forever | Goal::Address { .. } | Goal::Trap { .. } | Goal::Line(_), _) => {
                sim.run_until(goal, FRAME, &mut stop)
            }
            _ if goal.is_back() => sim.run(goal, FRAME_BACK),
            _ => sim.run(goal, FRAME),
        };
        if let Some(next) = next {
            self.execution = match step {
                Some(step) => Execution::Stepping(step),
                None => Execution::Running(next),
            };
        } else if let Some(step) = step {
            hit.get_or_insert(step.hart);
            if step.timed_out {
                self.error = Some("Source step paused after one million cycles.".into());
            }
        }
        if let Some(hart) = hit {
            self.execution = Execution::Idle;
            self.hart = hart;
            self.view = View::Source;
            self.code.center(hart);
            return;
        }
        let has_trapped = matches!(goal, Goal::Trap { .. }) && sim.ended.is_none();
        if self.execution.goal().is_none() && has_trapped {
            self.traps.show_last();
            self.view = View::Traps;
        }
    }
}
