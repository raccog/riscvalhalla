//! Names instructions of the core's ISA. Compressed ones have been expanded by the core
//! before they get here, so there are only 32-bit encodings.

use riscvalhalla::regs::REG_NAMES;

pub const FLOAT_NAMES: [&str; 32] = [
    "ft0", "ft1", "ft2", "ft3", "ft4", "ft5", "ft6", "ft7", "fs0", "fs1", "fa0", "fa1", "fa2",
    "fa3", "fa4", "fa5", "fa6", "fa7", "fs2", "fs3", "fs4", "fs5", "fs6", "fs7", "fs8", "fs9",
    "fs10", "fs11", "ft8", "ft9", "ft10", "ft11",
];

const CSR_NAMES: &[(u32, &str)] = &[
    (0x001, "fflags"),
    (0x002, "frm"),
    (0x003, "fcsr"),
    (0x100, "sstatus"),
    (0x104, "sie"),
    (0x105, "stvec"),
    (0x106, "scounteren"),
    (0x10a, "senvcfg"),
    (0x140, "sscratch"),
    (0x141, "sepc"),
    (0x142, "scause"),
    (0x143, "stval"),
    (0x144, "sip"),
    (0x14d, "stimecmp"),
    (0x180, "satp"),
    (0x300, "mstatus"),
    (0x301, "misa"),
    (0x302, "medeleg"),
    (0x303, "mideleg"),
    (0x304, "mie"),
    (0x305, "mtvec"),
    (0x306, "mcounteren"),
    (0x30a, "menvcfg"),
    (0x320, "mcountinhibit"),
    (0x323, "mhpmevent3"),
    (0x324, "mhpmevent4"),
    (0x340, "mscratch"),
    (0x341, "mepc"),
    (0x342, "mcause"),
    (0x343, "mtval"),
    (0x344, "mip"),
    (0x3a0, "pmpcfg0"),
    (0x3b0, "pmpaddr0"),
    (0x744, "mnstatus"),
    (0xb00, "mcycle"),
    (0xb02, "minstret"),
    (0xb03, "mhpmcounter3"),
    (0xb04, "mhpmcounter4"),
    (0xc00, "cycle"),
    (0xc01, "time"),
    (0xc02, "instret"),
    (0xc03, "hpmcounter3"),
    (0xc04, "hpmcounter4"),
    (0xda0, "scountovf"),
    (0xf11, "mvendorid"),
    (0xf12, "marchid"),
    (0xf13, "mimpid"),
    (0xf14, "mhartid"),
    (0xf15, "mconfigptr"),
];

pub fn csr_name(addr: u32) -> String {
    match CSR_NAMES.iter().find(|(a, _)| *a == addr) {
        Some((_, name)) => name.to_string(),
        None => format!("{addr:#x}"),
    }
}

/// What the operands are, in the order in which they are written.
#[derive(Clone, Copy)]
enum Form {
    None,
    /// Letters: d, s and t are rd, rs1 and rs2; D, S, T and R are the floating-point rd,
    /// rs1, rs2 and rs3; m is the rounding mode; a, an address in rs1.
    Regs(&'static str),
    Imm,
    Shift,
    Load(&'static str),
    Store(&'static str),
    Branch,
    Jump,
    Upper,
    Csr,
    CsrImm,
    /// Regs, with .aq and .rl after the name.
    Atomic(&'static str),
    Fence,
    Prefetch,
    LoadImm,
}

struct Row {
    name: &'static str,
    mask: u32,
    bits: u32,
    form: Form,
}

const fn row(name: &'static str, mask: u32, bits: u32, form: Form) -> Row {
    Row {
        name,
        mask,
        bits,
        form,
    }
}

/// By opcode and funct3.
const fn f3(name: &'static str, opcode: u32, funct3: u32, form: Form) -> Row {
    row(name, 0x707f, opcode | funct3 << 12, form)
}

/// By funct7 too.
const fn f7(name: &'static str, funct7: u32, funct3: u32, opcode: u32, form: Form) -> Row {
    row(
        name,
        0xfe00_707f,
        funct7 << 25 | funct3 << 12 | opcode,
        form,
    )
}

/// By the 12 upper bits, funct3 and opcode.
const fn f12(name: &'static str, upper: u32, funct3: u32, opcode: u32, form: Form) -> Row {
    row(name, 0xfff0_707f, upper << 20 | funct3 << 12 | opcode, form)
}

/// An immediate shift, with 6 bits above the amount.
const fn sh(name: &'static str, funct6: u32, funct3: u32) -> Row {
    row(
        name,
        0xfc00_707f,
        funct6 << 26 | funct3 << 12 | 0x13,
        Form::Shift,
    )
}

const fn amo(name: &'static str, funct5: u32, double: u32, form: Form) -> Row {
    row(
        name,
        0xf800_707f,
        funct5 << 27 | (2 + double) << 12 | 0x2f,
        form,
    )
}

/// A floating-point operation with a rounding mode.
const fn fr(name: &'static str, funct7: u32, form: Form) -> Row {
    row(name, 0xfe00_007f, funct7 << 25 | 0x53, form)
}

/// The same, where rs2 is part of the opcode.
const fn fc(name: &'static str, funct7: u32, rs2: u32, form: Form) -> Row {
    row(name, 0xfff0_007f, funct7 << 25 | rs2 << 20 | 0x53, form)
}

const fn fma(name: &'static str, opcode: u32, format: u32) -> Row {
    row(
        name,
        0x0600_007f,
        format << 25 | opcode,
        Form::Regs("DSTRm"),
    )
}

const R: Form = Form::Regs("dst");
const UNARY: Form = Form::Regs("ds");

/// The first match counts, so special cases come before what they are cases of.
const TABLE: &[Row] = &[
    row("lui", 0x7f, 0x37, Form::Upper),
    row("auipc", 0x7f, 0x17, Form::Upper),
    row("jal", 0x7f, 0x6f, Form::Jump),
    f3("jalr", 0x67, 0, Form::Load("d")),
    f3("beq", 0x63, 0, Form::Branch),
    f3("bne", 0x63, 1, Form::Branch),
    f3("blt", 0x63, 4, Form::Branch),
    f3("bge", 0x63, 5, Form::Branch),
    f3("bltu", 0x63, 6, Form::Branch),
    f3("bgeu", 0x63, 7, Form::Branch),
    f3("lb", 0x03, 0, Form::Load("d")),
    f3("lh", 0x03, 1, Form::Load("d")),
    f3("lw", 0x03, 2, Form::Load("d")),
    f3("ld", 0x03, 3, Form::Load("d")),
    f3("lbu", 0x03, 4, Form::Load("d")),
    f3("lhu", 0x03, 5, Form::Load("d")),
    f3("lwu", 0x03, 6, Form::Load("d")),
    f3("flh", 0x07, 1, Form::Load("D")),
    f3("flw", 0x07, 2, Form::Load("D")),
    f3("fld", 0x07, 3, Form::Load("D")),
    f3("sb", 0x23, 0, Form::Store("t")),
    f3("sh", 0x23, 1, Form::Store("t")),
    f3("sw", 0x23, 2, Form::Store("t")),
    f3("sd", 0x23, 3, Form::Store("t")),
    f3("fsh", 0x27, 1, Form::Store("T")),
    f3("fsw", 0x27, 2, Form::Store("T")),
    f3("fsd", 0x27, 3, Form::Store("T")),
    // Immediate operations.
    f3("addi", 0x13, 0, Form::Imm),
    f3("slti", 0x13, 2, Form::Imm),
    f3("sltiu", 0x13, 3, Form::Imm),
    f3("xori", 0x13, 4, Form::Imm),
    row("prefetch.i", 0x01f0_7fff, 0x0000_6013, Form::Prefetch),
    row("prefetch.r", 0x01f0_7fff, 0x0010_6013, Form::Prefetch),
    row("prefetch.w", 0x01f0_7fff, 0x0030_6013, Form::Prefetch),
    f3("ori", 0x13, 6, Form::Imm),
    f3("andi", 0x13, 7, Form::Imm),
    f3("addiw", 0x1b, 0, Form::Imm),
    f12("clz", 0x600, 1, 0x13, UNARY),
    f12("ctz", 0x601, 1, 0x13, UNARY),
    f12("cpop", 0x602, 1, 0x13, UNARY),
    f12("sext.b", 0x604, 1, 0x13, UNARY),
    f12("sext.h", 0x605, 1, 0x13, UNARY),
    f12("clzw", 0x600, 1, 0x1b, UNARY),
    f12("ctzw", 0x601, 1, 0x1b, UNARY),
    f12("cpopw", 0x602, 1, 0x1b, UNARY),
    f12("orc.b", 0x287, 5, 0x13, UNARY),
    f12("rev8", 0x6b8, 5, 0x13, UNARY),
    sh("slli", 0x00, 1),
    sh("srli", 0x00, 5),
    sh("srai", 0x10, 5),
    sh("rori", 0x18, 5),
    sh("bseti", 0x0a, 1),
    sh("bclri", 0x12, 1),
    sh("binvi", 0x1a, 1),
    sh("bexti", 0x12, 5),
    f7("slliw", 0x00, 1, 0x1b, Form::Shift),
    f7("srliw", 0x00, 5, 0x1b, Form::Shift),
    f7("sraiw", 0x20, 5, 0x1b, Form::Shift),
    f7("roriw", 0x30, 5, 0x1b, Form::Shift),
    row("slli.uw", 0xfc00_707f, 0x0800_101b, Form::Shift),
    // Register operations.
    f7("add", 0x00, 0, 0x33, R),
    f7("sub", 0x20, 0, 0x33, R),
    f7("sll", 0x00, 1, 0x33, R),
    f7("slt", 0x00, 2, 0x33, R),
    f7("sltu", 0x00, 3, 0x33, R),
    f7("xor", 0x00, 4, 0x33, R),
    f7("srl", 0x00, 5, 0x33, R),
    f7("sra", 0x20, 5, 0x33, R),
    f7("or", 0x00, 6, 0x33, R),
    f7("and", 0x00, 7, 0x33, R),
    f7("addw", 0x00, 0, 0x3b, R),
    f7("subw", 0x20, 0, 0x3b, R),
    f7("sllw", 0x00, 1, 0x3b, R),
    f7("srlw", 0x00, 5, 0x3b, R),
    f7("sraw", 0x20, 5, 0x3b, R),
    f7("mul", 0x01, 0, 0x33, R),
    f7("mulh", 0x01, 1, 0x33, R),
    f7("mulhsu", 0x01, 2, 0x33, R),
    f7("mulhu", 0x01, 3, 0x33, R),
    f7("div", 0x01, 4, 0x33, R),
    f7("divu", 0x01, 5, 0x33, R),
    f7("rem", 0x01, 6, 0x33, R),
    f7("remu", 0x01, 7, 0x33, R),
    f7("mulw", 0x01, 0, 0x3b, R),
    f7("divw", 0x01, 4, 0x3b, R),
    f7("divuw", 0x01, 5, 0x3b, R),
    f7("remw", 0x01, 6, 0x3b, R),
    f7("remuw", 0x01, 7, 0x3b, R),
    f7("sh1add", 0x10, 2, 0x33, R),
    f7("sh2add", 0x10, 4, 0x33, R),
    f7("sh3add", 0x10, 6, 0x33, R),
    f7("add.uw", 0x04, 0, 0x3b, R),
    f7("sh1add.uw", 0x10, 2, 0x3b, R),
    f7("sh2add.uw", 0x10, 4, 0x3b, R),
    f7("sh3add.uw", 0x10, 6, 0x3b, R),
    f7("andn", 0x20, 7, 0x33, R),
    f7("orn", 0x20, 6, 0x33, R),
    f7("xnor", 0x20, 4, 0x33, R),
    f7("min", 0x05, 4, 0x33, R),
    f7("minu", 0x05, 5, 0x33, R),
    f7("max", 0x05, 6, 0x33, R),
    f7("maxu", 0x05, 7, 0x33, R),
    f7("rol", 0x30, 1, 0x33, R),
    f7("ror", 0x30, 5, 0x33, R),
    f7("rolw", 0x30, 1, 0x3b, R),
    f7("rorw", 0x30, 5, 0x3b, R),
    f12("zext.h", 0x080, 4, 0x3b, UNARY),
    f7("bset", 0x14, 1, 0x33, R),
    f7("bclr", 0x24, 1, 0x33, R),
    f7("binv", 0x34, 1, 0x33, R),
    f7("bext", 0x24, 5, 0x33, R),
    f7("czero.eqz", 0x07, 5, 0x33, R),
    f7("czero.nez", 0x07, 7, 0x33, R),
    // Atomics.
    row("lr.w", 0xf9f0_707f, 0x1000_202f, Form::Atomic("da")),
    row("lr.d", 0xf9f0_707f, 0x1000_302f, Form::Atomic("da")),
    amo("sc.w", 0x03, 0, Form::Atomic("dta")),
    amo("sc.d", 0x03, 1, Form::Atomic("dta")),
    amo("amoswap.w", 0x01, 0, Form::Atomic("dta")),
    amo("amoswap.d", 0x01, 1, Form::Atomic("dta")),
    amo("amoadd.w", 0x00, 0, Form::Atomic("dta")),
    amo("amoadd.d", 0x00, 1, Form::Atomic("dta")),
    amo("amoxor.w", 0x04, 0, Form::Atomic("dta")),
    amo("amoxor.d", 0x04, 1, Form::Atomic("dta")),
    amo("amoand.w", 0x0c, 0, Form::Atomic("dta")),
    amo("amoand.d", 0x0c, 1, Form::Atomic("dta")),
    amo("amoor.w", 0x08, 0, Form::Atomic("dta")),
    amo("amoor.d", 0x08, 1, Form::Atomic("dta")),
    amo("amomin.w", 0x10, 0, Form::Atomic("dta")),
    amo("amomin.d", 0x10, 1, Form::Atomic("dta")),
    amo("amomax.w", 0x14, 0, Form::Atomic("dta")),
    amo("amomax.d", 0x14, 1, Form::Atomic("dta")),
    amo("amominu.w", 0x18, 0, Form::Atomic("dta")),
    amo("amominu.d", 0x18, 1, Form::Atomic("dta")),
    amo("amomaxu.w", 0x1c, 0, Form::Atomic("dta")),
    amo("amomaxu.d", 0x1c, 1, Form::Atomic("dta")),
    // Fences and caches.
    row("pause", !0, 0x0100_000f, Form::None),
    row("fence.tso", 0xfff0_707f, 0x8330_000f, Form::None),
    f3("fence", 0x0f, 0, Form::Fence),
    f3("fence.i", 0x0f, 1, Form::None),
    row("cbo.inval", 0xfff0_7fff, 0x0000_200f, Form::Regs("a")),
    row("cbo.clean", 0xfff0_7fff, 0x0010_200f, Form::Regs("a")),
    row("cbo.flush", 0xfff0_7fff, 0x0020_200f, Form::Regs("a")),
    row("cbo.zero", 0xfff0_7fff, 0x0040_200f, Form::Regs("a")),
    // SYSTEM.
    row("ecall", !0, 0x0000_0073, Form::None),
    row("ebreak", !0, 0x0010_0073, Form::None),
    row("sret", !0, 0x1020_0073, Form::None),
    row("mret", !0, 0x3020_0073, Form::None),
    row("wfi", !0, 0x1050_0073, Form::None),
    row("wrs.nto", !0, 0x00d0_0073, Form::None),
    row("wrs.sto", !0, 0x01d0_0073, Form::None),
    row("sfence.w.inval", !0, 0x1800_0073, Form::None),
    row("sfence.inval.ir", !0, 0x1810_0073, Form::None),
    row("sfence.vma", 0xfe00_7fff, 0x1200_0073, Form::Regs("st")),
    row("sinval.vma", 0xfe00_7fff, 0x1600_0073, Form::Regs("st")),
    row("mop.r", 0xb3c0_707f, 0x81c0_4073, UNARY),
    row("mop.rr", 0xb200_707f, 0x8200_4073, R),
    f3("csrrw", 0x73, 1, Form::Csr),
    f3("csrrs", 0x73, 2, Form::Csr),
    f3("csrrc", 0x73, 3, Form::Csr),
    f3("csrrwi", 0x73, 5, Form::CsrImm),
    f3("csrrsi", 0x73, 6, Form::CsrImm),
    f3("csrrci", 0x73, 7, Form::CsrImm),
    // Floating point.
    fma("fmadd.s", 0x43, 0),
    fma("fmadd.d", 0x43, 1),
    fma("fmsub.s", 0x47, 0),
    fma("fmsub.d", 0x47, 1),
    fma("fnmsub.s", 0x4b, 0),
    fma("fnmsub.d", 0x4b, 1),
    fma("fnmadd.s", 0x4f, 0),
    fma("fnmadd.d", 0x4f, 1),
    fr("fadd.s", 0x00, Form::Regs("DSTm")),
    fr("fadd.d", 0x01, Form::Regs("DSTm")),
    fr("fsub.s", 0x04, Form::Regs("DSTm")),
    fr("fsub.d", 0x05, Form::Regs("DSTm")),
    fr("fmul.s", 0x08, Form::Regs("DSTm")),
    fr("fmul.d", 0x09, Form::Regs("DSTm")),
    fr("fdiv.s", 0x0c, Form::Regs("DSTm")),
    fr("fdiv.d", 0x0d, Form::Regs("DSTm")),
    fc("fsqrt.s", 0x2c, 0, Form::Regs("DSm")),
    fc("fsqrt.d", 0x2d, 0, Form::Regs("DSm")),
    f7("fsgnj.s", 0x10, 0, 0x53, Form::Regs("DST")),
    f7("fsgnjn.s", 0x10, 1, 0x53, Form::Regs("DST")),
    f7("fsgnjx.s", 0x10, 2, 0x53, Form::Regs("DST")),
    f7("fsgnj.d", 0x11, 0, 0x53, Form::Regs("DST")),
    f7("fsgnjn.d", 0x11, 1, 0x53, Form::Regs("DST")),
    f7("fsgnjx.d", 0x11, 2, 0x53, Form::Regs("DST")),
    f7("fmin.s", 0x14, 0, 0x53, Form::Regs("DST")),
    f7("fmax.s", 0x14, 1, 0x53, Form::Regs("DST")),
    f7("fminm.s", 0x14, 2, 0x53, Form::Regs("DST")),
    f7("fmaxm.s", 0x14, 3, 0x53, Form::Regs("DST")),
    f7("fmin.d", 0x15, 0, 0x53, Form::Regs("DST")),
    f7("fmax.d", 0x15, 1, 0x53, Form::Regs("DST")),
    f7("fminm.d", 0x15, 2, 0x53, Form::Regs("DST")),
    f7("fmaxm.d", 0x15, 3, 0x53, Form::Regs("DST")),
    f7("fle.s", 0x50, 0, 0x53, Form::Regs("dST")),
    f7("flt.s", 0x50, 1, 0x53, Form::Regs("dST")),
    f7("feq.s", 0x50, 2, 0x53, Form::Regs("dST")),
    f7("fleq.s", 0x50, 4, 0x53, Form::Regs("dST")),
    f7("fltq.s", 0x50, 5, 0x53, Form::Regs("dST")),
    f7("fle.d", 0x51, 0, 0x53, Form::Regs("dST")),
    f7("flt.d", 0x51, 1, 0x53, Form::Regs("dST")),
    f7("feq.d", 0x51, 2, 0x53, Form::Regs("dST")),
    f7("fleq.d", 0x51, 4, 0x53, Form::Regs("dST")),
    f7("fltq.d", 0x51, 5, 0x53, Form::Regs("dST")),
    fc("fcvt.s.d", 0x20, 1, Form::Regs("DSm")),
    fc("fcvt.s.h", 0x20, 2, Form::Regs("DS")),
    fc("fround.s", 0x20, 4, Form::Regs("DSm")),
    fc("froundnx.s", 0x20, 5, Form::Regs("DSm")),
    fc("fcvt.d.s", 0x21, 0, Form::Regs("DS")),
    fc("fcvt.d.h", 0x21, 2, Form::Regs("DS")),
    fc("fround.d", 0x21, 4, Form::Regs("DSm")),
    fc("froundnx.d", 0x21, 5, Form::Regs("DSm")),
    fc("fcvt.h.s", 0x22, 0, Form::Regs("DSm")),
    fc("fcvt.h.d", 0x22, 1, Form::Regs("DSm")),
    fc("fcvt.w.s", 0x60, 0, Form::Regs("dSm")),
    fc("fcvt.wu.s", 0x60, 1, Form::Regs("dSm")),
    fc("fcvt.l.s", 0x60, 2, Form::Regs("dSm")),
    fc("fcvt.lu.s", 0x60, 3, Form::Regs("dSm")),
    fc("fcvt.w.d", 0x61, 0, Form::Regs("dSm")),
    fc("fcvt.wu.d", 0x61, 1, Form::Regs("dSm")),
    fc("fcvt.l.d", 0x61, 2, Form::Regs("dSm")),
    fc("fcvt.lu.d", 0x61, 3, Form::Regs("dSm")),
    fc("fcvtmod.w.d", 0x61, 8, Form::Regs("dSm")),
    fc("fcvt.s.w", 0x68, 0, Form::Regs("Dsm")),
    fc("fcvt.s.wu", 0x68, 1, Form::Regs("Dsm")),
    fc("fcvt.s.l", 0x68, 2, Form::Regs("Dsm")),
    fc("fcvt.s.lu", 0x68, 3, Form::Regs("Dsm")),
    fc("fcvt.d.w", 0x69, 0, Form::Regs("Ds")),
    fc("fcvt.d.wu", 0x69, 1, Form::Regs("Ds")),
    fc("fcvt.d.l", 0x69, 2, Form::Regs("Dsm")),
    fc("fcvt.d.lu", 0x69, 3, Form::Regs("Dsm")),
    f12("fmv.x.w", 0xe00, 0, 0x53, Form::Regs("dS")),
    f12("fmv.x.d", 0xe20, 0, 0x53, Form::Regs("dS")),
    f12("fmv.x.h", 0xe40, 0, 0x53, Form::Regs("dS")),
    f12("fclass.s", 0xe00, 1, 0x53, Form::Regs("dS")),
    f12("fclass.d", 0xe20, 1, 0x53, Form::Regs("dS")),
    f12("fmv.w.x", 0xf00, 0, 0x53, Form::Regs("Ds")),
    f12("fmv.d.x", 0xf20, 0, 0x53, Form::Regs("Ds")),
    f12("fmv.h.x", 0xf40, 0, 0x53, Form::Regs("Ds")),
    f12("fli.s", 0xf01, 0, 0x53, Form::LoadImm),
    f12("fli.d", 0xf21, 0, 0x53, Form::LoadImm),
];

/// The constants of FLI.
const FLOAT_IMMEDIATES: [&str; 32] = [
    "-1", "min", "2^-16", "2^-15", "2^-8", "2^-7", "0.0625", "0.125", "0.25", "0.3125", "0.375",
    "0.4375", "0.5", "0.625", "0.75", "0.875", "1", "1.25", "1.5", "1.75", "2", "2.5", "3", "4",
    "8", "16", "128", "256", "2^15", "2^16", "inf", "nan",
];

/// The instruction in full, without any of the assembler's short forms.
pub fn plain(insn: u32, pc: u64) -> String {
    let Some(row) = TABLE.iter().find(|r| insn & r.mask == r.bits) else {
        return format!("illegal {insn:#010x}");
    };
    let field = |low: u32| (insn >> low & 31) as usize;
    let (rd, rs1, rs2) = (field(7), field(15), field(20));
    let sext = |value: u32, bits: u32| (value << (32 - bits)) as i32 >> (32 - bits);
    let imm_i = insn as i32 >> 20;
    let imm_s = (insn as i32 >> 25) << 5 | rd as i32;
    let near = |offset: i32| pc.wrapping_add(offset as i64 as u64);

    let regs = |letters: &str| {
        let mut out = Vec::new();
        for letter in letters.chars() {
            out.push(match letter {
                'd' => REG_NAMES[rd].to_string(),
                's' => REG_NAMES[rs1].to_string(),
                't' => REG_NAMES[rs2].to_string(),
                'D' => FLOAT_NAMES[rd].to_string(),
                'S' => FLOAT_NAMES[rs1].to_string(),
                'T' => FLOAT_NAMES[rs2].to_string(),
                'R' => FLOAT_NAMES[field(27)].to_string(),
                'a' => format!("({})", REG_NAMES[rs1]),
                'm' => match insn >> 12 & 7 {
                    7 => continue,
                    mode => ["rne", "rtz", "rdn", "rup", "rmm", "rm5", "rm6"][mode as usize].into(),
                },
                _ => unreachable!(),
            });
        }
        out.join(",")
    };

    let mut name = row.name.to_string();
    let operands = match row.form {
        Form::None => String::new(),
        Form::Regs(letters) => regs(letters),
        Form::Imm => format!("{},{},{imm_i}", REG_NAMES[rd], REG_NAMES[rs1]),
        Form::Shift => {
            let amount = insn >> 20 & 63;
            format!("{},{},{amount:#x}", REG_NAMES[rd], REG_NAMES[rs1])
        }
        Form::Load(letter) => format!("{},{imm_i}({})", regs(letter), REG_NAMES[rs1]),
        Form::Store(letter) => format!("{},{imm_s}({})", regs(letter), REG_NAMES[rs1]),
        Form::Branch => {
            let offset = insn >> 31 << 12
                | (insn >> 7 & 1) << 11
                | (insn >> 25 & 63) << 5
                | (insn >> 8 & 15) << 1;
            format!("{},{:x}", regs("st"), near(sext(offset, 13)))
        }
        Form::Jump => {
            let offset = insn >> 31 << 20
                | (insn >> 12 & 0xff) << 12
                | (insn >> 20 & 1) << 11
                | (insn >> 21 & 0x3ff) << 1;
            format!("{},{:x}", REG_NAMES[rd], near(sext(offset, 21)))
        }
        Form::Upper => format!("{},{:#x}", REG_NAMES[rd], insn >> 12),
        Form::Csr => format!(
            "{},{},{}",
            REG_NAMES[rd],
            csr_name(insn >> 20),
            REG_NAMES[rs1]
        ),
        Form::CsrImm => format!("{},{},{rs1}", REG_NAMES[rd], csr_name(insn >> 20)),
        Form::Atomic(letters) => {
            name += ["", ".rl", ".aq", ".aqrl"][(insn >> 25 & 3) as usize];
            regs(letters)
        }
        Form::Fence => {
            let set = |bits: u32| -> String {
                let letters = "iorw".chars().enumerate();
                letters
                    .filter(|(i, _)| bits >> (3 - i) & 1 != 0)
                    .map(|(_, c)| c)
                    .collect()
            };
            format!("{},{}", set(insn >> 24 & 15), set(insn >> 20 & 15))
        }
        Form::Prefetch => format!("{}({})", imm_s & !31, REG_NAMES[rs1]),
        Form::LoadImm => format!("{},{}", FLOAT_NAMES[rd], FLOAT_IMMEDIATES[rs1]),
    };
    if name.starts_with("mop.r") {
        let low = insn >> 26 & 3 | insn >> 28 & 4;
        let number = if name == "mop.r" {
            insn >> 20 & 3 | low << 2
        } else {
            low
        };
        name += &format!(".{number}");
    }
    if operands.is_empty() {
        name
    } else {
        format!("{name} {operands}")
    }
}

/// Whether the core has such an instruction. It may still refuse it.
pub fn is_known(insn: u32) -> bool {
    TABLE.iter().any(|row| insn & row.mask == row.bits)
}

/// The instruction as one would write it.
pub fn disassemble(insn: u32, pc: u64) -> String {
    let field = |low: u32| (insn >> low & 31) as usize;
    let (rd, rs1, rs2) = (field(7), field(15), field(20));
    let imm = insn as i32 >> 20;
    let (d, s, t) = (REG_NAMES[rd], REG_NAMES[rs1], REG_NAMES[rs2]);
    let full = plain(insn, pc);
    let target = || full.rsplit(',').next().unwrap().to_string();
    let csr = || csr_name(insn >> 20);
    match (insn & 0x7f, insn >> 12 & 7) {
        (0x13, 0) if insn == 0x13 => "nop".into(),
        (0x13, 0) if rs1 == 0 => format!("li {d},{imm}"),
        (0x13, 0) if imm == 0 => format!("mv {d},{s}"),
        (0x13, 4) if imm == -1 => format!("not {d},{s}"),
        (0x13, 3) if imm == 1 => format!("seqz {d},{s}"),
        (0x1b, 0) if imm == 0 => format!("sext.w {d},{s}"),
        // C.MV is an ADD to x0 when it is expanded.
        (0x33, 0) if insn >> 25 == 0 && rs1 == 0 => format!("mv {d},{t}"),
        (0x33, 0) if insn >> 25 == 0x20 && rs1 == 0 => format!("neg {d},{t}"),
        (0x33, 3) if insn >> 25 == 0 && rs1 == 0 => format!("snez {d},{t}"),
        (0x63, 0) if rs2 == 0 => format!("beqz {s},{}", target()),
        (0x63, 1) if rs2 == 0 => format!("bnez {s},{}", target()),
        (0x63, 4) if rs2 == 0 => format!("bltz {s},{}", target()),
        (0x63, 5) if rs2 == 0 => format!("bgez {s},{}", target()),
        (0x63, 4) if rs1 == 0 => format!("bgtz {t},{}", target()),
        (0x63, 5) if rs1 == 0 => format!("blez {t},{}", target()),
        (0x67, 0) if insn == 0x8067 => "ret".into(),
        (0x67, 0) if rd == 0 && imm == 0 => format!("jr {s}"),
        (0x67, 0) if rd == 1 && imm == 0 => format!("jalr {s}"),
        (0x6f, _) if rd == 0 => format!("j {}", target()),
        (0x6f, _) if rd == 1 => format!("jal {}", target()),
        (0x73, 1) if rd == 0 => format!("csrw {},{s}", csr()),
        (0x73, 2) if rs1 == 0 => format!("csrr {d},{}", csr()),
        (0x73, 2) if rd == 0 => format!("csrs {},{s}", csr()),
        (0x73, 3) if rd == 0 => format!("csrc {},{s}", csr()),
        (0x73, 5) if rd == 0 => format!("csrwi {},{rs1}", csr()),
        (0x73, 6) if rd == 0 => format!("csrsi {},{rs1}", csr()),
        (0x73, 7) if rd == 0 => format!("csrci {},{rs1}", csr()),
        _ => full,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_forms() {
        let cases = [
            (0x0000_0013, "nop"),
            (0x0050_0513, "li a0,5"),
            (0x0005_8513, "mv a0,a1"),
            (0x00b0_0533, "mv a0,a1"),
            (0x0000_8067, "ret"),
            (0xfe05_1ee3, "bnez a0,80000ffc"),
            (0x0100_006f, "j 80001010"),
            (0x3412_9073, "csrw mepc,t0"),
            (0xf140_2573, "csrr a0,mhartid"),
            (0x00b5_0533, "add a0,a0,a1"),
            (0xffff_ffff, "illegal 0xffffffff"),
        ];
        for (insn, text) in cases {
            assert_eq!(disassemble(insn, 0x8000_1000), text);
        }
    }

    /// Compares with binutils on every program in DISASM_ELFS, a list of paths. `make
    /// viewer-tests` sets it to all of riscv-tests.
    #[test]
    fn agrees_with_objdump() {
        let Ok(elfs) = std::env::var("DISASM_ELFS") else {
            return;
        };
        let objdump = std::env::var("OBJDUMP").unwrap_or("riscv64-elf-objdump".into());
        let output = std::process::Command::new(objdump)
            .args(["-d", "-M", "no-aliases"])
            .args(elfs.split_whitespace())
            .output()
            .unwrap();
        let text = String::from_utf8(output.stdout).unwrap();
        let mut names = std::collections::BTreeSet::new();
        let mut wrong = std::collections::BTreeMap::new();
        for line in text.lines() {
            // "    80000000:\t04c0006f          \tjal\tzero,8000004c <reset_vector>"
            let parts: Vec<&str> = line.split('\t').collect();
            let [pc, code, name, rest @ ..] = parts.as_slice() else {
                continue;
            };
            let (Ok(pc), Ok(insn)) = (
                u64::from_str_radix(pc.trim().trim_end_matches(':'), 16),
                u32::from_str_radix(code.trim(), 16),
            ) else {
                continue;
            };
            if code.trim().len() != 8 || name.starts_with('.') || *name == "unimp" {
                continue;
            }
            let operands = rest
                .first()
                .map_or("", |r| r.split([' ', '#']).next().unwrap());
            let operands = operands.trim_end_matches(",dyn");
            let theirs = format!("{name} {operands}");
            let ours = plain(insn, pc);
            names.insert(name.to_string());
            // CSRs that the core lacks go by number here.
            let numbered = name.starts_with("csrr") && ours.contains(",0x");
            if ours.trim() != theirs.trim() && !numbered {
                wrong.insert(name.to_string(), format!("{insn:#010x} at {pc:#x}: {ours}"));
            }
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
        assert!(
            names.len() > 150,
            "only {} instructions compared",
            names.len()
        );
    }
}
