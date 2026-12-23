pub const NUM_REGS: usize = 32;
pub const VLEN: usize = 256;
pub const ELEN: usize = 64;
pub const VLEN_BYTES: usize = VLEN / 8;

pub const REG_NAMES: [&str; NUM_REGS] = [
    "zero", "ra", "sp", "gp", "tp", "t0", "t1", "t2", "s0", "s1", "a0", "a1", "a2", "a3", "a4",
    "a5", "a6", "a7", "s2", "s3", "s4", "s5", "s6", "s7", "s8", "s9", "s10", "s11", "t3", "t4",
    "t5", "t6",
];

#[derive(Debug, Clone, Default)]
pub struct Registers {
    regs: [u64; NUM_REGS],
}

impl Registers {
    pub fn clear(&mut self) {
        self.regs.fill(0);
    }

    #[inline]
    pub fn get(&self, index: usize) -> u64 {
        self.regs[index]
    }

    #[inline]
    pub fn set(&mut self, index: usize, value: u64) {
        if index != 0 {
            self.regs[index] = value;
        }
    }

    pub fn snapshot(&self) -> [u64; NUM_REGS] {
        self.regs
    }
}

#[derive(Debug, Clone, Default)]
pub struct FloatRegisters {
    regs: [u64; NUM_REGS],
}

impl FloatRegisters {
    pub fn clear(&mut self) {
        self.regs.fill(0);
    }

    #[inline]
    pub fn get(&self, index: usize) -> u64 {
        self.regs[index]
    }

    #[inline]
    pub fn set(&mut self, index: usize, value: u64) {
        self.regs[index] = value;
    }

    pub fn snapshot(&self) -> [u64; NUM_REGS] {
        self.regs
    }
}

#[derive(Debug, Clone, Default)]
pub struct VectorRegisters {
    regs: [[u8; VLEN_BYTES]; NUM_REGS],
}

impl VectorRegisters {
    pub fn clear(&mut self) {
        self.regs.fill([0; VLEN_BYTES]);
    }

    pub fn bytes(&self) -> &[[u8; VLEN_BYTES]; NUM_REGS] {
        &self.regs
    }

    pub(crate) fn set_bytes(&mut self, bytes: &[[u8; VLEN_BYTES]; NUM_REGS]) {
        self.regs = *bytes;
    }

    // Groups extend into consecutive registers. Mask bit i is always bit i
    // of a single register, independent of SEW and LMUL.
    pub fn get(&self, reg: usize, index: usize, width: usize) -> u64 {
        if width == 1 {
            return ((self.regs[reg][index / 8] >> (index % 8)) & 1) as u64;
        }
        let size = width / 8;
        let start = reg * VLEN_BYTES + index * size;
        let mut bytes = [0; 8];
        bytes[..size].copy_from_slice(&self.regs.as_flattened()[start..start + size]);
        u64::from_le_bytes(bytes)
    }

    pub fn set(&mut self, reg: usize, index: usize, width: usize, value: u64) {
        if width == 1 {
            let b = &mut self.regs[reg][index / 8];
            let bit = 1 << (index % 8);
            *b = (*b & !bit) | ((value as u8 & 1) << (index % 8));
            return;
        }
        let size = width / 8;
        let start = reg * VLEN_BYTES + index * size;
        self.regs.as_flattened_mut()[start..start + size]
            .copy_from_slice(&value.to_le_bytes()[..size]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn x0_remains_hardwired_zero() {
        let mut regs = Registers::default();
        regs.set(0, 0x1234);
        regs.set(1, 0x5678);
        assert_eq!(regs.get(0), 0);
        assert_eq!(regs.get(1), 0x5678);
    }
}
