pub const NUM_REGS: usize = 32;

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
