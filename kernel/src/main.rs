//! A microkernel for the cores in `rtl/`. It starts in machine mode with no firmware below
//! it, and runs in supervisor mode.

#![no_std]
#![no_main]

mod cores;
mod csr;
mod machine;
mod memory;
mod paging;
mod plic;
mod syscall;
mod tagging;
mod timer;
mod trap;
mod uart;
mod user;

use core::panic::PanicInfo;
use core::sync::atomic::{AtomicBool, Ordering::Relaxed};

unsafe extern "C" {
    /// In entry.S. Stops this core.
    safe fn park() -> !;
}

/// Also in entry.S and kernel.ld, which have 2.
use capability::thread::CORES;
const _: () = assert!(CORES == 2);

/// What each core has of its own. entry.S makes these, and trap.S reads the last.
#[repr(C)]
struct Core {
    id: usize,
    /// Where its kernel stack is empty.
    stack_top: usize,
    /// Where registers are saved on the stack for traps from the kernel.
    panic_frame: usize,
}

/// The `Core` that this runs on. Its address is in tp, which the compiler does not use.
#[inline(always)]
fn this_core() -> &'static Core {
    let core: *const Core;
    // SAFETY: entry.S puts it there, and trap.S when it comes from a program. None ever changes.
    unsafe {
        core::arch::asm!("mv {}, tp", out(reg) core);
        &*core
    }
}

/// Set once core 1 is ready.
static CORE_1_IS_UP: AtomicBool = AtomicBool::new(false);

/// How many cores came up at boot.
pub fn cores_online() -> usize {
    1 + usize::from(CORE_1_IS_UP.load(Relaxed))
}

/// Where every core gets to in supervisor mode, on a stack of its own and with interrupts off,
/// where they stay while the kernel runs. The others come once core 0 has interrupted them, and wait
/// for the lock, which that has until the first program runs.
#[unsafe(no_mangle)]
extern "C" fn kernel_main() -> ! {
    let core = this_core();
    if core.id != 0 {
        paging::enable();
        trap::enable_interrupts();
        tagging::detect();
        machine::interrupt(0);
        user::join()
    }
    println!("hello from supervisor mode");
    paging::make_kernel_tables();
    paging::enable();
    plic::reset();
    tagging::detect();
    trap::enable_interrupts();
    cores::lock();
    machine::interrupt(1);
    // Not for longer than a turn, as a design with one core has no core 1.
    timer::set(timer::now() + capability::thread::TURN);
    while !CORE_1_IS_UP.load(Relaxed) && !trap::wait().timer {
        core::hint::spin_loop();
    }
    user::run()
}

/// Another core has interrupted this one. Core 1 does so first when it is ready. Later all do, to have
/// a core look for something to run, for which it is enough that it has trapped.
fn interrupted() {
    if this_core().id == 0 && !CORE_1_IS_UP.load(Relaxed) {
        println!("core 1 is in supervisor mode too");
        CORE_1_IS_UP.store(true, Relaxed);
    }
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    println!("core {}: {info}", this_core().id);
    park()
}
