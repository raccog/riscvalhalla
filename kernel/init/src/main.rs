//! The first program that the kernel runs, in user mode. It says hello, and checks that all of
//! it was loaded.

#![no_std]
#![no_main]

use core::arch::asm;
use core::fmt::{self, Write};
use core::panic::PanicInfo;
use core::sync::atomic::{AtomicUsize, Ordering::Relaxed};

/// The kernel's system calls, until there are capabilities: kernel/src/user.rs has them too.
const PRINT: usize = 0;
const EXIT: usize = 1;

fn system_call(operation: usize, argument: usize) -> usize {
    let status;
    // SAFETY: the kernel changes no memory of ours, and no register but a0.
    unsafe {
        asm!("ecall", in("a7") operation, inlateout("a0") argument => status);
    }
    status
}

fn exit(code: usize) -> ! {
    system_call(EXIT, code);
    unreachable!()
}

struct Console;

impl Write for Console {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        for byte in text.bytes() {
            system_call(PRINT, byte.into());
        }
        Ok(())
    }
}

/// In .data and .bss, the latter longer than a page.
static GIVEN: AtomicUsize = AtomicUsize::new(0x0123_4567_89ab_cdef);
static ZEROED: [AtomicUsize; 1000] = [const { AtomicUsize::new(0) }; 1000];

/// The kernel has set sp.
#[unsafe(no_mangle)]
extern "C" fn _start() -> ! {
    let _ = writeln!(Console, "hello from user mode");
    // Swapped, so that the compiler cannot know what is there, and to see that it is writable.
    assert_eq!(GIVEN.swap(1, Relaxed), 0x0123_4567_89ab_cdef);
    assert!(ZEROED.iter().all(|word| word.swap(1, Relaxed) == 0));
    exit(0)
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    let _ = writeln!(Console, "{info}");
    exit(101)
}
