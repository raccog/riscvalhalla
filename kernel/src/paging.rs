//! Page tables (Sv39). Every address space has the kernel in it, at its physical addresses, so
//! that traps and system calls need no other table. A program has the addresses from 4 GiB on.

use core::ops::Range;
use core::sync::atomic::{AtomicUsize, Ordering::Relaxed};

use abi::{Error, PROGRAMS};
use capability::Frame;
use capability::memory::Space;

use crate::memory::{PAGE, RAM, RAM_SIZE, allocate, allocate_uncleared, clear, physical, pointer};
use crate::{cores, csr, tagging};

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

    /// For data whose tags are checked. On a core without memory tagging it is like other data.
    pub fn user_tagged() -> Self {
        match tagging::is_available() {
            true => Self::USER_TAGGED,
            false => Self::USER_DATA,
        }
    }
}

/// The bytes that an entry of a table stands for: level 0 has the pages of 4 KiB.
const fn size(level: usize) -> usize {
    PAGE << (9 * level)
}
const BIG_PAGE: usize = size(1);

/// Where a program's tags are: 4 bits for each 16 bytes below 256 GiB, themselves included. There
/// are root entries for them only if the program has tagged pages, and then `has_tags` is set. The program cannot load or store
/// here while tagging is on, though the pages have to be user pages.
pub const TAGS: Range<usize> = 248 << 30..256 << 30;
/// How many bytes one has a tag for.
const BYTES_FOR_ONE_OF_TAGS: usize = 32;
const _: () = assert!(PROGRAMS.end == TAGS.start && PROGRAMS.start == 4 << 30);

unsafe extern "C" {
    // In kernel.ld, each at the start of a page.
    static __rodata_start: u8;
    static __data_start: u8;
    static __kernel_stacks: u8;
    static __panic_stacks: u8;
    static __machine_stacks: u8;
}

type Table = [usize; 512];

/// The kernel's own root table, which core 0 makes.
static KERNEL: AtomicUsize = AtomicUsize::new(0);

/// How many pages a program that the kernel loads has for its lower tables and its tags. The file
/// server needs the most, for its heap of 2 MiB.
const BOOT_TABLES: usize = 12 + abi::pages_for_tags(PROGRAMS.start, PROGRAMS.start + (2 << 20));

/// For a program that the kernel loads. The number is its ASID, by which the TLBs tell its
/// translations from those of others, so switching from one to another needs no SFENCE.VMA. The
/// kernel's own is 0.
pub fn new_space(number: usize) -> Space<'static> {
    let root = allocate();
    let tables = allocate_uncleared(BOOT_TABLES) / PAGE;
    copy_kernel(root);
    Space::new(satp(root, number), tables..tables + BOOT_TABLES)
}

/// Makes a root table with nothing but the kernel in it, of a page of zeroes. Its ASID is the number
/// of that page in RAM, so no two that there are at once have the same. The kernel's image is at the
/// start of RAM, and is longer than the numbers of `new_space`.
pub fn make_root(root: usize) -> usize {
    const _: () = assert!(RAM_SIZE / PAGE <= 1 << 16, "it would not fit into the ASID");
    copy_kernel(root);
    satp(root, (root - RAM) / PAGE)
}

fn copy_kernel(root: usize) {
    let kernel = pointer::<Table>(KERNEL.load(Relaxed));
    // SAFETY: both are root tables, and nothing changes the kernel's any more.
    unsafe {
        for entry in [0, 2] {
            (*pointer::<Table>(root))[entry] = (*kernel)[entry];
        }
    }
}

const fn satp(root: usize, number: usize) -> usize {
    const SV39: usize = 8 << 60;
    SV39 | number << 44 | root >> 12
}

/// The table of this level that has the entry for the address. If there is none, it is made of a
/// page of zeroes, which `take` returns.
fn table_for(
    root: usize,
    address: usize,
    level: usize,
    mut take: impl FnMut() -> Result<usize, Error>,
) -> Result<usize, Error> {
    let mut table = root;
    for level in (level + 1..=2).rev() {
        let entry = entry(table, address, level);
        // SAFETY: only who has the lock changes tables, and these are of an address space that exists.
        table = unsafe {
            if *entry == 0 {
                *entry = take()? >> 12 << 10 | VALID;
            }
            assert!(
                *entry & (READ | EXECUTE) == 0,
                "{address:#x} is in a larger page"
            );
            *entry >> 10 << 12
        };
    }
    Ok(table)
}

/// Maps the page of this level's size. There has to be nothing yet.
fn set_entry(entry: *mut usize, page: usize, permissions: Permissions) {
    // SAFETY: as in `table_for`.
    unsafe {
        assert!(*entry == 0, "there is a page already");
        *entry = page >> 12 << 10 | permissions.0;
    }
}

fn table_in(space: &Space, address: usize) -> Result<usize, Error> {
    table_for(root(space.satp), address, 0, || {
        let page = space.take_table()? * PAGE;
        clear(page);
        Ok(page)
    })
}

/// For a program that the kernel loads, as the next. Nothing uses the address space yet.
pub fn map_user_page(space: &Space, address: usize, page: usize, permissions: Permissions) {
    assert!(
        PROGRAMS.contains(&address),
        "{address:#x} is not a program's"
    );
    let table = table_in(space, address).expect("it has too few pages for tables");
    set_entry(entry(table, address, 0), page, permissions);
    if permissions.0 & TAGGED != 0 {
        clear_tags(space, address..address + PAGE).expect("it has too few pages for tags");
    }
}

/// Not 0 if the address space with this root has tags. It is the root's entry for the GiB before
/// `PROGRAMS`, where nothing is ever mapped, and the core ignores what is in one without `VALID`. The
/// tags themselves can begin in any of eight entries, which would take too long to look at for `switch`.
fn has_tags(root: usize) -> *mut usize {
    entry(root, PROGRAMS.start - PAGE, 2)
}

/// Makes the tags of these pages 0. Those of others stay as they are.
fn clear_tags(space: &Space, pages: Range<usize>) -> Result<(), Error> {
    const TAGS_HERE: usize = 1 << 8;
    const _: () = assert!(TAGS_HERE & VALID == 0);
    // SAFETY: as in `table_for`.
    unsafe { *has_tags(root(space.satp)) = TAGS_HERE };
    let tags = |address| TAGS.start + address / BYTES_FOR_ONE_OF_TAGS;
    // An access that is partly in a page beside these has its tags checked there too.
    let first = tags(pages.start - PAGE) & !(PAGE - 1);
    for at in (first..=tags(pages.end)).step_by(PAGE) {
        let entry = entry(table_in(space, at)?, at, 0);
        // SAFETY: as in `table_for`.
        if unsafe { *entry == 0 } {
            let page = space.take_table()? * PAGE;
            clear(page);
            set_entry(entry, page, Permissions::USER_DATA);
        }
    }
    // What was mapped here before may have left some.
    for at in pages.step_by(PAGE).map(tags) {
        let entry = entry(table_in(space, at)?, at, 0);
        // SAFETY: as in `table_for`, and the page is one that was made above.
        unsafe {
            let page = *entry >> 10 << 12;
            pointer::<u8>(page + at % PAGE).write_bytes(0, PAGE / BYTES_FOR_ONE_OF_TAGS);
        }
    }
    Ok(())
}

/// Has this core use the address space that has this `satp`, and check tags if it has any.
pub fn switch(satp: usize) {
    // SAFETY: whoever switches knows that the address space exists.
    tagging::turn(unsafe { *has_tags(root(satp)) != 0 });
    // SAFETY: the kernel is in all of them, at the addresses that it has with paging off.
    unsafe { csr::write!("satp", satp) };
}

fn root(satp: usize) -> usize {
    satp << 20 >> 8
}

fn asid(satp: usize) -> usize {
    satp >> 44 & 0xffff
}

/// Maps the frame, which is not mapped, at this address, and returns it as it then is. If this fails,
/// the address space may have some more tables, for tags too, but no page.
pub fn map_frame(
    space: &Space,
    address: usize,
    frame: Frame,
    permissions: Permissions,
) -> Result<Frame, Error> {
    let size = frame.pages() * PAGE;
    if !address.is_multiple_of(PAGE) || address < PROGRAMS.start || address > PROGRAMS.end - size {
        return Err(Error::BadArgument);
    }
    let addresses = || (address..address + size).step_by(PAGE);
    for address in addresses() {
        let table = table_in(space, address)?;
        // SAFETY: as in `table_for`.
        if unsafe { *entry(table, address, 0) } != 0 {
            return Err(Error::SlotInUse);
        }
    }
    if permissions.0 & TAGGED != 0 {
        clear_tags(space, address..address + size)?;
        // These may be the first that the running program has. Another core that runs it comes by
        // `switch`, after `forget`.
        if cores::uses_space(space.satp) {
            tagging::turn(true);
        }
    }
    for (i, address) in addresses().enumerate() {
        // It has all tables now.
        let table = table_in(space, address)?;
        set_entry(
            entry(table, address, 0),
            frame.physical() + i * PAGE,
            permissions,
        );
    }
    let mut old = cores::TRANSLATIONS;
    if permissions.0 & EXECUTE != 0 {
        // SAFETY: it has this core fetch what was written there.
        unsafe { core::arch::asm!("fence.i") };
        old |= cores::CODE;
    }
    forget(space, old);
    Ok(frame.mapped_at(space.number(), address))
}

/// The frame is mapped there.
pub fn unmap_frame(frame: Frame, space: &Space) {
    let Some((_, address)) = frame.mapped() else {
        return;
    };
    for address in (address..address + frame.pages() * PAGE).step_by(PAGE) {
        if let Ok(table) = table_in(space, address) {
            // SAFETY: as in `table_for`. `map_frame` has made this entry.
            unsafe { *entry(table, address, 0) = 0 };
        }
    }
    forget_space(space);
}

/// Has the TLBs of all cores forget what they know of it.
pub fn forget_space(space: &Space) {
    forget(space, cores::TRANSLATIONS);
}

fn forget(space: &Space, old: u8) {
    // All of it, as an SFENCE.VMA with an address leaves out what is known of the higher tables.
    // SAFETY: they look it up again.
    unsafe { core::arch::asm!("sfence.vma zero, {}", in(reg) asid(space.satp)) };
    cores::tell_others(space.satp, old);
}

/// The entry for an address in a table of this level.
fn entry(table: usize, address: usize, level: usize) -> *mut usize {
    pointer::<usize>(table).wrapping_add(address / size(level) % 512)
}

/// Makes the kernel's page tables. Core 0 does that once.
pub fn make_kernel_tables() {
    let root = allocate();
    let map = |range: Range<usize>, permissions, level| {
        for page in range.step_by(size(level)) {
            assert!(
                page.is_multiple_of(size(level)),
                "{page:#x} is within a page"
            );
            let table = table_for(root, page, level, || Ok(allocate())).unwrap();
            set_entry(entry(table, page, level), page, permissions);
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

    KERNEL.store(root, Relaxed);
}

/// What to switch to for the address space with nothing but the kernel.
pub fn kernel() -> usize {
    satp(KERNEL.load(Relaxed), 0)
}

/// Turns paging on, on this core.
pub fn enable() {
    switch(kernel());
    // SAFETY: it only has the TLBs forget what they may have from before.
    unsafe { core::arch::asm!("sfence.vma") };
}
