//! The first program builds others of memory: they have its own image, but start elsewhere. It asks
//! them for something, has them end in many ways, and uses their memory again.

use core::fmt::Write;
use core::hint::{black_box, spin_loop};
use core::ptr::read_volatile;

use abi::{DEVICES, Error, PROGRAMS, TIME_HZ, kind, right, slot};
use program::{
    Message, Received, Server, call, copy, copy_into, delete, exit, inspect, map, map_into,
    move_slot, name_space, receive, reply, retype, retype_thread, revoke, set_timer, start,
    start_at, table, time, unmap,
};

use crate::settle;

/// What a new program is asked.
#[derive(Clone, Copy, PartialEq)]
#[repr(usize)]
enum Request {
    /// Answers with the number that it was started with, plus a2.
    Add = 1,
    Crash,
    Exit,
    /// Answers, and then never waits.
    Spin,
    /// Answers, and then calls its parent.
    CallBack,
    /// Destroys the memory that it is made of, which it has been given.
    Vanish,
}

/// Slots of the parent. The code and constants are loaded once, and all programs share them. The rest
/// but for the last two is made of `MEMORY`, for one program at a time.
const IMAGE: [usize; 2] = [29, 16];
const MEMORY: usize = 17;
const TABLE: usize = 18;
const SPACE: usize = 19;
const THREAD: usize = 20;
const TALK: usize = 21;
const PAGES: [usize; 4] = [22, 23, 24, 25];
const WINDOW: usize = 26;
const REPLY: usize = 27;
const OTHER: usize = 28;
/// Made of the memory that is left at boot.
const MINE: usize = 31;
/// Of a new program.
const GIVEN: usize = 30;

const HERE: usize = DEVICES.start;
/// The new program's stack, far from the rest. A TLB that has one place for all pages with the same
/// last bits in their numbers has one of its own for this.
const STACK: usize = 0x20_0010_0000;
const STACK_PAGES: usize = 2;
const PAGE: usize = 4096;
/// Enough for one new program, and not for two.
const ENOUGH: usize = 24;
const ROUNDS: usize = 10;

const READ_WRITE: u8 = right::READ | right::WRITE;
const READ_EXECUTE: u8 = right::READ | right::EXECUTE;

unsafe extern "C" {
    // In program.ld, each at the start of a page.
    static __rodata_start: u8;
    static __data_start: u8;
    static __data_end: u8;
}

/// The words of pages that are mapped.
pub fn words(address: usize, pages: usize) -> *mut [usize] {
    core::ptr::slice_from_raw_parts_mut(address as *mut usize, pages * PAGE / 8)
}

/// Makes pages that have the same as the parent's at `from`, or zeroes.
pub fn load(memory: usize, to: usize, pages: usize, from: Option<usize>) {
    assert_eq!(retype(memory, kind::FRAME, to, pages), Ok(()));
    assert_eq!(copy(WINDOW, to, READ_WRITE), Ok(0));
    assert_eq!(map(WINDOW, HERE, READ_WRITE), Ok(()));
    // SAFETY: they are mapped there, and nothing else uses them.
    let there = unsafe { &mut *words(HERE, pages) };
    assert!(there.iter().all(|&word| word == 0), "another's memory");
    match from {
        // SAFETY: that is the image. Nothing changes its data meanwhile.
        Some(from) => there.copy_from_slice(unsafe { &*words(from, pages) }),
        // So that it shows if the next one gets it as it is.
        None => there[0] = 1,
    }
    // Which unmaps it.
    assert_eq!(delete(WINDOW), Ok(0));
}

/// Where the parts of the image are: the code, the constants, and the data, which may be empty.
pub fn parts() -> [(usize, usize); 3] {
    let [constants, data, end] = [
        &raw const __rodata_start,
        &raw const __data_start,
        &raw const __data_end,
    ]
    .map(|symbol| symbol as usize);
    let part = |start, end| (start, (end - start) / PAGE);
    [
        part(PROGRAMS.start, constants),
        part(constants, data),
        part(data, end),
    ]
}

/// A program that starts at `child`, with this number, and an optional name.
fn build(number: usize, name: Option<&[u8]>) {
    assert_eq!(retype(MEMORY, kind::CAP_TABLE, TABLE, 1), Ok(()));
    assert_eq!(retype(MEMORY, kind::ADDRESS_SPACE, SPACE, 7), Ok(()));
    if let Some(name) = name {
        assert_eq!(name_space(SPACE, name), Ok(()));
    }
    assert_eq!(retype_thread(MEMORY, THREAD, TABLE, SPACE), Ok(()));
    assert_eq!(retype(MEMORY, kind::ENDPOINT, TALK, 1), Ok(()));
    let [code, constants, (data, pages)] = parts();
    let into = |frame, address, rights| {
        assert_eq!(map_into(SPACE, frame, address, rights), Ok(()));
    };
    for (i, (start, _), rights) in [(0, code, READ_EXECUTE), (1, constants, right::READ)] {
        assert_eq!(copy(PAGES[i], IMAGE[i], rights), Ok(0));
        into(PAGES[i], start, rights);
    }
    if pages > 0 {
        load(MEMORY, PAGES[2], pages, Some(data));
        into(PAGES[2], data, READ_WRITE);
    }
    load(MEMORY, PAGES[3], STACK_PAGES, None);
    into(PAGES[3], STACK, READ_WRITE);
    for (to, from, rights) in [
        (slot::CAP_TABLE, TABLE, READ_WRITE),
        (slot::THREAD, THREAD, right::CONTROL),
        (slot::ENDPOINT_2, TALK, right::RECEIVE),
        (slot::ENDPOINT_3, slot::ENDPOINT_3, right::SEND),
    ] {
        assert_eq!(copy_into(TABLE, to, from, rights), Ok(0));
    }
    // The parent keeps only the right to call, so that a call ends if the program does.
    assert_eq!(copy(WINDOW, TALK, right::SEND), Ok(0));
    assert_eq!(delete(TALK), Ok(0));
    assert_eq!(move_slot(TALK, WINDOW), Ok(0));
    let stack = STACK + STACK_PAGES * PAGE;
    assert_eq!(
        start_at(THREAD, child as *const () as usize, stack, number),
        Ok(())
    );
}

fn ask(request: Request, argument: usize) -> Result<usize, Error> {
    call(TALK, [request as usize, argument, 0, 0, 0]).map(|answer| answer[0])
}

/// The program is gone, and all that was made for it.
fn destroy() {
    assert_eq!(revoke(MEMORY), Ok(0));
    for copy in &PAGES[..2] {
        assert_eq!(delete(*copy), Ok(0));
    }
    for slot in [TABLE, SPACE, THREAD, TALK, PAGES[2], PAGES[3]] {
        assert_eq!(inspect(slot), Err(Error::BadSlot));
    }
}

pub fn first() -> ! {
    // It is in the way, and nothing here needs it.
    assert_eq!(delete(slot::CARD), Ok(0));
    assert_eq!(retype(slot::UNTYPED, kind::UNTYPED, MEMORY, ENOUGH), Ok(()));
    let [code, constants, _] = parts();
    for (slot, (start, pages)) in IMAGE.into_iter().zip([code, constants]) {
        load(slot::UNTYPED, slot, pages, Some(start));
    }
    // What this one has where the new ones have their stacks stays its own.
    assert_eq!(
        retype(slot::UNTYPED, kind::FRAME, MINE, STACK_PAGES),
        Ok(())
    );
    assert_eq!(map(MINE, STACK, READ_WRITE), Ok(()));
    // SAFETY: only this refers to them.
    let mine = unsafe { &mut *words(STACK, STACK_PAGES) };
    mine.fill(5);
    // Again and again of the same memory, which has room for one.
    for number in 0..ROUNDS {
        build(number, None);
        assert!(black_box(&mut *mine).iter().all(|&word| word == 5));
        assert_eq!(ask(Request::Add, 1000), Ok(1000 + number));
        assert!(black_box(&mut *mine).iter().all(|&word| word == 5));
        destroy();
    }

    // Before it has run, while it runs, and while it waits for an answer, which then nobody wants.
    build(1, None);
    destroy();
    build(2, None);
    assert_eq!(ask(Request::Spin, 0), Ok(0));
    settle();
    destroy();
    build(3, None);
    assert_eq!(ask(Request::CallBack, 0), Ok(0));
    let received = receive(slot::ENDPOINT_3, REPLY);
    assert!(matches!(received, Ok(Received::Message([3, ..], 0))));
    destroy();
    assert_eq!(reply(REPLY, [0; 5]), Err(Error::BadSlot));

    // It ends by itself. The parent finds out, and can still take the memory back.
    for (request, name) in [(Request::Crash, None), (Request::Exit, Some(&b"child"[..]))] {
        build(4, name);
        assert_eq!(ask(request, 0), Err(Error::Gone));
        destroy();
    }

    refuses();
    runs_what_was_written();
    is_interrupted();

    // It gets a page that is mapped here, and is not of its memory. That goes with it.
    build(6, None);
    let give = |slot| table(abi::operation::CAP_TABLE_MOVE, TABLE, [GIVEN, slot, 0, 0]);
    assert_eq!(give(MINE), Ok(0));
    assert_eq!(copy(WINDOW, IMAGE[1], right::READ), Ok(0));
    assert_eq!(map(WINDOW, STACK, right::READ), Err(Error::SlotInUse));
    destroy();
    assert_eq!(map(WINDOW, STACK, right::READ), Ok(()));
    assert_eq!(delete(WINDOW), Ok(0));

    // It has the memory now, and with it the parent's right to call.
    build(5, None);
    assert_eq!(give(MEMORY), Ok(0));
    assert_eq!(ask(Request::Vanish, 0), Err(Error::Gone));
    assert_eq!(inspect(TALK), Err(Error::BadSlot));
    let _ = writeln!(Server, "the programs are right");
    settle();
    exit(0)
}

/// What cannot be made or mapped changes nothing.
fn refuses() {
    let frame = |slot, pages| retype(MEMORY, kind::FRAME, slot, pages);
    assert_eq!(frame(OTHER, 0), Err(Error::BadArgument));
    assert_eq!(frame(OTHER, 513), Err(Error::BadArgument));
    assert_eq!(frame(OTHER, ENOUGH + 1), Err(Error::NoMemory));
    assert_eq!(frame(MEMORY, 1), Err(Error::SlotInUse));
    for kind in [kind::CAP_TABLE, kind::ENDPOINT, kind::NOTIFICATION] {
        assert_eq!(retype(MEMORY, kind, OTHER, 2), Err(Error::BadArgument));
    }
    assert_eq!(retype(MEMORY, kind::IRQ, OTHER, 1), Err(Error::BadArgument));
    assert_eq!(
        retype(MEMORY, kind::ADDRESS_SPACE, OTHER, 2),
        Err(Error::BadArgument)
    );
    assert_eq!(copy(OTHER, MEMORY, !0), Err(Error::BadArgument));
    // After all of this there is room for all of it. As a whole, it is only used up.
    assert_eq!(retype(MEMORY, kind::UNTYPED, OTHER, ENOUGH), Ok(()));
    assert_eq!(frame(PAGES[0], 1), Err(Error::NoMemory));
    assert_eq!(revoke(MEMORY), Ok(0));

    // One page for tables, where two are needed.
    assert_eq!(retype(MEMORY, kind::ADDRESS_SPACE, SPACE, 3), Ok(()));
    assert_eq!(name_space(slot::ADDRESS_SPACE, b"other"), Err(Error::BadArgument));
    for bad in [&b""[..], b"two words", b"a\n", &[b'a'; abi::LONGEST_NAME + 1]] {
        assert_eq!(name_space(SPACE, bad), Err(Error::BadArgument));
    }
    assert_eq!(name_space(SPACE, b"named"), Ok(()));
    assert_eq!(name_space(SPACE, b"again"), Err(Error::BadArgument));
    assert_eq!(frame(OTHER, 2), Ok(()));
    let into = |address, rights| map_into(SPACE, OTHER, address, rights);
    assert_eq!(into(HERE, right::READ), Err(Error::NoMemory));
    assert_eq!(delete(SPACE), Ok(0));
    assert_eq!(retype(MEMORY, kind::ADDRESS_SPACE, SPACE, 5), Ok(()));
    let both = right::WRITE | READ_EXECUTE;
    assert_eq!(into(HERE, both), Err(Error::BadArgument));
    for address in [
        PROGRAMS.start - PAGE,
        PROGRAMS.end - PAGE,
        HERE + 1,
        0,
        usize::MAX - PAGE + 1,
    ] {
        assert_eq!(into(address, right::READ), Err(Error::BadArgument));
    }
    // Across the end of a table, and then not where something is.
    let across = HERE + (2 << 20) - PAGE;
    assert_eq!(into(across, READ_WRITE), Ok(()));
    assert_eq!(into(HERE, READ_WRITE), Err(Error::SlotInUse));
    assert_eq!(frame(PAGES[0], 1), Ok(()));
    let over = map_into(SPACE, PAGES[0], across + PAGE, right::READ);
    assert_eq!(over, Err(Error::SlotInUse));

    // The address space goes, and what was mapped there can be mapped again.
    assert_eq!(delete(SPACE), Ok(0));
    assert_eq!(map(OTHER, HERE, READ_WRITE), Ok(()));
    // SAFETY: nothing else has it.
    unsafe { &mut *words(HERE, 2) }.fill(7);
    assert_eq!(unmap(OTHER), Ok(()));
    assert_eq!(revoke(MEMORY), Ok(0));
    // It is started once.
    assert!(start(slot::THREAD).is_err());
}

/// Code that has changed runs as it now is.
fn runs_what_was_written() {
    const RET: u32 = 0x8067;
    assert_eq!(retype(MEMORY, kind::FRAME, OTHER, 1), Ok(()));
    for number in 1..4 {
        assert_eq!(map(OTHER, HERE, READ_WRITE), Ok(()));
        let li_a0 = 0x513 | number << 20;
        // SAFETY: nothing else has the page.
        unsafe { (HERE as *mut [u32; 2]).write_volatile([li_a0, RET]) };
        assert_eq!(unmap(OTHER), Ok(()));
        assert_eq!(map(OTHER, HERE, READ_EXECUTE), Ok(()));
        // SAFETY: that is what is there.
        let code: extern "C" fn() -> u32 = unsafe { core::mem::transmute(HERE) };
        assert_eq!(code(), number);
        assert_eq!(unmap(OTHER), Ok(()));
    }
    assert_eq!(revoke(MEMORY), Ok(0));
}

/// Memory is cleared for a while, in which a timer goes off. The program does not notice.
fn is_interrupted() {
    for i in 0..10 {
        let end = time() + i * TIME_HZ / 1000;
        assert_eq!(set_timer(slot::NOTIFICATION, end), Ok(()));
        assert_eq!(retype(MEMORY, kind::FRAME, OTHER, ENOUGH), Ok(()));
        let all = right::READ | right::WRITE | right::EXECUTE;
        let has = usize::from(all) << 8 | kind::FRAME;
        assert_eq!(inspect(OTHER), Ok(has));
        assert_eq!(delete(OTHER), Ok(0));
    }
}

extern "C" fn child(number: usize) -> ! {
    loop {
        let Ok(Received::Message([request, argument, ..], _)) = receive(slot::ENDPOINT_2, REPLY)
        else {
            exit(1)
        };
        let is = |of: Request| request == of as usize;
        let answer = |with: usize| -> Message { [with, 0, 0, 0, 0] };
        if is(Request::Crash) {
            // SAFETY: nothing is there, so it traps.
            unsafe { read_volatile(HERE as *const usize) };
        }
        if is(Request::Exit) {
            exit(number)
        }
        if is(Request::Vanish) {
            let _ = revoke(GIVEN);
            unreachable!()
        }
        let with = if is(Request::Add) {
            number + argument
        } else {
            0
        };
        let _ = reply(REPLY, answer(with));
        if is(Request::Spin) {
            loop {
                spin_loop();
            }
        }
        if is(Request::CallBack) {
            let _ = call(slot::ENDPOINT_3, answer(number));
        }
    }
}
