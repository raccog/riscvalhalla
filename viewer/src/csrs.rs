//! What a CSR is for, and what each of its bits means now. The fields are those that
//! `rtl/csr.sv` has: the bits that it always reads as 0 are left out.

use eframe::egui::{
    Align2, Button, FontId, Frame, Grid, Pos2, Rect, RichText, ScrollArea, Sense, Stroke, Ui, vec2,
};
use riscvalhalla::Clint;
use riscvalhalla::csr::*;
use riscvalhalla::platform::CLINT_BASE;

use crate::app::{Palette, mono};
use crate::disasm::{csr_name, disassemble};
use crate::sim::{Registers, Sim};
use crate::words::{cause_name, mode};

/// A field and what it can depend on.
pub struct Now<'a> {
    csr: u16,
    /// Of the field, and of all of the CSR.
    field: u64,
    whole: u64,
    registers: &'a Registers,
    /// `mtime` in the CLINT.
    time: u64,
    name_of: &'a dyn Fn(u64) -> Option<String>,
}

impl Now<'_> {
    /// With the function that it is in, if there is one.
    fn place(&self, addr: u64) -> String {
        match (self.name_of)(addr) {
            Some(name) => format!("{addr:x}, {name}"),
            None => format!("{addr:x}"),
        }
    }

    fn is_supervisors(&self) -> bool {
        self.csr >> 8 & 3 == 1
    }

    /// The mode whose trap CSRs these are.
    fn owner(&self) -> &'static str {
        match self.is_supervisors() {
            true => "supervisor mode",
            false => "machine mode",
        }
    }

    /// The modes that an environment or counter CSR is about.
    fn governed(&self) -> &'static str {
        match self.is_supervisors() {
            true => "user mode",
            false => "supervisor and user mode",
        }
    }
}

#[derive(Clone, Copy)]
enum Meaning {
    /// Of one bit: when it is off, and when it is on.
    Flag(&'static str, &'static str),
    Of(fn(&Now) -> String),
}
use Meaning::{Flag, Of};

pub struct Field {
    pub low: u32,
    pub width: u32,
    pub name: &'static str,
    title: &'static str,
    meaning: Meaning,
}

impl Field {
    pub fn mask(&self) -> u64 {
        u64::MAX >> (64 - self.width) << self.low
    }

    /// Such as 12:11, or 7.
    pub fn bits(&self) -> String {
        match self.width {
            1 => self.low.to_string(),
            width => format!("{}:{}", self.low + width - 1, self.low),
        }
    }
}

const fn bits(
    low: u32,
    width: u32,
    name: &'static str,
    title: &'static str,
    meaning: fn(&Now) -> String,
) -> Field {
    Field {
        low,
        width,
        name,
        title,
        meaning: Of(meaning),
    }
}

const fn flag(
    low: u32,
    name: &'static str,
    title: &'static str,
    off: &'static str,
    on: &'static str,
) -> Field {
    Field {
        low,
        width: 1,
        name,
        title,
        meaning: Flag(off, on),
    }
}

pub struct Csr {
    pub addr: u16,
    pub title: &'static str,
    pub text: &'static str,
    pub fields: &'static [Field],
}

pub fn describe(addr: u16) -> Option<&'static Csr> {
    CSRS.iter().find(|csr| csr.addr == addr)
}

// ------------------------------------------------------------------- fields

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

const SSTATUS_FIELDS: &[Field] = &[SIE_BIT, SPIE, SPP, FS, SUM, MXR, UXL, SD];
const MSTATUS_FIELDS: &[Field] = &[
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
    SD,
];

const TVEC: &[Field] = &[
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

const SCRATCH: &[Field] = &[bits(
    0,
    64,
    "value",
    "For software to use",
    |now| match now.field {
        0 => "0. The core does nothing with it.".into(),
        value => format!("{}. The core does nothing with it.", now.place(value)),
    },
)];

const EPC: &[Field] = &[bits(0, 64, "address", "Where the trap was", |now| {
    let back = if now.is_supervisors() { "SRET" } else { "MRET" };
    format!("{back} goes to {}.", now.place(now.field))
})];

const CAUSE: &[Field] = &[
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

const TVAL: &[Field] = &[bits(0, 64, "value", "More about the trap", |now| {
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

const MEDELEG_FIELDS: &[Field] = delegated![
    0 false "0", 1 false "1", 2 false "2", 3 false "3", 4 false "4", 5 false "5",
    6 false "6", 7 false "7", 8 false "8", 9 false "9", 12 false "12", 13 false "13",
    15 false "15",
];
const MIDELEG_FIELDS: &[Field] = delegated![
    1 true "SSI", 5 true "STI", 9 true "SEI", 13 true "LCOFI",
];

const OFF: &str = "Off: it waits, and does not end a WFI.";
const ON: &str = "On: it may interrupt, and ends a WFI.";
const MIE_FIELDS: &[Field] = &[
    flag(1, "SSIE", "Supervisor software interrupt", OFF, ON),
    flag(3, "MSIE", "Machine software interrupt", OFF, ON),
    flag(5, "STIE", "Supervisor timer interrupt", OFF, ON),
    flag(7, "MTIE", "Machine timer interrupt", OFF, ON),
    flag(9, "SEIE", "Supervisor external interrupt", OFF, ON),
    flag(11, "MEIE", "Machine external interrupt", OFF, ON),
    flag(13, "LCOFIE", "Counter overflow interrupt", OFF, ON),
];

const MIP_FIELDS: &[Field] = &[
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

const COUNTEREN: &[Field] = counters![
    |now| match now.field {
        0 => format!("Reading it is illegal in {}.", now.governed()),
        _ if now.is_supervisors() => "User mode may read it, if mcounteren lets it too.".into(),
        _ => "Supervisor mode may read it, and user mode if scounteren lets it too.".into(),
    };
    0 "CY" "cycle", 1 "TM" "time", 2 "IR" "instret",
    3 "HPM3" "hpmcounter3", 4 "HPM4" "hpmcounter4",
];
const INHIBIT: &[Field] = counters![
    |now| if now.field == 0 { "It counts." } else { "It stands still." }.into();
    0 "CY" "mcycle", 2 "IR" "minstret", 3 "HPM3" "mhpmcounter3", 4 "HPM4" "mhpmcounter4",
];

const EVENT: &[Field] = &[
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

const FIOM: Field = flag(
    0,
    "FIOM",
    "Fence of devices implies memory",
    "A FENCE orders what it names.",
    "A FENCE that names devices orders memory too.",
);
const CBIE: Field = bits(4, 2, "CBIE", "CBO.INVAL enable", |now| {
    let mut text = may_run(now, "CBO.INVAL");
    if now.field == 1 {
        text += " It then does what CBO.FLUSH does.";
    }
    text
});
const CBCFE: Field = bits(6, 1, "CBCFE", "CBO.CLEAN and CBO.FLUSH enable", |now| {
    may_run(now, "Each of them")
});
const CBZE: Field = bits(7, 1, "CBZE", "CBO.ZERO enable", |now| {
    may_run(now, "CBO.ZERO")
});

const CSRS: &[Csr] = &[
    Csr {
        addr: FCSR,
        title: "Floating-point control and status",
        text: "How floating-point results are rounded, and what has gone wrong since software \
               last cleared the flags. fflags and frm are its two parts.",
        fields: &[
            flag(
                0,
                "NX",
                "Inexact",
                "No result was rounded.",
                "A result was rounded.",
            ),
            flag(
                1,
                "UF",
                "Underflow",
                "No result was too small.",
                "A result was too small to be exact.",
            ),
            flag(
                2,
                "OF",
                "Overflow",
                "No result was too large.",
                "A result was too large.",
            ),
            flag(
                3,
                "DZ",
                "Division by zero",
                "Nothing was divided by zero.",
                "Something was divided by zero.",
            ),
            flag(
                4,
                "NV",
                "Invalid operation",
                "Every operation had a result.",
                "An operation had no result, such as 0/0.",
            ),
            bits(5, 3, "frm", "Rounding mode", |now| {
                match now.field {
                    0 => "To the nearest, and to even if there are two.",
                    1 => "Towards zero.",
                    2 => "Down.",
                    3 => "Up.",
                    4 => "To the nearest, and away from zero if there are two.",
                    _ => "Reserved: instructions that use it are illegal.",
                }
                .into()
            }),
        ],
    },
    Csr {
        addr: SSTATUS,
        title: "Supervisor status",
        text: "The part of mstatus that supervisor mode may see and change: its interrupts, where \
               SRET goes, and what its loads and stores may do.",
        fields: SSTATUS_FIELDS,
    },
    Csr {
        addr: STVEC,
        title: "Supervisor trap vector",
        text: "Where the core goes on when supervisor mode has to handle a trap.",
        fields: TVEC,
    },
    Csr {
        addr: SCOUNTEREN,
        title: "Supervisor counter enable",
        text: "Which counters user mode may read.",
        fields: COUNTEREN,
    },
    Csr {
        addr: SENVCFG,
        title: "Supervisor environment configuration",
        text: "What user mode may do with the caches, and how its addresses are read.",
        fields: &[
            FIOM,
            CBIE,
            CBCFE,
            CBZE,
            bits(32, 2, "PMM", "Pointer masking", |now| {
                match now.field {
                    0 => "All bits of an address count.",
                    2 => "Loads and stores of user mode ignore the upper 7 bits of an address.",
                    3 => "Loads and stores of user mode ignore the upper 16 bits of an address.",
                    _ => "Reserved.",
                }
                .into()
            }),
        ],
    },
    Csr {
        addr: SSCRATCH,
        title: "Supervisor scratch",
        text: "A place for the kernel's own use. Trap handlers often swap it with a register, to \
               have one free.",
        fields: SCRATCH,
    },
    Csr {
        addr: SEPC,
        title: "Supervisor exception program counter",
        text: "The instruction that trapped, or that an interrupt came before. A trap to supervisor \
               mode sets it, and SRET goes there.",
        fields: EPC,
    },
    Csr {
        addr: SCAUSE,
        title: "Supervisor cause",
        text: "What the last trap to supervisor mode was.",
        fields: CAUSE,
    },
    Csr {
        addr: STVAL,
        title: "Supervisor trap value",
        text: "More about the last trap to supervisor mode, such as the address of a page fault.",
        fields: TVAL,
    },
    Csr {
        addr: STIMECMP,
        title: "Supervisor timer compare",
        text: "The time at which supervisor mode gets a timer interrupt, if menvcfg.STCE is on.",
        fields: &[bits(0, 64, "time", "When it interrupts", |now| {
            let (until, time) = (now.field, now.time);
            if now.registers.csr(MENVCFG) & MENVCFG_STCE == 0 {
                "It does nothing, as menvcfg.STCE is off.".into()
            } else if until == u64::MAX {
                "Never.".into()
            } else if until > time {
                format!("In {} ticks: the time is {time:x} now.", until - time)
            } else {
                format!("Since {} ticks: the time is {time:x} now.", time - until)
            }
        })],
    },
    Csr {
        addr: SATP,
        title: "Supervisor address translation and protection",
        text: "The page table that supervisor and user mode use.",
        fields: &[
            bits(0, 44, "PPN", "Page of the root table", |now| {
                match now.whole >> SATP_MODE_SHIFT {
                    SATP_MODE_SV39 => format!("The table is at {:x}.", now.field << PAGE_SHIFT),
                    _ => "There is no page table.".into(),
                }
            }),
            bits(44, 16, "ASID", "Address space", |now| {
                format!(
                    "{}, which marks this table's entries in the TLBs.",
                    now.field
                )
            }),
            bits(60, 4, "MODE", "Kind of page table", |now| {
                match now.field {
                    SATP_MODE_SV39 => "Sv39: three levels, for addresses of 39 bits.",
                    _ => "Bare: addresses are physical.",
                }
                .into()
            }),
        ],
    },
    Csr {
        addr: MSTATUS,
        title: "Machine status",
        text: "Which interrupts can come, where MRET and SRET go, and what loads and stores may \
               do. sstatus is a part of it.",
        fields: MSTATUS_FIELDS,
    },
    Csr {
        addr: MISA,
        title: "Machine ISA",
        text: "What the core can do. It cannot be changed.",
        fields: &[
            flag(0, "A", "Atomic instructions", "Not there.", "There."),
            flag(1, "B", "Bit manipulation", "Not there.", "There."),
            flag(2, "C", "Compressed instructions", "Not there.", "There."),
            flag(3, "D", "Double precision", "Not there.", "There."),
            flag(5, "F", "Single precision", "Not there.", "There."),
            flag(8, "I", "Base integer instructions", "Not there.", "There."),
            flag(
                12,
                "M",
                "Multiplication and division",
                "Not there.",
                "There.",
            ),
            flag(18, "S", "Supervisor mode", "Not there.", "There."),
            flag(20, "U", "User mode", "Not there.", "There."),
            bits(62, 2, "MXL", "Width of machine mode", |_| "64 bits.".into()),
        ],
    },
    Csr {
        addr: MEDELEG,
        title: "Machine exception delegation",
        text: "Which exceptions supervisor mode handles itself. The bits are numbered as the \
               causes in mcause are.",
        fields: MEDELEG_FIELDS,
    },
    Csr {
        addr: MIDELEG,
        title: "Machine interrupt delegation",
        text: "Which interrupts supervisor mode handles itself. It sees only these in sie and sip.",
        fields: MIDELEG_FIELDS,
    },
    Csr {
        addr: MIE,
        title: "Machine interrupt enable",
        text: "Which interrupts may come. sie is the part of it that mideleg passes on.",
        fields: MIE_FIELDS,
    },
    Csr {
        addr: MTVEC,
        title: "Machine trap vector",
        text: "Where the core goes on when machine mode has to handle a trap.",
        fields: TVEC,
    },
    Csr {
        addr: MCOUNTEREN,
        title: "Machine counter enable",
        text: "Which counters the modes below machine mode may read. TM is also whether supervisor \
               mode may use stimecmp.",
        fields: COUNTEREN,
    },
    Csr {
        addr: MENVCFG,
        title: "Machine environment configuration",
        text: "What the modes below machine mode may do with the caches, the timer and the page \
               table.",
        fields: &[
            FIOM,
            CBIE,
            CBCFE,
            CBZE,
            flag(
                62,
                "PBMTE",
                "Page-based memory types",
                "The PBMT bits of a page-table entry must be 0.",
                "The PBMT bits of a page-table entry choose its memory type.",
            ),
            flag(
                63,
                "STCE",
                "stimecmp enable",
                "Supervisor mode has no stimecmp, and machine mode sets mip.STIP.",
                "stimecmp makes the timer interrupts of supervisor mode.",
            ),
        ],
    },
    Csr {
        addr: MCOUNTINHIBIT,
        title: "Machine counter inhibit",
        text: "Which counters stand still.",
        fields: INHIBIT,
    },
    Csr {
        addr: MHPMEVENT3,
        title: "Machine event of counter 3",
        text: "What mhpmcounter3 counts, and in which modes.",
        fields: EVENT,
    },
    Csr {
        addr: MHPMEVENT4,
        title: "Machine event of counter 4",
        text: "What mhpmcounter4 counts, and in which modes.",
        fields: EVENT,
    },
    Csr {
        addr: MSCRATCH,
        title: "Machine scratch",
        text: "A place for the firmware's own use. Trap handlers often swap it with a register, to \
               have one free.",
        fields: SCRATCH,
    },
    Csr {
        addr: MEPC,
        title: "Machine exception program counter",
        text: "The instruction that trapped, or that an interrupt came before. A trap to machine \
               mode sets it, and MRET goes there.",
        fields: EPC,
    },
    Csr {
        addr: MCAUSE,
        title: "Machine cause",
        text: "What the last trap to machine mode was.",
        fields: CAUSE,
    },
    Csr {
        addr: MTVAL,
        title: "Machine trap value",
        text: "More about the last trap to machine mode, such as the address of a page fault.",
        fields: TVAL,
    },
    Csr {
        addr: MIP,
        title: "Machine interrupt pending",
        text: "Which interrupts want to come now. The list on the right has only the bits that \
               software sets. Here are those of the CLINT, the PLIC, stimecmp and the counters too.",
        fields: MIP_FIELDS,
    },
    Csr {
        addr: MINSTRET,
        title: "Machine instructions retired",
        text: "How many instructions this core has finished, unless mcountinhibit stops it.",
        fields: &[bits(0, 64, "count", "Instructions", |now| {
            format!("{} instructions.", now.field)
        })],
    },
];

// --------------------------------------------------------------------- view

/// The CSR as it is now. For `mip` that includes what the devices ask for.
pub fn value(sim: &Sim, hart: usize, registers: &Registers, csr: u16) -> u64 {
    let stored = registers.csr(csr);
    if csr != MIP {
        return stored;
    }
    let mut pending = stored;
    if registers.csr(MENVCFG) & MENVCFG_STCE != 0 {
        let is_due = time(sim) >= registers.csr(STIMECMP);
        pending = pending & !MIP_STIP | if is_due { MIP_STIP } else { 0 };
    }
    if sim.has_overflowed(hart) {
        pending |= MIP_LCOFIP;
    }
    pending | sim.bus().hart_lines(hart)
}

fn time(sim: &Sim) -> u64 {
    let clint = sim.bus().device::<Clint>(CLINT_BASE);
    clint.map_or(0, Clint::mtime)
}

/// What each field means now, in the order of `Csr::fields`.
pub fn meanings(sim: &Sim, hart: usize, csr: &Csr) -> Vec<(u64, String)> {
    let registers = &sim.registers(hart);
    let whole = value(sim, hart, registers, csr.addr);
    let time = time(sim);
    let name_of = |addr| sim.program.symbols.at(addr);
    let mean = |field: &Field| {
        let now = Now {
            csr: csr.addr,
            field: (whole & field.mask()) >> field.low,
            whole,
            registers,
            time,
            name_of: &name_of,
        };
        let text = match field.meaning {
            Flag(off, _) if now.field == 0 => off.into(),
            Flag(_, on) => on.into(),
            Of(meaning) => meaning(&now),
        };
        (now.field, text)
    };
    csr.fields.iter().map(mean).collect()
}

/// Whether software often keeps an address there.
fn is_address(csr: u16) -> bool {
    matches!(
        csr,
        STVEC | SSCRATCH | SEPC | STVAL | SATP | MTVEC | MSCRATCH | MEPC | MTVAL
    )
}

/// The CSR that was clicked on, and the field that the mouse was on in the last frame.
pub struct Csrs {
    pub selected: u16,
    hovered: Option<usize>,
}

impl Default for Csrs {
    fn default() -> Self {
        Self {
            selected: MSTATUS,
            hovered: None,
        }
    }
}

impl Csrs {
    /// Returns whether the memory that it points to is to be shown.
    pub fn show(&mut self, ui: &mut Ui, sim: &Sim, hart: usize) -> bool {
        let name = csr_name(self.selected as u32);
        let Some(csr) = describe(self.selected) else {
            ui.weak(format!("There is no description of {name}."));
            return false;
        };
        let whole = value(sim, hart, &sim.registers(hart), csr.addr);
        // What the devices asked for then is not known.
        let old = match csr.addr {
            MIP => whole,
            addr => sim.before(hart).csr(addr),
        };
        let mut wants_memory = false;
        let mut hovered = None;
        ScrollArea::both()
            .id_salt("csr")
            .auto_shrink(false)
            .show(ui, |ui| {
                let frame = Frame::new()
                    .fill(ui.visuals().faint_bg_color)
                    .corner_radius(4)
                    .inner_margin(8);
                frame.show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal_wrapped(|ui| {
                        ui.label(mono(&name).strong().size(15.0));
                        ui.label(RichText::new(csr.title).size(15.0));
                        ui.weak(mono(format!("{:#05x}", csr.addr)));
                    });
                    ui.label(csr.text);
                    ui.horizontal_wrapped(|ui| {
                        ui.label(mono(format!("{whole:016x}")).strong());
                        if whole != old {
                            ui.weak("was");
                            ui.label(mono(format!("{old:016x}")));
                        }
                        if is_address(csr.addr) {
                            let button = ui.add(Button::new("Show in Memory").small());
                            wants_memory = button.clicked();
                        }
                    });
                    ui.add_space(4.0);
                    hovered = self.map(ui, csr, whole, old);
                });
                ui.add_space(6.0);
                hovered = self.table(ui, sim, hart, csr, old).or(hovered);
            });
        self.hovered = hovered;
        wants_memory
    }

    /// All 64 bits, in two rows, with each field in a frame. Returns the field under the mouse.
    fn map(&self, ui: &mut Ui, csr: &Csr, whole: u64, old: u64) -> Option<usize> {
        const NUMBERS: f32 = 14.0;
        const CELL: f32 = 20.0;
        const ROW: f32 = NUMBERS + CELL + 4.0;
        let palette = Palette::of(ui);
        let cell = ((ui.available_width() - 32.0) / 32.0).clamp(14.0, 30.0);
        // A little space between bytes makes them easier to count.
        let left = |bit: u32| (31 - bit % 32) as f32 * cell + ((31 - bit % 32) / 8) as f32 * 6.0;
        let size = vec2(left(0) + cell, 2.0 * ROW);
        let (area, response) = ui.allocate_exact_size(size, Sense::hover());
        let painter = ui.painter_at(area.expand(1.0));
        let rect = |bit: u32| {
            let top = area.top() + (1 - bit / 32) as f32 * ROW + NUMBERS;
            Rect::from_min_size(Pos2::new(area.left() + left(bit), top), vec2(cell, CELL))
        };
        let field_of =
            |bit: u32| (csr.fields.iter()).position(|field| field.mask() >> bit & 1 != 0);
        let mouse = response.hover_pos();
        let mut hovered = None;
        for bit in 0..64 {
            let rect = rect(bit);
            let field = field_of(bit);
            if field.is_some() && mouse.is_some_and(|mouse| rect.contains(mouse)) {
                hovered = field;
            }
            let is_on = whole >> bit & 1 != 0;
            let fill = match field {
                None => None,
                Some(_) if field == self.hovered => Some(ui.visuals().selection.bg_fill),
                Some(_) if (whole ^ old) >> bit & 1 != 0 => Some(palette.changed()),
                Some(_) => Some(ui.visuals().widgets.inactive.weak_bg_fill),
            };
            if let Some(fill) = fill {
                painter.rect_filled(rect, 0.0, fill);
            }
            let ink = match (field, is_on) {
                (Some(_), true) => ui.visuals().strong_text_color(),
                (Some(_), false) => ui.visuals().text_color(),
                (None, _) => ui.visuals().weak_text_color().gamma_multiply(0.6),
            };
            let digit = if is_on { "1" } else { "0" };
            let font = FontId::monospace(12.0);
            painter.text(rect.center(), Align2::CENTER_CENTER, digit, font, ink);
            // Where a field ends, and where a byte does.
            let edge = Stroke::new(1.0, ui.visuals().text_color());
            let is_last = bit == 63 || field_of(bit + 1) != field;
            let is_first = bit == 0 || field_of(bit - 1) != field;
            if field.is_some() {
                painter.hline(rect.x_range(), rect.top(), edge);
                painter.hline(rect.x_range(), rect.bottom(), edge);
                if is_last {
                    painter.vline(rect.left(), rect.y_range(), edge);
                }
                if is_first {
                    painter.vline(rect.right(), rect.y_range(), edge);
                }
            }
            if (field.is_some() && (is_first || is_last)) || bit % 8 == 0 || bit % 8 == 7 {
                let at = Pos2::new(rect.center().x, rect.top() - 1.0);
                let font = FontId::proportional(9.0);
                let ink = ui.visuals().weak_text_color();
                painter.text(at, Align2::CENTER_BOTTOM, bit, font, ink);
            }
        }
        if let Some(field) = hovered.map(|i| &csr.fields[i]) {
            response.on_hover_ui_at_pointer(|ui| {
                ui.label(format!("{} {}", field.name, field.title));
            });
        }
        hovered
    }

    fn table(&self, ui: &mut Ui, sim: &Sim, hart: usize, csr: &Csr, old: u64) -> Option<usize> {
        let palette = Palette::of(ui);
        let mut hovered = None;
        let grid = Grid::new(("csr", csr.addr)).num_columns(5).striped(true);
        grid.spacing(vec2(16.0, 3.0)).show(ui, |ui| {
            for heading in ["Bits", "Field", "", "Value", "What it means now"] {
                ui.weak(heading);
            }
            ui.end_row();
            let rows = csr.fields.iter().zip(meanings(sim, hart, csr));
            for (i, (field, (now, text))) in rows.enumerate() {
                let bits = ui.label(mono(field.bits()).weak());
                let mut name = mono(field.name).strong();
                if self.hovered == Some(i) {
                    name = name.background_color(ui.visuals().selection.bg_fill);
                }
                ui.label(name);
                ui.label(field.title);
                let mut value = mono(format!("{now:x}"));
                if csr.addr != MIP && now != (old & field.mask()) >> field.low {
                    value = value.background_color(palette.changed()).strong();
                }
                ui.label(value);
                let means = ui.label(text);
                let mut row = bits.rect.union(means.rect);
                row.max.x = row.max.x.max(ui.clip_rect().right());
                if ui.rect_contains_pointer(row) {
                    hovered = Some(i);
                }
                ui.end_row();
            }
        });
        hovered
    }
}
