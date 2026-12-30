mod bits;
mod setup;

pub use bits::*;

use std::collections::BTreeMap;

use crate::isa::IsaSubset;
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

#[derive(Clone, Copy)]
pub struct CsrEntry {
    pub addr: u16,
    pub reset_value: u64,
    pub write_mask: u64,
    pub read_mask: u64,
    pub alias: Option<u16>,
    pub shift: Option<u32>,
    /// Legalizer sees (previous_value, raw_written) and returns the value to mask into place.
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

    pub const fn alias(mut self, target: u16) -> Self {
        self.alias = Some(target);
        self
    }

    pub const fn shift(mut self, bits: u32) -> Self {
        self.shift = Some(bits);
        self
    }

    pub const fn legalize(mut self, f: fn(u64, u64) -> u64) -> Self {
        self.legalize = Some(f);
        self
    }
}

#[derive(Clone, Default)]
struct HpmEvents {
    cycles: u32,
    instret: u32,
}

#[derive(Clone)]
pub struct Csrs {
    pub regs: [u64; CSR_REGS],
    /// Hardware-driven interrupt lines (CLINT MSIP/MTIP, PLIC MEIP/SEIP), OR'd
    /// into reads of `mip`/`sip` without latching into software-writable bits.
    pub hw_mip: u64,
    pub privilege: Privilege,
    /// Set when the retiring instruction wrote minstret directly so tick_counters
    /// leaves the written value intact rather than incrementing past it.
    pub instret_written: bool,
    // Skip unconfigured counters on the per-instruction path.
    active_hpm: u32,
    step_events: Option<HpmEvents>,
    table: BTreeMap<u16, CsrEntry>,
    /// Whether Sstc's comparison held for the core that this hart is checked against,
    /// which looks at the time a little before the instruction reads it.
    pub stimecmp_line: Option<bool>,
    /// Set when the hart stands in for a core without the full ISA.
    pub isa: Option<IsaSubset>,
    /// See `enable_zimt`.
    pub zimt: bool,
}

impl Default for Csrs {
    fn default() -> Self {
        Self::new()
    }
}

impl Csrs {
    /// Whether U-mode's loads and stores may be checked. There is no tagging without
    /// pointer masking, as the tag would be part of the address.
    #[inline]
    pub fn user_tags(&self) -> bool {
        let senvcfg = self.regs[SENVCFG as usize];
        senvcfg & SENVCFG_MT_MODE_MASK != 0 && senvcfg & SENVCFG_PMM_MASK != 0
    }

    pub fn sstc_active(&self) -> bool {
        (self.regs[MENVCFG as usize] & MENVCFG_STCE) != 0
    }

    pub fn reset(&mut self) {
        self.regs.fill(0);
        self.hw_mip = 0;
        self.privilege = Privilege::Machine;
        self.instret_written = false;
        self.active_hpm = 0;
        self.step_events = None;
        for entry in self.table.values() {
            if entry.alias.is_none() {
                self.regs[entry.addr as usize] = entry.reset_value;
            }
        }
    }

    pub fn set_hw_mip(&mut self, bits: u64) {
        self.hw_mip = bits & HW_MIP_MASK;
    }

    fn effective_mip_raw(&self) -> u64 {
        let mut raw = self.regs[MIP as usize] | self.hw_mip;
        // Per Sstc spec, when menvcfg.STCE=1, mip.STIP is driven exclusively by
        // the `time >= stimecmp` comparator rather than software writes to mip.
        if self.sstc_active() {
            raw &= !MIP_STIP;
            let reached = self.regs[TIME as usize] >= self.regs[STIMECMP as usize];
            if self.stimecmp_line.unwrap_or(reached) {
                raw |= MIP_STIP;
            }
        }
        raw
    }

    pub fn effective_mip(&self) -> u64 {
        self.effective_mip_raw() & ALL_INT_MASK
    }

    pub fn fp_enabled(&self) -> bool {
        (self.regs[MSTATUS as usize] & MSTATUS_FS_MASK) != MSTATUS_FS_OFF
    }

    pub fn mark_fp_dirty(&mut self) {
        self.regs[MSTATUS as usize] |= MSTATUS_FS_DIRTY;
    }

    fn is_fp_csr(addr: u16) -> bool {
        matches!(addr, FFLAGS | FRM | FCSR)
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
        // Accessing fflags/frm/fcsr traps with illegal instruction in all privilege
        // modes whenever mstatus.FS is Off.
        if Self::is_fp_csr(addr) && !self.fp_enabled() {
            return Err(Trap::exception(Exception::IllegalInstr, 0));
        }
        // Unprivileged counters (0xc00..=0xc1f) are visible below M only when
        // mcounteren enables the bit, and below S only when scounteren does too.
        if (addr & !0x1f) == 0xc00 {
            let bit = 1u64 << (addr & 0x1f);
            if self.privilege < Privilege::Machine && (self.regs[MCOUNTEREN as usize] & bit) == 0 {
                return Err(Trap::exception(Exception::IllegalInstr, 0));
            }
            // Without S-mode there is no scounteren.
            if self.privilege < Privilege::Supervisor
                && self.isa.is_none_or(|isa| isa.s)
                && (self.regs[SCOUNTEREN as usize] & bit) == 0
            {
                return Err(Trap::exception(Exception::IllegalInstr, 0));
            }
        }
        // Per Sstc spec, S-mode access to stimecmp traps unless both
        // menvcfg.STCE and mcounteren.TM (bit 1) are set.
        if addr == STIMECMP
            && self.privilege == Privilege::Supervisor
            && ((self.regs[MENVCFG as usize] & MENVCFG_STCE) == 0
                || (self.regs[MCOUNTEREN as usize] & (1 << 1)) == 0)
        {
            return Err(Trap::exception(Exception::IllegalInstr, 0));
        }
        // mstatus.TVM traps satp reads and writes from S-mode, not other S CSRs.
        if addr == SATP
            && self.privilege == Privilege::Supervisor
            && (self.regs[MSTATUS as usize] & MSTATUS_TVM) != 0
        {
            return Err(Trap::exception(Exception::IllegalInstr, 0));
        }
        self.table
            .get(&addr)
            .copied()
            .ok_or_else(|| Trap::exception(Exception::IllegalInstr, 0))
    }

    pub fn read(&self, addr: u16) -> Result<u64, Trap> {
        let entry = self.check_access(addr, false)?;
        Ok(self.value(&entry))
    }

    /// The value an M-mode read returns, whatever the current mode, or `None`
    /// for an unimplemented CSR.
    pub fn peek(&self, addr: u16) -> Option<u64> {
        let entry = self.table.get(&addr)?;
        Some(match addr {
            SCOUNTOVF => self.overflow_bits(),
            _ => self.value(entry),
        })
    }

    /// Every implemented CSR, in address order.
    pub fn addresses(&self) -> impl Iterator<Item = u16> + '_ {
        self.table.keys().copied()
    }

    /// Whether `addr` is a view of another CSR rather than state of its own.
    pub fn is_alias(&self, addr: u16) -> bool {
        self.table.get(&addr).is_some_and(|e| e.alias.is_some())
    }

    fn overflow_bits(&self) -> u64 {
        (0..HPM_COUNT)
            .filter(|i| self.regs[(MHPMEVENT3 + i) as usize] & MHPMEVENT_OF != 0)
            .fold(0, |bits, i| bits | 1 << (i + 3))
    }

    fn value(&self, entry: &CsrEntry) -> u64 {
        let backing = entry.alias.unwrap_or(entry.addr) as usize;
        let raw = if backing == MIP as usize {
            self.effective_mip_raw()
        } else if entry.addr == SCOUNTOVF {
            // M-mode sees every OF bit. S-mode sees zeros for counters
            // hidden by mcounteren, even when scounteren is all ones.
            let mut overflow = self.overflow_bits();
            if self.privilege == Privilege::Supervisor {
                overflow &= self.regs[MCOUNTEREN as usize];
            }
            overflow
        } else {
            self.regs[backing]
        };
        let shifted = match entry.shift {
            Some(s) => raw >> s,
            None => raw,
        };
        let mut value = shifted & entry.read_mask;
        // Interrupts not delegated in mideleg read as zero in sie and sip.
        if matches!(entry.addr, SIE | SIP) {
            value &= self.regs[MIDELEG as usize];
        }
        // SD says whether FS is dirty, in both status views.
        if backing == MSTATUS as usize && raw & MSTATUS_FS_MASK == MSTATUS_FS_DIRTY {
            value |= MSTATUS_SD & entry.read_mask;
        }
        value
    }

    pub fn write(&mut self, addr: u16, mut value: u64) -> Result<(), Trap> {
        let entry = self.check_access(addr, true)?;

        let backing = entry.alias.unwrap_or(entry.addr) as usize;
        let old = self.regs[backing];
        // A legalizer sees the raw written value and the register it replaces so
        // an illegal WARL write can return `old` unchanged; write_mask still applies.
        if let Some(legalize) = entry.legalize {
            value = legalize(old, value);
        }
        let shift = entry.shift.unwrap_or(0);
        let mut write_mask = entry.write_mask;
        // Interrupts not delegated in mideleg are read-only zero in sie and sip.
        if matches!(addr, SIE | SIP) {
            write_mask &= self.regs[MIDELEG as usize];
        }
        // Per Sstc spec, mip.STIP is read-only when menvcfg.STCE=1.
        if backing == MIP as usize && self.sstc_active() {
            write_mask &= !MIP_STIP;
        }
        let mask = write_mask << shift;
        self.regs[backing] = ((value << shift) & mask) | (old & !mask);
        if Self::is_fp_csr(addr) {
            self.mark_fp_dirty();
        }
        match addr {
            MINSTRET => self.instret_written = true,
            MHPMEVENT3..=MHPMEVENT31 => {
                let bit = 1 << (addr - MHPMEVENT3 + 3);
                if value & MHPMEVENT_SELECTOR != 0 {
                    self.active_hpm |= bit;
                } else {
                    self.active_hpm &= !bit;
                }
            }
            MHPMCOUNTER3..=MHPMCOUNTER31 => {
                // An explicit CSR write wins over the same instruction's increment.
                if let Some(events) = &mut self.step_events {
                    let bit = 1 << (addr - MHPMCOUNTER3 + 3);
                    events.cycles &= !bit;
                    events.instret &= !bit;
                }
            }
            _ => {}
        }
        Ok(())
    }

    pub fn bitset(&mut self, addr: u16, mask: u64) -> Result<u64, Trap> {
        let old = self.read(addr)?;
        // Per Priv Spec 3.1.9, CSRRS/CSRRC on mip/sip return the OR of the
        // software-writable bit and external interrupt signals (e.g. PLIC SEIP),
        // but the writeback only modifies the software-writable register.
        let base = if matches!(addr, MIP | SIP) {
            self.regs[MIP as usize]
        } else {
            old
        };
        self.write(addr, base | mask)?;
        Ok(old)
    }

    pub fn bitclear(&mut self, addr: u16, mask: u64) -> Result<u64, Trap> {
        let old = self.read(addr)?;
        let base = if matches!(addr, MIP | SIP) {
            self.regs[MIP as usize]
        } else {
            old
        };
        self.write(addr, base & !mask)?;
        Ok(old)
    }

    pub(crate) fn begin_step(&mut self) {
        // Trap entry and xRET change privilege before retirement. Select
        // events using the mode and configuration that began this step.
        self.step_events = Some(self.hpm_events());
    }

    fn hpm_events(&self) -> HpmEvents {
        let inhibit = match self.privilege {
            Privilege::Machine => MHPMEVENT_MINH,
            Privilege::Supervisor => MHPMEVENT_SINH,
            Privilege::User => MHPMEVENT_UINH,
        };
        let mut events = HpmEvents::default();
        let mut active = self.active_hpm & !(self.regs[MCOUNTINHIBIT as usize] as u32);
        while active != 0 {
            let n = active.trailing_zeros();
            active &= active - 1;
            let event = self.regs[MHPMEVENT3 as usize + n as usize - 3];
            if event & inhibit == 0 {
                match event & MHPMEVENT_SELECTOR {
                    HPM_CYCLES => events.cycles |= 1 << n,
                    HPM_INSTRET => events.instret |= 1 << n,
                    _ => {}
                }
            }
        }
        events
    }

    fn tick_hpm(&mut self, retired: bool) {
        let events = self.step_events.take().unwrap_or_else(|| self.hpm_events());
        let mut pending = events.cycles;
        if retired {
            pending |= events.instret;
        }
        while pending != 0 {
            let i = pending.trailing_zeros() as usize - 3;
            pending &= pending - 1;
            let counter = &mut self.regs[MHPMCOUNTER3 as usize + i];
            *counter = counter.wrapping_add(1);
            if *counter != 0 {
                continue;
            }
            let event = &mut self.regs[MHPMEVENT3 as usize + i];
            // OF suppresses further requests, but counting continues.
            // Software acknowledges LCOFIP independently of rearming OF.
            if *event & MHPMEVENT_OF == 0 {
                *event |= MHPMEVENT_OF;
                self.regs[MIP as usize] |= MIP_LCOFIP;
            }
        }
    }

    pub fn tick_counters(&mut self, instruction_retired: bool, tick_time: bool) {
        let inhibit = self.regs[MCOUNTINHIBIT as usize];
        if inhibit & 1 == 0 {
            self.regs[MCYCLE as usize] = self.regs[MCYCLE as usize].wrapping_add(1);
        }
        if instruction_retired && !self.instret_written && (inhibit & (1 << 2)) == 0 {
            self.regs[MINSTRET as usize] = self.regs[MINSTRET as usize].wrapping_add(1);
        }
        self.instret_written = false;
        self.tick_hpm(instruction_retired);
        // time tracks a real-time clock rather than retired-instruction counters,
        // so mcountinhibit never stops it.
        if tick_time {
            self.regs[TIME as usize] = self.regs[TIME as usize].wrapping_add(1);
        }
    }
}

#[cfg(test)]
mod tests;
