//! Page tables (Sv39). Every address space has the kernel in it, at its physical addresses, so
//! that traps and system calls need no other table. A program has the addresses from 4 GiB on.

use core::ops::Range;
use core::sync::atomic::{AtomicUsize, Ordering::Relaxed};

use crate::csr;
use crate::memory::{PAGE, RAM, RAM_SIZE, allocate, physical, pointer};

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
}

/// The bytes that an entry of a table stands for: level 0 has the pages of 4 KiB.
const fn size(level: usize) -> usize {
    PAGE << (9 * level)
}
const BIG_PAGE: usize = size(1);

/// Where programs are.
pub const USER_ADDRESSES: Range<usize> = 4 << 30..256 << 30;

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
        Self { root, number }
    }

    pub fn map_user_page(&mut self, address: usize, page: usize, permissions: Permissions) {
        assert!(
            USER_ADDRESSES.contains(&address),
            "{address:#x} is not a program's"
        );
        self.map(address, page, permissions, 0);
    }

    /// Maps the page of this level's size. It is a mistake if there is something already.
    fn map(&mut self, address: usize, page: usize, permissions: Permissions, level: usize) {
        assert!(
            (address | page).is_multiple_of(size(level)),
            "{address:#x} is within a page"
        );
        let mut table = self.root;
        for level in (level + 1..=2).rev() {
            let entry = entry(table, address, level);
            // SAFETY: `entry` is in a table that only this has, as the kernel's tables are
            // complete before another address space has them.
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
        let entry = entry(table, address, level);
        // SAFETY: as above.
        unsafe {
            assert!(*entry == 0, "{address:#x} is mapped already");
            *entry = page >> 12 << 10 | permissions.0;
        }
    }

    /// What `switch` takes for it.
    pub fn satp(&self) -> usize {
        const SV39: usize = 8 << 60;
        SV39 | self.number << 44 | self.root >> 12
    }
}

/// Has this core use the address space that has this `satp`.
pub fn switch(satp: usize) {
    // SAFETY: the kernel is in all of them, at the addresses that it has with paging off.
    unsafe { csr::write!("satp", satp) };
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
