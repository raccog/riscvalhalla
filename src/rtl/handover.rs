//! Hands a running program from the simulator to the RTL core, which takes minutes to where
//! the simulator is in a second. The memory and devices are the same. What is in a hart's
//! registers has to get into the core's, and a ROM has code that loads it, as any program
//! could: then there is no way into the core that only this uses.

use std::ops::Range;

use crate::Hart;
use crate::csr::*;
use crate::harts::Harts;
use crate::platform::{DRAM_BASE, MAX_HARTS};

/// For each hart its code and its values, after the code that they begin with.
const PART: u64 = 0x1000;

/// The ROM is just below memory, for its last jump: see `last_instruction`.
pub const ROM: Range<u64> = DRAM_BASE - (1 + MAX_HARTS as u64) * PART..DRAM_BASE;

/// Where the values are in a hart's part.
const VALUES: u64 = PART / 2;

/// A hart that cannot be handed over yet can be soon.
const SOON: u64 = 10_000;

/// All that the core has but for two. `mcountinhibit` stops the counters until all else is in
/// place, and `mstatus` comes after it, as there may be interrupts from then on. Of `mip` it
/// is what software has written, which `menvcfg` can make read-only.
const CSRS: [u16; 27] = [
    FCSR,
    MIP,
    MENVCFG,
    SENVCFG,
    MCOUNTEREN,
    SCOUNTEREN,
    MHPMEVENT3,
    MHPMEVENT3 + 1,
    MHPMCOUNTER3,
    MHPMCOUNTER3 + 1,
    MTVEC,
    STVEC,
    MSCRATCH,
    SSCRATCH,
    MCAUSE,
    SCAUSE,
    MTVAL,
    STVAL,
    MEPC,
    SEPC,
    SATP,
    MEDELEG,
    MIDELEG,
    STIMECMP,
    MIE,
    MCYCLE,
    MINSTRET,
];

/// Instructions of the code that `minstret` counts, from the one that writes `mcountinhibit`.
const COUNTED: u64 = 9;

const T0: u32 = 5;
const T1: u32 = 6;

fn ld(rd: u32, base: u32, offset: usize) -> u32 {
    (offset as u32) << 20 | base << 15 | 0b011 << 12 | rd << 7 | 0x03
}

fn fld(rd: u32, base: u32, offset: usize) -> u32 {
    (offset as u32) << 20 | base << 15 | 0b011 << 12 | rd << 7 | 0x07
}

fn csrw(csr: u16, rs: u32) -> u32 {
    (csr as u32) << 20 | rs << 15 | 0b001 << 12 | 0x73
}

/// `j`, or None if it does not reach.
fn jump(from: u64, to: u64) -> Option<u32> {
    let offset = to.wrapping_sub(from) as i64;
    let reaches = (-(1 << 20)..1 << 20).contains(&offset);
    let bits = |low: u32, count: u32| (offset >> low) as u32 & ((1 << count) - 1);
    let insn = bits(20, 1) << 31 | bits(1, 10) << 21 | bits(11, 1) << 20 | bits(12, 8) << 12;
    reaches.then_some(insn | 0x6f)
}

/// Goes on with the program, with all its registers as they are to be.
///
/// MRET goes anywhere, but it needs `mepc` and some fields of `mstatus`. They have no meaning
/// outside M-mode, as the next trap to it sets them. In M-mode they do have one: there it
/// takes a jump, and one that needs no register does not go far.
fn last_instruction(hart: &Hart, at: u64) -> Option<u32> {
    const MRET: u32 = 0x3020_0073;
    match hart.csrs.privilege {
        // The loads before the last instruction would use the program's addresses.
        Privilege::Machine if hart.csrs.regs[MSTATUS as usize] & MSTATUS_MPRV != 0 => None,
        Privilege::Machine => jump(at, hart.pc),
        _ => Some(MRET),
    }
}

/// The code and values of a hart, or None if it cannot be handed over where it is.
fn part(hart: &Hart, at: u64) -> Option<Vec<u8>> {
    let csr = |addr: u16| match addr {
        MIP => hart.csrs.regs[MIP as usize],
        _ => hart.csrs.peek(addr).unwrap_or(0),
    };
    let mut code: Vec<u32> = Vec::new();
    let mut values: Vec<u64> = Vec::new();
    let mut value = |value: u64| {
        values.push(value);
        8 * (values.len() - 1)
    };
    // T1 has the address of the values.
    code.extend([
        ld(T0, T1, value(MCOUNTINHIBIT_MASK)),
        csrw(MCOUNTINHIBIT, T0),
    ]);
    code.extend([ld(T0, T1, value(MSTATUS_FS_DIRTY)), csrw(MSTATUS, T0)]);
    for (i, f) in (0..).zip(hart.fregs.snapshot()) {
        code.push(fld(i, T1, value(f)));
    }
    for addr in CSRS {
        let new = match (addr, hart.csrs.privilege) {
            (MEPC, Privilege::Supervisor | Privilege::User) => hart.pc,
            (MINSTRET, _) if csr(MCOUNTINHIBIT) & 1 << 2 == 0 => {
                csr(MINSTRET).wrapping_sub(COUNTED)
            }
            _ => csr(addr),
        };
        code.extend([ld(T0, T1, value(new)), csrw(addr, T0)]);
    }
    for (i, x) in (0..).zip(hart.regs.snapshot()) {
        if ![0, T0, T1].contains(&i) {
            code.push(ld(i, T1, value(x)));
        }
    }
    let mut mstatus = csr(MSTATUS);
    if hart.csrs.privilege != Privilege::Machine {
        let interrupts = (mstatus & MSTATUS_MIE != 0) as u64;
        mstatus &= !(MSTATUS_MIE | MSTATUS_MPIE | MSTATUS_MPP_MASK);
        mstatus |= interrupts << MSTATUS_MPIE_SHIFT;
        mstatus |= (hart.csrs.privilege as u64) << MSTATUS_MPP_SHIFT;
    }
    let counted = code.len();
    code.extend([
        ld(T0, T1, value(csr(MCOUNTINHIBIT))),
        csrw(MCOUNTINHIBIT, T0),
    ]);
    // The handlers of interrupts find all as it was, and come back.
    code.extend([ld(T0, T1, value(mstatus)), csrw(MSTATUS, T0)]);
    code.push(ld(T0, T1, value(hart.regs.get(T0 as usize))));
    code.push(ld(T1, T1, value(hart.regs.get(T1 as usize))));
    // These loads finish before the program's first instruction comes into the pipeline, so
    // that whoever watches it sees the program's registers.
    const NOP: u32 = 0x13;
    code.extend([NOP; 3]);
    code.push(last_instruction(hart, at + 4 * code.len() as u64)?);
    // The first of these is the load.
    assert_eq!(code.len() - counted - 1, COUNTED as usize);

    let mut bytes: Vec<u8> = code.iter().flat_map(|insn| insn.to_le_bytes()).collect();
    assert!(bytes.len() <= VALUES as usize);
    bytes.resize(VALUES as usize, 0);
    bytes.extend(values.iter().flat_map(|value| value.to_le_bytes()));
    assert!(bytes.len() <= PART as usize);
    bytes.resize(PART as usize, 0);
    Some(bytes)
}

/// Makes a system for `RtlCore::new` whose cores go on where these harts are, or a few steps
/// further on, and takes their bus. They must have been narrowed to what the core has.
pub fn hand_over(harts: &mut Harts) -> Result<Hart, String> {
    let at = |id: usize| ROM.start + (1 + id as u64) * PART;
    let mut parts = Vec::new();
    for _ in 0..SOON {
        parts = (0..harts.count())
            .map_while(|id| part(harts.hart(id), at(id)))
            .collect();
        if parts.len() == harts.count() {
            break;
        }
        harts.step();
    }
    if parts.len() < harts.count() {
        let hart = harts.hart(parts.len());
        return Err(format!(
            "The RTL core cannot start at {:x}: in M-mode it can only in the first MiB of memory, \
             and with mstatus.MPRV clear.",
            hart.pc
        ));
    }

    const START: [u32; 6] = [
        0x0000_2317, // auipc t1, 2
        0xf140_22f3, // csrr  t0, mhartid
        0x00c2_9293, // slli  t0, t0, 12
        0x0053_0333, // add   t1, t1, t0
        0x8003_0313, // addi  t1, t1, -2048
        0x8003_0067, // jr    -2048(t1)
    ];
    let mut rom: Vec<u8> = START.iter().flat_map(|insn| insn.to_le_bytes()).collect();
    rom.resize(PART as usize, 0);
    rom.extend(parts.concat());
    rom.resize((ROM.end - ROM.start) as usize, 0);

    let mut system = Hart::new();
    system.bus = harts.take_bus();
    system.bus.insert_ram(ROM.start, rom);
    system.pc = ROM.start;
    Ok(system)
}
