//! A microkernel for the cores in `rtl/`. It starts in machine mode with no firmware below
//! it.

#![no_std]
#![no_main]

mod uart;

use core::arch::global_asm;
use core::panic::PanicInfo;

global_asm!(include_str!("entry.S"));

unsafe extern "C" {
    /// In entry.S.
    safe fn park() -> !;
}

/// Where entry.S sends core 0, with a stack and `.bss` cleared. The other cores are parked.
#[unsafe(no_mangle)]
extern "C" fn kernel_main() -> ! {
    println!("hello from the kernel");
    park()
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    println!("{info}");
    park()
}
