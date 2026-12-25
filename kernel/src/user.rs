//! Programs in user mode: how one is loaded and started, and what the kernel does when it
//! traps.

use abi::{right, slot};
use capability::{Capability, Object, Table};

use crate::memory::{PAGE, allocate, physical, pointer};
use crate::paging::{AddressSpace, Permissions, USER_ADDRESSES};
use crate::syscall::Outcome;
use crate::trap::{INTERRUPT, Registers, describe};
use crate::{println, syscall, this_core, trap};

/// The first program, an ELF file. `make kernel` builds it before the kernel.
#[unsafe(no_mangle)]
static INIT: [u8; include_bytes!(env!("INIT_ELF")).len()] = *include_bytes!(env!("INIT_ELF"));

/// The 16 KiB below this are the program's stack, and there is nothing below them.
const STACK_END: usize = 0x1_4000_0000;
const STACK_SIZE: usize = 16 << 10;

const ECALL: usize = 8;

/// What there is of a program while it does not run. trap.S knows this layout.
#[repr(C)]
pub struct Context {
    registers: Registers,
    pc: usize,
    status: usize,
    /// What trap.S loads into sp and tp for the kernel.
    kernel_sp: usize,
    kernel_tp: usize,
    /// Its capabilities. trap.S does not use this.
    table: &'static Table<'static>,
}

unsafe extern "C" {
    /// In trap.S.
    #[allow(improper_ctypes, reason = "it leaves the table alone")]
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
    let mut registers = Registers([0; 32]);
    registers.0[2] = STACK_END;
    let core = this_core();
    let thread = pointer::<Context>(allocate());
    let context = Context {
        registers,
        pc,
        // SRET goes to user mode, as SPP is 0, and turns interrupts on there, as SPIE is 1. With
        // FS at 0 floating-point instructions trap, as their registers are not saved.
        status: 1 << 5,
        kernel_sp: core.stack_top,
        kernel_tp: physical(core),
        table: first_table(physical(thread), &space),
    };
    // SAFETY: a page has room for it, is aligned, and only this has it.
    let context = unsafe {
        thread.write(context);
        &mut *thread
    };
    // SAFETY: the kernel starts from the top of this core's stack at each trap: nothing goes
    // back to what is on it now. FENCE.I is for the code that was just written.
    unsafe {
        core::arch::asm!("fence.i");
        enter_user(context)
    }
}

/// The capabilities that the first program starts with: to all that it is, and the console.
/// Nothing destroys these objects yet.
fn first_table(thread: usize, space: &AddressSpace) -> &'static Table<'static> {
    const _: () = assert!(size_of::<Table>() <= PAGE);
    let page = pointer::<Table>(allocate());
    // SAFETY: a page has room for it, is aligned, and nothing else has it.
    let table: &'static Table<'static> = unsafe {
        page.write(Table::EMPTY);
        &*page
    };
    let read_write = right::READ | right::WRITE;
    for (number, object, rights) in [
        (slot::CAP_TABLE, Object::CapTable(table), read_write),
        (
            slot::ADDRESS_SPACE,
            Object::AddressSpace(space.root()),
            right::MAP,
        ),
        (slot::THREAD, Object::Thread(thread), right::CONTROL),
        (slot::CONSOLE, Object::Console, read_write),
    ] {
        let slot = table.slot(number).unwrap();
        slot.create(Capability { object, rights }).unwrap();
    }
    table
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
        let x = &mut context.registers.0;
        let arguments = [x[11], x[12], x[13], x[14], x[15]];
        let (status, result) = match syscall::call(context.table, x[17], x[10], arguments) {
            Ok(Outcome::Done(result)) => (0, result),
            Ok(Outcome::Exit(code)) => {
                println!("the program exited with {code}");
                trap::idle()
            }
            // At the ECALL, which then finds less to do. The interrupt is taken before that, as
            // soon as user mode has interrupts on.
            Ok(Outcome::Again) => return context,
            Err(error) => (error as usize, 0),
        };
        (x[10], x[11]) = (status, result);
        // Past the ECALL.
        context.pc += 4;
        return context;
    }
    println!(
        "the program was stopped: {}, cause {cause}, at {:#x}, value {value:#x}",
        describe(cause),
        context.pc
    );
    trap::idle()
}
