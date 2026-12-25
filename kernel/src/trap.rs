//! Traps in supervisor mode, and what is said of those that nothing can be done about.

use core::arch::global_asm;

use crate::{core_id, csr, park, println, timer};

global_asm!(include_str!("trap.S"), include_str!("entry.S"));

/// In `mcause` and `scause`: an interrupt, not an exception.
pub const INTERRUPT: usize = 1 << 63;

/// Supervisor software and timer interrupts, in `scause`, and as bits in `sie` and `sip`.
const SOFTWARE: usize = 1;
const TIMER: usize = 5;

/// x0 to x31 as a trap found them. trap.S saves them, and restores them from here.
#[repr(C)]
pub struct Registers([usize; 32]);

/// Lets interrupts come, and waits for them. The kernel has them off everywhere else.
pub fn idle() -> ! {
    // SAFETY: their handler puts back all registers.
    unsafe {
        csr::set!("sie", 1 << SOFTWARE | 1 << TIMER);
        csr::set!("sstatus", 1 << 1);
    }
    loop {
        // SAFETY: it only waits.
        unsafe { core::arch::asm!("wfi") };
    }
}

#[unsafe(no_mangle)]
extern "C" fn supervisor_trap(registers: &Registers) {
    const SOFTWARE_INTERRUPT: usize = INTERRUPT | SOFTWARE;
    const TIMER_INTERRUPT: usize = INTERRUPT | TIMER;
    match csr::read!("scause") {
        SOFTWARE_INTERRUPT => {
            // SAFETY: before anything is done about it, so that no second one is lost.
            unsafe { csr::clear!("sip", 1 << SOFTWARE) };
            crate::interrupted();
        }
        TIMER_INTERRUPT => timer::tick(),
        cause => {
            // SAFETY: a trap in the report only stops the core.
            unsafe { csr::write!("stvec", park as *const () as usize) };
            report(
                "supervisor",
                cause,
                csr::read!("sepc"),
                csr::read!("stval"),
                registers,
            );
            park()
        }
    }
}

pub fn report(mode: &str, cause: usize, pc: usize, value: usize, registers: &Registers) {
    const NAMES: [&str; 32] = [
        "zero", "ra", "sp", "gp", "tp", "t0", "t1", "t2", "s0", "s1", "a0", "a1", "a2", "a3", "a4",
        "a5", "a6", "a7", "s2", "s3", "s4", "s5", "s6", "s7", "s8", "s9", "s10", "s11", "t3", "t4",
        "t5", "t6",
    ];
    println!(
        "core {}: trap in {mode} mode: {}",
        core_id(),
        describe(cause)
    );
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

fn describe(cause: usize) -> &'static str {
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
        _ if cause & INTERRUPT != 0 => "unexpected interrupt",
        _ => "unknown exception",
    }
}
