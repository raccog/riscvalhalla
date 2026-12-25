//! Memory tagging for U-mode: Zimt with 4-bit tags, which Svatag keeps in a table in
//! virtual memory. Off unless `Csrs::enable_zimt` was called.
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
//! - An access is checked against the table first, then translated, then its tags are
//!   looked at, and only then whether anything is at its physical address.
//! - `mstatus.MXR` turns pointer masking off, and so the checks on loads and stores too.
//! - CBO.ZERO is a store. The other CBOs change no data, and their tags are not checked.

use crate::Hart;
use crate::bus::Access;
use crate::csr::*;
use crate::decode::*;
use crate::hart::CACHE_BLOCK_SIZE;
use crate::platform::DRAM_BASE;
use crate::tlb::{LEAF_IO, LEAF_MTAG};
use crate::trap::{Exception, Trap};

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

    /// The byte that has the tag of `vaddr`, or `None` in the half without any.
    fn tag_address(&self, vaddr: u64) -> Option<u64> {
        (self.is_bare() || vaddr < USER_SPACE)
            .then(|| self.csrs.regs[SVITTU as usize].wrapping_add(vaddr >> TABLE_SHIFT))
    }

    /// Only SETTAG may write to the table, and only through another mapping can it be read.
    fn check_outside_table(&self, vaddr: u64, len: u64, access: Access) -> Result<(), Trap> {
        let (lowest, space) = if self.is_bare() {
            (DRAM_BASE, 1 << 31)
        } else {
            (0, USER_SPACE)
        };
        let table = self.csrs.regs[SVITTU as usize].wrapping_add(lowest >> TABLE_SHIFT);
        if vaddr.wrapping_sub(table) < space >> TABLE_SHIFT {
            Err(Self::access_fault(access, vaddr))
        } else if table.wrapping_sub(vaddr) < len {
            Err(Self::access_fault(access, table))
        } else {
            Ok(())
        }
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
        let block = vaddr & !(CACHE_BLOCK_SIZE - 1);
        self.check_outside_table(block, CACHE_BLOCK_SIZE, Access::Store)
            .map_err(|trap| Trap { val: vaddr, ..trap })
    }

    /// Raises what the tags have against an access that the present instruction is about
    /// to make, or a fault that translating it gives.
    #[cold]
    pub(crate) fn check_tags(&mut self, addr: u64, len: u64, access: Access) -> Result<(), Trap> {
        if !self.is_user_access() {
            return Ok(());
        }
        let (vaddr, _) = self.data_address(addr);
        self.check_outside_table(vaddr, len, access)?;

        // An access with one page that is tagged is checked on both.
        let mut tagged = self.is_bare();
        let first_len = PAGE_SIZE - vaddr % PAGE_SIZE;
        let second = (len > first_len).then(|| self.data_address(addr.wrapping_add(first_len)).0);
        let mstatus = self.csrs.regs[MSTATUS as usize];
        for page in [Some(vaddr), second].into_iter().flatten() {
            let (_, flags) = self.translate_as(page, access, Privilege::User, mstatus)?;
            tagged |= flags & LEAF_MTAG != 0 && flags as u64 & PTE_X == 0;
        }
        if !tagged || self.base_is_sp() || self.is_exempt()? {
            return Ok(());
        }

        let last = (vaddr % CHUNK + len - 1) / CHUNK;
        for i in 0..=last {
            let (chunk, _) = self.data_address((addr & !(CHUNK - 1)).wrapping_add(i * CHUNK));
            self.compare_tag(addr, chunk, access)?;
        }
        Ok(())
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
    fn is_exempt(&mut self) -> Result<bool, Trap> {
        let mstatus = self.csrs.regs[MSTATUS as usize];
        if self.csrs.privilege != Privilege::User {
            // It is MPRV that makes this U-mode's access.
            return Ok(mstatus & MSTATUS_MTAG_I != 0);
        }
        let pc = self.pc;
        let last_half = pc.wrapping_add(Instr(self.last_insn).byte_len() - 2);
        // An instruction on two pages is exempt only if both are.
        for part in [pc, last_half] {
            let (_, flags) = self.translate_as(part, Access::Fetch, Privilege::User, mstatus)?;
            if flags & LEAF_MTAG == 0 {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn compare_tag(&mut self, pointer: u64, chunk: u64, access: Access) -> Result<(), Trap> {
        let Some(vaddr) = self.tag_address(chunk) else {
            return Err(self.page_fault(chunk, access));
        };
        // MXR does not make the table readable.
        let mstatus = self.csrs.regs[MSTATUS as usize] & !MSTATUS_MXR;
        let (paddr, _) = self.translate_as(vaddr, Access::Load, Privilege::User, mstatus)?;
        let tags = self
            .bus
            .read(paddr, 1, Access::Load)
            .map_err(|trap| Trap { val: vaddr, ..trap })?;
        if self.bus.is_mmio(paddr) {
            self.sync_bus_state();
        }
        if tags >> tag_shift(chunk) & 0xf != pointer >> POINTER_TAG_SHIFT {
            return Err(Trap::exception(Exception::SoftwareCheck, TAG_MISMATCH));
        }
        Ok(())
    }

    /// A MOP.RR, with what it writes to rd. The ones that Zimt has not taken write 0.
    pub(crate) fn exec_tag_instruction(&mut self, instr: Instr, rs1: u64) -> Result<u64, Trap> {
        const SETTAG: u32 = 0b100_0001;
        const OTHERS: u32 = 0b100_0011;
        if instr.rs2() >= 16 {
            return Ok(0);
        }
        let immediate = instr.rs2() as u64;
        match (instr.funct7(), instr.rd(), instr.rs1(), immediate) {
            (SETTAG, 0, ..) if self.has_tags() => self.set_tags(rs1, immediate + 1).map(|()| 0),
            (OTHERS, 0, ..) if self.has_tags() => self.check_tag_range(rs1, immediate + 1),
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
    fn check_tag_range(&mut self, pointer: u64, chunks: u64) -> Result<u64, Trap> {
        let first = self.mask_user_address(pointer) & !(CHUNK - 1);
        for i in 0..chunks {
            self.compare_tag(pointer, first.wrapping_add(i * CHUNK), Access::Load)?;
        }
        Ok(0)
    }

    /// SETTAG. Writes nothing if any of it faults.
    fn set_tags(&mut self, pointer: u64, chunks: u64) -> Result<(), Trap> {
        let first = self.mask_user_address(pointer) & !(CHUNK - 1);
        let tag = (pointer >> POINTER_TAG_SHIFT) as u8;
        let mstatus = self.csrs.regs[MSTATUS as usize];
        // Sixteen chunks can start in the middle of a byte.
        let mut bytes = [TagByte::default(); 9];
        let mut count = 0;
        for i in 0..chunks {
            let chunk = first.wrapping_add(i * CHUNK);
            let Some(vaddr) = self.tag_address(chunk) else {
                return Err(self.page_fault(chunk, Access::Store));
            };
            self.check_outside_table(chunk, CHUNK, Access::Store)?;
            if count == 0 || bytes[count - 1].vaddr != vaddr {
                let (paddr, flags) =
                    self.translate_as(vaddr, Access::Store, Privilege::User, mstatus)?;
                // Half of a byte is written by reading the other half first, which only
                // idempotent memory allows.
                let idempotent = self.bus.contains(paddr, 1) && !self.bus.is_mmio(paddr);
                if !idempotent || flags & LEAF_IO != 0 {
                    return Err(Self::access_fault(Access::Store, vaddr));
                }
                bytes[count] = TagByte {
                    vaddr,
                    paddr,
                    ..TagByte::default()
                };
                count += 1;
            }
            let byte = &mut bytes[count - 1];
            byte.mask |= 0xf << tag_shift(chunk);
            byte.tags |= tag << tag_shift(chunk);
        }

        for byte in &bytes[..count] {
            let at_vaddr = |trap| Trap {
                val: byte.vaddr,
                ..trap
            };
            let old = self
                .bus
                .read(byte.paddr, 1, Access::Store)
                .map_err(at_vaddr)?;
            let new = old & !byte.mask as u64 | byte.tags as u64;
            self.bus
                .write(byte.paddr, 1, new, Access::Store)
                .map_err(at_vaddr)?;
            self.log_store(byte.vaddr, 1, new);
        }
        Ok(())
    }

    /// GENTAG: any of the tags that are not excluded, each as likely as the others.
    fn generate_tag(&mut self) -> u64 {
        let mut x = self.tag_random;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.tag_random = x;

        let mut permitted = !self.csrs.regs[SENVMTAGEXCLUDE0 as usize] & TAG_EXCLUSION_MASK;
        let nth = ((x & 0xffff) * permitted.count_ones() as u64) >> 16;
        for _ in 0..nth {
            permitted &= permitted - 1;
        }
        (permitted.trailing_zeros() as u64) << POINTER_TAG_SHIFT
    }
}

/// Which half of its byte has the tag of a chunk.
fn tag_shift(chunk: u64) -> u32 {
    if chunk & CHUNK == 0 { 0 } else { 4 }
}
