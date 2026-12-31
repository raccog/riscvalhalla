//! From a virtual address to a physical one, by the rules of the core's page-table walker
//! (`rtl/ptw.sv`), but with every step on the way and with words for what is wrong. Whether
//! the page may then be used depends on the access, which `Entry::refuses` looks at.

use riscvalhalla::Access;
use riscvalhalla::csr::*;
use riscvalhalla::rtl::contents::{HartContents, Translation};

use crate::sim::Registers;

const PRIVILEGE_U: u8 = 0;
const PRIVILEGE_M: u8 = 3;
const NAPOT_SIZE: u64 = 16 * PAGE_SIZE;

/// An entry of a page table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Entry(pub u64);

impl Entry {
    fn has(self, bits: u64) -> bool {
        self.0 & bits != 0
    }

    pub fn is_valid(self) -> bool {
        self.has(PTE_V)
    }

    /// Whether it is for a page, and not for the next table.
    pub fn is_page(self) -> bool {
        self.has(PTE_R | PTE_X)
    }

    /// Where the page or table is.
    pub fn pa(self) -> u64 {
        (self.0 >> PTE_PPN_SHIFT & PTE_PPN_MASK) << PAGE_SHIFT
    }

    fn letters(self, all: &[(u64, char)]) -> String {
        let letter = |&(bit, letter): &(u64, char)| if self.has(bit) { letter } else { '-' };
        all.iter().map(letter).collect()
    }

    /// Such as `rwxugad`, with `-` for what it does not have.
    pub fn permissions(self) -> String {
        self.letters(&[
            (PTE_R, 'r'),
            (PTE_W, 'w'),
            (PTE_X, 'x'),
            (PTE_U, 'u'),
            (PTE_G, 'g'),
            (PTE_A, 'a'),
            (PTE_D, 'd'),
        ])
    }

    /// As `Translation::permissions` has them. A TLB takes only pages with A.
    fn permissions_in_tlb(self) -> String {
        let letters = [
            (PTE_R, 'r'),
            (PTE_W, 'w'),
            (PTE_X, 'x'),
            (PTE_U, 'u'),
            (PTE_D, 'd'),
        ];
        self.letters(&letters)
    }

    /// In a few words. A page's size depends on the table that it is in.
    pub fn describe(self) -> String {
        match self {
            Self(0) => "-".into(),
            _ if !self.is_valid() => "not valid".into(),
            _ if self.is_page() => format!("{:x} {}", self.pa(), self.permissions()),
            _ => format!("table {:x}", self.pa()),
        }
    }

    /// Why an access may not use the page, if it may not: `permits` in `rtl/riscv_pkg.sv`, and
    /// the A bit.
    pub fn refuses(self, access: Access, registers: &Registers) -> Option<&'static str> {
        let mstatus = registers.csr(MSTATUS);
        let user = match access {
            Access::Fetch => registers.privilege,
            _ => data_privilege(registers),
        } == PRIVILEGE_U;
        let is_readable = self.has(PTE_R) || (mstatus & MSTATUS_MXR != 0 && self.has(PTE_X));
        Some(if user && !self.has(PTE_U) {
            "it is not for user mode, as its U bit is off"
        } else if !user && self.has(PTE_U) && access == Access::Fetch {
            "its U bit is on, and supervisor mode never runs the code of user mode"
        } else if !user && self.has(PTE_U) && mstatus & MSTATUS_SUM == 0 {
            "its U bit is on, and supervisor mode may use the pages of user mode only while \
             sstatus.SUM is on"
        } else if access == Access::Fetch && !self.has(PTE_X) {
            "it is not for code, as its X bit is off"
        } else if access == Access::Load && !is_readable {
            "it may not be read, as its R bit is off"
        } else if access == Access::Store && !self.has(PTE_W) {
            "it may not be written, as its W bit is off"
        } else if !self.has(PTE_A) {
            "its A bit is off, which the core leaves to the program to set"
        } else if access == Access::Store && !self.has(PTE_D) {
            "its D bit is off, which the core leaves to the program to set"
        } else {
            return None;
        })
    }

    /// What is wrong with it in a table of this level.
    fn fault(self, level: u64, pbmte: bool) -> Option<&'static str> {
        let memory_type = self.0 >> PTE_PBMT_SHIFT & 3;
        let ppn = self.pa() >> PAGE_SHIFT;
        Some(if !self.is_valid() {
            "is not valid"
        } else if self.has(PTE_W) && !self.has(PTE_R) {
            "is writable but not readable, which is reserved"
        } else if self.has(PTE_RESERVED_MASK & !PTE_MTAG) {
            "has a reserved bit set, of 60 to 54"
        } else if !self.is_page() {
            if level == 0 {
                "is for another table, and there is no level below"
            } else if self.has(PTE_MTAG) {
                "is for a table, and must not have bit 58 (MTAG)"
            } else if self.has(PTE_U | PTE_A | PTE_D) {
                "is for a table, and must not have U, A or D"
            } else if self.has(PTE_N | PTE_PBMT_MASK) {
                "is for a table, and must not have bits 63 to 61"
            } else {
                return None;
            }
        } else if memory_type != 0 && (!pbmte || memory_type == PTE_PBMT_RESERVED) {
            "has a memory type (bits 62 and 61) that is reserved, or off in menvcfg"
        } else if self.has(PTE_N)
            && (level != 0 || ppn & NAPOT_64K_PPN_MASK != NAPOT_64K_PPN_ENCODING)
        {
            "has N set (bit 63), but is not for a page of 64 KiB"
        } else if ppn & ((1 << (PAGE_VPN_BITS * level)) - 1) != 0 {
            "is for a large page, and its address is no multiple of the page's size"
        } else {
            return None;
        })
    }
}

/// Which entry the walk looks at in a table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    /// 2 for the first table, down to 0.
    pub level: u64,
    pub addr: u64,
    pub index: u64,
    /// None if there is no memory.
    pub entry: Option<Entry>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Page {
    /// Of the address itself, not of the page.
    pub pa: u64,
    pub size: u64,
    pub entry: Entry,
}

impl Page {
    pub fn size_name(&self) -> &'static str {
        match self.size {
            PAGE_SIZE => "4 KiB",
            NAPOT_SIZE => "64 KiB",
            0x20_0000 => "2 MiB",
            _ => "1 GiB",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Walk {
    pub steps: Vec<Step>,
    pub end: Result<Page, String>,
}

/// Whose addresses are looked at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Space {
    /// Those of loads and stores in the mode that the core is in.
    Core,
    /// Those of the page table, whatever the mode is: of a kernel, while firmware runs.
    Paged,
    Physical,
}

/// The page table that addresses go through.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Table {
    satp: u64,
    pbmte: bool,
}

/// The mode whose loads and stores these are. Machine mode can make them as another.
fn data_privilege(registers: &Registers) -> u8 {
    let mstatus = registers.csr(MSTATUS);
    match mstatus & MSTATUS_MPRV {
        0 => registers.privilege,
        _ => (mstatus >> MSTATUS_MPP_SHIFT & 3) as u8,
    }
}

/// Where the table is that `satp` names.
pub fn root(satp: u64) -> u64 {
    (satp & SATP_PPN_MASK) << PAGE_SHIFT
}

impl Table {
    /// Or why addresses are physical.
    pub fn of(registers: &Registers, space: Space) -> Result<Self, &'static str> {
        let satp = registers.csr(SATP);
        if space == Space::Physical {
            Err("These are physical addresses.")
        } else if space == Space::Core && data_privilege(registers) == PRIVILEGE_M {
            Err("Machine mode uses physical addresses.")
        } else if satp >> SATP_MODE_SHIFT != SATP_MODE_SV39 {
            Err("Addresses are physical, as satp has no page table.")
        } else {
            Ok(Self {
                satp,
                pbmte: registers.csr(MENVCFG) & MENVCFG_PBMTE != 0,
            })
        }
    }

    /// `read` gives a doubleword of physical memory.
    pub fn walk(&self, va: u64, read: impl Fn(u64) -> Option<u64>) -> Walk {
        let mut steps = Vec::new();
        let end = self.go(va, read, &mut steps);
        Walk { steps, end }
    }

    fn go(
        &self,
        va: u64,
        read: impl Fn(u64) -> Option<u64>,
        steps: &mut Vec<Step>,
    ) -> Result<Page, String> {
        if (va as i64) << 25 >> 25 != va as i64 {
            return Err("bits 63 to 39 are not all the same as bit 38".into());
        }
        let mut table = root(self.satp);
        for level in (0..PAGE_LEVELS).rev() {
            let shift = PAGE_SHIFT as u64 + PAGE_VPN_BITS * level;
            let index = va >> shift & PAGE_VPN_MASK;
            let addr = table + index * PTE_SIZE;
            let entry = read(addr).map(Entry);
            steps.push(Step {
                level,
                addr,
                index,
                entry,
            });
            let Some(entry) = entry else {
                return Err(format!("there is no memory at {addr:x} for the page table"));
            };
            if let Some(wrong) = entry.fault(level, self.pbmte) {
                return Err(format!("the entry of level {level} {wrong}"));
            }
            if entry.is_page() {
                let size = if entry.has(PTE_N) {
                    NAPOT_SIZE
                } else {
                    1 << shift
                };
                let pa = entry.pa() & !(size - 1) | va & (size - 1);
                return Ok(Page { pa, size, entry });
            }
            table = entry.pa();
        }
        unreachable!("an entry of level 0 is for a page, or wrong")
    }

    /// The core's TLBs that have something else for an address than the page table: it has
    /// changed since, and the core does not know yet.
    pub fn outdated(
        &self,
        va: u64,
        walk: &Walk,
        core: &HartContents,
    ) -> Vec<(&'static str, Translation)> {
        let asid = ((self.satp & SATP_ASID_MASK) >> SATP_ASID_SHIFT) as u16;
        let tlbs = [
            ("instruction TLB", &core.tlbs[0][..]),
            ("data TLB", &core.tlbs[1][..]),
            ("second-level TLB", &core.l2_tlb[..]),
        ];
        let mut out = Vec::new();
        for (name, entries) in tlbs {
            for entry in entries.iter().filter(|entry| entry.valid) {
                let within = entry.size() - 1;
                if (entry.va ^ va) & !within != 0 || !(entry.global || entry.asid == asid) {
                    continue;
                }
                let pa = entry.pa & !within | va & within;
                let is_same = walk.end.as_ref().is_ok_and(|page| {
                    page.pa == pa && page.entry.permissions_in_tlb() == entry.permissions()
                });
                if !is_same {
                    out.push((name, *entry));
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests;
