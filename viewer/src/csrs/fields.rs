use super::*;

const SIE_BIT: Field = flag(
    1,
    "SIE",
    "Supervisor interrupt enable",
    "Interrupts for supervisor mode wait while that mode runs.",
    "Interrupts for supervisor mode can interrupt that mode. They always can user mode.",
);
const SPIE: Field = flag(
    5,
    "SPIE",
    "SIE before the trap",
    "SRET turns SIE off.",
    "SRET turns SIE on.",
);
const SPP: Field = flag(
    8,
    "SPP",
    "Mode before the trap",
    "SRET goes to user mode.",
    "SRET goes to supervisor mode.",
);
const FS: Field = bits(13, 2, "FS", "Floating-point state", |now| {
    match now.field {
        0 => "Off: floating-point instructions are illegal.",
        1 => "Initial: on, and marked as never used.",
        2 => "Clean: on, and marked as saved.",
        _ => "Dirty: on, and changed, so that a switch to another program has to save it.",
    }
    .into()
});
const SUM: Field = flag(
    18,
    "SUM",
    "Supervisor access to user memory",
    "Loads and stores of supervisor mode fault on the pages of user mode.",
    "Loads and stores of supervisor mode may use the pages of user mode.",
);
const MXR: Field = flag(
    19,
    "MXR",
    "Make executable readable",
    "Loads need a page with R.",
    "Loads may also read pages that have only X.",
);
const UXL: Field = bits(32, 2, "UXL", "Width of user mode", |_| {
    "64 bits, which cannot be changed.".into()
});
const SD: Field = flag(
    63,
    "SD",
    "State is dirty",
    "FS is not dirty.",
    "FS is dirty.",
);

pub(super) const SSTATUS_FIELDS: &[Field] = &[SIE_BIT, SPIE, SPP, FS, SUM, MXR, UXL, SD];
pub(super) const MSTATUS_FIELDS: &[Field] = &[
    SIE_BIT,
    flag(
        3,
        "MIE",
        "Machine interrupt enable",
        "Interrupts for machine mode wait while that mode runs.",
        "Interrupts for machine mode can interrupt that mode. They always can the others.",
    ),
    SPIE,
    flag(
        7,
        "MPIE",
        "MIE before the trap",
        "MRET turns MIE off.",
        "MRET turns MIE on.",
    ),
    SPP,
    bits(11, 2, "MPP", "Mode before the trap", |now| {
        let to = mode(now.field as u8).to_lowercase();
        format!("MRET goes to {to} mode.")
    }),
    FS,
    flag(
        17,
        "MPRV",
        "Modify privilege",
        "Loads and stores are made in the mode that the core is in.",
        "Loads and stores of machine mode are made as by the mode in MPP, with its page table.",
    ),
    SUM,
    MXR,
    flag(
        20,
        "TVM",
        "Trap virtual memory",
        "Supervisor mode may use satp and SFENCE.VMA.",
        "satp and SFENCE.VMA are illegal in supervisor mode.",
    ),
    flag(
        21,
        "TW",
        "Timeout wait",
        "WFI may wait in any mode.",
        "WFI is illegal below machine mode.",
    ),
    flag(
        22,
        "TSR",
        "Trap SRET",
        "Supervisor mode may use SRET.",
        "SRET is illegal in supervisor mode.",
    ),
    UXL,
    bits(34, 2, "SXL", "Width of supervisor mode", |_| {
        "64 bits, which cannot be changed.".into()
    }),
    flag(
        40,
        "MTAG_I",
        "Inhibit memory tagging under MPRV",
        "MPRV accesses in user mode check memory tags when tagging is on.",
        "MPRV accesses in user mode skip memory tag checks.",
    ),
    SD,
];

pub(super) const TVEC: &[Field] = &[
    bits(0, 2, "MODE", "How interrupts get there", |now| {
        match now.field {
            0 => "Direct: every trap goes to BASE.",
            _ => "Vectored: interrupts go to BASE + 4 × their cause, exceptions to BASE.",
        }
        .into()
    }),
    bits(2, 62, "BASE", "Address of the handler", |now| {
        let addr = now.whole & !3;
        format!("Traps to {} go to {}.", now.owner(), now.place(addr))
    }),
];

pub(super) const SCRATCH: &[Field] = &[bits(
    0,
    64,
    "value",
    "For software to use",
    |now| match now.field {
        0 => "0. The core does nothing with it.".into(),
        value => format!("{}. The core does nothing with it.", now.place(value)),
    },
)];

pub(super) const EPC: &[Field] = &[bits(0, 64, "address", "Where the trap was", |now| {
    let back = if now.is_supervisors() { "SRET" } else { "MRET" };
    format!("{back} goes to {}.", now.place(now.field))
})];

pub(super) const CAUSE: &[Field] = &[
    bits(0, 63, "code", "What it was", |now| {
        let is_interrupt = now.whole >> 63 != 0;
        let name = match u8::try_from(now.field) {
            Ok(code) => cause_name(is_interrupt, code),
            Err(_) => "unknown cause",
        };
        let name = name[..1].to_uppercase() + &name[1..];
        match now.whole {
            0 => format!("{name}, or no trap yet."),
            _ => format!("{name}."),
        }
    }),
    flag(
        63,
        "interrupt",
        "Whether it was an interrupt",
        "An exception, which an instruction caused.",
        "An interrupt, which came between two instructions.",
    ),
];

pub(super) const TVAL: &[Field] = &[bits(0, 64, "value", "More about the trap", |now| {
    let cause = now.registers.csr(match now.is_supervisors() {
        true => SCAUSE,
        false => MCAUSE,
    });
    match cause {
        0 | 3 if now.field == 0 => "Nothing to add.".into(),
        2 if now.field == 0 => "The illegal instruction is not known.".into(),
        2 => {
            let text = disassemble(now.field as u32, 0);
            format!("The illegal instruction: {:x}, {text}.", now.field)
        }
        0 | 1 | 3..=7 | 12 | 13 | 15 => {
            format!("The address that it is about: {}.", now.place(now.field))
        }
        _ => "Nothing to add for this cause.".into(),
    }
})];

macro_rules! delegated {
    ($($bit:literal $is_interrupt:literal $name:literal),* $(,)?) => {
        &[$(bits($bit, 1, $name, "", |now| to_whom(now, $is_interrupt, $bit))),*]
    };
}

fn to_whom(now: &Now, is_interrupt: bool, cause: u8) -> String {
    let name = cause_name(is_interrupt, cause);
    let name = name[..1].to_uppercase() + &name[1..];
    match now.field {
        0 => format!("{name}: machine mode handles it."),
        _ => format!("{name}: supervisor mode handles it, unless it comes in machine mode."),
    }
}

pub(super) const MEDELEG_FIELDS: &[Field] = delegated![
    0 false "0", 1 false "1", 2 false "2", 3 false "3", 4 false "4", 5 false "5",
    6 false "6", 7 false "7", 8 false "8", 9 false "9", 12 false "12", 13 false "13",
    15 false "15", 18 false "18",
];
pub(super) const MIDELEG_FIELDS: &[Field] = delegated![
    1 true "SSI", 5 true "STI", 9 true "SEI", 13 true "LCOFI",
];

const OFF: &str = "Off: it waits, and does not end a WFI.";
const ON: &str = "On: it may interrupt, and ends a WFI.";
pub(super) const MIE_FIELDS: &[Field] = &[
    flag(1, "SSIE", "Supervisor software interrupt", OFF, ON),
    flag(3, "MSIE", "Machine software interrupt", OFF, ON),
    flag(5, "STIE", "Supervisor timer interrupt", OFF, ON),
    flag(7, "MTIE", "Machine timer interrupt", OFF, ON),
    flag(9, "SEIE", "Supervisor external interrupt", OFF, ON),
    flag(11, "MEIE", "Machine external interrupt", OFF, ON),
    flag(13, "LCOFIE", "Counter overflow interrupt", OFF, ON),
];

pub(super) const MIP_FIELDS: &[Field] = &[
    flag(
        1,
        "SSIP",
        "Supervisor software interrupt",
        "Not pending.",
        "Pending: software has set this bit.",
    ),
    flag(
        3,
        "MSIP",
        "Machine software interrupt",
        "Not pending: this core's msip in the CLINT is 0.",
        "Pending: this core's msip in the CLINT is 1.",
    ),
    bits(5, 1, "STIP", "Supervisor timer interrupt", |now| {
        let has_stimecmp = now.registers.csr(MENVCFG) & MENVCFG_STCE != 0;
        match (has_stimecmp, now.field) {
            (true, 0) => "Not pending: the time has not got to stimecmp.",
            (true, _) => "Pending: the time has got to stimecmp.",
            (false, 0) => "Not pending: machine mode has not set it.",
            (false, _) => "Pending: machine mode has set it.",
        }
        .into()
    }),
    flag(
        7,
        "MTIP",
        "Machine timer interrupt",
        "Not pending: the time has not got to this core's mtimecmp in the CLINT.",
        "Pending: the time has got to this core's mtimecmp in the CLINT.",
    ),
    flag(
        9,
        "SEIP",
        "Supervisor external interrupt",
        "Not pending.",
        "Pending: the PLIC has something for supervisor mode, or machine mode has set this bit.",
    ),
    flag(
        11,
        "MEIP",
        "Machine external interrupt",
        "Not pending.",
        "Pending: the PLIC has something for machine mode.",
    ),
    flag(
        13,
        "LCOFIP",
        "Counter overflow interrupt",
        "Not pending.",
        "Pending: mhpmcounter3 or 4 has overflowed, or software has set this bit.",
    ),
];

macro_rules! counters {
    ($meaning:expr; $($bit:literal $name:literal $title:literal),* $(,)?) => {
        &[$(bits($bit, 1, $name, $title, $meaning)),*]
    };
}

pub(super) const COUNTEREN: &[Field] = counters![
    |now| match now.field {
        0 => format!("Reading it is illegal in {}.", now.governed()),
        _ if now.is_supervisors() => "User mode may read it, if mcounteren lets it too.".into(),
        _ => "Supervisor mode may read it, and user mode if scounteren lets it too.".into(),
    };
    0 "CY" "cycle", 1 "TM" "time", 2 "IR" "instret",
    3 "HPM3" "hpmcounter3", 4 "HPM4" "hpmcounter4",
];
pub(super) const INHIBIT: &[Field] = counters![
    |now| if now.field == 0 { "It counts." } else { "It stands still." }.into();
    0 "CY" "mcycle", 2 "IR" "minstret", 3 "HPM3" "mhpmcounter3", 4 "HPM4" "mhpmcounter4",
];

pub(super) const EVENT: &[Field] = &[
    bits(0, 2, "event", "What it counts", |now| {
        ["Nothing.", "Cycles.", "Instructions that finish.", "?"][now.field as usize].into()
    }),
    flag(
        60,
        "UINH",
        "Not in user mode",
        "It counts in user mode.",
        "It stands still in user mode.",
    ),
    flag(
        61,
        "SINH",
        "Not in supervisor mode",
        "It counts in supervisor mode.",
        "It stands still in supervisor mode.",
    ),
    flag(
        62,
        "MINH",
        "Not in machine mode",
        "It counts in machine mode.",
        "It stands still in machine mode.",
    ),
    flag(
        63,
        "OF",
        "Overflow",
        "The next overflow asks for an interrupt.",
        "It has overflowed, or software set this. Until it is cleared, no overflow interrupts.",
    ),
];

fn may_run(now: &Now, what: &str) -> String {
    match now.field {
        0 => format!("{what} is illegal in {}.", now.governed()),
        _ if now.is_supervisors() => {
            format!("{what} may run in user mode, if menvcfg lets it too.")
        }
        _ => format!("{what} may run in supervisor mode, and in user mode if senvcfg lets it too."),
    }
}

pub(super) const FIOM: Field = flag(
    0,
    "FIOM",
    "Fence of devices implies memory",
    "A FENCE orders what it names.",
    "A FENCE that names devices orders memory too.",
);
pub(super) const CBIE: Field = bits(4, 2, "CBIE", "CBO.INVAL enable", |now| {
    let mut text = may_run(now, "CBO.INVAL");
    if now.field == 1 {
        text += " It then does what CBO.FLUSH does.";
    }
    text
});
pub(super) const CBCFE: Field = bits(6, 1, "CBCFE", "CBO.CLEAN and CBO.FLUSH enable", |now| {
    may_run(now, "Each of them")
});
pub(super) const CBZE: Field = bits(7, 1, "CBZE", "CBO.ZERO enable", |now| {
    may_run(now, "CBO.ZERO")
});
