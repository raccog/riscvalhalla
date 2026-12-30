mod encodings;
pub use encodings::*;
#[inline]
pub const fn sext(value: u64, bits: u32) -> i64 {
    debug_assert!(bits > 0 && bits < 64);
    let shift = 64 - bits;
    ((value << shift) as i64) >> shift
}

#[inline]
pub const fn sext16(value: u64) -> u64 {
    (value as i16) as i64 as u64
}

#[inline]
pub const fn sext32(value: u64) -> u64 {
    (value as i32) as i64 as u64
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StoreInfo {
    pub base: usize,
    pub src: usize,
    pub offset: i64,
    pub len: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Instr(pub u32);

impl Instr {
    #[inline]
    pub const fn raw_c(self) -> u16 {
        (self.0 & 0xffff) as u16
    }

    #[inline]
    pub const fn is_compressed(self) -> bool {
        self.quadrant() != 0b11
    }

    #[inline]
    pub const fn quadrant(self) -> u32 {
        self.0 & 0b11
    }

    #[inline]
    pub const fn rs1_c(self) -> usize {
        (((self.0 >> 7) & 0b111) | 0b1000) as usize
    }

    #[inline]
    pub const fn rs2_c(self) -> usize {
        (((self.0 >> 2) & 0b111) | 0b1000) as usize
    }

    #[inline]
    pub const fn rs2_cr(self) -> usize {
        ((self.0 >> 2) & 0b11111) as usize
    }

    #[inline]
    pub const fn rd_c(self) -> usize {
        self.funct3_cb() as usize | 0b1000
    }

    #[inline]
    pub const fn funct2_word_bit(self) -> u32 {
        (self.0 >> 12) & 1
    }

    #[inline]
    pub const fn funct2_c(self) -> u32 {
        (self.0 >> 5) & 0b11
    }

    #[inline]
    pub const fn funct2_cb(self) -> u32 {
        (self.0 >> 10) & 0b11
    }

    #[inline]
    pub const fn funct3_c(self) -> u32 {
        (self.0 >> 13) & 0b111
    }

    #[inline]
    pub const fn funct3_cb(self) -> u32 {
        (self.0 >> 2) & 0b111
    }

    #[inline]
    pub const fn funct6_c(self) -> u32 {
        (self.0 >> 10) & 0b111111
    }

    #[inline]
    pub const fn nzimm(self) -> i64 {
        sext((((self.0 >> 2) & 0x1f) | ((self.0 >> 7) & 0x20)) as u64, 6)
    }

    #[inline]
    pub const fn nzuimm(self) -> u64 {
        (((self.0 >> 4) & 4)
            | ((self.0 >> 2) & 8)
            | ((self.0 >> 1) & 0x3c0)
            | ((self.0 >> 7) & 0x30)) as u64
    }

    #[inline]
    pub const fn imm_lui_c(self) -> i64 {
        sext(
            (((self.0 << 5) & 0x2_0000) | ((self.0 << 10) & 0x1_f000)) as u64,
            18,
        )
    }

    #[inline]
    pub const fn imm_j_c(self) -> i64 {
        sext(
            (((self.0 << 3) & 0x20)
                | ((self.0 >> 2) & 0xe)
                | ((self.0 >> 1) & 0xb40)
                | ((self.0 << 1) & 0x80)
                | ((self.0 << 2) & 0x400)
                | ((self.0 >> 7) & 0x10)) as u64,
            12,
        )
    }

    #[inline]
    pub const fn imm_b_c(self) -> i64 {
        sext(
            (((self.0 >> 4) & 0x100)
                | ((self.0 >> 7) & 0x18)
                | ((self.0 << 1) & 0xc0)
                | ((self.0 >> 2) & 6)
                | ((self.0 << 3) & 0x20)) as u64,
            9,
        )
    }

    #[inline]
    pub const fn imm_addi16_sp_c(self) -> i64 {
        sext(
            (((self.0 >> 3) & 0x200)
                | ((self.0 >> 2) & 0x10)
                | ((self.0 << 1) & 0x40)
                | ((self.0 << 4) & 0x180)
                | ((self.0 << 3) & 0x20)) as u64,
            10,
        )
    }

    #[inline]
    pub const fn imm_w_c(self) -> u64 {
        (((self.0 >> 4) & 4) | ((self.0 << 1) & 0x40) | ((self.0 >> 7) & 0x38)) as u64
    }

    #[inline]
    pub const fn imm_d_c(self) -> u64 {
        (((self.0 << 1) & 0xc0) | ((self.0 >> 7) & 0x38)) as u64
    }

    #[inline]
    pub const fn imm_lwsp_c(self) -> u64 {
        (((self.0 >> 7) & 0x20) | ((self.0 >> 2) & 0x1c) | ((self.0 << 4) & 0xc0)) as u64
    }

    #[inline]
    pub const fn imm_ldsp_c(self) -> u64 {
        (((self.0 >> 7) & 0x20) | ((self.0 >> 2) & 0x18) | ((self.0 << 4) & 0x1c0)) as u64
    }

    #[inline]
    pub const fn imm_swsp_c(self) -> u64 {
        (((self.0 >> 7) & 0x3c) | ((self.0 >> 1) & 0xc0)) as u64
    }

    #[inline]
    pub const fn imm_sdsp_c(self) -> u64 {
        (((self.0 >> 7) & 0x38) | ((self.0 >> 1) & 0x1c0)) as u64
    }

    #[inline]
    pub const fn imm_byte_c(self) -> u64 {
        (((self.0 >> 6) & 1) | ((self.0 >> 4) & 2)) as u64
    }

    #[inline]
    pub const fn imm_half_c(self) -> u64 {
        ((self.0 >> 4) & 2) as u64
    }

    #[inline]
    pub const fn byte_len(self) -> u64 {
        if self.is_compressed() { 2 } else { 4 }
    }

    pub const fn store_info(self) -> Option<StoreInfo> {
        if self.is_compressed() {
            match (self.quadrant(), self.funct3_c()) {
                (QUADRANT0, FUNCT3C_SW) => Some(StoreInfo {
                    base: self.rs1_c(),
                    src: self.rs2_c(),
                    offset: self.imm_w_c() as i64,
                    len: 4,
                }),
                (QUADRANT0, FUNCT3C_SD) => Some(StoreInfo {
                    base: self.rs1_c(),
                    src: self.rs2_c(),
                    offset: self.imm_d_c() as i64,
                    len: 8,
                }),
                (QUADRANT2, FUNCT3C_SWSP) => Some(StoreInfo {
                    base: 2,
                    src: self.rs2_cr(),
                    offset: self.imm_swsp_c() as i64,
                    len: 4,
                }),
                (QUADRANT2, FUNCT3C_SDSP) => Some(StoreInfo {
                    base: 2,
                    src: self.rs2_cr(),
                    offset: self.imm_sdsp_c() as i64,
                    len: 8,
                }),
                _ => match (self.quadrant(), self.funct6_c()) {
                    (QUADRANT0, FUNCT6C_SB) => Some(StoreInfo {
                        base: self.rs1_c(),
                        src: self.rs2_c(),
                        offset: self.imm_byte_c() as i64,
                        len: 1,
                    }),
                    (QUADRANT0, FUNCT6C_SH) if ((self.0 >> 6) & 1) == 0 => Some(StoreInfo {
                        base: self.rs1_c(),
                        src: self.rs2_c(),
                        offset: self.imm_half_c() as i64,
                        len: 2,
                    }),
                    _ => None,
                },
            }
        } else if self.opcode() == OPCODE_STORE {
            let len = match self.funct3() {
                FUNCT3_SB => 1,
                FUNCT3_SH => 2,
                FUNCT3_SW => 4,
                FUNCT3_SD => 8,
                _ => return None,
            };
            Some(StoreInfo {
                base: self.rs1(),
                src: self.rs2(),
                offset: self.imm_s(),
                len,
            })
        } else {
            None
        }
    }

    #[inline]
    pub const fn opcode(self) -> u32 {
        self.0 & 0x7f
    }

    #[inline]
    pub const fn rd(self) -> usize {
        ((self.0 >> 7) & 0x1f) as usize
    }

    #[inline]
    pub const fn rs1(self) -> usize {
        ((self.0 >> 15) & 0x1f) as usize
    }

    #[inline]
    pub const fn rs2(self) -> usize {
        ((self.0 >> 20) & 0x1f) as usize
    }

    #[inline]
    pub const fn rs3(self) -> usize {
        ((self.0 >> 27) & 0x1f) as usize
    }

    #[inline]
    pub const fn fmt(self) -> u32 {
        (self.0 >> 25) & 0b11
    }

    #[inline]
    pub const fn funct3(self) -> u32 {
        (self.0 >> 12) & 0x7
    }

    #[inline]
    pub const fn rm(self) -> u32 {
        self.funct3()
    }

    #[inline]
    pub const fn funct5(self) -> u32 {
        (self.0 >> 27) & 0x1f
    }

    #[inline]
    pub const fn funct6(self) -> u32 {
        (self.0 >> 26) & 0x3f
    }

    #[inline]
    pub const fn funct7(self) -> u32 {
        (self.0 >> 25) & 0x7f
    }

    #[inline]
    pub const fn funct12(self) -> u32 {
        (self.0 >> 20) & 0xfff
    }

    #[inline]
    pub const fn shamt(self) -> u32 {
        (self.0 >> 20) & 0x3f
    }

    #[inline]
    pub const fn shamt_c(self) -> u32 {
        ((self.0 >> 7) & 0x20) | ((self.0 >> 2) & 0x1f)
    }

    #[inline]
    pub const fn imm_i(self) -> i64 {
        sext((self.0 >> 20) as u64, 12)
    }

    #[inline]
    pub const fn imm_s(self) -> i64 {
        let lo = (self.0 >> 7) & 0x1f;
        let hi = (self.0 >> 25) & 0x7f;
        sext(((hi << 5) | lo) as u64, 12)
    }

    #[inline]
    pub const fn imm_b(self) -> i64 {
        let b11 = (self.0 >> 7) & 0x1;
        let b4_1 = (self.0 >> 8) & 0xf;
        let b10_5 = (self.0 >> 25) & 0x3f;
        let b12 = (self.0 >> 31) & 0x1;
        let raw = (b12 << 12) | (b11 << 11) | (b10_5 << 5) | (b4_1 << 1);
        sext(raw as u64, 13)
    }

    #[inline]
    pub const fn imm_u(self) -> i64 {
        (self.0 & 0xffff_f000) as i32 as i64
    }

    #[inline]
    pub const fn imm_j(self) -> i64 {
        let b19_12 = (self.0 >> 12) & 0xff;
        let b11 = (self.0 >> 20) & 0x1;
        let b10_1 = (self.0 >> 21) & 0x3ff;
        let b20 = (self.0 >> 31) & 0x1;
        let raw = (b20 << 20) | (b19_12 << 12) | (b11 << 11) | (b10_1 << 1);
        sext(raw as u64, 21)
    }
}

#[cfg(test)]
mod tests;
