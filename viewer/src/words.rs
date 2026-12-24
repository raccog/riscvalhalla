//! Says in words what a stage is doing.

use riscvalhalla::regs::REG_NAMES;
use riscvalhalla::rtl::probe::{OperandProbe, Probe, Reason, Stage, StageProbe};

use crate::disasm::FLOAT_NAMES;

/// What becomes of a stage's instruction at the end of the cycle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Moves,
    Waits,
    Empty,
    Dropped,
    Traps,
}

impl Status {
    pub fn of(stage: Stage, probe: &StageProbe) -> Self {
        let found_now = matches!(stage, Stage::Commit | Stage::Write);
        match probe {
            _ if !probe.valid => Self::Empty,
            _ if probe.dropped => Self::Dropped,
            _ if probe.trap && found_now => Self::Traps,
            _ if probe.moves => Self::Moves,
            _ => Self::Waits,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Moves => "moves on",
            Self::Waits => "waits",
            Self::Empty => "empty",
            Self::Dropped => "dropped",
            Self::Traps => "traps",
        }
    }
}

pub fn operand_name(index: usize, operand: &OperandProbe) -> &'static str {
    let names = if index < 2 { &REG_NAMES } else { &FLOAT_NAMES };
    names[operand.number as usize]
}

/// What was lost to a reason, as in "3 cycles of waiting for ...".
pub fn reason(reason: Reason) -> &'static str {
    match reason {
        Reason::Retired => "nothing",
        Reason::BranchWrong => "a branch that was predicted wrong",
        Reason::BranchUnknown => "a taken branch that the predictor did not know",
        Reason::JumpUnknown => "a jump that the predictor did not know",
        Reason::ReturnWrong => "a return that was predicted wrong",
        Reason::IndirectWrong => "an indirect jump that was predicted wrong",
        Reason::Misplaced => "a prediction for something that is no branch",
        Reason::Fetch => "the next instructions to be fetched",
        Reason::InstructionMiss => "the instruction cache",
        Reason::InstructionTlb => "a translation for fetch",
        Reason::UseLoad => "the result of a load",
        Reason::UseMultiply => "a product",
        Reason::UseBits => "the result of a bit operation",
        Reason::UseFloat => "a floating-point result",
        Reason::UseOther => "a result that is not ready",
        Reason::Serial => "instructions ahead that must finish first",
        Reason::Divide => "the divider",
        Reason::Float => "the floating-point unit",
        Reason::DataTlb => "a translation of its address",
        Reason::Misaligned => "an access in two parts",
        Reason::DataCacheBusy => "the data cache to take its request",
        Reason::LoadMiss => "the data of a load",
        Reason::StoreMiss => "the data cache to take a store",
        Reason::Atomic => "an atomic access",
        Reason::Device => "a device",
        Reason::System => "a check of whether it is legal",
        Reason::Refetch => "a new start, after an instruction that empties the pipeline",
        Reason::Trap => "a new start, after a trap",
        Reason::Sleep => "an interrupt (WFI)",
    }
}

/// What a stage does, or why it does not.
pub fn stage(stage: Stage, probe: &Probe) -> String {
    let now = probe.stage(stage);
    let next = Stage::ALL.get(stage as usize + 1);
    match Status::of(stage, now) {
        Status::Empty if stage == Stage::Write => "Nothing finished in the last cycle.".into(),
        Status::Empty => match now.reason() {
            // Commit has no more than this to say of what it finds missing.
            Reason::Retired => "Nothing to do.".into(),
            why => format!("Nothing here, because of {}.", self::reason(why)),
        },
        Status::Dropped if probe.stage(Stage::Commit).trap => {
            "Dropped: an older instruction traps.".into()
        }
        Status::Dropped if stage == Stage::Decode && probe.stage(Stage::Execute).valid => {
            "Dropped: it is not where the program goes.".into()
        }
        Status::Dropped => "Dropped: the pipeline starts again.".into(),
        Status::Traps if stage == Stage::Commit => "Traps, and all behind it is dropped.".into(),
        Status::Traps => {
            let (interrupt, cause, value) = probe.trap().unwrap_or_default();
            let name = cause_name(interrupt, cause);
            match value {
                0 => format!("Trapped: {name}."),
                _ => format!("Trapped: {name}, tval {value:#x}."),
            }
        }
        Status::Moves => match (stage, next) {
            (Stage::Commit, _) => "Finishes.".into(),
            (Stage::Write, _) => "Has finished. What it wrote is in the registers.".into(),
            (_, Some(next)) => format!("Goes on to {}.", next.name().to_lowercase()),
            (_, None) => String::new(),
        },
        Status::Waits if now.ahead => {
            let next = next.map_or("", |s| s.name()).to_lowercase();
            format!("Ready, but {next} is still taken.")
        }
        Status::Waits => {
            let why = now.reason();
            let awaited = || {
                let mut operands = probe.operands.iter().enumerate();
                operands.find(|(_, o)| o.used && o.waits)
            };
            let uses = matches!(
                why,
                Reason::UseLoad
                    | Reason::UseMultiply
                    | Reason::UseBits
                    | Reason::UseFloat
                    | Reason::UseOther
            );
            match awaited().filter(|_| uses) {
                Some((i, operand)) => {
                    let name = operand_name(i, operand);
                    let from = match operand.source() {
                        Some(stage) => format!(", now in {}", stage.name().to_lowercase()),
                        None => String::new(),
                    };
                    format!("Waits for {name}: {}{from}.", self::reason(why))
                }
                None => format!("Waits for {}.", self::reason(why)),
            }
        }
    }
}

/// What fetch does.
pub fn fetch(probe: &Probe) -> String {
    if probe.restarts {
        format!("Starts again at {:#x}.", probe.restart_pc)
    } else if probe.stopped {
        "Stopped at a fault, until something sends it elsewhere.".into()
    } else if probe.translates {
        "Waits for a translation of its address.".into()
    } else if probe.asks {
        "Asks the instruction cache for the next 8 bytes.".into()
    } else if probe.queued == 4 {
        "Its queue is full.".into()
    } else {
        "Waits for the instruction cache.".into()
    }
}

pub fn mode(privilege: u8) -> &'static str {
    match privilege {
        0 => "User",
        1 => "Supervisor",
        3 => "Machine",
        _ => "?",
    }
}

pub fn cause_name(interrupt: bool, cause: u8) -> &'static str {
    match (interrupt, cause) {
        (true, 1) => "supervisor software interrupt",
        (true, 3) => "machine software interrupt",
        (true, 5) => "supervisor timer interrupt",
        (true, 7) => "machine timer interrupt",
        (true, 9) => "supervisor external interrupt",
        (true, 11) => "machine external interrupt",
        (true, 13) => "counter overflow interrupt",
        (false, 0) => "misaligned instruction address",
        (false, 1) => "instruction access fault",
        (false, 2) => "illegal instruction",
        (false, 3) => "breakpoint",
        (false, 4) => "misaligned load",
        (false, 5) => "load access fault",
        (false, 6) => "misaligned store",
        (false, 7) => "store access fault",
        (false, 8) => "ecall from user mode",
        (false, 9) => "ecall from supervisor mode",
        (false, 11) => "ecall from machine mode",
        (false, 12) => "instruction page fault",
        (false, 13) => "load page fault",
        (false, 15) => "store page fault",
        _ => "unknown cause",
    }
}
