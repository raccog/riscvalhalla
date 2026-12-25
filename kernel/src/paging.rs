//! Page tables (Sv39). Every address space has the kernel in it, at its physical addresses, so
//! that traps and system calls need no other table. A program has the addresses from 4 GiB on.

use core::ops::Range;
use core::sync::atomic::{AtomicUsize, Ordering::Relaxed};

use abi::{DEVICES, Error};
use capability::Frame;

use crate::memory::{PAGE, RAM, RAM_SIZE, allocate, physical, pointer};
use crate::{csr, tagging};

const VALID: usize = 1 << 0;
const READ: usize = 1 << 1;
const WRITE: usize = 1 << 2;
const EXECUTE: usize = 1 << 3;
const USER: usize = 1 << 4;
const GLOBAL: usize = 1 << 5;
/// The hardware does not set these two, but faults on an access that would need it. So they are
/// set from the start: A always, and D where writes are allowed.
const ACCESSED: usize = 1 << 6;
const DIRTY: usize = 1 << 7;
/// The tags of what is in the page are checked. Reserved on a core without memory tagging.
const TAGGED: usize = 1 << 58;

/// What a page may be used for, as the bits of its entry.
#[derive(Clone, Copy)]
pub struct Permissions(usize);

impl Permissions {
    const KERNEL_CODE: Self = Self(VALID | READ | EXECUTE | GLOBAL | ACCESSED);
    const KERNEL_CONSTANTS: Self = Self(VALID | READ | GLOBAL | ACCESSED);
    const KERNEL_DATA: Self = Self(VALID | READ | WRITE | GLOBAL | ACCESSED | DIRTY);
    pub const USER_CODE: Self = Self(VALID | READ | EXECUTE | USER | ACCESSED);
    pub const USER_CONSTANTS: Self = Self(VALID | READ | USER | ACCESSED);
    pub const USER_DATA: Self = Self(VALID | READ | WRITE | USER | ACCESSED | DIRTY);
    const USER_TAGGED: Self = Self(Self::USER_DATA.0 | TAGGED);
}

/// The bytes that an entry of a table stands for: level 0 has the pages of 4 KiB.
const fn size(level: usize) -> usize {
    PAGE << (9 * level)
}
const BIG_PAGE: usize = size(1);

/// Where programs are.
pub const USER_ADDRESSES: Range<usize> = 4 << 30..TAGS.start;

/// Where a program's tags are: 4 bits for each 16 bytes below 256 GiB, themselves included. There
/// is a root entry for them only if the program has tagged pages. The program cannot load or store
/// here while tagging is on, though the pages have to be user pages.
pub const TAGS: Range<usize> = 248 << 30..256 << 30;
/// How many bytes one has a tag for.
const BYTES_FOR_ONE_OF_TAGS: usize = 32;

unsafe extern "C" {
    // In kernel.ld, each at the start of a page.
    static __rodata_start: u8;
    static __data_start: u8;
    static __kernel_stacks: u8;
    static __panic_stacks: u8;
    static __machine_stacks: u8;
}

type Table = [usize; 512];

pub struct AddressSpace {
    /// The physical address of its root table.
    root: usize,
    /// The ASID, by which the TLBs tell its translations from those of others. No two have the
    /// same, so switching from one to another needs no SFENCE.VMA. The kernel's own is 0.
    number: usize,
}

/// The kernel's own, which core 0 makes.
static KERNEL: AtomicUsize = AtomicUsize::new(0);

impl AddressSpace {
    /// With nothing but the kernel in it.
    pub fn new(number: usize) -> Self {
        // The bits that the cores have for it. What a write leaves out would go unnoticed.
        assert!((1..1 << 16).contains(&number));
        let root = allocate();
        let kernel = pointer::<Table>(KERNEL.load(Relaxed));
        // SAFETY: both are root tables, and nothing changes the kernel's any more.
        unsafe {
            for entry in [0, 2] {
                (*pointer::<Table>(root))[entry] = (*kernel)[entry];
            }
        }
        let mut space = Self { root, number };
        // So that to map a device needs no memory.
        space.table_for(DEVICES.start, 0);
        space
    }

    pub fn map_user_page(&mut self, address: usize, page: usize, permissions: Permissions) {
        assert!(
            USER_ADDRESSES.contains(&address),
            "{address:#x} is not a program's"
        );
        self.map(address, page, permissions, 0);
    }

    /// The same for data whose tags are checked, which are all 0 at first. On a core without memory
    /// tagging it is like other data.
    pub fn map_tagged_page(&mut self, address: usize, page: usize) {
        if !tagging::is_available() {
            return self.map_user_page(address, page, Permissions::USER_DATA);
        }
        self.map_user_page(address, page, Permissions::USER_TAGGED);
        // An access that is partly in a page beside this one has its tags checked there too.
        for address in [address - PAGE, address, address + PAGE] {
            let tags = (TAGS.start + address / BYTES_FOR_ONE_OF_TAGS) & !(PAGE - 1);
            // SAFETY: as in `map`.
            let mapped = unsafe { *entry(self.table_for(tags, 0), tags, 0) != 0 };
            // One page has the tags for 32 others.
            if !mapped {
                self.map(tags, allocate(), Permissions::USER_DATA, 0);
            }
        }
    }

    /// Maps the page of this level's size. It is a mistake if there is something already.
    fn map(&mut self, address: usize, page: usize, permissions: Permissions, level: usize) {
        assert!(
            (address | page).is_multiple_of(size(level)),
            "{address:#x} is within a page"
        );
        let entry = entry(self.table_for(address, level), address, level);
        // SAFETY: `entry` is in a table that only this has, as the kernel's tables are complete
        // before another address space has them.
        unsafe {
            assert!(*entry == 0, "{address:#x} is mapped already");
            *entry = page >> 12 << 10 | permissions.0;
        }
    }

    /// The table of this level that has the entry for the address. Makes it if there is none.
    fn table_for(&mut self, address: usize, level: usize) -> usize {
        let mut table = self.root;
        for level in (level + 1..=2).rev() {
            let entry = entry(table, address, level);
            // SAFETY: as in `map`.
            table = unsafe {
                if *entry == 0 {
                    *entry = allocate() >> 12 << 10 | VALID;
                }
                assert!(
                    *entry & (READ | EXECUTE) == 0,
                    "{address:#x} is in a larger page"
                );
                *entry >> 10 << 12
            };
        }
        table
    }

    /// What `switch` takes for it.
    pub fn satp(&self) -> usize {
        const SV39: usize = 8 << 60;
        SV39 | self.number << 44 | self.root >> 12
    }
}

/// Has this core use the address space that has this `satp`, and check tags if it has any.
pub fn switch(satp: usize) {
    // SAFETY: the root table of an address space is there for good.
    tagging::turn(unsafe { *entry(root(satp), TAGS.start, 2) != 0 });
    // SAFETY: the kernel is in all of them, at the addresses that it has with paging off.
    unsafe { csr::write!("satp", satp) };
}

fn root(satp: usize) -> usize {
    satp << 20 >> 8
}

/// The entries for a frame at this address in the address space that has this `satp`.
fn device_entries(satp: usize, address: usize, pages: usize) -> impl Iterator<Item = *mut usize> {
    let table = (1..=2).rev().fold(root(satp), |table, level| {
        // SAFETY: `AddressSpace::new` has made the tables for all addresses in `DEVICES`.
        unsafe { *entry(table, address, level) >> 10 << 12 }
    });
    (0..pages).map(move |page| entry(table, address + page * PAGE, 0))
}

/// Maps the frame at this address, and returns it as it then is.
pub fn map_device(satp: usize, address: usize, frame: Frame, write: bool) -> Result<Frame, Error> {
    let size = frame.pages() * PAGE;
    if !address.is_multiple_of(PAGE) || address < DEVICES.start || address > DEVICES.end - size {
        return Err(Error::BadArgument);
    }
    let entries = || device_entries(satp, address, frame.pages());
    // SAFETY: only core 0 changes the tables of programs, here and in `unmap_device`.
    unsafe {
        if frame.mapped().is_some() || entries().any(|entry| *entry != 0) {
            return Err(Error::SlotInUse);
        }
        let permissions = match write {
            true => Permissions::USER_DATA,
            false => Permissions::USER_CONSTANTS,
        };
        for (i, entry) in entries().enumerate() {
            *entry = (frame.physical() + i * PAGE) >> 12 << 10 | permissions.0;
        }
    }
    let mapped = frame.mapped_at(satp, address);
    forget(mapped);
    Ok(mapped)
}

/// Does nothing for a frame that is not mapped.
pub fn unmap_device(frame: Frame) {
    let Some((satp, address)) = frame.mapped() else {
        return;
    };
    // SAFETY: as in `map_device`, which has made these entries.
    unsafe { device_entries(satp, address, frame.pages()).for_each(|entry| *entry = 0) };
    forget(frame);
}

/// Has the TLBs forget what they know of the frame's addresses. Other cores run no programs.
fn forget(frame: Frame) {
    let Some((satp, address)) = frame.mapped() else {
        return;
    };
    let number = satp >> 44 & 0xffff;
    for page in 0..frame.pages() {
        // SAFETY: they look it up again.
        unsafe {
            core::arch::asm!("sfence.vma {}, {}", in(reg) address + page * PAGE, in(reg) number)
        };
    }
}

/// The entry for an address in a table of this level.
fn entry(table: usize, address: usize, level: usize) -> *mut usize {
    pointer::<usize>(table).wrapping_add(address / size(level) % 512)
}

/// Makes the kernel's page tables. Core 0 does that once.
pub fn make_kernel_tables() {
    let mut kernel = AddressSpace {
        root: allocate(),
        number: 0,
    };
    let mut map = |range: Range<usize>, permissions, level| {
        for page in range.step_by(size(level)) {
            kernel.map(page, page, permissions, level);
        }
    };
    let device = Permissions::KERNEL_DATA;

    // Page 0 is not mapped, so a null pointer faults.
    map(0x10_0000..0x10_1000, device, 0); // power control
    map(0x200_0000..0x220_0000, device, 1); // CLINT
    map(0xc00_0000..0xc40_0000, device, 1); // PLIC
    map(0x1000_0000..0x1020_0000, device, 1); // UART

    let [constants, data, kernel_stacks, panic_stacks, machine_stacks] = [
        &raw const __rodata_start,
        &raw const __data_start,
        &raw const __kernel_stacks,
        &raw const __panic_stacks,
        &raw const __machine_stacks,
    ]
    .map(physical);
    map(RAM..constants, Permissions::KERNEL_CODE, 0);
    map(constants..data, Permissions::KERNEL_CONSTANTS, 0);
    map(data..kernel_stacks, Permissions::KERNEL_DATA, 0);
    // The lowest page of each stack is left out, so an overflow faults.
    for (stacks, end) in [
        (kernel_stacks, panic_stacks),
        (panic_stacks, machine_stacks),
    ] {
        let each = (end - stacks) / crate::CORES;
        for stack in (stacks..end).step_by(each) {
            map(stack + PAGE..stack + each, Permissions::KERNEL_DATA, 0);
        }
    }
    map(machine_stacks..RAM + BIG_PAGE, Permissions::KERNEL_DATA, 0);
    map(RAM + BIG_PAGE..RAM + RAM_SIZE, Permissions::KERNEL_DATA, 1);

    KERNEL.store(kernel.root, Relaxed);
}

/// Turns paging on, on this core.
pub fn enable() {
    let kernel = AddressSpace {
        root: KERNEL.load(Relaxed),
        number: 0,
    };
    switch(kernel.satp());
    // SAFETY: it only has the TLBs forget what they may have from before.
    unsafe { core::arch::asm!("sfence.vma") };
}
