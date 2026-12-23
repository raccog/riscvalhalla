use super::{Instr, OPCODE_LOAD_FP};

pub const OPIVV: u32 = 0;
pub const OPFVV: u32 = 1;
pub const OPMVV: u32 = 2;
pub const OPIVI: u32 = 3;
pub const OPIVX: u32 = 4;
pub const OPFVF: u32 = 5;
pub const OPMVX: u32 = 6;
pub const OPCFG: u32 = 7;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MemoryMode {
    Unit,
    Strided,
    Indexed,
    FaultOnlyFirst,
    Whole,
    Mask,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[rustfmt::skip]
pub enum Op {
    Add, Sub, Rsub, Minu, Min, Maxu, Max, And, Andn, Or, Xor,
    Gather, Gather16, Slideup, Slidedown, Slide1up, Slide1down,
    Adc, Madc, Sbc, Msbc, Merge, Move, MvGroup, Extract, Insert,
    Mseq, Msne, Msltu, Mslt, Msleu, Msle, Msgtu, Msgt,
    Saddu, Sadd, Ssubu, Ssub, Sll, Smul, Srl, Sra, Ssrl, Ssra, Nsrl, Nsra, Nclipu, Nclip,
    Ror, Rol, Wsll, Brev8, Rev8, Brev, Clz, Ctz, Cpopv,
    Redsum, Redand, Redor, Redxor, Redminu, Redmin, Redmaxu, Redmax, Wredsumu, Wredsum,
    Aaddu, Aadd, Asubu, Asub, Cpop, First, Zext, Sext, Msbf, Msof, Msif, Iota, Id, Compress,
    Mandn, Mand, Mor, Mxor, Morn, Mnand, Mnor, Mxnor,
    Divu, Div, Remu, Rem, Mulhu, Mul, Mulhsu, Mulh, Madd, Nmsub, Macc, Nmsac,
    Waddu, Wadd, Wsubu, Wsub, WadduW, WaddW, WsubuW, WsubW,
    Wmulu, Wmulsu, Wmul, Wmaccu, Wmacc, Wmaccus, Wmaccsu,
    Fadd, Fsub, Fmin, Fmax, Fsgnj, Fsgnjn, Fsgnjx, Mfeq, Mfle, Mflt, Mfne, Mfgt, Mfge,
    Fdiv, Frdiv, Fmul, Frsub, Fmadd, Fnmadd, Fmsub, Fnmsub, Fmacc, Fnmacc, Fmsac, Fnmsac,
    Fwadd, Fwsub, FwaddW, FwsubW, Fwmul, Fwmacc, Fwnmacc, Fwmsac, Fwnmsac,
    Fredsum, Fredmin, Fredmax, Fwredsum, Fcvt, Fwcvt, Fncvt, Fsqrt, Frsqrt7, Frec7, Fclass,
}

impl Instr {
    pub fn vector_fields(self) -> usize {
        (self.0 >> 29) as usize + 1
    }

    pub fn vector_memory_mode(self) -> Option<MemoryMode> {
        // mew=1 is reserved for widths beyond 64 bits. Both indexed
        // encodings permit the interpreter's increasing element order.
        if self.0 & (1 << 28) != 0 {
            return None;
        }
        match (self.0 >> 26) & 3 {
            0 => match self.rs2() {
                0 => Some(MemoryMode::Unit),
                8 if !self.masked() => Some(MemoryMode::Whole),
                11 if !self.masked() && self.vector_fields() == 1 && self.funct3() == 0 => {
                    Some(MemoryMode::Mask)
                }
                16 if self.opcode() == OPCODE_LOAD_FP => Some(MemoryMode::FaultOnlyFirst),
                _ => None,
            },
            2 => Some(MemoryMode::Strided),
            _ => Some(MemoryMode::Indexed),
        }
    }

    pub fn vector_width(self) -> Option<usize> {
        match self.funct3() {
            0 => Some(8),
            5 => Some(16),
            6 => Some(32),
            7 => Some(64),
            _ => None,
        }
    }

    pub fn masked(self) -> bool {
        self.0 & (1 << 25) == 0
    }

    pub fn vector_type(self, rs2: u64) -> Option<u64> {
        match self.0 >> 30 {
            0 | 1 => Some(self.funct12() as u64),
            3 => Some((self.funct12() & 0x3ff) as u64),
            _ if self.funct7() == 0x40 => Some(rs2),
            _ => None,
        }
    }

    pub fn vector_op(self) -> Option<Op> {
        use Op::*;
        let form = self.funct3();
        let masked = self.masked();
        let sub = self.rs1();
        let f = self.funct6();
        Some(match form {
            OPIVV | OPIVX | OPIVI => match f {
                0x00 => Add,
                0x01 if form != OPIVI => Andn,
                0x02 if form != OPIVI => Sub,
                0x03 if form != OPIVV => Rsub,
                0x04 if form != OPIVI => Minu,
                0x05 if form != OPIVI => Min,
                0x06 if form != OPIVI => Maxu,
                0x07 if form != OPIVI => Max,
                0x09 => And,
                0x0a => Or,
                0x0b => Xor,
                0x0c => Gather,
                0x0e if form == OPIVV => Gather16,
                0x0e => Slideup,
                0x0f if form != OPIVV => Slidedown,
                0x10 if masked => Adc,
                0x11 => Madc,
                0x12 if masked && form != OPIVI => Sbc,
                0x13 if form != OPIVI => Msbc,
                0x14 => Ror,
                // vror.vi encodes uimm[5] in bit 26 (funct6 LSB); OPIVV/OPIVX use 0x15 for vrol.
                0x15 if form == OPIVI => Ror,
                0x15 => Rol,
                0x17 if masked => Merge,
                0x17 if self.rs2() == 0 => Move,
                0x18 => Mseq,
                0x19 => Msne,
                0x1a if form != OPIVI => Msltu,
                0x1b if form != OPIVI => Mslt,
                0x1c => Msleu,
                0x1d => Msle,
                0x1e if form != OPIVV => Msgtu,
                0x1f if form != OPIVV => Msgt,
                0x20 => Saddu,
                0x21 => Sadd,
                0x22 if form != OPIVI => Ssubu,
                0x23 if form != OPIVI => Ssub,
                0x25 => Sll,
                0x27 if form != OPIVI => Smul,
                0x27 if !masked && (sub + 1).is_power_of_two() && sub < 8 => MvGroup,
                0x28 => Srl,
                0x29 => Sra,
                0x2a => Ssrl,
                0x2b => Ssra,
                0x2c => Nsrl,
                0x2d => Nsra,
                0x2e => Nclipu,
                0x2f => Nclip,
                0x30 if form == OPIVV => Wredsumu,
                0x31 if form == OPIVV => Wredsum,
                0x35 => Wsll,
                _ => return None,
            },
            OPMVV | OPMVX => match f {
                0x00..=0x07 if form == OPMVV => [
                    Redsum, Redand, Redor, Redxor, Redminu, Redmin, Redmaxu, Redmax,
                ][f as usize],
                0x08 => Aaddu,
                0x09 => Aadd,
                0x0a => Asubu,
                0x0b => Asub,
                0x0e if form == OPMVX => Slide1up,
                0x0f if form == OPMVX => Slide1down,
                0x10 if form == OPMVX && !masked && self.rs2() == 0 => Insert,
                0x10 if form == OPMVV => match sub {
                    0 if !masked => Extract,
                    16 => Cpop,
                    17 => First,
                    _ => return None,
                },
                0x12 if form == OPMVV => match sub {
                    2 | 4 | 6 => Zext,
                    3 | 5 | 7 => Sext,
                    8 => Brev8,
                    9 => Rev8,
                    10 => Brev,
                    12 => Clz,
                    13 => Ctz,
                    14 => Cpopv,
                    _ => return None,
                },
                0x14 if form == OPMVV => match sub {
                    1 => Msbf,
                    2 => Msof,
                    3 => Msif,
                    16 => Iota,
                    17 if self.rs2() == 0 => Id,
                    _ => return None,
                },
                0x17 if form == OPMVV && !masked => Compress,
                0x18..=0x1f if form == OPMVV && !masked => {
                    [Mandn, Mand, Mor, Mxor, Morn, Mnand, Mnor, Mxnor][f as usize & 7]
                }
                0x20 => Divu,
                0x21 => Div,
                0x22 => Remu,
                0x23 => Rem,
                0x24 => Mulhu,
                0x25 => Mul,
                0x26 => Mulhsu,
                0x27 => Mulh,
                0x29 => Madd,
                0x2b => Nmsub,
                0x2d => Macc,
                0x2f => Nmsac,
                0x30 => Waddu,
                0x31 => Wadd,
                0x32 => Wsubu,
                0x33 => Wsub,
                0x34 => WadduW,
                0x35 => WaddW,
                0x36 => WsubuW,
                0x37 => WsubW,
                0x38 => Wmulu,
                0x3a => Wmulsu,
                0x3b => Wmul,
                0x3c => Wmaccu,
                0x3d => Wmacc,
                0x3e if form == OPMVX => Wmaccus,
                0x3f => Wmaccsu,
                _ => return None,
            },
            OPFVV | OPFVF => match f {
                0x00 => Fadd,
                0x01 | 0x03 if form == OPFVV => Fredsum,
                0x02 => Fsub,
                0x04 => Fmin,
                0x05 if form == OPFVV => Fredmin,
                0x06 => Fmax,
                0x07 if form == OPFVV => Fredmax,
                0x08 => Fsgnj,
                0x09 => Fsgnjn,
                0x0a => Fsgnjx,
                0x0e if form == OPFVF => Slide1up,
                0x0f if form == OPFVF => Slide1down,
                0x10 if form == OPFVF && !masked && self.rs2() == 0 => Insert,
                0x10 if form == OPFVV && !masked && sub == 0 => Extract,
                0x12 if form == OPFVV => match sub {
                    0..=3 | 6 | 7 => Fcvt,
                    8..=12 | 14 | 15 => Fwcvt,
                    16..=23 => Fncvt,
                    _ => return None,
                },
                0x13 if form == OPFVV => match sub {
                    0 => Fsqrt,
                    4 => Frsqrt7,
                    5 => Frec7,
                    16 => Fclass,
                    _ => return None,
                },
                0x17 if form == OPFVF && masked => Merge,
                0x17 if form == OPFVF && self.rs2() == 0 => Move,
                0x18 => Mfeq,
                0x19 => Mfle,
                0x1b => Mflt,
                0x1c => Mfne,
                0x1d if form == OPFVF => Mfgt,
                0x1f if form == OPFVF => Mfge,
                0x20 => Fdiv,
                0x21 if form == OPFVF => Frdiv,
                0x24 => Fmul,
                0x27 if form == OPFVF => Frsub,
                0x28..=0x2f => {
                    [Fmadd, Fnmadd, Fmsub, Fnmsub, Fmacc, Fnmacc, Fmsac, Fnmsac][f as usize & 7]
                }
                0x30 => Fwadd,
                0x31 | 0x33 if form == OPFVV => Fwredsum,
                0x32 => Fwsub,
                0x34 => FwaddW,
                0x36 => FwsubW,
                0x38 => Fwmul,
                0x3c => Fwmacc,
                0x3d => Fwnmacc,
                0x3e => Fwmsac,
                0x3f => Fwnmsac,
                _ => return None,
            },
            _ => return None,
        })
    }
}
