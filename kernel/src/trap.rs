//! Traps in supervisor mode, and what is said of those that nothing can be done about.

use core::arch::global_asm;

use crate::{cores, csr, park, println, this_core};

global_asm!(include_str!("trap.S"), include_str!("entry.S"));

/// In `mcause` and `scause`: an interrupt, not an exception.
pub const INTERRUPT: usize = 1 << 63;

/// Supervisor interrupts, in `scause`, and as bits in `sie` and `sip`.
const SOFTWARE: usize = 1;
const TIMER: usize = 5;
const EXTERNAL: usize = 9;

/// x0 to x31 as a trap found them, where trap.S has saved them.
#[repr(C)]
pub struct Registers([usize; 32]);

/// Chooses the interrupts that end a `wait` or interrupt a program. The kernel itself always runs
/// with them off.
pub fn enable_interrupts() {
    // Those of devices all go to core 0. The scheduler counts on that nowhere.
    let external = usize::from(this_core().id == 0) << EXTERNAL;
    // SAFETY: that is so, and `user_trap` takes them.
    unsafe { csr::write!("sie", 1 << SOFTWARE | 1 << TIMER | external) };
}

/// The interrupts that the caller of `take_interrupts` is to do something about. Both stay until
/// that is done.
pub struct Pending {
    pub timer: bool,
    pub external: bool,
}

/// Waits for an interrupt.
pub fn sleep() {
    // SAFETY: it only waits. WFI also ends for an interrupt that could not be taken now.
    unsafe { core::arch::asm!("wfi") };
}

/// The same, and does as `take_interrupts`.
pub fn wait() -> Pending {
    sleep();
    take_interrupts()
}

/// For a core that will never have anything to run again.
pub fn idle() -> ! {
    loop {
        wait();
    }
}

/// Whether what takes long is to stop: there is something for `take_interrupts`, or for another core
/// to do in the kernel.
pub fn is_waited_for() -> bool {
    csr::read!("sip") & csr::read!("sie") != 0 || cores::lock_is_wanted()
}

/// Does what an interrupt from another core asks for, if there is one. Returns the others.
pub fn take_interrupts() -> Pending {
    let pending = csr::read!("sip") & csr::read!("sie");
    if pending & 1 << SOFTWARE != 0 {
        // SAFETY: before anything is done about it, so that no second one is lost.
        unsafe { csr::clear!("sip", 1 << SOFTWARE) };
        crate::interrupted();
    }
    Pending {
        timer: pending & 1 << TIMER != 0,
        external: pending & 1 << EXTERNAL != 0,
    }
}

/// Called by trap.S when the kernel itself has trapped.
#[unsafe(no_mangle)]
extern "C" fn kernel_trap(registers: &Registers) -> ! {
    // SAFETY: a trap in the report only stops the core.
    unsafe { csr::write!("stvec", park as *const () as usize) };
    let [cause, pc, value] = [
        csr::read!("scause"),
        csr::read!("sepc"),
        csr::read!("stval"),
    ];
    report(this_core().id, "supervisor", cause, pc, value, registers);
    park()
}

pub fn report(
    core: usize,
    mode: &str,
    cause: usize,
    pc: usize,
    value: usize,
    registers: &Registers,
) {
    const NAMES: [&str; 32] = [
        "zero", "ra", "sp", "gp", "tp", "t0", "t1", "t2", "s0", "s1", "a0", "a1", "a2", "a3", "a4",
        "a5", "a6", "a7", "s2", "s3", "s4", "s5", "s6", "s7", "s8", "s9", "s10", "s11", "t3", "t4",
        "t5", "t6",
    ];
    println!("core {core}: trap in {mode} mode: {}", describe(cause));
    println!("cause {cause:#x}, at {pc:#x}, value {value:#x}");
    for row in 0..8 {
        let [a, b, c, d] = [row, row + 8, row + 16, row + 24];
        let x = &registers.0;
        println!(
            "{:>4} {:016x} {:>4} {:016x} {:>4} {:016x} {:>4} {:016x}",
            NAMES[a], x[a], NAMES[b], x[b], NAMES[c], x[c], NAMES[d], x[d]
        );
    }
}

pub fn describe(cause: usize) -> &'static str {
    match cause {
        0 => "misaligned instruction address",
        1 => "instruction access fault",
        2 => "illegal instruction",
        3 => "breakpoint",
        4 => "misaligned load",
        5 => "load access fault",
        6 => "misaligned store",
        7 => "store access fault",
        8 => "ecall from user mode",
        9 => "ecall from supervisor mode",
        11 => "ecall from machine mode",
        12 => "instruction page fault",
        13 => "load page fault",
        15 => "store page fault",
        // Of the reasons for a software check, the cores have only this one.
        18 => "wrong memory tag",
        _ if cause & INTERRUPT != 0 => "unexpected interrupt",
        _ => "unknown exception",
    }
}
