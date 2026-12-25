//! Physical memory. Until programs supply the kernel's memory, it takes what it needs for good,
//! from behind its own image on.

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
    static USED: AtomicUsize = AtomicUsize::new(0);
    let page = physical(&raw const __kernel_end) + USED.fetch_add(PAGE, Relaxed);
    assert!(page < RAM + RAM_SIZE, "out of memory");
    // SAFETY: it is RAM behind the kernel's image, and each page is handed out once.
    unsafe { pointer::<u8>(page).write_bytes(0, PAGE) };
    page
}
