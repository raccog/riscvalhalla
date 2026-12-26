//! Two cores run programs at once: how much more they do, and that what one core takes away is gone
//! for a program that runs on the other. It needs two, as threads here wait for each other in loops.

use core::fmt::Write;
use core::hint::{black_box, spin_loop};
use core::ptr::read_volatile;
use core::sync::atomic::{
    AtomicU64, AtomicUsize,
    Ordering::{Acquire, Relaxed, Release},
};

use abi::{DEVICES, TIME_HZ, TIMER, kind, operation, right, slot};
use program::{
    Server, bind_thread, call, copy, copy_into, delete, exit, map, map_into, retype, retype_thread,
    revoke, set_timer, signal, start_at, table, time, unmap, wait,
};

use crate::build::{load, parts, words};
use crate::settle;

/// Slots of the first program. What is made of `MEMORY` is there for one test at a time.
const IMAGE: [usize; 2] = [16, 17];
const MEMORY: usize = 18;
/// Nobody receives from this, and it is not `Gone`, as this program could.
const NOBODY: usize = 19;
const DONE: usize = 20;
/// The page that others see too.
const SHARED: usize = 21;
const WINDOW: usize = 22;
const ALL: usize = 23;
const PAGE_HERE: usize = 24;
/// From here on are, for each of three threads or programs, what they are made of.
const PARTS: usize = 32;
#[derive(Clone, Copy)]
enum Part {
    Memory,
    Table,
    Thread,
    Space,
    Filler,
    Data,
    Stack,
    Code,
    Constants,
    Shared,
}
const fn slot_of(i: usize, part: Part) -> usize {
    PARTS + 10 * i + part as usize
}
/// In the table of a new program: the memory that another is made of.
const OTHERS_MEMORY: usize = 10;

const PAGE: usize = 4096;
const HERE: usize = DEVICES.start;
/// Where all have the page that they share, and where a new program has its data and its stack.
const SHARED_HERE: usize = HERE + (1 << 20);
const DATA_THERE: usize = 0x20_0010_0000;
const STACK_THERE: usize = DATA_THERE + 2 * PAGE;
const ENOUGH: usize = 24;
const READ_WRITE: u8 = right::READ | right::WRITE;
const READ_EXECUTE: u8 = right::READ | right::EXECUTE;

/// How long a program's turn is.
const TURN: usize = TIME_HZ / 100;

#[repr(align(16))]
struct Stack([AtomicU64; 128]);
static STACKS: [Stack; 3] = [const { Stack([const { AtomicU64::new(0) }; 128]) }; 3];

/// What the threads of this program tell each other, each on a cache line of its own.
#[repr(align(64))]
struct Line(AtomicUsize);
static COUNTS: [Line; 3] = [const { Line(AtomicUsize::new(0)) }; 3];
static GO: Line = Line(AtomicUsize::new(0));

/// Waits for what another core is to do.
fn until(what: &str, so: impl Fn() -> bool) {
    let end = time() + 10 * TURN;
    while !so() {
        assert!(time() < end, "{what}");
        spin_loop();
    }
}

/// Starts a thread of this program, with a table of its own, in which it has what it needs to say
/// that it is done.
fn start_thread(i: usize, entry: extern "C" fn(usize) -> !) {
    COUNTS[i].0.store(0, Relaxed);
    assert_eq!(
        retype(MEMORY, kind::CAP_TABLE, slot_of(i, Part::Table), 1),
        Ok(())
    );
    let made = retype_thread(
        MEMORY,
        slot_of(i, Part::Thread),
        slot_of(i, Part::Table),
        slot::ADDRESS_SPACE,
    );
    assert_eq!(made, Ok(()));
    for (of, rights) in [(DONE, right::SIGNAL), (NOBODY, right::SEND)] {
        assert_eq!(copy_into(slot_of(i, Part::Table), of, of, rights), Ok(0));
    }
    let stack = STACKS[i].0.as_ptr_range().end as usize;
    let entry = entry as *const () as usize;
    assert_eq!(start_at(slot_of(i, Part::Thread), entry, stack, i), Ok(()));
}

/// In a thread, which does not run any more then.
fn is_done(i: usize) -> ! {
    let _ = signal(DONE, 1 << i);
    let _ = call(NOBODY, [0; 5]);
    unreachable!()
}

fn make_memory() {
    assert_eq!(retype(slot::UNTYPED, kind::UNTYPED, MEMORY, ENOUGH), Ok(()));
}

fn take_memory_back() {
    assert_eq!(revoke(MEMORY), Ok(0));
}

extern "C" fn compute(i: usize) -> ! {
    let mut x = i;
    for _ in 0..10 * TURN / 3 {
        x = black_box(x.wrapping_mul(5) ^ 1);
    }
    COUNTS[i].0.store(x | 1, Relaxed);
    is_done(i)
}

/// How long some threads take that only compute, while this one waits.
fn time_of(threads: usize) -> usize {
    let start = time();
    for i in 0..threads {
        start_thread(i, compute);
    }
    let mut left = (1 << threads) - 1;
    while left != 0 {
        left &= !wait(DONE).unwrap();
    }
    let time = time() - start;
    take_memory_back();
    time
}

extern "C" fn count(i: usize) -> ! {
    loop {
        COUNTS[i].0.store(COUNTS[i].0.load(Relaxed) + 1, Relaxed);
    }
}

/// Fills this memory, which was a program's until now, and sees that it stays so: neither a
/// program nor the kernel, which saves registers there when it interrupts one, writes there any more.
fn stays_ours(wait: usize, which: usize, value: usize) {
    assert_eq!(retype(MEMORY, kind::FRAME, ALL, ENOUGH), Ok(()));
    assert_eq!(map(ALL, HERE, READ_WRITE), Ok(()));
    // SAFETY: nothing else has them.
    let all = unsafe { &mut *words(HERE, ENOUGH) };
    // One word of each cache line is enough to see what has more than a few.
    let are = |all: &mut [usize], expected| {
        let mut lines = black_box(all).iter().skip(which).step_by(8);
        lines.all(|&word| word == expected)
    };
    assert!(are(all, 0), "what was there before");
    for word in all.iter_mut().skip(which).step_by(8) {
        *word = value;
    }
    let end = time() + wait;
    while time() < end {}
    assert!(are(all, value), "somebody writes there");
    take_memory_back();
}

/// Ends a thread that runs on the other core, and not its address space, which is this one's.
fn stops_a_thread(number: usize) {
    start_thread(0, count);
    let count = || COUNTS[0].0.load(Relaxed);
    until("the thread does not run", || count() > 10);
    let before = count();
    match number % 2 {
        0 => assert_eq!(delete(slot_of(0, Part::Table)), Ok(0)),
        _ => take_memory_back(),
    }
    let last = count();
    // At the start of that. The rest of it takes longer than a turn, which would end the thread too.
    assert!(last - before < 500, "it still ran: {before}, {last}");
    take_memory_back();
    // Its turn would end meanwhile, and its registers be saved.
    stays_ours(3 * TURN / 2, number % 8, !number);
    assert_eq!(count(), last, "it still runs");
}

/// Three on two cores get about as much each.
fn shares_the_cores() {
    for i in 0..3 {
        start_thread(i, count);
    }
    assert_eq!(set_timer(DONE, time() + 24 * TURN), Ok(()));
    assert_eq!(wait(DONE), Ok(TIMER));
    let counts = [0, 1, 2].map(|i: usize| COUNTS[i].0.load(Relaxed));
    take_memory_back();
    let [least, most] = [counts.iter().min(), counts.iter().max()].map(|of| *of.unwrap());
    assert!(5 * least >= 4 * most, "{counts:?}");
}

extern "C" fn read_on(i: usize) -> ! {
    loop {
        // SAFETY: the page is there at first. Then that ends the thread.
        unsafe { read_volatile(HERE as *const usize) };
        COUNTS[i].0.store(COUNTS[i].0.load(Relaxed) + 1, Relaxed);
    }
}

/// A page goes while the other core reads it, and that ends the reader at once.
fn unmaps_for_all() {
    assert_eq!(retype(MEMORY, kind::FRAME, PAGE_HERE, 1), Ok(()));
    assert_eq!(map(PAGE_HERE, HERE, READ_WRITE), Ok(()));
    let count = || COUNTS[0].0.load(Relaxed);
    start_thread(0, read_on);
    until("it does not read", || count() > 10);
    assert_eq!(unmap(PAGE_HERE), Ok(()));
    // It may have read the page before that, and not have said so yet.
    let last = count();
    settle();
    assert!(count() <= last + 1, "it still reads");
    take_memory_back();
}

extern "C" fn crash(_: usize) -> ! {
    while GO.0.load(Acquire) == 0 {
        spin_loop();
    }
    // SAFETY: none, as nothing is there. That ends the thread.
    unsafe { read_volatile(8 as *const usize) };
    unreachable!()
}

/// What the kernel says about a thread comes in one piece, also while the console server prints. The
/// test looks at that.
fn reports_in_one_piece() {
    for i in 0..10 {
        GO.0.store(0, Relaxed);
        start_thread(0, crash);
        settle();
        GO.0.store(1, Release);
        let _ = writeln!(
            Server,
            "{i}: this line is long enough to be printed for a while"
        );
        settle();
        take_memory_back();
    }
}

extern "C" fn run_code(i: usize) -> ! {
    let mut last = 0;
    loop {
        let number = GO.0.load(Acquire);
        if number != last {
            last = number;
            // SAFETY: the other thread has just put it there.
            let code: extern "C" fn() -> usize = unsafe { core::mem::transmute(HERE) };
            COUNTS[i].0.store(code(), Release);
        }
        spin_loop();
    }
}

/// Code that this core changes runs on the other as it now is.
fn changes_code_for_all() {
    const RET: u32 = 0x8067;
    assert_eq!(retype(MEMORY, kind::FRAME, PAGE_HERE, 1), Ok(()));
    GO.0.store(0, Relaxed);
    start_thread(0, run_code);
    for number in 1..20 {
        assert_eq!(map(PAGE_HERE, HERE, READ_WRITE), Ok(()));
        let li_a0 = 0x513 | (number as u32) << 20;
        // SAFETY: nobody runs it now.
        unsafe { (HERE as *mut [u32; 2]).write_volatile([li_a0, RET]) };
        assert_eq!(unmap(PAGE_HERE), Ok(()));
        assert_eq!(map(PAGE_HERE, HERE, READ_EXECUTE), Ok(()));
        GO.0.store(number, Release);
        until("it runs old code", || COUNTS[0].0.load(Acquire) == number);
        assert_eq!(unmap(PAGE_HERE), Ok(()));
    }
    take_memory_back();
}

fn shared() -> &'static [AtomicUsize; 512] {
    // SAFETY: all that run this have the page there, and it stays.
    unsafe { &*(SHARED_HERE as *const [AtomicUsize; 512]) }
}

/// Makes a program of this memory that starts at `entry`, with its address space always at the same
/// place, and thus with the same ASID, but the rest `shift` pages further.
fn build(memory: usize, i: usize, shift: usize, entry: extern "C" fn(usize) -> !, value: usize) {
    let at = |part| slot_of(i, part);
    let make = |kind, part, pages| assert_eq!(retype(memory, kind, at(part), pages), Ok(()));
    make(kind::ADDRESS_SPACE, Part::Space, 8);
    if shift > 0 {
        make(kind::FRAME, Part::Filler, shift);
    }
    make(kind::CAP_TABLE, Part::Table, 1);
    let thread = at(Part::Thread);
    let made = retype_thread(memory, thread, at(Part::Table), at(Part::Space));
    assert_eq!(made, Ok(()));
    make(kind::FRAME, Part::Data, 1);
    make(kind::FRAME, Part::Stack, 1);
    let into = |part, address, rights| {
        assert_eq!(map_into(at(Part::Space), at(part), address, rights), Ok(()));
    };
    let [code, constants, _] = parts();
    for (part, of, address, rights) in [
        (Part::Code, IMAGE[0], code.0, READ_EXECUTE),
        (Part::Constants, IMAGE[1], constants.0, right::READ),
        (Part::Shared, SHARED, SHARED_HERE, READ_WRITE),
    ] {
        assert_eq!(copy(at(part), of, rights), Ok(0));
        into(part, address, rights);
    }
    into(Part::Data, DATA_THERE, READ_WRITE);
    into(Part::Stack, STACK_THERE, READ_WRITE);
    let entry = entry as *const () as usize;
    assert_eq!(start_at(thread, entry, STACK_THERE + PAGE, value), Ok(()));
}

/// What is left of a program once its memory has been taken back.
fn delete_copies(i: usize) {
    for part in [Part::Code, Part::Constants, Part::Shared] {
        assert_eq!(delete(slot_of(i, part)), Ok(0));
    }
}

/// Writes to its own page for ever, and says so in the shared one.
extern "C" fn write_on(number: usize) -> ! {
    let mut first = true;
    loop {
        for i in 0..PAGE / 8 {
            // SAFETY: that is its page.
            unsafe { (DATA_THERE as *mut usize).add(i).write_volatile(number) };
        }
        if first {
            shared()[0].store(number, Release);
            first = false;
        }
    }
}

/// Ends a program that runs on the other core, in several ways, and uses its memory for something else
/// at once. Nothing may write there any more, neither the program nor the kernel, which saves its
/// registers when it is interrupted.
fn stops_a_program(number: usize) {
    shared()[0].store(0, Relaxed);
    build(MEMORY, 0, number % 5, write_on, number);
    let there = || shared()[0].load(Acquire) == number;
    until("the program does not run", there);
    // It wrote to the page that it has now, not to one that an earlier program had there.
    assert_eq!(copy(WINDOW, slot_of(0, Part::Data), right::READ), Ok(0));
    assert_eq!(map(WINDOW, HERE, right::READ), Ok(()));
    // SAFETY: that is where it is, and the other only writes this number.
    assert_eq!(
        unsafe { read_volatile((HERE + PAGE - 8) as *const usize) },
        number
    );
    assert_eq!(delete(WINDOW), Ok(0));

    // At another place in what it does each time.
    for _ in 0..number * 37 % 500 {
        spin_loop();
    }
    // Without its table it is stopped before the rest goes. Without its address space too.
    match number % 3 {
        0 => assert_eq!(delete(slot_of(0, Part::Table)), Ok(0)),
        1 => assert_eq!(delete(slot_of(0, Part::Space)), Ok(0)),
        _ => {}
    }
    take_memory_back();
    delete_copies(0);
    stays_ours(TURN / 100, number % 8, !number);
}

/// Waits until both are there, and destroys the other.
extern "C" fn destroy_other(value: usize) -> ! {
    let (i, delay) = (value % 2, value / 2);
    let shared = shared();
    shared[1 + i].store(1, Release);
    while shared[0].load(Acquire) == 0 || shared[2 - i].load(Acquire) == 0 {
        spin_loop();
    }
    for _ in 0..delay {
        spin_loop();
    }
    if revoke(OTHERS_MEMORY).is_err() {
        exit(1)
    }
    shared[3 + i].store(1, Release);
    let _ = signal(DONE, 1);
    loop {
        spin_loop();
    }
}

/// Two programs destroy each other at the same time. One is first, and the other is gone then.
/// Returns which.
fn destroy_each_other(round: usize) -> usize {
    shared().iter().for_each(|word| word.store(0, Relaxed));
    for i in 0..2 {
        let memory = slot_of(i, Part::Memory);
        assert_eq!(retype(ALL, kind::UNTYPED, memory, ENOUGH), Ok(()));
        // One begins later, by more in each round.
        let delay = if i == round % 2 { 50 * round } else { 0 };
        build(memory, i, 0, destroy_other, 2 * delay + i);
    }
    for i in 0..2 {
        let own = slot_of(i, Part::Table);
        let rights = right::READ | right::WRITE;
        assert_eq!(copy_into(own, slot::CAP_TABLE, own, rights), Ok(0));
        assert_eq!(copy_into(own, DONE, DONE, right::SIGNAL), Ok(0));
        let x = [OTHERS_MEMORY, slot_of(1 - i, Part::Memory), 0, 0];
        let given = table(operation::CAP_TABLE_MOVE, slot_of(i, Part::Table), x);
        assert_eq!(given, Ok(0));
    }
    shared()[0].store(1, Release);
    // Asleep, so that each has a core.
    assert_eq!(set_timer(DONE, time() + 50 * TURN), Ok(()));
    let signals = wait(DONE).unwrap();
    // The other could be done too soon after that, if both go on.
    assert_eq!(set_timer(DONE, time() + TURN / 2), Ok(()));
    let _ = wait(DONE);
    assert_eq!(set_timer(DONE, usize::MAX), Ok(()));
    assert!(signals != TIMER, "neither destroys the other");
    let ended = [3, 4].map(|i| shared()[i].load(Acquire));
    assert!(ended != [1, 1], "both go on");
    assert_eq!(revoke(ALL), Ok(0));
    (0..2).for_each(delete_copies);
    ended[1]
}

pub fn first() -> ! {
    // The programs that the kernel has made and nobody starts, as the slots are needed.
    for slot in PARTS..64 {
        let _ = delete(slot);
    }
    make_memory();
    assert_eq!(retype(slot::UNTYPED, kind::ENDPOINT, NOBODY, 1), Ok(()));
    assert_eq!(retype(slot::UNTYPED, kind::NOTIFICATION, DONE, 1), Ok(()));
    assert_eq!(bind_thread(DONE), Ok(()));

    let [one, two] = [1, 2].map(time_of);
    // The test looks at this only on the RTL, where the cores do not take turns.
    let _ = writeln!(Server, "one takes {one}, and two take {two}");
    shares_the_cores();
    let _ = writeln!(Server, "three get the same");
    settle();
    (0..4).for_each(stops_a_thread);
    changes_code_for_all();
    unmaps_for_all();
    let _ = writeln!(Server, "what is unmapped is gone on both cores");
    settle();
    reports_in_one_piece();

    let [code, constants, _] = parts();
    for (slot, (start, pages)) in IMAGE.into_iter().zip([code, constants]) {
        load(slot::UNTYPED, slot, pages, Some(start));
    }
    assert_eq!(retype(slot::UNTYPED, kind::FRAME, SHARED, 1), Ok(()));
    assert_eq!(map(SHARED, SHARED_HERE, READ_WRITE), Ok(()));
    assert_eq!(
        retype(slot::UNTYPED, kind::UNTYPED, ALL, 2 * ENOUGH),
        Ok(())
    );
    let second: usize = (0..20).map(destroy_each_other).sum();
    assert!((1..20).contains(&second), "always the same: {second}");
    assert_eq!(delete(ALL), Ok(0));
    let _ = writeln!(Server, "one of two is left");
    settle();

    for number in 1..=1000 {
        stops_a_program(number);
        if number == 20 {
            let _ = writeln!(Server, "20 programs were stopped on the other core");
        }
    }
    let _ = writeln!(Server, "all programs were stopped on the other core");
    settle();
    exit(0)
}
