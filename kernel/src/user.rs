//! Programs in user mode: how they are loaded and started, and what the kernel does when one
//! traps.

use core::cell::Cell;

use abi::{right, slot};
use capability::thread::{Context, Endpoint, Scheduler, Thread};
use capability::{Capability, Object, Table};

use crate::memory::{PAGE, allocate, physical, pointer};
use crate::paging::{self, AddressSpace, Permissions, USER_ADDRESSES};
use crate::trap::{INTERRUPT, describe};
use crate::{println, syscall, this_core, timer, trap};

/// The two programs, as ELF files. `make kernel` builds them before the kernel.
#[unsafe(no_mangle)]
static INIT: [u8; include_bytes!(env!("FIRST_ELF")).len()] = *include_bytes!(env!("FIRST_ELF"));
#[unsafe(no_mangle)]
static SECOND: [u8; include_bytes!(env!("SECOND_ELF")).len()] = *include_bytes!(env!("SECOND_ELF"));

/// The 16 KiB below this are a program's stack, and there is nothing below them.
const STACK_END: usize = 0x1_4000_0000;
const STACK_SIZE: usize = 16 << 10;

const ECALL: usize = 8;

/// What only core 0 uses. Other cores run no programs until the kernel has a lock.
struct Core0<T>(T);

// SAFETY: that is so.
unsafe impl<T> Sync for Core0<T> {}

static SCHEDULER: Core0<Scheduler<'static>> = Core0(Scheduler::new());

/// What this core is set up for.
struct Current {
    /// Which of the scheduler's turns it is, and when that ends.
    turn: Cell<usize>,
    end: Cell<usize>,
    /// The `satp`.
    space: Cell<usize>,
}

static CURRENT: Core0<Current> = Core0(Current {
    turn: Cell::new(0),
    end: Cell::new(0),
    space: Cell::new(0),
});

unsafe extern "C" {
    /// In trap.S.
    fn enter_user(context: *const Context) -> !;
}

/// Loads both programs, and runs the first, on this core. What comes after it, `user_trap`
/// decides.
pub fn run() -> ! {
    let first = load_program(1, &INIT);
    let second = load_program(2, &SECOND);

    // Nothing destroys these objects yet.
    let read_write = right::READ | right::WRITE;
    let both = right::SEND | right::RECEIVE;
    let endpoint = || Object::Endpoint(place(Endpoint::new()), 0);
    let create = |number, object, rights| {
        let slot = first.table.slot(number).unwrap();
        slot.create(Capability { object, rights }).unwrap();
        slot
    };
    for (thread, slots) in [
        (first, [slot::CAP_TABLE, slot::ADDRESS_SPACE, slot::THREAD]),
        (
            second,
            [
                slot::SECOND_CAP_TABLE,
                slot::SECOND_ADDRESS_SPACE,
                slot::SECOND_THREAD,
            ],
        ),
    ] {
        create(slots[0], Object::CapTable(thread.table), read_write);
        create(slots[1], Object::AddressSpace(thread.space), right::MAP);
        create(slots[2], Object::Thread(thread), right::CONTROL);
    }
    create(slot::CONSOLE, Object::Console, read_write);
    create(slot::ENDPOINT, endpoint(), both);
    create(slot::ENDPOINT_2, endpoint(), both);
    // Copies, so that the first program can take them back.
    for (from, to) in [
        (slot::SECOND_CAP_TABLE, slot::CAP_TABLE),
        (slot::SECOND_ADDRESS_SPACE, slot::ADDRESS_SPACE),
        (slot::SECOND_THREAD, slot::THREAD),
    ] {
        let to = second.table.slot(to).unwrap();
        first.table.slot(from).unwrap().copy_to(to, !0).unwrap();
    }

    SCHEDULER.0.start(first).unwrap();
    // SAFETY: the kernel starts from the top of this core's stack at each trap: nothing goes
    // back to what is on it now. FENCE.I is for the code that was just written.
    unsafe {
        core::arch::asm!("fence.i");
        enter_user(next())
    }
}

/// Puts a value into a page of its own, for good.
fn place<T>(value: T) -> &'static T {
    const { assert!(size_of::<T>() <= PAGE && align_of::<T>() <= PAGE) };
    let page = pointer::<T>(allocate());
    // SAFETY: a page has room for it, is aligned, and nothing else has it.
    unsafe {
        page.write(value);
        &*page
    }
}

/// With an empty table of capabilities. The number is also that of its address space.
fn load_program(number: usize, file: &[u8]) -> &'static Thread<'static> {
    let mut space = AddressSpace::new(number);
    let pc = load(&mut space, file);
    for page in (STACK_END - STACK_SIZE..STACK_END).step_by(PAGE) {
        space.map_user_page(page, allocate(), Permissions::USER_DATA);
    }
    let core = this_core();
    let context = Context {
        registers: [const { Cell::new(0) }; 32],
        pc: Cell::new(pc),
        // SRET goes to user mode, as SPP is 0, and turns interrupts on there, as SPIE is 1. With
        // FS at 0 floating-point instructions trap, as their registers are not saved.
        status: Cell::new(1 << 5),
        kernel_sp: core.stack_top,
        kernel_tp: physical(core),
    };
    context.registers[2].set(STACK_END);
    place(Thread::new(
        number,
        space.satp(),
        place(Table::EMPTY),
        context,
    ))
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

/// Called by trap.S when user mode has trapped, on an empty kernel stack. The registers are in the
/// running thread's `Context`. Returns that of the thread to run next.
#[unsafe(no_mangle)]
extern "C" fn user_trap(cause: usize, value: usize) -> *const Context {
    let scheduler = &SCHEDULER.0;
    let thread = scheduler.running().expect("nothing ran");
    if cause & INTERRUPT != 0 {
        if trap::take_interrupts() {
            scheduler.end_turn();
        }
    } else if cause == ECALL {
        syscall::call(scheduler, thread);
    } else {
        println!(
            "program {} was stopped: {}, cause {cause}, at {:#x}, value {value:#x}",
            thread.id,
            describe(cause),
            thread.context.pc.get()
        );
        scheduler.exit();
    }
    next()
}

/// Sets this core up for the thread that is to run.
fn next() -> *const Context {
    let (scheduler, current) = (&SCHEDULER.0, &CURRENT.0);
    let Some(thread) = scheduler.running() else {
        timer::stop();
        println!("no program can go on");
        trap::idle()
    };
    if current.space.replace(thread.space) != thread.space {
        paging::switch(thread.space);
    }
    if current.turn.replace(scheduler.turns()) != scheduler.turns() {
        current.end.set(timer::now() + timer::TURN);
    }
    // One that is alone can go on. If its turn is over when another gets ready, that is next.
    match scheduler.others_are_ready() {
        true => timer::set(current.end.get()),
        false => timer::stop(),
    }
    &thread.context
}
