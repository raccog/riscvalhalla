use super::*;

pub(super) const CSRS: &[Csr] = &[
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
            bits(34, 2, "MT_MODE", "Memory tagging", |now| {
                match now.field {
                    0 => "Off: user mode loads and stores do not check memory tags.",
                    2 => "4-bit memory tags are checked in user mode when PMM is also on.",
                    _ => "Reserved or unsupported.",
                }
                .into()
            }),
        ],
    },
    Csr {
        addr: SVITTU,
        title: "Supervisor user tag table",
        text: "Virtual base address of user mode's Svatag memory tag table.",
        fields: &[bits(12, 52, "BASE", "Table base", |now| {
            format!("The tag table begins at {:x}.", now.whole)
        })],
    },
    Csr {
        addr: SENVMTAGEXCLUDE0,
        title: "Supervisor tag exclusion mask",
        text: "Which 4-bit tags GENTAG must not generate.",
        fields: &[bits(0, 16, "MASK", "Excluded tags", |now| {
            format!("Bit mask {:#06x} of excluded 4-bit tags.", now.field)
        })],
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
