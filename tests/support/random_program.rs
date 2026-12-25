//! Random programs for lockstep runs of the RTL core.
//!
//! The ISA suites check each instruction on chosen operands. These programs
//! look for what the suites do not: sequences, odd operands, reserved
//! encodings, traps and interrupts at any point, and page tables that change
//! under the program. They check nothing themselves; the lockstep reference
//! does.
//!
//! The random code runs in any mode and at any time under one of four address
//! spaces, or none. When it traps, a handler moves it on and now and then
//! changes what it runs under. Delegated traps go to an S-mode handler that asks
//! the M-mode one to do the same.
//!
//! Several harts can run one program. They share everything but what the handler keeps
//! in `SCRATCH`, so they overwrite each other's data, code and page tables, with no more
//! fences than one hart would need.
//!
//! With memory tagging, U-mode has a table of tags too, most of which match its data
//! pointers. The handler changes the CSRs for it each time that it returns to U-mode.

use std::collections::HashMap;

use riscvalhalla::platform::DRAM_BASE;

/// The devices are away from where random operands are likely to reach. The
/// simulator lets a misaligned access reach a device whole, and the core splits
/// it, so only the trap handler may use them.
pub const CLINT_BASE: u64 = 0x5a5a_0000;
pub const PLIC_BASE: u64 = 0x5c00_0000;
/// Its transmitter is always ready, which raises the PLIC's inputs.
pub const UART_BASE: u64 = 0x5b5b_0000;
pub const UART_IRQ: u32 = 10;

/// Up to `CODE`. A trap in here means that the program has destroyed it.
pub const HANDLER: u64 = DRAM_BASE + 0x400;
/// On an even page, so that a PTE off by one page still points into the code.
pub const CODE: u64 = DRAM_BASE + 0x2000;
const CODE_INSNS: usize = 3000;
const CODE_PAGES: u64 = 4;
/// Two pages. The data pointer is at the boundary.
const DATA: u64 = DRAM_BASE + 0x10_0000;
const DATA_POINTER: u64 = DATA + PAGE;
const S_HANDLER: u64 = DATA + 2 * PAGE;
/// Where the S-mode handler returns; it fills the space before that with ecalls.
const S_RETURN: u64 = S_HANDLER + 0x800;
/// The random state and saved registers of the M-mode handler, for each hart, then its
/// tables.
const SCRATCH: u64 = DATA + 3 * PAGE;
const SCRATCH_BITS: u32 = 7;
/// After the registers, the addresses of the hart's own msip, mtimecmp and first PLIC
/// enables, and of the msip that it sets, which is another hart's if there is one.
const MSIP: i32 = 0x40;
const MTIMECMP: i32 = 0x48;
const ENABLES: i32 = 0x50;
const MSIP_TO_SET: i32 = 0x58;
/// What these CSRs start with.
const MENVCFG: i32 = 0x60;
const SENVCFG: i32 = 0x68;
const TABLES: u64 = DATA + 4 * PAGE;
/// Off a superpage boundary, so that no pointer to one makes a valid superpage.
const PAGE_TABLES: u64 = DRAM_BASE + 0x20_1000;
const PAGE: u64 = 0x1000;

/// Two pages of tags. The second has those of the data, and the first those of what is
/// before it.
const TAGS: u64 = DRAM_BASE + 0x11_7000;
/// Values of svittu that lead there, with paging and without.
const PAGED_TABLE: u64 = 0x10_0000_0000;
const BARE_TABLE: u64 = TAGS + PAGE - (DATA >> 5);
/// What most tags are.
const TAG: u64 = 5;
/// Mostly a pointer made from DATA_PTR, with another offset or tag. Other instructions
/// write to it too, so nothing may store through it.
const TAG_PTR: u32 = 9;

/// U-mode has its own window on the same memory, since S-mode cannot run its
/// pages.
const USER_WINDOW: u64 = 0x4000_0000;

/// Registers random code reads but never writes: a pointer into the data area,
/// and what the trap handler keeps for itself. It leaves the satp of some address
/// space in T1.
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
            _ => (i64::MIN as u64) >> ((value & 1) * 32),
        }
    }

    /// A single or a double. Most are near 1, so that sums cancel and products stay
    /// numbers, and the rest near the ends of the exponents.
    fn float(&mut self, double: bool) -> u64 {
        let (fraction, bias) = if double { (52, 1023) } else { (23, 127) };
        let max = 2 * bias + 1;
        let exp = match self.below(16) {
            0 => 0,
            1 => max,
            2 => 1 + self.below(2),
            3 => max - 1 - self.below(2),
            4 => self.below(max),
            5 => self.below(fraction),
            6..=8 => bias + self.below(66),
            _ => bias - 4 + self.below(8),
        };
        // Few bits, so that some results are exact.
        let bits = self.next() & (1 << fraction) - 1;
        let bits = match self.below(4) {
            0 => 0,
            1 => bits & !0 << (fraction - 3),
            2 => bits | (1 << (fraction - 1)) - 1,
            _ => bits,
        };
        let value = self.below(2) << if double { 63 } else { 31 } | exp << fraction | bits;
        if double {
            value
        } else {
            0xffff_ffff << 32 | value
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

/// A fused multiply-add, or with `rs3` holding `funct5`, the rest of floating point.
fn r4_type(rs3: u32, fmt: u32, rs2: u32, rs1: u32, rm: u32, rd: u32, opcode: u32) -> u32 {
    r_type(rs3 << 2 | fmt, rs2, rs1, rm, rd, opcode)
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

const LOAD: u32 = 0x03;
const LOAD_FP: u32 = 0x07;
const OP_FP: u32 = 0x53;
const OP_IMM: u32 = 0x13;
const OP: u32 = 0x33;
const OP_SYSTEM: u32 = 0x73;
const ADD: u32 = 0;
const SLL: u32 = 1;
const SLTU: u32 = 3;
const XOR: u32 = 4;
const SRL: u32 = 5;
const OR: u32 = 6;
const AND: u32 = 7;
const BEQ: u32 = 0;
const BNE: u32 = 1;
const BLT: u32 = 4;
const ECALL: u32 = 0x0000_0073;
const SRET: u32 = 0x1020_0073;
const MRET: u32 = 0x3020_0073;
const SFENCE_VMA: u32 = 0x1200_0073;

/// Code under construction.
#[derive(Default)]
struct Asm {
    code: Vec<u32>,
    labels: HashMap<&'static str, usize>,
    /// Branches and jumps to give their offsets at the end.
    fixups: Vec<(usize, &'static str)>,
}

impl Asm {
    fn push(&mut self, insn: u32) {
        self.code.push(insn);
    }

    fn label(&mut self, name: &'static str) {
        assert!(self.labels.insert(name, self.code.len()).is_none());
    }

    fn branch(&mut self, funct3: u32, rs1: u32, rs2: u32, to: &'static str) {
        self.fixups.push((self.code.len(), to));
        self.push(b_type(0, rs2, rs1, funct3));
    }

    fn jump(&mut self, link: u32, to: &'static str) {
        self.fixups.push((self.code.len(), to));
        self.push(jal(0, link));
    }

    fn ret(&mut self, link: u32) {
        self.push(i_type(0, link, 0, 0, 0x67));
    }

    fn op(&mut self, funct3: u32, rd: u32, rs1: u32, rs2: u32) {
        self.push(r_type(0, rs2, rs1, funct3, rd, OP));
    }

    fn op_imm(&mut self, funct3: u32, rd: u32, rs1: u32, imm: i32) {
        self.push(i_type(imm, rs1, funct3, rd, OP_IMM));
    }

    fn ld(&mut self, rd: u32, offset: i32, rs1: u32) {
        self.push(i_type(offset, rs1, 3, rd, LOAD));
    }

    fn sd(&mut self, rs2: u32, offset: i32, rs1: u32) {
        self.push(s_type(offset, rs2, rs1, 3));
    }

    fn csrr(&mut self, rd: u32, addr: u16) {
        self.push(csr(CSRRS, addr, 0, rd));
    }

    /// `rd` = bits `[low, low + width)` of `rs1`.
    fn field(&mut self, rd: u32, rs1: u32, low: i32, width: u32) {
        self.op_imm(SLL, rd, rs1, 64 - width as i32 - low);
        self.op_imm(SRL, rd, rd, 64 - width as i32);
    }

    /// Loads a 32-bit value, zero-extended.
    fn li(&mut self, rd: u32, value: u64) {
        assert!(value <= u32::MAX as u64);
        let low = (value as i32) << 20 >> 20;
        let high = (value as u32).wrapping_sub(low as u32);
        self.push(high & 0xffff_f000 | rd << 7 | 0x37);
        self.push(i_type(low, rd, 0, rd, 0x1b));
        self.field(rd, rd, 0, 32);
    }

    fn finish(mut self) -> Vec<u8> {
        for (at, to) in self.fixups {
            let offset = (self.labels[to] as i32 - at as i32) * 4;
            let insn = self.code[at];
            self.code[at] |= if insn & 0x7f == 0x63 {
                b_type(offset, 0, 0, 0)
            } else {
                jal(offset, 0)
            };
        }
        self.code.iter().flat_map(|i| i.to_le_bytes()).collect()
    }
}

// The handler's tables, by offset from `TABLES`.
const SATPS: i32 = 0;
const MEDELEGS: i32 = 0x40;
const MIDELEGS: i32 = 0x80;
const MIES: i32 = 0xc0;
/// Data pointers for U-mode, then as many for S-mode.
const POINTERS: i32 = 0x100;
/// Defects to give a PTE, for each kind. Half are none.
const FLIPS: i32 = 0x200;
/// Values of svittu for U-mode without paging, and then as many for with it.
const SVITTUS: i32 = 0x500;
/// senvcfg.
const SENVCFGS: i32 = 0x580;
/// senvmtagexclude0, and in the top four bits the tag of a data pointer without paging.
const EXCLUDES: i32 = 0x5c0;
/// PTEs to change, each a `Slot`.
const SLOTS: i32 = 0x600;
const SLOT_COUNT: usize = 64;

/// Steps past the instruction that trapped, or disarms the interrupt. An ecall,
/// and now and then another trap, returns in a random mode. Each trap may also change address space, delegation,
/// a PTE, or what interrupts are pending.
fn trap_handler(zimt: bool) -> Asm {
    // x1 to x7 are saved. These two hold the same thing throughout.
    const RANDOM: u32 = 5;
    const TABLE: u32 = 7;
    const LINK: u32 = 6;
    let mut a = Asm::default();
    // The table for vectored interrupts.
    for _ in 0..32 {
        a.jump(0, "main");
    }
    a.label("main");
    for reg in 1..8 {
        a.sd(reg, 8 * reg as i32, T0);
    }
    // MPRV would redirect the handler's own accesses.
    a.li(1, 1 << 17);
    a.push(csr(CSRRC, 0x300, 1, 0));
    a.ld(RANDOM, 0, T0);
    for (shift, by) in [(SLL, 13), (SRL, 7), (SLL, 17)] {
        a.op_imm(shift, 1, RANDOM, by);
        a.op(XOR, RANDOM, RANDOM, 1);
    }
    a.sd(RANDOM, 0, T0);
    a.li(TABLE, TABLES);

    a.csrr(1, 0x342);
    a.csrr(2, 0x341);
    a.branch(BLT, 1, 0, "interrupt");
    // An ecall from the S-mode handler?
    a.op_imm(ADD, 4, 1, -9);
    a.branch(BNE, 4, 0, "direct");
    a.li(3, S_HANDLER);
    a.op(XOR, 4, 2, 3);
    a.op_imm(SRL, 4, 4, 11);
    a.branch(BNE, 4, 0, "direct");

    a.csrr(1, 0x142);
    a.csrr(2, 0x141);
    a.branch(BLT, 1, 0, "s_interrupt");
    a.jump(LINK, "advance");
    a.jump(LINK, "act");
    a.csrr(3, 0x100);
    a.field(3, 3, 8, 1);
    a.jump(LINK, "rebase");
    a.push(csr(CSRRW, 0x141, 2, 0));
    a.label("s_return");
    a.li(3, S_RETURN);
    a.push(csr(CSRRW, 0x341, 3, 0));
    a.jump(0, "out");
    a.label("s_interrupt");
    a.li(3, 0x2222);
    a.push(csr(CSRRC, 0x344, 3, 0));
    a.ld(3, ENABLES, T0);
    a.push(s_type(0x80, 0, 3, 2));
    a.csrr(3, 0xc01);
    a.op_imm(ADD, 3, 3, 300);
    a.push(csr(CSRRW, 0x14d, 3, 0));
    a.jump(0, "s_return");

    a.label("direct");
    a.jump(LINK, "advance");
    // The code often turns floating point off. Mostly turn it on again.
    a.li(3, 3 << 13);
    a.op(AND, 3, 3, RANDOM);
    a.push(csr(CSRRS, 0x300, 3, 0));
    a.op_imm(ADD, 4, 1, -8);
    a.op_imm(SLTU, 4, 4, 4);
    a.branch(BNE, 4, 0, "new_mode");
    a.field(4, RANDOM, 56, 2);
    a.branch(BNE, 4, 0, "same_mode");
    a.label("new_mode");
    a.li(3, 0x1800);
    a.push(csr(CSRRC, 0x300, 3, 0));
    a.op(AND, 3, 3, RANDOM);
    a.push(csr(CSRRS, 0x300, 3, 0));
    a.label("same_mode");
    a.jump(LINK, "act");
    a.csrr(3, 0x300);
    a.field(3, 3, 11, 2);
    a.jump(LINK, "rebase");
    a.push(csr(CSRRW, 0x341, 2, 0));
    // Sometimes let M-mode run with MPRV.
    a.op_imm(ADD, 3, 3, -3);
    a.branch(BNE, 3, 0, "out");
    a.field(3, RANDOM, 58, 1);
    a.op_imm(SLL, 3, 3, 17);
    a.push(csr(CSRRS, 0x300, 3, 0));
    a.label("out");
    a.field(1, RANDOM, 61, 3);
    a.op_imm(SLL, 1, 1, 3);
    a.op(ADD, 1, 1, TABLE);
    a.ld(T1, SATPS, 1);
    for reg in 1..8 {
        a.ld(reg, 8 * reg as i32, T0);
    }
    a.push(MRET);

    // Quiet every source, and set the timer a little ahead.
    a.label("interrupt");
    a.li(1, 0x2222);
    a.push(csr(CSRRC, 0x344, 1, 0));
    a.ld(1, ENABLES, T0);
    a.push(s_type(0, 0, 1, 2));
    a.push(s_type(0x80, 0, 1, 2));
    a.ld(1, MSIP, T0);
    a.push(s_type(0, 0, 1, 2));
    a.li(1, CLINT_BASE + 0xbff8);
    a.ld(2, 0, 1);
    a.field(3, RANDOM, 40, 9);
    a.op(ADD, 2, 2, 3);
    a.op_imm(ADD, 2, 2, 50);
    a.ld(1, MTIMECMP, T0);
    a.sd(2, 0, 1);
    // The same for stimecmp, a little later.
    a.op_imm(ADD, 2, 2, 77);
    a.push(csr(CSRRW, 0x14d, 2, 0));
    a.jump(0, "out");

    // Given a cause in x1 and pc in x2, makes x2 the physical address of the
    // next instruction to run.
    a.label("advance");
    a.field(2, 2, 0, 24);
    a.li(3, DRAM_BASE);
    a.op(OR, 2, 2, 3);
    // There is no instruction after a fetch fault, nor in the S-mode handler,
    // whose sret can trap. Start again somewhere.
    for cause in [1, 12] {
        a.op_imm(ADD, 3, 1, -cause);
        a.branch(BEQ, 3, 0, "restart");
    }
    a.li(3, S_HANDLER);
    a.op(XOR, 3, 3, 2);
    a.op_imm(SRL, 3, 3, 12);
    a.branch(BEQ, 3, 0, "restart");
    a.push(i_type(0, 2, 5, 3, LOAD));
    a.op_imm(AND, 3, 3, 3);
    a.op_imm(SLTU, 3, 3, 3); // 1 if compressed
    a.op_imm(SLL, 3, 3, 1);
    a.op_imm(ADD, 2, 2, 4);
    a.push(r_type(0x20, 3, 2, 0, 2, OP));
    a.ret(LINK);
    a.label("restart");
    a.li(2, 1 << 22); // TSR
    a.push(csr(CSRRC, 0x300, 2, 0));
    a.li(2, CODE);
    a.field(3, RANDOM, 33, 11);
    a.op_imm(SLL, 3, 3, 2);
    a.op(ADD, 2, 2, 3);
    a.ret(LINK);

    // Given a mode in x3 and a physical pc in x2, moves the pc to that mode's
    // window, and chooses the data pointer.
    a.label("rebase");
    a.li(DATA_PTR, DATA_POINTER);
    a.csrr(4, 0x180);
    a.branch(BEQ, 4, 0, "rebased");
    a.op_imm(ADD, 4, 3, -3);
    a.branch(BEQ, 4, 0, "rebased");
    a.field(4, RANDOM, 20, 4);
    a.op_imm(SLL, 1, 3, 4);
    a.op(ADD, 4, 4, 1);
    a.op_imm(SLL, 4, 4, 3);
    a.op(ADD, 4, 4, TABLE);
    a.ld(DATA_PTR, POINTERS, 4);
    a.branch(BNE, 3, 0, "rebased");
    a.li(4, DRAM_BASE ^ USER_WINDOW);
    a.op(XOR, 2, 2, 4);
    a.label("rebased");
    if zimt {
        // M-mode can make U-mode's accesses with MPRV.
        a.op_imm(ADD, 1, 3, -1);
        a.branch(BEQ, 1, 0, "no_tags");
        // MXR turns the checks off, but not CHECKTAG.
        a.li(1, 1 << 19);
        a.push(csr(CSRRC, 0x300, 1, 0));
        a.op_imm(SRL, 4, RANDOM, 9);
        a.op(AND, 4, 4, RANDOM);
        a.op(AND, 1, 1, 4);
        a.push(csr(CSRRS, 0x300, 1, 0));
        a.csrr(4, 0x180);
        a.op(SLTU, 4, 0, 4);
        a.op_imm(SLL, 4, 4, 3);
        a.field(1, RANDOM, 36, 3);
        a.op(ADD, 4, 4, 1);
        a.op_imm(SLL, 4, 4, 3);
        a.op(ADD, 4, 4, TABLE);
        a.ld(4, SVITTUS, 4);
        a.push(csr(CSRRW, 0x5c0, 4, 0));
        a.field(4, RANDOM, 6, 3);
        a.op_imm(SLL, 4, 4, 3);
        a.op(ADD, 4, 4, TABLE);
        a.ld(1, SENVCFGS, 4);
        a.push(csr(CSRRW, 0x10a, 1, 0));
        a.ld(1, EXCLUDES, 4);
        a.push(csr(CSRRW, 0x5c1, 1, 0));
        a.csrr(4, 0x180);
        a.branch(BNE, 4, 0, "no_tags");
        a.branch(BEQ, 3, 0, "tag_pointer");
        // Whether "direct" will turn MPRV on.
        a.field(4, RANDOM, 58, 1);
        a.branch(BEQ, 4, 0, "no_tags");
        // MTAG_I.
        a.op_imm(SLL, 4, 4, 40);
        a.push(csr(CSRRC, 0x300, 4, 0));
        a.op(AND, 4, 4, RANDOM);
        a.push(csr(CSRRS, 0x300, 4, 0));
        a.label("tag_pointer");
        a.op_imm(SRL, 1, 1, 60);
        a.op_imm(SLL, 1, 1, 60);
        a.op(OR, DATA_PTR, DATA_PTR, 1);
        a.label("no_tags");
    }
    a.ret(LINK);

    // Keeps x2.
    a.label("act");
    a.field(3, RANDOM, 24, 3);
    a.field(4, RANDOM, 27, 3);
    a.op_imm(SLL, 4, 4, 3);
    a.op(ADD, 4, 4, TABLE);
    a.op_imm(ADD, 3, 3, -2);
    a.branch(BLT, 3, 0, "acted");
    a.op_imm(ADD, 3, 3, -2);
    a.branch(BLT, 3, 0, "new_space");
    a.op_imm(ADD, 3, 3, -1);
    a.branch(BLT, 3, 0, "delegate");
    a.op_imm(ADD, 3, 3, -2);
    a.branch(BLT, 3, 0, "flip");

    // Raise some interrupts.
    a.li(1, 0x2222);
    a.op(AND, 1, 1, RANDOM);
    a.push(csr(CSRRS, 0x344, 1, 0));
    a.ld(4, ENABLES, T0);
    a.li(3, 1 << UART_IRQ);
    a.op(AND, 1, RANDOM, 3);
    a.push(s_type(0, 1, 4, 2));
    a.op_imm(SRL, 1, RANDOM, 32);
    a.op(AND, 1, 1, 3);
    a.push(s_type(0x80, 1, 4, 2));
    a.ld(4, MSIP_TO_SET, T0);
    a.field(1, RANDOM, 40, 1);
    a.push(s_type(0, 1, 4, 2));
    // Counters of cycles and of instructions that soon overflow.
    for (event, counter) in [(1, 0), (2, 1)] {
        a.op_imm(ADD, 1, 0, event);
        a.push(csr(CSRRW, 0x323 + counter, 1, 0));
        a.field(1, RANDOM, 42 + 4 * event, 7);
        a.push(r_type(0x20, 1, 0, 0, 1, OP));
        a.push(csr(CSRRW, 0xb03 + counter, 1, 0));
    }
    a.ret(LINK);

    // The spaces have ASIDs of their own, so this needs no fence.
    a.label("new_space");
    a.ld(1, SATPS, 4);
    a.push(csr(CSRRW, 0x180, 1, 0));
    a.label("acted");
    a.ret(LINK);

    a.label("delegate");
    a.ld(1, MEDELEGS, 4);
    a.push(csr(CSRRW, 0x302, 1, 0));
    a.ld(1, MIDELEGS, 4);
    a.push(csr(CSRRW, 0x303, 1, 0));
    a.ld(1, MIES, 4);
    a.push(csr(CSRRW, 0x304, 1, 0));
    a.ret(LINK);

    a.label("flip");
    a.field(3, RANDOM, 30, SLOT_COUNT.ilog2());
    a.op_imm(SLL, 3, 3, 6);
    a.op(ADD, 3, 3, TABLE);
    a.op_imm(ADD, 3, 3, SLOTS);
    a.ld(4, 24, 3);
    a.op_imm(SLL, 4, 4, 5);
    a.field(1, RANDOM, 40, 5);
    a.op(ADD, 4, 4, 1);
    a.op_imm(SLL, 4, 4, 3);
    a.op(ADD, 4, 4, TABLE);
    a.ld(1, FLIPS, 4);
    a.ld(4, 0, 3);
    a.ld(T1, 32, 3);
    a.op(XOR, T1, T1, 1);
    a.sd(T1, 0, 4);
    // Fence with or without the ASID, and with or without the address. A change
    // to a pointer needs a fence of every address.
    a.ld(4, 24, 3);
    a.field(1, RANDOM, 50, 1);
    a.op_imm(SRL, 4, 4, 1);
    a.op(OR, 1, 1, 4);
    a.ld(4, 8, 3);
    a.ld(3, 16, 3);
    a.field(T1, RANDOM, 51, 1);
    a.branch(BNE, 1, 0, "all_addresses");
    a.branch(BNE, T1, 0, "address_and_asid");
    a.push(SFENCE_VMA | 4 << 15);
    a.ret(LINK);
    a.label("address_and_asid");
    a.push(SFENCE_VMA | 3 << 20 | 4 << 15);
    a.ret(LINK);
    a.label("all_addresses");
    a.branch(BNE, T1, 0, "asid");
    a.push(SFENCE_VMA);
    a.ret(LINK);
    a.label("asid");
    a.push(SFENCE_VMA | 3 << 20);
    a.ret(LINK);
    a
}

const PTE_V: u64 = 1 << 0;
const PTE_R: u64 = 1 << 1;
const PTE_W: u64 = 1 << 2;
const PTE_X: u64 = 1 << 3;
const PTE_U: u64 = 1 << 4;
const PTE_G: u64 = 1 << 5;
const PTE_A: u64 = 1 << 6;
const PTE_D: u64 = 1 << 7;
const PTE_RSW: u64 = 1 << 8;
const PTE_PPN_0: u64 = 1 << 10;
const PTE_PPN_9: u64 = 1 << 19;
/// Takes an address in DRAM to one where there is nothing.
const PTE_NOWHERE: u64 = 1 << 28;
const PTE_RESERVED: u64 = 1 << 54;
const PTE_MTAG: u64 = 1 << 58;
const PTE_PBMT: u64 = 1 << 61;
const PTE_N: u64 = 1 << 63;

const PAGE_FLIPS: [u64; 16] = [
    PTE_V,
    PTE_R,
    PTE_R,
    PTE_W,
    PTE_W,
    PTE_X,
    PTE_U,
    PTE_U,
    PTE_R | PTE_W,
    PTE_PPN_0,
    PTE_A,
    PTE_D,
    PTE_D,
    PTE_N,
    PTE_RSW,
    PTE_NOWHERE,
];
const SUPERPAGE_FLIPS: [u64; 16] = [
    PTE_V,
    PTE_R,
    PTE_W,
    PTE_W,
    PTE_X,
    PTE_X,
    PTE_U,
    PTE_U,
    PTE_A,
    PTE_D,
    PTE_PPN_0,
    PTE_PPN_9,
    PTE_RESERVED,
    PTE_PBMT,
    PTE_N,
    PTE_NOWHERE,
];
const POINTER_FLIPS: [u64; 16] = [
    PTE_V,
    PTE_V,
    PTE_W,
    PTE_R,
    PTE_X,
    PTE_U,
    PTE_U,
    PTE_A,
    PTE_A,
    PTE_D,
    PTE_D,
    PTE_RESERVED,
    PTE_PBMT,
    PTE_N,
    PTE_RSW,
    PTE_NOWHERE,
];
const ALL_FLIPS: [[u64; 16]; 3] = [PAGE_FLIPS, SUPERPAGE_FLIPS, POINTER_FLIPS];

/// A PTE that may change.
struct Slot {
    pte: u64,
    /// An address it maps.
    va: u64,
    asid: u64,
    /// 0 for a 4 KiB leaf, 1 for a superpage, 2 for a pointer.
    kind: u64,
    /// What it holds when nothing is wrong with it.
    value: u64,
}

/// How programs with memory tagging differ from the others.
#[derive(Clone, Copy, PartialEq)]
enum Tagging {
    None,
    /// PTEs keep their MTAG. The bench can tell from a core's accesses which of two values of
    /// a PTE it went by, but not if they differ in that alone.
    Fixed,
    /// It changes too.
    Changing,
}

/// Four address spaces with the same layout and different permissions, defects,
/// and order of the data pages. Returns the pages, their satps, and the PTEs
/// that may change.
fn address_spaces(rng: &mut Rng, tagging: Tagging) -> (Vec<u64>, Vec<u64>, Vec<Slot>) {
    const TABLES_PER_SPACE: usize = 8;
    const ENTRIES: usize = 512;
    const LEAF: u64 = PTE_V | PTE_R | PTE_A | PTE_D;
    const DATA_PAGE: usize = ((DATA - DRAM_BASE) / PAGE) as usize;
    let pte = |address: u64, flags: u64| address >> 12 << 10 | flags;
    let mut memory = Vec::new();
    let mut satps = Vec::new();
    let mut slots = Vec::new();
    for (space, asid) in [0, 1, 0x8001, 0xffff].into_iter().enumerate() {
        let base = PAGE_TABLES + (space * TABLES_PER_SPACE) as u64 * PAGE;
        let table = |n: usize| base + n as u64 * PAGE;
        satps.push(8 << 60 | asid << 44 | base >> 12);
        let mut tables = vec![0; TABLES_PER_SPACE * ENTRIES];
        let mut set = |table_index: usize, entry: usize, value: u64, va: u64, kind: u64| {
            tables[table_index * ENTRIES + entry] = value;
            slots.push(Slot {
                pte: table(table_index) + 8 * entry as u64,
                va,
                asid,
                kind,
                value,
            });
        };
        // PTEs of 64 KiB pages, where the address and what it maps are the same within one,
        // and memory types.
        let variant = |rng: &mut Rng, va: u64, value: u64| {
            let mut value = value;
            if (va >> 12 ^ value >> 10) & 15 == 0 && rng.chance(25) {
                value = value & !(15 << 10) | 8 << 10 | PTE_N;
            }
            if rng.chance(10) {
                value |= rng.pick(&[1, 2]) * PTE_PBMT;
            }
            value
        };
        // MTAG, on so many of the pages.
        let mtag = |rng: &mut Rng, percent: u64| {
            if tagging != Tagging::None && rng.chance(percent) {
                PTE_MTAG
            } else {
                0
            }
        };
        for (window, middle, low, user) in [(DRAM_BASE, 1, 2, 0), (USER_WINDOW, 3, 4, PTE_U)] {
            for page in 0..CODE_PAGES {
                let offset = CODE - DRAM_BASE + page * PAGE;
                let flags = LEAF | PTE_X | rng.pick(&[0, PTE_W]) | user;
                let entry = (offset / PAGE) as usize;
                let value = variant(rng, offset, pte(DRAM_BASE + offset, flags)) | mtag(rng, 25);
                set(low, entry, value, window + offset, 0);
            }
            let swap = rng.below(2);
            for page in 0..2 {
                let offset = DATA - DRAM_BASE + page * PAGE;
                let flags = LEAF | rng.pick(&[PTE_W, PTE_W, PTE_W | PTE_X, PTE_X]) | user;
                let entry = DATA_PAGE + page as usize;
                let value = variant(rng, offset, pte(DATA + (page ^ swap) * PAGE, flags));
                let value = value | mtag(rng, 80);
                set(low, entry, value, window + offset, 0);
            }
            // The same memory again, as superpages.
            let flags = LEAF | PTE_W | rng.pick(&[0, PTE_X]) | user | mtag(rng, 70);
            set(middle, 2, pte(DRAM_BASE, flags), window + 0x40_0000, 1);
            let (giga, va) = [(3, 0xc000_0000), (511, 0xffff_ffff_c000_0000)][(user == 0) as usize];
            set(0, giga, pte(DRAM_BASE, flags), va, 1);
        }
        set(3, 0, pte(table(4), PTE_V), USER_WINDOW, 2);
        set(0, 1, pte(table(3), PTE_V), USER_WINDOW, 2);
        if tagging != Tagging::None {
            // For the user window and the superpages. A fence of one address is only for the
            // one, so they share pages but no PTEs.
            let root = PAGED_TABLE >> 30;
            set(0, root as usize, pte(table(5), PTE_V), PAGED_TABLE, 2);
            for (window, low) in [(USER_WINDOW, 6), (0xc000_0000, 7)] {
                let va = PAGED_TABLE + (window >> 5);
                let middle = (va >> 21) as usize % ENTRIES;
                set(5, middle, pte(table(low), PTE_V), va, 2);
                for at in [0, 0x40_0000 >> 5] {
                    for page in 0..2 {
                        let offset = ((DATA - DRAM_BASE) >> 5) + at + page * PAGE - PAGE;
                        let mut flags = LEAF | PTE_W | PTE_U;
                        // Which MXR would make readable.
                        if rng.chance(15) {
                            flags ^= PTE_R | PTE_W | PTE_X;
                        }
                        let value = variant(rng, offset, pte(TAGS + page * PAGE, flags));
                        let value = value | mtag(rng, 20);
                        set(low, (offset / PAGE) as usize, value, va + offset, 0);
                    }
                }
            }
        }
        // Without these there would be no way back.
        let s_handler = pte(S_HANDLER, LEAF | PTE_X | PTE_G);
        tables[2 * ENTRIES + DATA_PAGE + 2] = s_handler;
        tables[ENTRIES] = pte(table(2), PTE_V);
        tables[2] = pte(table(1), PTE_V);
        memory.extend(tables);
    }
    // Some are wrong from the start.
    for slot in &slots {
        if rng.chance(10) {
            let flips = &flips_of(slot.kind as usize, tagging);
            memory[((slot.pte - PAGE_TABLES) / 8) as usize] ^= rng.pick(flips);
        }
    }
    (memory, satps, slots)
}

fn flips_of(kind: usize, tagging: Tagging) -> [u64; 16] {
    let mut flips = ALL_FLIPS[kind];
    // In a pointer it is a page fault, which the bench can see.
    if tagging == Tagging::Changing || (tagging == Tagging::Fixed && kind == 2) {
        flips[14] = PTE_MTAG;
    }
    flips
}

fn handler_tables(rng: &mut Rng, spaces: &[u64], slots: &[Slot], tagging: Tagging) -> Vec<u64> {
    let mut tables = vec![0; SLOTS as usize / 8];
    let mut put = |offset: i32, values: &[u64]| {
        tables[offset as usize / 8..][..values.len()].copy_from_slice(values);
    };
    // Bare, and modes that do not exist.
    let odd = [0, 0, 9 << 60 | spaces[0] & !(8 << 60), 1 << 60];
    put(SATPS, &[spaces, &odd].concat());
    // The S-mode handler's own ecall has to reach M-mode.
    let medelegs: Vec<u64> = (0..8).map(|_| rng.next() & !(1 << 9)).collect();
    put(MEDELEGS, &medelegs);
    let midelegs: Vec<u64> = (0..8).map(|_| rng.next()).collect();
    put(MIDELEGS, &midelegs);
    let mies: Vec<u64> = (0..8).map(|_| rng.next() | rng.next()).collect();
    put(MIES, &mies);

    let offset = DATA_POINTER - DRAM_BASE;
    let own = [USER_WINDOW + offset, DRAM_BASE + offset];
    for (mode, &pointer) in own.iter().enumerate() {
        // For pointer masking, of either length.
        let tag = rng.pick(&[0x5a << 56, 0xab54 << 48]);
        let others = [
            own[1 - mode],
            pointer + 0x40_0000,
            pointer | tag,
            own[1 - mode] + 0x40_0000,
            0xc000_0000 + offset,
            0xffff_ffff_c000_0000 + offset,
            // Not canonical.
            pointer | 1 << 39,
            1 << 38,
        ];
        let mut pointers = [&[pointer; 8], &others[..]].concat();
        if tagging != Tagging::None {
            // To where the tags of what is before are on another page.
            pointers[2] = pointer - PAGE;
            pointers[3] = pointer - PAGE;
            pointers[6] = pointer - PAGE;
            pointers[7] = pointer + 0x40_0000 - PAGE;
        }
        if tagging != Tagging::None && mode == 0 {
            for (i, pointer) in pointers.iter_mut().enumerate() {
                let tag = if i % 8 == 5 { rng.below(16) } else { TAG };
                *pointer = *pointer & !(15 << 60) | tag << 60;
            }
            // Where there are no tags, if that is where the pointer leads.
            pointers[13] |= 15 << 60;
        }
        put(POINTERS + 128 * mode as i32, &pointers);
    }
    if tagging != Tagging::None {
        let inside = DATA_POINTER ^ DRAM_BASE ^ USER_WINDOW;
        let mut svittus = [[BARE_TABLE; 8], [PAGED_TABLE; 8]].concat();
        // The data is in these tables, or some of it.
        svittus[5] = DATA_POINTER - (DRAM_BASE >> 5);
        svittus[6] = PAGED_TABLE;
        svittus[7] = rng.next();
        svittus[13] = inside;
        svittus[14] = BARE_TABLE;
        svittus[15] = 0xffff_fff0_0000_0000;
        put(SVITTUS, &svittus);
        let senvcfgs: Vec<u64> = (0..8)
            .map(|i| {
                let pmm = if i == 7 {
                    rng.below(4)
                } else {
                    rng.pick(&[2, 3])
                };
                let mode = if i == 6 { rng.below(4) } else { 2 };
                mode << 34 | pmm << 32 | rng.next() & 0xf0
            })
            .collect();
        put(SENVCFGS, &senvcfgs);
        let excludes: Vec<u64> = (0..8)
            .map(|i| {
                let tag = if i == 5 { rng.below(16) } else { TAG };
                let excluded = rng.pick(&[0, 1, 0xffff, 0x7fff, rng.0 & 0xffff]);
                tag << 60 | excluded
            })
            .collect();
        put(EXCLUDES, &excludes);
    }
    for kind in 0..ALL_FLIPS.len() {
        put(FLIPS + 256 * kind as i32, &flips_of(kind, tagging));
    }
    for _ in 0..SLOT_COUNT {
        let slot = &slots[rng.below(slots.len() as u64) as usize];
        tables.extend([slot.pte, slot.va, slot.asid, slot.kind, slot.value, 0, 0, 0]);
    }
    tables
}

/// CSRs random code may write without losing control of the program.
const WRITABLE_CSRS: &[u16] = &[
    0x300, 0x300, 0x304, 0x304, 0x306, 0x30a, 0x320, 0x340, 0x341, 0x342, 0x343, 0x344, 0xb00,
    0xb02, 0x100, 0x100, 0x104, 0x104, 0x106, 0x10a, 0x140, 0x141, 0x142, 0x143, 0x144, 0x14d,
    0x323, 0x324, 0xb03, 0xb04,
];

const FP_CSRS: &[u16] = &[0x001, 0x002, 0x003];

/// CSRs that are read-only or do not exist, so writing them only traps.
const READ_ONLY_CSRS: &[u16] = &[
    0x301, 0xb05, 0x325, 0xc00, 0xc01, 0xc02, 0xc03, 0xc04, 0xc05, 0xda0, 0xf11, 0xf12, 0xf13,
    0xf14, 0xf15, 0x3a0, 0x7a0, 0x600, 0x10c, 0x15d,
];

/// CSRs whose value the handler has to be able to rely on. The trap vectors are
/// not among them, because a store through one would destroy the handler.
const HANDLER_CSRS: &[u16] = &[0x180, 0x180, 0x302, 0x303];

struct Generator<'a> {
    rng: &'a mut Rng,
    cross_pages: bool,
    /// How much of the code is floating point, in percent. Little of it traps, so a
    /// program with much of it runs further between traps.
    fp_share: u64,
    zimt: bool,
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
        // Often across the page boundary there.
        let offset = if self.rng.chance(8) {
            -(self.rng.below(8) as i32)
        } else {
            self.rng.below(2 * 0x3f8) as i32 - 0x3f8
        };
        if !self.cross_pages && offset >> 3 == -1 {
            return -8;
        }
        // Mostly aligned, as programs are.
        if self.rng.chance(70) {
            offset & !7
        } else {
            offset
        }
    }

    /// A short distance ahead, in whole instructions.
    fn forward(&mut self) -> i32 {
        4 * (1 + self.rng.below(12) as i32)
    }

    /// Floating point. A single is a NaN to instructions on doubles, and the other way
    /// round, so doubles are mostly in odd registers and doublewords, and singles in even
    /// ones. Loads replace the NaNs that come up all the same.
    fn fp_insn(&mut self) -> u32 {
        let fmt = match self.rng.below(100) {
            0..=48 => 0,
            49..=97 => 1,
            _ => self.rng.below(4) as u32,
        };
        let mut reg = |fmt: u32| {
            let reg = self.reg();
            if self.rng.chance(95) {
                reg & !1 | fmt & 1
            } else {
                reg
            }
        };
        let (frd, rs1, rs2, rs3) = (reg(fmt), reg(fmt), reg(fmt), reg(fmt));
        let (other, reg_d) = (reg(fmt ^ 1), reg(1));
        let (x, int) = (self.rd(), self.reg());
        let mut offset = self.data_offset();
        if self.rng.chance(80) {
            offset = offset & !15 | (fmt as i32 & 1) << 3;
        }
        // Mostly not from `frm`, which random code often sets to a reserved mode.
        let rm = match self.rng.below(100) {
            0..=79 => self.rng.below(5) as u32,
            80..=97 => 7,
            _ => self.rng.below(8) as u32,
        };
        let int_type = self.rng.below(4) as u32;
        let op = |funct5, rs2, funct3, rd| r4_type(funct5, fmt, rs2, rs1, funct3, rd, OP_FP);
        if self.rng.chance(12) {
            // Zfa and Zfhmin. Halves are wherever these leave them.
            return match self.rng.below(12) {
                0 => i_type(offset, DATA_PTR, 1, frd, LOAD_FP),
                1 => s_type(offset, rs2, DATA_PTR, 1) | 4,
                2..=3 => op(8, self.rng.pick(&[4, 5]), rm, frd),
                4 => op(8, 2, rm, frd),
                5..=6 => r4_type(8, 2, fmt & 1, rs1, rm, frd, OP_FP),
                7 => op(5, rs2, self.rng.pick(&[2, 3]), frd),
                8 => op(20, rs2, self.rng.pick(&[4, 5]), x),
                9 => r4_type(24, 1, 8, reg_d, self.rng.pick(&[1, 1, 1, rm]), x, OP_FP),
                10 => r4_type(30, fmt, 1, rs1, 0, frd, OP_FP),
                _ if self.rng.chance(50) => r4_type(28, 2, 0, rs1, 0, x, OP_FP),
                _ => r4_type(30, 2, 0, int, 0, frd, OP_FP),
            };
        }
        match self.rng.below(100) {
            0..=17 => i_type(offset, DATA_PTR, 2 + (fmt & 1), frd, LOAD_FP),
            18..=25 => s_type(offset, rs2, DATA_PTR, 2 + (fmt & 1)) | 4,
            26..=41 => op(self.rng.pick(&[0, 0, 1, 1, 2]), rs2, rm, frd),
            42..=53 => {
                let opcode = self.rng.pick(&[0x43, 0x47, 0x4b, 0x4f]);
                r4_type(rs3, fmt, rs2, rs1, rm, frd, opcode)
            }
            54..=56 => op(3, rs2, rm, frd),
            57..=58 => op(11, 0, rm, frd),
            59..=63 => op(4, rs2, self.rng.pick(&[0, 1, 2]), frd),
            64..=67 => op(5, rs2, self.rng.pick(&[0, 1]), frd),
            68..=73 => op(20, rs2, self.rng.pick(&[0, 1, 2]), x),
            74..=77 => r4_type(8, fmt, fmt ^ 1, other, rm, frd, OP_FP),
            78..=82 => op(24, int_type, rm, x),
            83..=87 => r4_type(26, fmt, int_type, int, rm, frd, OP_FP),
            88..=90 => op(28, 0, self.rng.pick(&[0, 1]), x),
            91..=92 => r4_type(30, fmt, 0, int, 0, frd, OP_FP),
            93..=96 => csr(
                self.rng.pick(&[1, 2, 3, 5, 6, 7]),
                self.rng.pick(FP_CSRS),
                self.rng.pick(&[0, rs1]),
                x,
            ),
            // Most of these are reserved.
            _ => op(
                self.rng.pick(&[4, 5, 8, 11, 20, 24, 26, 28, 30, rs3]),
                rs2,
                rm,
                x,
            ),
        }
    }

    /// Bit manipulation, Zicond and Zimop, now and then with a field wrong.
    fn bits_insn(&mut self) -> u32 {
        const OP_32: u32 = 0x3b;
        const OP_IMM_32: u32 = 0x1b;
        let (rd, rs1, rs2) = (self.rd(), self.reg(), self.reg());
        let shamt = self.rng.below(64) as u32;
        let insn = match self.rng.below(10) {
            0..=1 => {
                let funct3 = self.rng.pick(&[2, 4, 6]);
                r_type(0x10, rs2, rs1, funct3, rd, self.rng.pick(&[OP, OP_32]))
            }
            2..=4 => {
                let (funct7, funct3) = self.rng.pick(&[
                    (0x20, 4),
                    (0x20, 6),
                    (0x20, 7),
                    (0x05, 4),
                    (0x05, 5),
                    (0x05, 6),
                    (0x05, 7),
                    (0x07, 5),
                    (0x07, 7),
                    (0x14, 1),
                    (0x24, 1),
                    (0x24, 5),
                    (0x34, 1),
                ]);
                r_type(funct7, rs2, rs1, funct3, rd, OP)
            }
            5 => {
                let opcode = self.rng.pick(&[OP, OP_32]);
                r_type(0x30, rs2, rs1, self.rng.pick(&[1, 5]), rd, opcode)
            }
            6 => match self.rng.below(4) {
                0 => r_type(4, rs2, rs1, 0, rd, OP_32),
                1 => r_type(4, 0, rs1, 4, rd, OP_32),
                2 => r_type(4 | shamt >> 5, shamt & 31, rs1, 1, rd, OP_IMM_32),
                // rori, and roriw half the time that this is not reserved
                _ => {
                    let opcode = self.rng.pick(&[OP_IMM, OP_IMM_32]);
                    r_type(0x30 | shamt >> 5, shamt & 31, rs1, 5, rd, opcode)
                }
            },
            7 => {
                let (funct6, funct3) = self.rng.pick(&[(0x0a, 1), (0x12, 1), (0x12, 5), (0x1a, 1)]);
                r_type(
                    funct6 << 1 | shamt >> 5,
                    shamt & 31,
                    rs1,
                    funct3,
                    rd,
                    OP_IMM,
                )
            }
            8 => match self.rng.below(8) {
                0 => i_type(0x287, rs1, 5, rd, OP_IMM),
                1 => i_type(0x6b8, rs1, 5, rd, OP_IMM),
                2 => i_type(self.rng.pick(&[0x604, 0x605]), rs1, 1, rd, OP_IMM),
                _ => {
                    let opcode = self.rng.pick(&[OP_IMM, OP_IMM_32]);
                    i_type(self.rng.pick(&[0x600, 0x601, 0x602]), rs1, 1, rd, opcode)
                }
            },
            // mop.r.n and mop.rr.n
            _ => {
                let n = self.rng.next() as u32 & 0x4c30_0000;
                let kind = self.rng.pick(&[0x81c0_4073, 0x8200_4073 | rs2 << 20]);
                n | kind | rs1 << 15 | rd << 7
            }
        };
        if self.rng.chance(98) {
            return insn;
        }
        insn ^ 1
            << self
                .rng
                .pick(&[3, 12, 13, 14, 20, 22, 24, 25, 26, 27, 28, 29, 30, 31])
    }

    /// What is new with memory tagging, and loads that go through TAG_PTR.
    fn tag_insn(&mut self) -> u32 {
        const SETTAG: u32 = 0x41;
        const OTHERS: u32 = 0x43;
        let (rd, chunks) = (self.rd(), self.rng.below(16) as u32);
        let base = self.rng.pick(&[DATA_PTR, TAG_PTR, TAG_PTR]);
        let few = self.rng.pick(&[0, 1, chunks, 15]);
        match self.rng.below(100) {
            // Often to where the next doubleword of tags begins.
            0..=19 => {
                let imm = match self.rng.below(5) {
                    0 => self.imm(),
                    1..=2 => -16 * self.rng.below(16) as i32,
                    _ => self.imm() & !255,
                };
                i_type(imm, DATA_PTR, 0, TAG_PTR, OP_IMM)
            }
            20..=29 => r_type(
                OTHERS,
                self.rng.pick(&[1, 15, chunks]),
                base,
                4,
                TAG_PTR,
                OP_SYSTEM,
            ),
            30..=54 => r_type(SETTAG, few, base, 4, 0, OP_SYSTEM),
            55..=74 => r_type(OTHERS, few, base, 4, 0, OP_SYSTEM),
            75..=84 => r_type(OTHERS, 0, 0, 4, rd, OP_SYSTEM),
            85..=94 => i_type(self.rng.below(16) as i32 - 8, TAG_PTR, 3, rd, LOAD),
            95 => i_type(self.data_offset(), 2, 3, rd, LOAD),
            // The CBOs, mostly cbo.zero.
            96..=97 => i_type(self.rng.pick(&[0, 1, 2, 4, 4, 4]), base, 2, 0, 0x0f),
            _ => csr(
                self.rng.pick(&[1, 2, 3, 5, 6, 7]),
                self.rng.pick(&[0x5c0, 0x5c1, 0x5c2]),
                self.reg(),
                rd,
            ),
        }
    }

    fn insn(&mut self) -> u32 {
        if self.zimt && self.rng.chance(20) {
            return self.tag_insn();
        }
        if self.rng.chance(self.fp_share) {
            return self.fp_insn();
        }
        if self.rng.chance(15) {
            return self.bits_insn();
        }
        let (rd, rs1, rs2) = (self.rd(), self.reg(), self.reg());
        let funct3 = self.rng.below(8) as u32;
        match self.rng.below(100) {
            0..=24 => {
                let opcode = self.rng.pick(&[0x33, 0x33, 0x3b]);
                let funct7 = match self.rng.below(100) {
                    0..=39 => 0,
                    40..=59 => 0x20,
                    60..=98 => 1,
                    _ => self.rng.below(128) as u32,
                };
                // Not all have a W form.
                let funct3 = match (opcode, funct7) {
                    (0x3b, 0) if self.rng.chance(95) => self.rng.pick(&[0, 1, 5]),
                    (0x3b, 1) if self.rng.chance(95) => self.rng.pick(&[0, 4, 5, 6, 7]),
                    (_, 0x20) if self.rng.chance(95) => self.rng.pick(&[0, 5]),
                    _ => funct3,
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
                let opcode = match funct3 {
                    0 | 1 | 5 => self.rng.pick(&[0x13, 0x1b]),
                    _ => 0x13,
                };
                i_type(imm, rs1, funct3, rd, opcode)
            }
            45..=48 | 97..=98 => {
                (self.rng.next() as u32 & 0xffff_f000) | rd << 7 | self.rng.pick(&[0x37, 0x17])
            }
            49..=58 => i_type(self.data_offset(), DATA_PTR, funct3 % 7, rd, 0x03),
            59..=68 => s_type(self.data_offset(), rs2, DATA_PTR, funct3 & 3),
            69 => s_type(self.data_offset(), rs2, DATA_PTR, funct3),
            70 => i_type(self.imm(), rs1, funct3, rd, 0x03),
            71..=78 => b_type(self.forward(), rs2, rs1, funct3),
            79..=80 => jal(self.forward(), rd),
            81 => i_type(self.imm(), rs1, 0, rd, 0x67),
            82..=87 => self.amo(rd, rs2),
            // The CBOs, mostly cbo.zero, and one that does not exist.
            88 => {
                let funct12 = self.rng.pick(&[0, 1, 2, 4, 4, 4, 4, 3]);
                let rs1 = if self.rng.chance(95) { DATA_PTR } else { rs1 };
                i_type(funct12, rs1, 2, 0, 0x0f)
            }
            89..=92 => csr(
                self.rng.pick(&[1, 2, 3, 5, 6, 7]),
                self.rng.pick(WRITABLE_CSRS),
                rs1,
                rd,
            ),
            93 => csr(
                self.rng.pick(&[2, 3, 6, 7]),
                self.rng.pick(READ_ONLY_CSRS),
                self.rng.pick(&[0, 0, 0, rs1]),
                rd,
            ),
            // All the spaces have the code in the same place, so S-mode can go
            // from one to another. The next instruction is fetched from the new.
            94 if self.rng.chance(50) => csr(CSRRW, 0x180, T1, rd),
            94 => csr(
                self.rng.pick(&[2, 3, 6, 7]),
                self.rng.pick(HANDLER_CSRS),
                0,
                rd,
            ),
            95 => ECALL,
            96 => self.rng.pick(&[
                0x0010_0073, // ebreak
                0x0000_100f, // fence.i
                0x0ff0_000f, // fence
                MRET,
                SRET,
                SRET,
                SFENCE_VMA | rs2 << 20 | rs1 << 15,
                0x1050_0073,                                  // wfi
                0x00d0_0073,                                  // wrs.nto
                0x01d0_0073,                                  // wrs.sto
                SFENCE_VMA | 1 << 26 | rs2 << 20 | rs1 << 15, // sinval.vma
                0x1800_0073,                                  // sfence.w.inval
                0x1810_0073,                                  // sfence.inval.ir
            ]),
            _ => (self.rng.next() as u32 & !(31 << 7)) | rd << 7 | 3,
        }
    }

    fn amo(&mut self, rd: u32, rs2: u32) -> u32 {
        // The address has no offset, so all AMOs contend for one doubleword.
        // That is what makes some SCs succeed.
        let funct5 = self
            .rng
            .pick(&[0, 1, 2, 2, 2, 3, 3, 3, 4, 8, 12, 16, 20, 24, 28]);
        let rs2 = if funct5 == 2 { 0 } else { rs2 };
        let aq_rl = self.rng.below(4) as u32;
        let rs1 = if self.rng.chance(95) { DATA_PTR } else { rd };
        r_type(
            funct5 << 2 | aq_rl,
            rs2,
            rs1,
            self.rng.pick(&[2, 3]),
            rd,
            0x2f,
        )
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
            // Half of this row, Zcb's, is reserved.
            (0, 4) if raw >> 12 & 1 != 0 && self.rng.chance(90) => None,
            // Loads and stores: make x8, the data pointer, their base.
            (0, 1..) => (raw >> 2 & 7 != 0 || funct3 >= 4).then_some(raw & !(7 << 7)),
            (0, _) => (raw >> 2 & 7 != 0).then_some(raw),
            (1, 4) => (raw >> 7 & 7 != 0).then_some(raw),
            // Jumps and branches go forward by 8 or 16 bytes.
            // c.lui, where Zcmop is a small part of the reserved encodings.
            (1, 3) if self.rng.chance(20) => Some(0x6081 | raw & 0x700),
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
            if self.rng.chance(if self.fp_share > 50 { 5 } else { 40 }) {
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
/// ends. `cross_pages` allows deliberate accesses to both data pages at once.
pub fn random_program(rng: &mut Rng, cross_pages: bool, harts: u64) -> Vec<(u64, Vec<u8>)> {
    program(rng, cross_pages, harts, Tagging::None)
}

/// The same for cores with memory tagging.
pub fn random_tagging_program(rng: &mut Rng, harts: u64) -> Vec<(u64, Vec<u8>)> {
    let tagging = if harts == 1 {
        Tagging::Changing
    } else {
        Tagging::Fixed
    };
    let mut pieces = program(rng, true, harts, tagging);
    let tags = (0..2 * PAGE).map(|_| {
        let mut tag = || if rng.chance(95) { TAG } else { rng.below(16) };
        (tag() | tag() << 4) as u8
    });
    pieces.push((TAGS, tags.collect()));
    pieces
}

/// U-mode loads with a wrong tag, by an instruction that is on two pages of code. `exempt` says
/// which of them have MTAG. Before that, with MXR set, a load reads the tag from a page that
/// can only be executed, which leaves the page in the TLB, and then CHECKTAG looks for it. Both trap to `.`, but for a load that is not checked.
pub fn straddling_load(exempt: [bool; 2]) -> Vec<(u64, Vec<u8>)> {
    const A: u32 = 5;
    const B: u32 = 6;
    /// Where nothing is mapped until the CHECKTAG has trapped.
    const TABLE: u64 = PAGE_TABLES;
    let code = DRAM_BASE + 4 * PAGE - 10;
    let tag = PAGED_TABLE + (DATA >> 5);
    let mut a = Asm::default();
    a.li(A, PAGED_TABLE >> 32);
    a.op_imm(SLL, A, A, 32);
    a.push(csr(CSRRW, 0x5c0, A, 0));
    a.op_imm(ADD, A, 0, 0b1010);
    a.op_imm(SLL, A, A, 32);
    a.push(csr(CSRRW, 0x10a, A, 0));
    a.op_imm(ADD, A, 0, 8);
    a.op_imm(SLL, A, A, 60);
    a.li(B, TABLE >> 12);
    a.op(OR, A, A, B);
    a.push(csr(CSRRW, 0x180, A, 0));
    a.li(A, DRAM_BASE + 0x200);
    a.push(csr(CSRRW, 0x305, A, 0));
    // MXR.
    a.li(A, 1 << 19);
    a.push(csr(CSRRS, 0x300, A, 0));
    // The tag's address, in B, and the data's in A.
    a.li(B, tag >> 16);
    a.op_imm(SLL, B, B, 16);
    a.li(A, tag & 0xffff);
    a.op(OR, B, B, A);
    a.li(A, code);
    a.push(csr(CSRRW, 0x341, A, 0));
    a.li(A, DATA);
    a.push(MRET);
    let start = a.finish();
    assert!(start.len() < 0x200);

    // After the first trap, without MXR and with the tags readable.
    let mut a = Asm::default();
    a.li(A, 1 << 19);
    a.push(csr(CSRRC, 0x300, A, 0));
    a.li(A, TABLE + 4 * PAGE + 8 * ((DATA >> 5) >> 12 & 511));
    a.ld(B, 0, A);
    a.op_imm(OR, B, B, (PTE_R | PTE_W) as i32);
    a.sd(B, 0, A);
    a.push(SFENCE_VMA);
    a.li(A, DRAM_BASE + 0x300);
    a.push(csr(CSRRW, 0x305, A, 0));
    a.li(A, DATA);
    a.li(B, code + 8);
    a.push(csr(CSRRW, 0x341, B, 0));
    a.push(MRET);
    let handler = a.finish();
    assert!(handler.len() < 0x100);

    let tables = tagging_tables(exempt, PTE_X);
    let checktag = r_type(0x43, 0, A, 4, 0, OP_SYSTEM);
    let load = i_type(0, A, 3, B, LOAD);
    let peek = i_type(0, B, 3, B, LOAD);
    let user = [peek, checktag, load, ECALL];
    let bytes = |words: Vec<u64>| words.iter().flat_map(|w| w.to_le_bytes()).collect();
    vec![
        (DRAM_BASE, start),
        (DRAM_BASE + 0x200, handler),
        (DRAM_BASE + 0x300, jal(0, 0).to_le_bytes().to_vec()),
        (code, user.iter().flat_map(|w| w.to_le_bytes()).collect()),
        // Of no chunk whose pointer has tag 0.
        (TAGS + PAGE, vec![0x33; 16]),
        (TABLE, bytes(tables)),
    ]
}

/// Page tables at `PAGE_TABLES` for two pages of code, the fourth and fifth of RAM, one of
/// data at `DATA`, and one of its tags, whose PTE has the flags `tags`.
fn tagging_tables(exempt: [bool; 2], tags: u64) -> Vec<u64> {
    const TABLE: u64 = PAGE_TABLES;
    let tag = PAGED_TABLE + (DATA >> 5);
    let pte = |address: u64, flags: u64| address >> 12 << 10 | flags;
    let leaf = PTE_V | PTE_A | PTE_D | PTE_U;
    let mut tables = vec![0; 5 * 512];
    let mut set = |table: usize, entry: u64, value: u64| {
        tables[512 * table + (entry & 511) as usize] = value;
    };
    set(0, DATA >> 30, pte(TABLE + PAGE, PTE_V));
    set(1, DATA >> 21, pte(TABLE + 2 * PAGE, PTE_V));
    for page in [3, 4] {
        let mtag = if exempt[page as usize - 3] {
            PTE_MTAG
        } else {
            0
        };
        let flags = leaf | PTE_R | PTE_X | mtag;
        set(2, page, pte(DRAM_BASE + page * PAGE, flags));
    }
    set(2, DATA >> 12, pte(DATA, leaf | PTE_R | PTE_W | PTE_MTAG));
    set(0, tag >> 30, pte(TABLE + 3 * PAGE, PTE_V));
    set(3, tag >> 21, pte(TABLE + 4 * PAGE, PTE_V));
    set(4, tag >> 12, pte(TAGS + PAGE, leaf | tags));

    tables
}

/// U-mode sets a tag, then runs `after` instructions up to the end of a page of code and one on
/// the next. The TLBs are emptied each time, so the walk for that page comes at some point
/// while the tag is being written.
pub fn settag_before_page(after: u64) -> Vec<(u64, Vec<u8>)> {
    const A: u32 = 5;
    const B: u32 = 6;
    let code = DRAM_BASE + 4 * PAGE - 4 * (after + 1);
    let mut a = Asm::default();
    a.li(A, PAGED_TABLE >> 32);
    a.op_imm(SLL, A, A, 32);
    a.push(csr(CSRRW, 0x5c0, A, 0));
    a.op_imm(ADD, A, 0, 0b1010);
    a.op_imm(SLL, A, A, 32);
    a.push(csr(CSRRW, 0x10a, A, 0));
    a.op_imm(ADD, A, 0, 8);
    a.op_imm(SLL, A, A, 60);
    a.li(B, PAGE_TABLES >> 12);
    a.op(OR, A, A, B);
    a.push(csr(CSRRW, 0x180, A, 0));
    a.li(A, DRAM_BASE + 0x200);
    a.push(csr(CSRRW, 0x305, A, 0));
    a.li(A, DRAM_BASE + 0x200);
    a.push(i_type(0, A, 0, 0, 0x67));
    let start = a.finish();
    assert!(start.len() < 0x200);

    let mut a = Asm::default();
    a.push(SFENCE_VMA);
    a.li(B, code);
    a.push(csr(CSRRW, 0x341, B, 0));
    a.li(A, DATA);
    a.push(MRET);

    let mut user = vec![r_type(0x41, 0, A, 4, 0, OP_SYSTEM)];
    user.extend((0..after).map(|_| i_type(0, 0, 0, 0, OP_IMM)));
    user.push(ECALL);
    let tables = tagging_tables([false; 2], PTE_R | PTE_W);
    vec![
        (DRAM_BASE, start),
        (DRAM_BASE + 0x200, a.finish()),
        (code, user.iter().flat_map(|w| w.to_le_bytes()).collect()),
        (
            PAGE_TABLES,
            tables.iter().flat_map(|w| w.to_le_bytes()).collect(),
        ),
    ]
}

/// Harts that each set the tag of a chunk again and again, and check it. Two of the tags are
/// in one byte. It traps only if a hart loses a tag, and never ends.
pub fn tag_race() -> Vec<(u64, Vec<u8>)> {
    const COUNT: u32 = 5;
    const POINTER: u32 = 6;
    const TAGGED: u32 = 7;
    let mut a = Asm::default();
    a.li(COUNT, BARE_TABLE);
    a.push(csr(CSRRW, 0x5c0, COUNT, 0));
    // MT_MODE and PMM.
    a.op_imm(ADD, COUNT, 0, 0b1010);
    a.op_imm(SLL, COUNT, COUNT, 32);
    a.push(csr(CSRRW, 0x10a, COUNT, 0));
    a.csrr(COUNT, 0xf14);
    a.op_imm(SLL, COUNT, COUNT, 4);
    a.li(POINTER, DATA);
    a.op(ADD, POINTER, POINTER, COUNT);
    // This and what follows it are U-mode's.
    let user = a.code.len() as u64 + 6;
    a.li(COUNT, DRAM_BASE + 4 * user);
    a.push(csr(CSRRW, 0x341, COUNT, 0));
    a.push(MRET);
    assert_eq!(a.code.len() as u64, user);
    a.label("again");
    a.op_imm(ADD, COUNT, COUNT, 1);
    a.op_imm(SLL, TAGGED, COUNT, 60);
    a.op(ADD, TAGGED, TAGGED, POINTER);
    a.push(r_type(0x41, 0, TAGGED, 4, 0, OP_SYSTEM));
    a.push(r_type(0x43, 0, TAGGED, 4, 0, OP_SYSTEM));
    a.jump(0, "again");
    vec![(DRAM_BASE, a.finish())]
}

fn program(rng: &mut Rng, cross_pages: bool, harts: u64, tagging: Tagging) -> Vec<(u64, Vec<u8>)> {
    let zimt = tagging != Tagging::None;
    let (page_tables, spaces, slots) = address_spaces(rng, tagging);
    let tables = handler_tables(rng, &spaces, &slots, tagging);
    let seed = rng.next();
    let mut scratch = Vec::new();
    for hart in 0..harts {
        scratch.push(seed.rotate_left(17 * hart as u32) | 1);
        scratch.resize(scratch.len() + 7, 0);
        scratch.extend([
            CLINT_BASE + 4 * hart,
            CLINT_BASE + 0x4000 + 8 * hart,
            PLIC_BASE + 0x2000 + 0x100 * hart,
            CLINT_BASE + 4 * ((hart + 1) % harts),
            // Mostly allow what these can.
            rng.next() | rng.next(),
            rng.next() | rng.next(),
        ]);
        scratch.resize((hart as usize + 1) << (SCRATCH_BITS - 3), 0);
    }

    let mut start = Asm::default();
    // Interrupts vectored or not.
    start.li(T0, HANDLER + rng.below(2));
    start.push(csr(CSRRW, 0x305, T0, 0));
    start.li(T0, S_HANDLER + rng.below(2));
    start.push(csr(CSRRW, 0x105, T0, 0));
    start.csrr(T1, 0xf14);
    start.op_imm(SLL, T1, T1, 3);
    start.li(T0, CLINT_BASE + 0x4000);
    start.op(ADD, T0, T0, T1);
    start.op_imm(ADD, T1, 0, 500);
    start.sd(T1, 0, T0);
    // The UART's transmit interrupt, and its priority.
    start.op_imm(ADD, T1, 0, 2);
    start.li(T0, UART_BASE);
    start.push(s_type(1, T1, T0, 0));
    start.li(T0, PLIC_BASE);
    start.push(s_type(4 * UART_IRQ as i32, T1, T0, 2));
    start.op_imm(ADD, T1, 0, -1);
    start.push(csr(CSRRW, 0x304, T1, 0));
    start.li(T0, CODE);
    start.push(csr(CSRRW, 0x341, T0, 0));
    start.li(DATA_PTR, DATA);
    for reg in (1..30).filter(|&r| r != DATA_PTR) {
        start.ld(reg, 8 * reg as i32, DATA_PTR);
    }
    start.li(T0, 3 << 13);
    start.push(csr(CSRRS, 0x300, T0, 0));
    for reg in 0..32 {
        let offset = 256 + 8 * reg as i32;
        start.push(i_type(offset, DATA_PTR, 3, reg, LOAD_FP));
    }
    start.li(DATA_PTR, DATA_POINTER);
    start.li(T0, SCRATCH);
    start.csrr(T1, 0xf14);
    start.op_imm(SLL, T1, T1, SCRATCH_BITS as i32);
    start.op(ADD, T0, T0, T1);
    start.ld(T1, MENVCFG, T0);
    start.push(csr(CSRRW, 0x30a, T1, 0));
    start.ld(T1, SENVCFG, T0);
    start.push(csr(CSRRW, 0x10a, T1, 0));
    start.op_imm(ADD, T1, 0, -1);
    start.push(MRET);

    let mut s_handler = Asm::default();
    while (s_handler.code.len() as u64) < (S_RETURN - S_HANDLER) / 4 {
        s_handler.push(ECALL);
    }
    s_handler.push(SRET);

    let fp_share = rng.pick(&[25, 95]);
    let mut generator = Generator {
        rng,
        cross_pages,
        fp_share,
        zimt,
    };
    let mut code = generator.code();
    code.resize(code.len().next_multiple_of(4), 0xff);
    // Forward jumps near the end may pass the jump back; they land here.
    let landing = [0xff; 64];
    let end = CODE + code.len() as u64;
    code.extend(jal((CODE as i64 - end as i64) as i32, 0).to_le_bytes());
    code.extend(landing);

    let handler = trap_handler(zimt).finish();
    assert!(handler.len() as u64 <= CODE - HANDLER);
    assert!(code.len() as u64 <= CODE_PAGES * PAGE);
    let data = (0..2 * PAGE / 8).map(|i| match rng.below(3) {
        0 => rng.operand(),
        _ => rng.float(i % 2 == 1),
    });
    let data: Vec<u64> = data.collect();
    let bytes = |words: Vec<u64>| words.iter().flat_map(|w| w.to_le_bytes()).collect();
    vec![
        (DRAM_BASE, start.finish()),
        (HANDLER, handler),
        (CODE, code),
        (DATA, bytes(data)),
        (S_HANDLER, s_handler.finish()),
        (SCRATCH, bytes(scratch)),
        (TABLES, bytes(tables)),
        (PAGE_TABLES, bytes(page_tables)),
    ]
}
