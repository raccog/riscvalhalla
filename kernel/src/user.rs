//! Programs in user mode: how one is loaded and started, and what the kernel does when it
//! traps.

use crate::memory::{PAGE, allocate, physical, pointer};
use crate::paging::{AddressSpace, Permissions, USER_ADDRESSES};
use crate::trap::{INTERRUPT, Registers, describe};
use crate::uart::Uart;
use crate::{println, this_core, trap};

/// The first program, an ELF file. `make kernel` builds it before the kernel.
#[unsafe(no_mangle)]
static INIT: [u8; include_bytes!(env!("INIT_ELF")).len()] = *include_bytes!(env!("INIT_ELF"));

/// The 16 KiB below this are the program's stack, and there is nothing below them.
const STACK_END: usize = 0x1_4000_0000;
const STACK_SIZE: usize = 16 << 10;

const ECALL: usize = 8;

/// System calls, until there are capabilities. a7 has the operation and a0 its argument, and
/// a0 comes back with a status.
const PRINT: usize = 0;
const EXIT: usize = 1;
const OK: usize = 0;
const BAD_ARGUMENT: usize = 4;

/// What there is of a program while it does not run. trap.S knows this layout.
#[repr(C)]
pub struct Context {
    registers: Registers,
    pc: usize,
    status: usize,
    /// What trap.S loads into sp and tp for the kernel.
    kernel_sp: usize,
    kernel_tp: usize,
}

unsafe extern "C" {
    /// In trap.S.
    fn enter_user(context: &mut Context) -> !;
}

/// Runs the first program, on this core. What comes after it, `user_trap` decides.
pub fn run() -> ! {
    let mut space = AddressSpace::new();
    let pc = load(&mut space, &INIT);
    for page in (STACK_END - STACK_SIZE..STACK_END).step_by(PAGE) {
        space.map_user_page(page, allocate(), Permissions::USER_DATA);
    }
    space.activate();
    // SAFETY: a page has room for it, is aligned, and only this has it. Zeroes are valid.
    let context = unsafe { &mut *pointer::<Context>(allocate()) };
    context.registers.0[2] = STACK_END;
    context.pc = pc;
    // SRET goes to user mode, as SPP is 0, and turns interrupts on there, as SPIE is 1. With FS
    // at 0 floating-point instructions trap, as their registers are not saved.
    context.status = 1 << 5;
    let core = this_core();
    (context.kernel_sp, context.kernel_tp) = (core.stack_top, physical(core));
    // SAFETY: the kernel starts from the top of this core's stack at each trap: nothing goes
    // back to what is on it now. FENCE.I is for the code that was just written.
    unsafe {
        core::arch::asm!("fence.i");
        enter_user(context)
    }
}

/// Loads an ELF file, and returns where it starts. As it is the kernel's own, the kernel stops
/// if something is wrong with it.
fn load(space: &mut AddressSpace, file: &[u8]) -> usize {
    let number = |at: usize, size: usize| {
        let bytes = file[at..at + size].iter().rev();
        bytes.fold(0, |value, &byte| value << 8 | byte as usize)
    };
    const RISCV: usize = 243;
    assert!(file.starts_with(b"\x7fELF\x02\x01") && number(18, 2) == RISCV);
    let (headers, size, count) = (number(32, 8), number(54, 2), number(56, 2));
    for header in (0..count).map(|i| headers + i * size) {
        const LOAD: usize = 1;
        if number(header, 4) != LOAD {
            continue;
        }
        let [offset, address] = [8, 16].map(|at| number(header + at, 8));
        let [file_size, memory_size] = [32, 40].map(|at| number(header + at, 8));
        let permissions = match number(header + 4, 4) & 0b111 {
            0b101 => Permissions::USER_CODE,
            0b100 => Permissions::USER_CONSTANTS,
            0b110 => Permissions::USER_DATA,
            flags => panic!("a segment with flags {flags:#b}"),
        };
        let data = &file[offset..offset + file_size];
        assert!(address % PAGE == 0 && file_size <= memory_size);
        assert!(memory_size <= USER_ADDRESSES.end - USER_ADDRESSES.start);
        for at in (0..memory_size).step_by(PAGE) {
            let page = allocate();
            let part = &data[at.min(file_size)..(at + PAGE).min(file_size)];
            // SAFETY: the page is new, and the rest of it stays zero.
            unsafe { pointer::<u8>(page).copy_from_nonoverlapping(part.as_ptr(), part.len()) };
            space.map_user_page(address + at, page, permissions);
        }
    }
    number(24, 8)
}

/// Called by trap.S when user mode has trapped, on an empty kernel stack. Returns what is to run
/// next.
#[unsafe(no_mangle)]
extern "C" fn user_trap(context: &mut Context, cause: usize, value: usize) -> &mut Context {
    if cause & INTERRUPT != 0 {
        trap::take_interrupts();
        return context;
    }
    if cause == ECALL {
        // Past the ECALL.
        context.pc += 4;
        let x = &mut context.registers.0;
        let (operation, argument) = (x[17], x[10]);
        x[10] = match operation {
            PRINT => match u8::try_from(argument) {
                Ok(byte) => {
                    Uart.print(byte);
                    OK
                }
                Err(_) => BAD_ARGUMENT,
            },
            EXIT => {
                println!("the program exited with {argument}");
                trap::idle()
            }
            _ => BAD_ARGUMENT,
        };
        return context;
    }
    println!(
        "the program was stopped: {}, cause {cause}, at {:#x}, value {value:#x}",
        describe(cause),
        context.pc
    );
    trap::idle()
}
