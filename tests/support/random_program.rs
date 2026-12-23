//! Random programs for lockstep runs of the RTL core.
//!
//! The ISA suites check each instruction on chosen operands. These programs
//! look for what the suites do not: sequences, odd operands, reserved
//! encodings, and traps and interrupts at any point. They check nothing
//! themselves; the lockstep reference does.

use riscvalhalla::isa::IsaSubset;
use riscvalhalla::platform::DRAM_BASE;

/// Away from its usual place at 1 << 25, which random operands hit. The
/// simulator lets a misaligned access reach a device whole, and the core splits
/// it, so only the trap handler may use the CLINT.
pub const CLINT_BASE: u64 = 0x5a5a_0000;
const CODE: u64 = DRAM_BASE + 0x1000;
const CODE_INSNS: usize = 3000;
const DATA: u64 = DRAM_BASE + 0x10_0000;
const DATA_SIZE: u64 = 0x1000;

/// Registers random code reads but never writes: a pointer into the data area,
/// and what the trap handler keeps for itself.
const DATA_PTR: u32 = 8;
const T0: u32 = 30;
const T1: u32 = 31;

pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        // SplitMix64, which has no bad seeds.
        Self(seed)
    }

    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }

    fn pick<T: Copy>(&mut self, items: &[T]) -> T {
        items[self.below(items.len() as u64) as usize]
    }

    fn chance(&mut self, percent: u64) -> bool {
        self.below(100) < percent
    }

    /// Mostly values near the edges of some width, where arithmetic goes wrong.
    fn operand(&mut self) -> u64 {
        let value = self.next();
        match self.below(6) {
            0 => value,
            1 => value as i32 as u64,
            2 => value & 0xf,
            3 => (value & 0xf).wrapping_neg(),
            4 => (1u64 << (value & 63)).wrapping_sub(value >> 63),
            _ => (i64::MIN as u64) >> (value & 1) * 32,
        }
    }
}

fn r_type(funct7: u32, rs2: u32, rs1: u32, funct3: u32, rd: u32, opcode: u32) -> u32 {
    funct7 << 25 | rs2 << 20 | rs1 << 15 | funct3 << 12 | rd << 7 | opcode
}

fn i_type(imm: i32, rs1: u32, funct3: u32, rd: u32, opcode: u32) -> u32 {
    (imm as u32 & 0xfff) << 20 | rs1 << 15 | funct3 << 12 | rd << 7 | opcode
}

fn s_type(imm: i32, rs2: u32, rs1: u32, funct3: u32) -> u32 {
    let imm = imm as u32;
    (imm >> 5 & 0x7f) << 25 | rs2 << 20 | rs1 << 15 | funct3 << 12 | (imm & 0x1f) << 7 | 0x23
}

fn b_type(imm: i32, rs2: u32, rs1: u32, funct3: u32) -> u32 {
    let imm = imm as u32;
    (imm >> 12 & 1) << 31
        | (imm >> 5 & 0x3f) << 25
        | rs2 << 20
        | rs1 << 15
        | funct3 << 12
        | (imm >> 1 & 0xf) << 8
        | (imm >> 11 & 1) << 7
        | 0x63
}

fn jal(imm: i32, rd: u32) -> u32 {
    let imm = imm as u32;
    (imm >> 20 & 1) << 31
        | (imm >> 1 & 0x3ff) << 21
        | (imm >> 11 & 1) << 20
        | (imm >> 12 & 0xff) << 12
        | rd << 7
        | 0x6f
}

fn csr(funct3: u32, addr: u16, rs1: u32, rd: u32) -> u32 {
    (addr as u32) << 20 | rs1 << 15 | funct3 << 12 | rd << 7 | 0x73
}

const CSRRW: u32 = 1;
const CSRRS: u32 = 2;
const CSRRC: u32 = 3;

/// Code under construction. Branches to labels are avoided by writing the
/// handler in a fixed shape and patching offsets where it is built.
struct Asm(Vec<u32>);

impl Asm {
    fn push(&mut self, insn: u32) {
        self.0.push(insn);
    }

    /// Loads an address in the low 2 GiB or in DRAM, zero-extended.
    fn li(&mut self, rd: u32, value: u64) {
        assert!(value <= u32::MAX as u64);
        let low = (value as i32) << 20 >> 20;
        let high = (value as u32).wrapping_sub(low as u32);
        self.push(high & 0xffff_f000 | rd << 7 | 0x37);
        self.push(i_type(low, rd, 0, rd, 0x1b));
        // Clear the sign extension.
        self.push(r_type(0, 32 & 31, rd, 1, rd, 0x13) | 1 << 25);
        self.push(r_type(0, 32 & 31, rd, 5, rd, 0x13) | 1 << 25);
    }
}

/// Steps past the instruction that trapped, or disarms the interrupt. After an
/// ecall it returns in a mode taken from the caller's x10.
fn trap_handler() -> Asm {
    const LOAD: u32 = 0x03;
    const OP_IMM: u32 = 0x13;
    let mut a = Asm(Vec::new());
    // MPRV would redirect the handler's own accesses.
    a.li(T0, 1 << 17);
    a.push(csr(CSRRC, 0x300, T0, 0));
    a.push(csr(CSRRS, 0x342, 0, T0));

    // if (mcause < 0) goto interrupt
    let to_interrupt = a.0.len();
    a.push(0);
    // if (mcause == 1 || mcause == 12) goto restart: there is no instruction
    a.push(i_type(-1, T0, 0, T1, OP_IMM));
    let to_restart_1 = a.0.len();
    a.push(0);
    a.push(i_type(-12, T0, 0, T1, OP_IMM));
    let to_restart_2 = a.0.len();
    a.push(0);

    // mepc += the instruction's length
    a.push(csr(CSRRS, 0x341, 0, T0));
    a.push(i_type(0, T0, 5, T1, LOAD));
    a.push(i_type(3, T1, 7, T1, OP_IMM));
    a.push(i_type(3, T1, 3, T1, OP_IMM)); // 1 if compressed
    a.push(i_type(1, T1, 1, T1, OP_IMM));
    a.push(i_type(4, T0, 0, T0, OP_IMM));
    a.push(r_type(0x20, T1, T0, 0, T0, 0x33));
    a.push(csr(CSRRW, 0x341, T0, 0));

    // if (mcause is an ecall) mstatus.MPP = x10
    a.push(csr(CSRRS, 0x342, 0, T0));
    a.push(i_type(-8, T0, 0, T0, OP_IMM));
    a.push(i_type(4, T0, 3, T0, OP_IMM));
    let past_mode = a.0.len();
    a.push(0);
    a.li(T0, 0x1800);
    a.push(csr(CSRRC, 0x300, T0, 0));
    a.push(i_type(11, 10, 1, T1, OP_IMM));
    a.push(r_type(0, T1, T0, 7, T1, 0x33));
    a.push(csr(CSRRS, 0x300, T1, 0));
    let out = a.0.len();
    a.push(0x3020_0073);

    let restart = a.0.len();
    a.li(T0, CODE);
    a.push(csr(CSRRW, 0x341, T0, 0));
    a.push(0x3020_0073);

    // Clear msip and set the timer a little ahead.
    let interrupt = a.0.len();
    a.li(T0, CLINT_BASE);
    a.push(s_type(0, 0, T0, 2));
    a.li(T0, CLINT_BASE + 0xbff8);
    a.push(i_type(0, T0, 3, T1, LOAD));
    a.push(i_type(200, T1, 0, T1, OP_IMM));
    a.li(T0, CLINT_BASE + 0x4000);
    a.push(s_type(0, T1, T0, 3));
    // Leave no pointer to the CLINT behind.
    a.push(i_type(0, 0, 0, T0, OP_IMM));
    a.push(0x3020_0073);

    let offset = |from: usize, to: usize| (to as i32 - from as i32) * 4;
    a.0[to_interrupt] = b_type(offset(to_interrupt, interrupt), 0, T0, 4);
    a.0[to_restart_1] = b_type(offset(to_restart_1, restart), 0, T1, 0);
    a.0[to_restart_2] = b_type(offset(to_restart_2, restart), 0, T1, 0);
    a.0[past_mode] = b_type(offset(past_mode, out), 0, T0, 0);
    a
}

/// CSRs random code may write without losing control of the program.
const WRITABLE_CSRS: &[u16] = &[
    0x300, 0x304, 0x306, 0x30a, 0x320, 0x340, 0x342, 0x343, 0x344, 0xb00, 0xb02,
];

const READABLE_CSRS: &[u16] = &[
    0x301, 0x305, 0xb03, 0x323, 0xc00, 0xc01, 0xc02, 0xc03, 0xf11, 0xf12, 0xf13, 0xf14, 0xf15,
    0x3a0, 0x7a0, 0x100, 0x180, 0x001, 0x600,
];

struct Generator<'a> {
    rng: &'a mut Rng,
    isa: IsaSubset,
}

impl Generator<'_> {
    fn reg(&mut self) -> u32 {
        self.rng.below(32) as u32
    }

    fn rd(&mut self) -> u32 {
        loop {
            let rd = self.reg();
            if !matches!(rd, DATA_PTR | T0 | T1) {
                return rd;
            }
        }
    }

    fn imm(&mut self) -> i32 {
        self.rng.next() as i32 >> 20
    }

    /// An offset that keeps an access of any size inside the data area, whose
    /// pointer is at its middle.
    fn data_offset(&mut self) -> i32 {
        let offset = self.rng.below(2 * 0x3f8) as i32 - 0x3f8;
        // Mostly aligned, as programs are.
        if self.rng.chance(70) { offset & !7 } else { offset }
    }

    /// A short distance ahead, in whole instructions.
    fn forward(&mut self) -> i32 {
        4 * (1 + self.rng.below(12) as i32)
    }

    fn insn(&mut self) -> u32 {
        let (rd, rs1, rs2) = (self.rd(), self.reg(), self.reg());
        let funct3 = self.rng.below(8) as u32;
        match self.rng.below(100) {
            0..=24 => {
                let opcode = self.rng.pick(&[0x33, 0x33, 0x3b]);
                let funct7 = match self.rng.below(10) {
                    0..=3 => 0,
                    4..=5 => 0x20,
                    6..=8 => 1,
                    _ => self.rng.below(128) as u32,
                };
                r_type(funct7, rs2, rs1, funct3, rd, opcode)
            }
            25..=44 => {
                let imm = match funct3 {
                    1 | 5 if self.rng.chance(95) => {
                        let shamt = self.rng.below(64) as i32;
                        shamt | if self.rng.chance(50) { 0x400 } else { 0 }
                    }
                    _ => self.imm(),
                };
                i_type(imm, rs1, funct3, rd, self.rng.pick(&[0x13, 0x13, 0x1b]))
            }
            45..=48 => (self.rng.next() as u32 & 0xffff_f000) | rd << 7 | self.rng.pick(&[0x37, 0x17]),
            49..=58 => i_type(self.data_offset(), DATA_PTR, funct3, rd, 0x03),
            59..=68 => s_type(self.data_offset(), rs2, DATA_PTR, funct3 & 3),
            69 => s_type(self.data_offset(), rs2, DATA_PTR, funct3),
            70 => i_type(self.imm(), rs1, funct3, rd, 0x03),
            71..=78 => b_type(self.forward(), rs2, rs1, funct3),
            79..=80 => jal(self.forward(), rd),
            // The reference does not fault on targets that only C aligns.
            81 if self.isa.c => i_type(self.imm(), rs1, 0, rd, 0x67),
            81..=86 => self.amo(rd, rs2),
            87..=92 => csr(
                self.rng.pick(&[1, 2, 3, 5, 6, 7]),
                self.rng.pick(WRITABLE_CSRS),
                rs1,
                rd,
            ),
            93 => csr(
                self.rng.pick(&[2, 3, 6, 7]),
                self.rng.pick(READABLE_CSRS),
                self.rng.pick(&[0, 0, 0, rs1]),
                rd,
            ),
            94..=95 => 0x0000_0073,
            96 => self.rng.pick(&[
                0x0010_0073, // ebreak
                0x0000_100f, // fence.i
                0x0ff0_000f, // fence
                0x3020_0073, // mret
                0x1020_0073, // sret
                0x1200_0073, // sfence.vma
                0x1050_0073, // wfi
            ]),
            _ => match (self.rng.next() as u32 & !(31 << 7)) | rd << 7 | 3 {
                insn if !self.isa.c && matches!(insn & 0x7f, 0x63 | 0x67 | 0x6f) => u32::MAX,
                insn => insn,
            },
        }
    }

    fn amo(&mut self, rd: u32, rs2: u32) -> u32 {
        // The address has no offset, so all AMOs contend for one doubleword.
        // That is what makes some SCs succeed.
        let funct5 = self.rng.pick(&[0, 1, 2, 2, 2, 3, 3, 3, 4, 8, 12, 16, 20, 24, 28]);
        let rs2 = if funct5 == 2 { 0 } else { rs2 };
        let aq_rl = self.rng.below(4) as u32;
        let rs1 = if self.rng.chance(95) { DATA_PTR } else { rd };
        r_type(funct5 << 2 | aq_rl, rs2, rs1, self.rng.pick(&[2, 3]), rd, 0x2f)
    }

    /// A compressed instruction, or `None` if this one would write a reserved
    /// register or reach outside the data area.
    fn compressed(&mut self) -> Option<u16> {
        let raw = self.rng.next() as u16;
        let quadrant = raw & 3;
        let funct3 = raw >> 13;
        let rd = (raw >> 7 & 31) as u32;
        let reserved = |r: u32| matches!(r, DATA_PTR | T0 | T1);
        match (quadrant, funct3) {
            (3, _) => None,
            // Loads and stores: make x8, the data pointer, their base.
            (0, 1..) => (raw >> 2 & 7 != 0 || funct3 >= 4).then_some(raw & !(7 << 7)),
            (0, _) => (raw >> 2 & 7 != 0).then_some(raw),
            (1, 4) => (raw >> 7 & 7 != 0).then_some(raw),
            // Jumps and branches go forward by 8 or 16 bytes.
            (1, 5) => Some(0xa001 | self.rng.pick(&[0x20, 0x08, 0x10])),
            (1, 6 | 7) => Some(raw & 0xe381 | self.rng.pick(&[0x08, 0x10, 0x800])),
            // sp points at the data area too, but random code may have moved it.
            _ => (!reserved(rd)).then_some(raw),
        }
    }

    fn code(&mut self) -> Vec<u8> {
        let mut code = Vec::new();
        for _ in 0..CODE_INSNS {
            // In pairs, so that branches in units of four bytes mostly land on
            // instructions. Sometimes not, to misalign what follows.
            if self.isa.c && self.rng.chance(40) {
                let count = if self.rng.chance(90) { 2 } else { 1 };
                for _ in 0..count {
                    let insn = loop {
                        if let Some(insn) = self.compressed() {
                            break insn;
                        }
                    };
                    code.extend(insn.to_le_bytes());
                }
            } else {
                code.extend(self.insn().to_le_bytes());
            }
        }
        code
    }
}

/// The program as (address, bytes) pieces. It starts at `DRAM_BASE` and never
/// ends.
pub fn random_program(rng: &mut Rng, isa: IsaSubset) -> Vec<(u64, Vec<u8>)> {
    const HANDLER: u64 = DRAM_BASE + 0x400;
    let mut start = Asm(Vec::new());
    start.li(T0, HANDLER);
    start.push(csr(CSRRW, 0x305, T0, 0));
    start.li(T0, CLINT_BASE + 0x4000);
    start.push(i_type(500, 0, 0, T1, 0x13));
    start.push(s_type(0, T1, T0, 3));
    start.li(T0, CODE);
    start.push(csr(CSRRW, 0x341, T0, 0));
    start.li(DATA_PTR, DATA);
    for reg in (1..30).filter(|&r| r != DATA_PTR) {
        start.push(i_type(8 * reg as i32, DATA_PTR, 3, reg, 0x03));
    }
    start.li(DATA_PTR, DATA + DATA_SIZE / 2);
    start.push(0x3020_0073);

    let mut code = Generator { rng, isa }.code();
    code.resize(code.len().next_multiple_of(4), 0xff);
    // Forward jumps near the end may pass the jump back; they land here.
    let landing = [0xff; 64];
    let end = CODE + code.len() as u64;
    code.extend(jal((CODE as i64 - end as i64) as i32, 0).to_le_bytes());
    code.extend(landing);

    let data = (0..DATA_SIZE / 8).flat_map(|_| rng.operand().to_le_bytes()).collect();
    let bytes = |a: Asm| a.0.iter().flat_map(|i| i.to_le_bytes()).collect::<Vec<u8>>();
    vec![
        (DRAM_BASE, bytes(start)),
        (HANDLER, bytes(trap_handler())),
        (CODE, code),
        (DATA, data),
    ]
}
