//! A microkernel for the cores in `rtl/`. It starts in machine mode with no firmware below
//! it, and runs in supervisor mode.

#![no_std]
#![no_main]

mod csr;
mod machine;
mod timer;
mod trap;
mod uart;

use core::panic::PanicInfo;

unsafe extern "C" {
    /// In entry.S. Stops this core.
    safe fn park() -> !;
}

/// The number of the core that this runs on. entry.S puts it into tp, which the compiler does
/// not use.
fn core_id() -> usize {
    let id;
    // SAFETY: it only reads a register.
    unsafe { core::arch::asm!("mv {}, tp", out(reg) id) };
    id
}

/// Where every core gets to in supervisor mode, on a stack of its own and with interrupts off.
/// The others come once core 0 has interrupted them.
#[unsafe(no_mangle)]
extern "C" fn kernel_main(core: usize) -> ! {
    if core == 0 {
        println!("hello from supervisor mode");
        timer::start();
        machine::interrupt(1);
    } else {
        // Only core 0 prints, but for what stops a core, so that needs no lock yet.
        machine::interrupt(0);
    }
    trap::idle()
}

/// Another core has interrupted this one. Core 1 does so once, when it is ready.
fn interrupted() {
    println!("core 1 is in supervisor mode too");
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    println!("core {}: {info}", core_id());
    park()
}
