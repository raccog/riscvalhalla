use std::collections::BTreeMap;

use crate::trap::{Exception, Trap};

pub const CSR_REGS: usize = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[repr(u8)]
pub enum Privilege {
    User = 0b00,
    Supervisor = 0b01,
    Machine = 0b11,
}

impl Privilege {
    pub fn from_bits(bits: u64) -> Option<Self> {
        match bits & 0b11 {
            0b00 => Some(Self::User),
            0b01 => Some(Self::Supervisor),
            0b11 => Some(Self::Machine),
            _ => None,
        }
    }
}

// Machine information registers
pub const MVENDORID: u16 = 0xf11;
pub const MARCHID: u16 = 0xf12;
pub const MIMPID: u16 = 0xf13;
pub const MHARTID: u16 = 0xf14;
pub const MCONFIGPTR: u16 = 0xf15;

// Machine trap setup & handling
pub const MSTATUS: u16 = 0x300;
pub const MISA: u16 = 0x301;
pub const MEDELEG: u16 = 0x302;
pub const MIDELEG: u16 = 0x303;
pub const MIE: u16 = 0x304;
pub const MTVEC: u16 = 0x305;
pub const MCOUNTEREN: u16 = 0x306;
pub const MCOUNTINHIBIT: u16 = 0x320;
pub const MSCRATCH: u16 = 0x340;
pub const MEPC: u16 = 0x341;
pub const MCAUSE: u16 = 0x342;
pub const MTVAL: u16 = 0x343;
pub const MIP: u16 = 0x344;
pub const MCYCLE: u16 = 0xb00;
pub const MINSTRET: u16 = 0xb02;

// Supervisor trap setup, handling & translation
pub const SSTATUS: u16 = 0x100;
pub const SIE: u16 = 0x104;
pub const STVEC: u16 = 0x105;
pub const SCOUNTEREN: u16 = 0x106;
pub const SSCRATCH: u16 = 0x140;
pub const SEPC: u16 = 0x141;
pub const SCAUSE: u16 = 0x142;
pub const STVAL: u16 = 0x143;
pub const SIP: u16 = 0x144;
pub const SATP: u16 = 0x180;

// Unprivileged counters
pub const CYCLE: u16 = 0xc00;
pub const TIME: u16 = 0xc01;
pub const INSTRET: u16 = 0xc02;

pub const SATP_MODE_SHIFT: u32 = 60;
pub const SATP_MODE_BARE: u64 = 0;
pub const SATP_MODE_SV39: u64 = 8;
pub const SATP_PPN_MASK: u64 = 0x0fff_ffff_ffff;

pub const MSTATUS_MPRV: u64 = 1 << 17;
pub const MSTATUS_SUM: u64 = 1 << 18;
pub const MSTATUS_MXR: u64 = 1 << 19;

pub const MISA_64: u64 = 2 << 62;
pub const MISA_A: u64 = 1 << 0;
pub const MISA_B: u64 = 1 << 1;
pub const MISA_C: u64 = 1 << 2;
pub const MISA_I: u64 = 1 << 8;
pub const MISA_M: u64 = 1 << 12;
pub const MISA_S: u64 = 1 << 18;
pub const MISA_U: u64 = 1 << 20;
pub const MISA_VAL: u64 = MISA_64 | MISA_I | MISA_M;

#[derive(Clone, Copy)]
pub struct CsrEntry {
    pub addr: u16,
    pub reset_value: u64,
    pub write_mask: u64,
    pub read_mask: u64,
    pub alias: Option<u16>,
    pub shift: Option<u32>,
    /// Legalizer sees (previous_value, raw_written) and returns the stored value.
    /// Returning `previous_value` drops an illegal WARL write cleanly (e.g. unsupported satp.MODE).
    pub legalize: Option<fn(u64, u64) -> u64>,
}

impl CsrEntry {
    pub const fn new(addr: u16, reset_value: u64, write_mask: u64, read_mask: u64) -> Self {
        Self {
            addr,
            reset_value,
            write_mask,
            read_mask,
            alias: None,
            shift: None,
            legalize: None,
        }
    }
}

pub struct Csrs {
    pub regs: [u64; CSR_REGS],
    pub privilege: Privilege,
    /// Set when the retiring instruction wrote minstret directly so tick_counters
    /// leaves the written value intact rather than incrementing past it.
    pub instret_written: bool,
    table: BTreeMap<u16, CsrEntry>,
}

impl Default for Csrs {
    fn default() -> Self {
        Self::new()
    }
}

impl Csrs {
    pub fn new() -> Self {
        let mut csrs = Self {
            regs: [0; CSR_REGS],
            privilege: Privilege::Machine,
            instret_written: false,
            table: BTreeMap::new(),
        };

        // Starter set of M-mode CSRs; port the full table from src/rv64gc.cpp as
        // you bring up S-mode, Sv39, counters, and additional extensions.
        csrs.implement(CsrEntry::new(MVENDORID, 0, 0, u64::MAX));
        csrs.implement(CsrEntry::new(MARCHID, 0, 0, u64::MAX));
        csrs.implement(CsrEntry::new(MIMPID, 0, 0, u64::MAX));
        csrs.implement(CsrEntry::new(MHARTID, 0, 0, u64::MAX));
        csrs.implement(CsrEntry::new(MCONFIGPTR, 0, 0, u64::MAX));
        csrs.implement(CsrEntry::new(MISA, MISA_VAL, 0, u64::MAX));
        csrs.implement(CsrEntry::new(MSTATUS, 0, u64::MAX, u64::MAX));
        csrs.implement(CsrEntry::new(MEDELEG, 0, u64::MAX, u64::MAX));
        csrs.implement(CsrEntry::new(MIDELEG, 0, u64::MAX, u64::MAX));
        csrs.implement(CsrEntry::new(MIE, 0, u64::MAX, u64::MAX));
        csrs.implement(CsrEntry::new(MTVEC, 0, u64::MAX, u64::MAX));
        csrs.implement(CsrEntry::new(MSCRATCH, 0, u64::MAX, u64::MAX));
        csrs.implement(CsrEntry::new(MEPC, 0, !1, u64::MAX));
        csrs.implement(CsrEntry::new(MCAUSE, 0, u64::MAX, u64::MAX));
        csrs.implement(CsrEntry::new(MTVAL, 0, u64::MAX, u64::MAX));
        csrs.implement(CsrEntry::new(MIP, 0, u64::MAX, u64::MAX));
        csrs.implement(CsrEntry::new(MCYCLE, 0, u64::MAX, u64::MAX));
        csrs.implement(CsrEntry::new(MINSTRET, 0, u64::MAX, u64::MAX));
        csrs.implement(CsrEntry::new(MCOUNTINHIBIT, 0, 0b101, 0b101));

        csrs.reset();
        csrs
    }

    pub fn implement(&mut self, entry: CsrEntry) {
        self.table.insert(entry.addr, entry);
    }

    pub fn reset(&mut self) {
        self.regs.fill(0);
        self.privilege = Privilege::Machine;
        self.instret_written = false;
        for entry in self.table.values() {
            if entry.alias.is_none() {
                self.regs[entry.addr as usize] = entry.reset_value;
            }
        }
    }

    fn check_access(&self, addr: u16, is_write: bool) -> Result<CsrEntry, Trap> {
        let required_priv = ((addr >> 8) & 0b11) as u8;
        if (self.privilege as u8) < required_priv {
            return Err(Trap::exception(Exception::IllegalInstr, 0));
        }
        // CSRs with bits 11:10 == 0b11 are architecturally read-only.
        if is_write && ((addr >> 10) & 0b11) == 0b11 {
            return Err(Trap::exception(Exception::IllegalInstr, 0));
        }
        self.table
            .get(&addr)
            .copied()
            .ok_or_else(|| Trap::exception(Exception::IllegalInstr, 0))
    }

    pub fn read(&self, addr: u16) -> Result<u64, Trap> {
        let entry = self.check_access(addr, false)?;
        let backing = entry.alias.unwrap_or(entry.addr) as usize;
        let raw = self.regs[backing] & entry.read_mask;
        Ok(match entry.shift {
            Some(s) => raw >> s,
            None => raw,
        })
    }

    pub fn write(&mut self, addr: u16, value: u64) -> Result<(), Trap> {
        let entry = self.check_access(addr, true)?;
        let backing = entry.alias.unwrap_or(entry.addr) as usize;
        let shifted = match entry.shift {
            Some(s) => value << s,
            None => value,
        };
        let old = self.regs[backing];
        let next = match entry.legalize {
            Some(legalize) => legalize(old, shifted),
            None => (old & !entry.write_mask) | (shifted & entry.write_mask),
        };
        self.regs[backing] = next;
        if addr == MINSTRET {
            self.instret_written = true;
        }
        Ok(())
    }

    pub fn bitset(&mut self, addr: u16, mask: u64) -> Result<u64, Trap> {
        let old = self.read(addr)?;
        if mask != 0 {
            self.write(addr, old | mask)?;
        }
        Ok(old)
    }

    pub fn bitclear(&mut self, addr: u16, mask: u64) -> Result<u64, Trap> {
        let old = self.read(addr)?;
        if mask != 0 {
            self.write(addr, old & !mask)?;
        }
        Ok(old)
    }

    pub fn tick_counters(&mut self, instruction_retired: bool) {
        let inhibit = self.regs[MCOUNTINHIBIT as usize];
        if inhibit & 1 == 0 {
            self.regs[MCYCLE as usize] = self.regs[MCYCLE as usize].wrapping_add(1);
        }
        if instruction_retired && !self.instret_written && (inhibit & (1 << 2)) == 0 {
            self.regs[MINSTRET as usize] = self.regs[MINSTRET as usize].wrapping_add(1);
        }
        self.instret_written = false;
    }
}
