//! Memory tagging for U-mode: Zimt with 4-bit tags, which Svatag keeps in a table in
//! virtual memory. On by default; `Csrs::disable_zimt` turns it off.
//!
//! This follows the draft at <https://github.com/riscv/riscv-memory-tagging>, v0.51. Each
//! 16 bytes of memory, a chunk, have a tag. A pointer has one in its top four bits, which
//! `senvcfg.PMM` must have the hart ignore. A load or store whose tags differ traps.
//!
//! Where the draft leaves something open:
//!
//! - The numbers of the CSRs and the place of MTAG in a PTE; see `csr.rs`.
//! - It counts on Svukte, which keeps U-mode to the lower half of the address space. This
//!   hart lacks that, but the upper half has no tags, so what would look for one there
//!   gets the page fault that Svukte would give.
//! - Without paging, the table that U-mode may not touch is the one for the 2 GiB from
//!   `DRAM_BASE`.
//! - Each page of an access is checked against the table and then translated. After that
//!   its tags are looked at, and only then whether anything is at its physical address.
//! - The table has to be in main memory that is not mapped as I/O. Looking for a tag
//!   elsewhere is an access fault, as hardware reads more than the one tag.
//! - GENTAG takes its tags from a shift register that starts the same after every reset.
//! - `mstatus.MXR` turns pointer masking off, and so the checks on loads and stores too.
//! - CBO.ZERO is a store. The other CBOs change no data, and their tags are not checked.

use crate::bus::Access;
use crate::csr::*;
use crate::decode::*;
use crate::hart::CACHE_BLOCK_SIZE;
use crate::platform::DRAM_BASE;
use crate::tlb::{LEAF_IO, LEAF_MTAG};
use crate::trap::{Exception, Trap};
use crate::{Bus, Hart};

const CHUNK: u64 = 16;
/// Address bits for each byte of the table, which has the tags of two chunks.
const TABLE_SHIFT: u32 = 5;
const POINTER_TAG_SHIFT: u32 = 60;
/// The lower half of Sv39's addresses.
const USER_SPACE: u64 = 1 << 38;
/// What a software-check exception for a wrong tag has in `stval`.
pub const TAG_MISMATCH: u64 = 4;

pub(crate) const TAG_RANDOM_SEED: u64 = 0x9e37_79b9_7f4a_7c15;

/// A byte of the table that SETTAG is to change.
#[derive(Clone, Copy, Default)]
struct TagByte {
    vaddr: u64,
    paddr: u64,
    mask: u8,
    tags: u8,
}

impl Hart {
    fn is_bare(&self) -> bool {
        self.csrs.regs[SATP as usize] >> SATP_MODE_SHIFT == SATP_MODE_BARE
    }

    /// Whether the tag instructions do anything in the present mode.
    fn has_tags(&self) -> bool {
        self.csrs.privilege == Privilege::User && self.csrs.user_tags()
    }

    /// The byte that has the tag of `vaddr`.
    fn tag_address(&self, vaddr: u64) -> u64 {
        self.csrs.regs[SVITTU as usize].wrapping_add(vaddr >> TABLE_SHIFT)
    }

    fn has_no_tag(&self, vaddr: u64) -> bool {
        !self.is_bare() && vaddr >= USER_SPACE
    }

    /// Only SETTAG may write to the table, and only through another mapping can it be read.
    /// The table is whole pages, so this is about the whole page of `vaddr`.
    fn check_outside_table(&self, vaddr: u64, access: Access) -> Result<(), Trap> {
        let (lowest, space) = if self.is_bare() {
            (DRAM_BASE, 1 << 31)
        } else {
            (0, USER_SPACE)
        };
        if vaddr.wrapping_sub(self.tag_address(lowest)) < space >> TABLE_SHIFT {
            return Err(Self::access_fault(access, vaddr));
        }
        Ok(())
    }

    /// Where the tag at `vaddr` is, for a U-mode access that MXR does not help.
    fn find_tag(&mut self, bus: &mut Bus, vaddr: u64, access: Access) -> Result<u64, Trap> {
        let mstatus = self.csrs.regs[MSTATUS as usize] & !MSTATUS_MXR;
        let (paddr, flags) = self.translate_as(bus, vaddr, access, Privilege::User, mstatus)?;
        let is_main_memory = paddr >> 31 == DRAM_BASE >> 31 && bus.is_ram_range(paddr, 1);
        if !is_main_memory || flags & LEAF_IO != 0 {
            return Err(Self::access_fault(access, vaddr));
        }
        Ok(paddr)
    }

    /// Whether an explicit access is made as U-mode, with its pointer masked.
    fn is_user_access(&self) -> bool {
        self.data_address(0).1 == Privilege::User
            && self.csrs.regs[MSTATUS as usize] & MSTATUS_MXR == 0
    }

    /// `check_outside_table` for the block of a CBO, whose faults name the address in rs1.
    pub(crate) fn check_block_is_no_tag(&self, addr: u64) -> Result<(), Trap> {
        if !self.csrs.user_tags() || !self.is_user_access() {
            return Ok(());
        }
        let (vaddr, _) = self.data_address(addr);
        self.check_outside_table(vaddr, Access::Store)
    }

    /// Raises what the tags have against an access that the present instruction is about
    /// to make, or a fault that translating it gives. The access may be of a whole cache
    /// block, with `addr` anywhere in it.
    #[cold]
    pub(crate) fn check_tags(
        &mut self,
        bus: &mut Bus,
        addr: u64,
        len: u64,
        access: Access,
    ) -> Result<(), Trap> {
        if !self.is_user_access() {
            return Ok(());
        }
        let (vaddr, _) = self.data_address(addr);
        let first = if len == CACHE_BLOCK_SIZE {
            vaddr & !(CACHE_BLOCK_SIZE - 1)
        } else {
            vaddr
        };

        // An access with one page that is tagged is checked on both.
        let mut tagged = self.is_bare();
        let mstatus = self.csrs.regs[MSTATUS as usize];
        for page in pages(vaddr, first, len) {
            self.check_outside_table(page, access)?;
            let (_, flags) = self.translate_as(bus, page, access, Privilege::User, mstatus)?;
            tagged |= flags & LEAF_MTAG != 0 && flags as u64 & PTE_X == 0;
        }
        if !tagged || self.base_is_sp() || self.is_exempt(bus)? {
            return Ok(());
        }
        // Of two pages both are in the same half, or translating them has failed.
        if self.has_no_tag(vaddr) {
            return Err(self.page_fault(vaddr, access));
        }

        let chunks = (first % CHUNK + len).div_ceil(CHUNK);
        self.compare_tags(bus, addr, first & !(CHUNK - 1), chunks)
    }

    /// Accesses relative to sp are taken to be to the frame of the function that makes them,
    /// and are not checked.
    fn base_is_sp(&self) -> bool {
        const SP: usize = 2;
        let instr = Instr(self.last_insn);
        if instr.is_compressed() {
            // The loads and stores in this quadrant are the ones relative to sp. In
            // quadrant 0, the base is one of x8 to x15.
            instr.quadrant() == QUADRANT2
        } else {
            instr.rs1() == SP
        }
    }

    /// Whether the present instruction is from a page whose accesses are not checked.
    fn is_exempt(&mut self, bus: &mut Bus) -> Result<bool, Trap> {
        let mstatus = self.csrs.regs[MSTATUS as usize];
        if self.csrs.privilege != Privilege::User {
            // It is MPRV that makes this U-mode's access.
            return Ok(mstatus & MSTATUS_MTAG_I != 0);
        }
        let pc = self.pc;
        let last_half = pc.wrapping_add(Instr(self.last_insn).byte_len() - 2);
        // An instruction on two pages is exempt only if both are.
        for part in [pc, last_half] {
            let (_, flags) =
                self.translate_as(bus, part, Access::Fetch, Privilege::User, mstatus)?;
            if flags & LEAF_MTAG == 0 {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn compare_tags(
        &mut self,
        bus: &mut Bus,
        pointer: u64,
        first: u64,
        chunks: u64,
    ) -> Result<(), Trap> {
        for i in 0..chunks {
            let chunk = first.wrapping_add(i * CHUNK);
            let vaddr = self.tag_address(chunk);
            let paddr = self.find_tag(bus, vaddr, Access::Load)?;
            let tags = bus.read(paddr, 1, Access::Load)?;
            if tags >> tag_shift(chunk) & 0xf != pointer >> POINTER_TAG_SHIFT {
                return Err(Trap::exception(Exception::SoftwareCheck, TAG_MISMATCH));
            }
        }
        Ok(())
    }

    /// A MOP.RR, with what it writes to rd. The ones that Zimt has not taken write 0.
    pub(crate) fn exec_tag_instruction(
        &mut self,
        bus: &mut Bus,
        instr: Instr,
        rs1: u64,
    ) -> Result<u64, Trap> {
        const SETTAG: u32 = 0b100_0001;
        const OTHERS: u32 = 0b100_0011;
        if instr.rs2() >= 16 {
            return Ok(0);
        }
        let immediate = instr.rs2() as u64;
        match (instr.funct7(), instr.rd(), instr.rs1(), immediate) {
            (SETTAG, 0, ..) if self.has_tags() => {
                self.set_tags(bus, rs1, immediate + 1).map(|()| 0)
            }
            (OTHERS, 0, ..) if self.has_tags() => self.check_tag_range(bus, rs1, immediate + 1),
            (OTHERS, 1.., 0, 0) if self.has_tags() => Ok(self.generate_tag()),
            // ADDTAG keeps the pointer even where there are no tags.
            (OTHERS, 1.., _, 1..) => {
                let tag = if self.has_tags() { immediate } else { 0 };
                Ok(rs1.wrapping_add(tag << POINTER_TAG_SHIFT))
            }
            _ => Ok(0),
        }
    }

    /// CHECKTAG, whatever the pages of the code and data say.
    fn check_tag_range(&mut self, bus: &mut Bus, pointer: u64, chunks: u64) -> Result<u64, Trap> {
        let vaddr = self.mask_user_address(pointer);
        let first = vaddr & !(CHUNK - 1);
        for page in pages(vaddr, first, chunks * CHUNK) {
            if self.has_no_tag(page) {
                return Err(self.page_fault(page, Access::Load));
            }
        }
        self.compare_tags(bus, pointer, first, chunks).map(|()| 0)
    }

    /// SETTAG. Writes nothing if any of it faults.
    fn set_tags(&mut self, bus: &mut Bus, pointer: u64, chunks: u64) -> Result<(), Trap> {
        let vaddr = self.mask_user_address(pointer);
        let first = vaddr & !(CHUNK - 1);
        for page in pages(vaddr, first, chunks * CHUNK) {
            self.check_outside_table(page, Access::Store)?;
            if self.has_no_tag(page) {
                return Err(self.page_fault(page, Access::Store));
            }
        }

        let tag = (pointer >> POINTER_TAG_SHIFT) as u8;
        // Sixteen chunks can start in the middle of a byte.
        let mut bytes = [TagByte::default(); 9];
        let mut count = 0;
        for i in 0..chunks {
            let chunk = first.wrapping_add(i * CHUNK);
            let vaddr = self.tag_address(chunk);
            if count == 0 || bytes[count - 1].vaddr != vaddr {
                bytes[count] = TagByte {
                    vaddr,
                    paddr: self.find_tag(bus, vaddr, Access::Store)?,
                    ..TagByte::default()
                };
                count += 1;
            }
            let byte = &mut bytes[count - 1];
            byte.mask |= 0xf << tag_shift(chunk);
            byte.tags |= tag << tag_shift(chunk);
        }

        for byte in &bytes[..count] {
            let old = bus.read(byte.paddr, 1, Access::Store)?;
            let new = old & !byte.mask as u64 | byte.tags as u64;
            bus.write(byte.paddr, 1, new, Access::Store)?;
            self.log_store(byte.vaddr, 1, new);
        }
        Ok(())
    }

    /// GENTAG: any of the tags that are not excluded, each as likely as the others. Each
    /// try takes the next four bits of a shift register, x^64 + x^63 + x^61 + x^60 + 1,
    /// which the RTL core has too.
    fn generate_tag(&mut self) -> u64 {
        let excluded = self.csrs.regs[SENVMTAGEXCLUDE0 as usize];
        loop {
            let x = self.tag_random;
            self.tag_random = x << 4 | (x >> 60 ^ x >> 59 ^ x >> 57 ^ x >> 56) & 0xf;
            let tag = self.tag_random & 0xf;
            if excluded >> tag & 1 == 0 {
                return tag << POINTER_TAG_SHIFT;
            }
        }
    }
}

/// Where an access of `len` bytes from `first` starts on each page, but on its first page
/// `named`, which is what faults there report. No access is longer than a page.
fn pages(named: u64, first: u64, len: u64) -> impl Iterator<Item = u64> {
    let last = first.wrapping_add(len - 1) & !(PAGE_SIZE - 1);
    let second = (last != first & !(PAGE_SIZE - 1)).then_some(last);
    [Some(named), second].into_iter().flatten()
}

/// Which half of its byte has the tag of a chunk.
fn tag_shift(chunk: u64) -> u32 {
    if chunk & CHUNK == 0 { 0 } else { 4 }
}
