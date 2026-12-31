//! Names instructions of the core's ISA. Compressed ones have been expanded by the core
//! before they get here, so there are only 32-bit encodings.

mod table;

use table::TABLE;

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
    (0x5c0, "svittu"),
    (0x5c1, "senvmtagexclude0"),
    (0x5c2, "senvmtagexclude1"),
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
mod tests;
