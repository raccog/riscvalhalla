//! Physical memory. At boot the kernel takes what it needs for good, from behind its own image on.
//! The rest is for programs to hand out, and later the kernel has only what they give it.

use core::sync::atomic::{AtomicUsize, Ordering::Relaxed};

pub const PAGE: usize = 4 << 10;
pub const RAM: usize = 0x8000_0000;
pub const RAM_SIZE: usize = 128 << 20;

unsafe extern "C" {
    static __kernel_end: u8;
}

/// Where the kernel sees what is at a physical address. These two are all that knows that the
/// kernel's addresses are the physical ones.
pub fn pointer<T>(physical: usize) -> *mut T {
    physical as *mut T
}

pub fn physical<T>(pointer: *const T) -> usize {
    pointer as usize
}

/// A page of zeroes, by its physical address. Nothing else has it, and it is never freed.
pub fn allocate() -> usize {
    allocate_pages(1)
}

static USED: AtomicUsize = AtomicUsize::new(0);

/// All pages that are left: the number of the first, and how many. Nothing can be allocated any more.
pub fn take_rest() -> (usize, usize) {
    let end = RAM + RAM_SIZE;
    let first = physical(&raw const __kernel_end) + USED.swap(RAM_SIZE, Relaxed);
    (first / PAGE, (end - first) / PAGE)
}

/// The same as `allocate` for pages that follow one another.
pub fn allocate_pages(count: usize) -> usize {
    let first = allocate_uncleared(count);
    (0..count).for_each(|i| clear(first + i * PAGE));
    first
}

/// For what is cleared once it is used, if ever.
pub fn allocate_uncleared(count: usize) -> usize {
    let size = count * PAGE;
    let first = physical(&raw const __kernel_end) + USED.fetch_add(size, Relaxed);
    assert!(first + size <= RAM + RAM_SIZE, "out of memory");
    first
}

/// A page of RAM that nothing has a reference to.
pub fn clear(page: usize) {
    // SAFETY: the kernel hands out each page once, and `capability` only when nothing has it.
    unsafe { pointer::<u8>(page).write_bytes(0, PAGE) };
}
