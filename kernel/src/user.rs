//! Programs in user mode: how they are loaded and started, and what the kernel does when one
//! traps.

use core::cell::Cell;

use abi::{PROGRAMS, STACK, TAGGED_SEGMENT, hardware, right, slot};
use capability::memory::{Space, Untyped};
use capability::thread::signal::{Irq, Notification};
use capability::thread::{self, Context, Endpoint, Hardware, Thread};
use capability::{Capability, Frame, Object, Table};

use crate::cores::{self, Locked};
use crate::memory::{PAGE, RAM, RAM_SIZE, allocate, allocate_pages, clear, physical, pointer, take_rest};
use crate::paging::{self, Permissions};
use crate::trap::{INTERRUPT, describe};
use crate::{cores_online, csr, machine, plic, println, report, syscall, tagging, this_core, timer, trap};

// `INIT`, `INIT_NAME`, and `OTHERS`, as ELF files with their names. build.rs makes it of what
// `make kernel` has built before.
include!(concat!(env!("OUT_DIR"), "/programs.rs"));

const ECALL: usize = 8;

pub type Scheduler = thread::Scheduler<'static, Board>;

static SCHEDULER: Locked<Scheduler> = Locked(Scheduler::new(Board));
/// The kernel has said so.
static NOTHING_CAN_GO_ON: Locked<Cell<bool>> = Locked(Cell::new(false));

pub struct Board;

impl Hardware for Board {
    #[inline(always)]
    fn core(&self) -> usize {
        this_core().id
    }

    fn stop_core(&self, core: usize) {
        cores::stop(core);
    }

    fn interrupt(&self, core: usize) {
        machine::interrupt(core);
    }

    fn unmap(&self, frame: Frame, space: &Space) {
        paging::unmap_frame(frame, space);
    }

    fn clear(&self, page: usize) {
        clear(page * PAGE);
    }

    fn place<'a, T: 'a>(&self, page: usize, value: T) -> &'a T {
        place_at(page * PAGE, value)
    }

    fn make_root(&self, page: usize) -> usize {
        paging::make_root(page * PAGE)
    }

    fn leave(&self, space: &Space) {
        // The kernel would lose its own pages once those of the tables are used again.
        if cores::uses_space(space.satp) {
            cores::leave_space();
        }
        paging::forget_space(space);
    }

    fn enable(&self, source: usize) {
        plic::enable(source);
    }

    fn complete(&self, source: usize) {
        plic::complete(source);
    }

    fn disable(&self, source: usize) {
        plic::disable(source);
    }
}

unsafe extern "C" {
    /// In trap.S.
    fn enter_user(context: *const Context) -> !;
}

/// The serial line's registers, and its source at the PLIC.
const UART: Frame = Frame::new(0x1000_0000, 1);
const UART_IRQ: usize = 10;

/// The Ethernet controller: registers in the first page, and its packet memory in the last eight.
const ETHERNET: Frame = Frame::new(0x1009_0000, 16);
const ETHERNET_IRQ: usize = 7;

/// What the Ethernet driver and the network server share.
const FRAMES_PAGES: usize = 16;

/// The samples of the ring oscillators. This has no interrupt.
const ENTROPY: Frame = Frame::new(0x100a_0000, 1);

/// The SD card's controller. Its driver has no use for the interrupt.
const CARD: Frame = Frame::new(0x1005_0000, 1);

/// 32 bytes that differ from board to board, which nobody else is to know.
pub const SECRET: Frame = Frame::new(machine::SECRET, 1);

/// Where the first program has what each program is: its table, address space and thread.
const SLOTS: [[usize; 3]; 10] = [
    [slot::CAP_TABLE, slot::ADDRESS_SPACE, slot::THREAD],
    [
        slot::SECOND_CAP_TABLE,
        slot::SECOND_ADDRESS_SPACE,
        slot::SECOND_THREAD,
    ],
    [
        slot::THIRD_CAP_TABLE,
        slot::THIRD_ADDRESS_SPACE,
        slot::THIRD_THREAD,
    ],
    [
        slot::FOURTH_CAP_TABLE,
        slot::FOURTH_ADDRESS_SPACE,
        slot::FOURTH_THREAD,
    ],
    [
        slot::FIFTH_CAP_TABLE,
        slot::FIFTH_ADDRESS_SPACE,
        slot::FIFTH_THREAD,
    ],
    [
        slot::SIXTH_CAP_TABLE,
        slot::SIXTH_ADDRESS_SPACE,
        slot::SIXTH_THREAD,
    ],
    [
        slot::SEVENTH_CAP_TABLE,
        slot::SEVENTH_ADDRESS_SPACE,
        slot::SEVENTH_THREAD,
    ],
    [
        slot::EIGHTH_CAP_TABLE,
        slot::EIGHTH_ADDRESS_SPACE,
        slot::EIGHTH_THREAD,
    ],
    [
        slot::NINTH_CAP_TABLE,
        slot::NINTH_ADDRESS_SPACE,
        slot::NINTH_THREAD,
    ],
    [
        slot::TENTH_CAP_TABLE,
        slot::TENTH_ADDRESS_SPACE,
        slot::TENTH_THREAD,
    ],
];
const _: () = assert!(OTHERS.len() < SLOTS.len());

/// For the other cores, once the first program is to run.
pub fn join() -> ! {
    cores::lock();
    SCHEDULER.0.clock(timer::now());
    // SAFETY: as in `run`.
    unsafe { enter_user(next()) }
}

/// Loads all programs, and runs the first, on this core, which has the lock. What comes after it,
/// `user_trap` decides.
pub fn run() -> ! {
    let scheduler = &SCHEDULER.0;
    scheduler.clock(timer::now());
    let first = load_program(1, INIT_NAME, &INIT);

    let create = |number, object, rights| {
        let slot = first.table.slot(number).unwrap();
        slot.create(Capability { object, rights }).unwrap();
        slot
    };
    let read_write = right::READ | right::WRITE;
    let create_program = |program: &Program, slots: [usize; 3]| {
        [
            create(slots[0], Object::CapTable(program.table), read_write),
            create(slots[1], Object::AddressSpace(program.space), right::MAP),
            create(slots[2], Object::Thread(program.thread), right::CONTROL),
        ]
    };
    create_program(&first, SLOTS[0]);
    for (i, &(name, file)) in OTHERS.iter().enumerate() {
        if file.is_empty() {
            continue;
        }
        let program = load_program(i + 2, name, file);
        // Its own are copies, so that the first program can take them back.
        for (slot, to) in create_program(&program, SLOTS[i + 1]).iter().zip(SLOTS[0]) {
            slot.copy_to(program.table.slot(to).unwrap(), !0).unwrap();
        }
    }
    for number in [
        slot::ENDPOINT,
        slot::ENDPOINT_2,
        slot::ENDPOINT_3,
        slot::ETHERNET_ENDPOINT,
        slot::NETWORK_ENDPOINT,
        slot::SSH_ENDPOINT,
        slot::ENTROPY_ENDPOINT,
    ] {
        let endpoint = Object::Endpoint(place(Endpoint::new()), 0);
        create(number, endpoint, right::SEND | right::RECEIVE);
    }
    let create_notification = |at| {
        let notification = place(Notification::new());
        scheduler.add_notification(notification);
        let notification = Object::Notification(notification);
        create(at, notification, right::SIGNAL | right::WAIT);
    };
    let create_device = |[at, irq_at, notification_at]: [usize; 3], frame, source| {
        create(at, Object::Frame(frame), read_write);
        let irq = place(Irq::new(source));
        scheduler.add_irq(irq);
        create(irq_at, Object::Irq(irq), right::CONTROL);
        create_notification(notification_at);
    };
    let slots = [slot::UART, slot::UART_IRQ, slot::NOTIFICATION];
    create_device(slots, UART, UART_IRQ);
    let slots = [
        slot::ETHERNET,
        slot::ETHERNET_IRQ,
        slot::ETHERNET_NOTIFICATION,
    ];
    create_device(slots, ETHERNET, ETHERNET_IRQ);
    let frames = Frame::new(allocate_pages(FRAMES_PAGES), FRAMES_PAGES);
    create(slot::FRAMES, Object::Frame(frames), read_write);
    create_notification(slot::NETWORK_NOTIFICATION);
    create_notification(slot::FIFTH_NOTIFICATION);
    create_notification(slot::SIXTH_NOTIFICATION);
    create(slot::ENTROPY, Object::Frame(ENTROPY), read_write);
    create_notification(slot::ENTROPY_NOTIFICATION);
    create(slot::CARD, Object::Frame(CARD), read_write);
    create_notification(slot::SSH_NOTIFICATION);
    if machine::has_secret() {
        create(slot::SECRET, Object::Frame(SECRET), right::READ);
    }
    let hardware_page = allocate();

    let (page, pages) = take_rest();
    let rest = Object::Untyped(Untyped::new(page, pages));
    create(slot::UNTYPED, rest, right::RETYPE);

    let mut flags = 0;
    if tagging::is_available() {
        flags |= hardware::MEMORY_TAGGING;
    }
    if machine::has_secret() {
        flags |= hardware::BOARD_SECRET;
    }
    place_at(
        hardware_page,
        abi::Hardware {
            misa: machine::misa(),
            mvendorid: machine::mvendorid(),
            marchid: machine::marchid(),
            mimpid: machine::mimpid(),
            cores: cores_online(),
            satp_mode: csr::read!("satp") >> 60,
            flags,
            time_hz: abi::TIME_HZ,
            ram_base: RAM,
            ram_size: RAM_SIZE,
            page_size: PAGE,
            free_pages: pages,
        },
    );
    create(
        slot::HARDWARE,
        Object::Frame(Frame::new(hardware_page, 1)),
        right::READ,
    );

    scheduler.start(first.thread).unwrap();
    // SAFETY: the kernel starts from the top of this core's stack at each trap: nothing goes
    // back to what is on it now. FENCE.I is for the code that was just written.
    unsafe {
        core::arch::asm!("fence.i");
        enter_user(next())
    }
}

/// Puts a value into a page of its own, for good.
fn place<T>(value: T) -> &'static T {
    place_at(allocate(), value)
}

fn place_at<'a, T>(page: usize, value: T) -> &'a T {
    const { assert!(size_of::<T>() <= PAGE && align_of::<T>() <= PAGE) };
    let page = pointer::<T>(page);
    // SAFETY: a page has room for it, is aligned, and nothing else has it. `capability` uses it for
    // something else only once nothing refers to the value.
    unsafe {
        page.write(value);
        &*page
    }
}

/// A program that the kernel has loaded.
struct Program {
    table: &'static Table<'static>,
    space: &'static Space<'static>,
    thread: &'static Thread<'static>,
}

/// Of a thread that starts here.
pub fn new_context(pc: usize) -> Context {
    Context {
        registers: [const { Cell::new(0) }; 32],
        pc: Cell::new(pc),
        // SRET goes to user mode, as SPP is 0, and turns interrupts on there, as SPIE is 1. With
        // FS at 0 floating-point instructions trap, as their registers are not saved.
        status: Cell::new(1 << 5),
        // `next` writes these.
        kernel_sp: Cell::new(0),
        kernel_tp: Cell::new(0),
    }
}

/// With an empty table of capabilities. The number is also that of its address space.
fn load_program(number: usize, name: &str, file: &[u8]) -> Program {
    let space = place(paging::new_space(number));
    space.set_name(name.as_bytes()).unwrap();
    SCHEDULER.0.add_space(space);
    let pc = load(space, file);
    for page in STACK.step_by(PAGE) {
        paging::map_user_page(space, page, allocate(), Permissions::USER_DATA);
    }
    let context = new_context(pc);
    context.registers[2].set(STACK.end);
    let table = place(Table::EMPTY);
    let thread = place(Thread::new(number, space, table, context));
    SCHEDULER.0.add_thread(thread);
    Program {
        table,
        space,
        thread,
    }
}

/// Loads an ELF file, and returns where it starts. As it is the kernel's own, the kernel stops
/// if something is wrong with it.
fn load(space: &Space, file: &[u8]) -> usize {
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
        let flags = number(header + 4, 4);
        let tagged = flags & TAGGED_SEGMENT != 0;
        let permissions = match flags & 0b111 {
            0b101 => Permissions::USER_CODE,
            0b100 => Permissions::USER_CONSTANTS,
            0b110 if tagged => Permissions::user_tagged(),
            0b110 => Permissions::USER_DATA,
            flags => panic!("a segment with flags {flags:#b}"),
        };
        let data = &file[offset..offset + file_size];
        assert!(address % PAGE == 0 && file_size <= memory_size);
        assert!(!tagged || flags & 0b111 == 0b110, "tags are for data");
        assert!(memory_size <= PROGRAMS.end - PROGRAMS.start);
        for at in (0..memory_size).step_by(PAGE) {
            let page = allocate();
            let part = &data[at.min(file_size)..(at + PAGE).min(file_size)];
            // SAFETY: the page is new, and the rest of it stays zero.
            unsafe { pointer::<u8>(page).copy_from_nonoverlapping(part.as_ptr(), part.len()) };
            paging::map_user_page(space, address + at, page, permissions);
        }
    }
    number(24, 8)
}

/// What the kernel calls this program: its address space's name, or the thread's number if it has
/// none.
pub fn program_name(thread: &Thread) -> impl core::fmt::Display {
    let name = thread.space.get().and_then(Space::name);
    let id = thread.id;
    core::fmt::from_fn(move |to| match &name {
        Some(name) => to.write_str(name.as_str()),
        None => write!(to, "{id}"),
    })
}

/// Called by trap.S when user mode has trapped, on an empty kernel stack. The registers are in the
/// running thread's `Context`. Returns that of the thread to run next.
#[unsafe(no_mangle)]
extern "C" fn user_trap(cause: usize, value: usize) -> *const Context {
    cores::lock();
    let scheduler = &SCHEDULER.0;
    scheduler.clock(timer::now());
    if cause & INTERRUPT != 0 {
        take_interrupts(trap::take_interrupts());
        return next();
    }
    let Some(thread) = scheduler.running() else {
        // Another core has ended it while this one waited for the lock.
        return next();
    };
    if cause == ECALL {
        syscall::call(scheduler, thread);
    } else {
        report!(
            "program {} was stopped: {}, cause {cause}, at {:#x}, value {value:#x}",
            program_name(thread),
            describe(cause),
            thread.context.pc.get()
        );
        scheduler.exit();
    }
    next()
}

fn take_interrupts(pending: trap::Pending) {
    let scheduler = &SCHEDULER.0;
    if pending.external {
        while let Some(source) = plic::claim() {
            scheduler.interrupt(source);
        }
    }
    if pending.timer {
        // `next` sets the timer again.
        scheduler.expire(timer::now());
    }
}

/// Sets this core up for the thread that is to run, and waits until there is one. Without the lock
/// afterwards.
fn next() -> *const Context {
    let scheduler = &SCHEDULER.0;
    let thread = loop {
        scheduler.schedule();
        // Not in the time of a driver, which has little, and does not wait for this.
        if scheduler.is_dying() && !scheduler.running().is_some_and(Thread::is_urgent) {
            // The interrupt that may stop this comes as soon as a program runs, or below.
            scheduler.clean_up(trap::is_waited_for);
            scheduler.schedule();
        }
        if let Some(thread) = scheduler.running() {
            break thread;
        }
        // Others do not have to stop a core that sleeps.
        cores::leave_space();
        timer::set(scheduler.deadline());
        let is_done = !scheduler.is_dying();
        if is_done {
            scheduler.sleep();
            if scheduler.others_sleep() && !scheduler.can_be_woken() {
                // Another core may still have a timer, which nothing needs now.
                if !NOTHING_CAN_GO_ON.0.replace(true) {
                    println!("no program can go on");
                }
                cores::unlock();
                trap::idle()
            }
        }
        cores::unlock();
        if is_done {
            // An interrupt that has come since ends it at once.
            trap::sleep();
        }
        cores::lock();
        scheduler.clock(timer::now());
        take_interrupts(trap::take_interrupts());
    };
    cores::use_space(thread.satp);
    timer::set(scheduler.deadline());
    let core = this_core();
    thread.context.kernel_sp.set(core.stack_top);
    thread.context.kernel_tp.set(physical(core));
    let other = scheduler.core_to_wake();
    cores::unlock();
    if let Some(other) = other {
        machine::interrupt(other);
    }
    &thread.context
}
