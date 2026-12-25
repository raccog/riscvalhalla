//! Checks messages between two programs. It is both of them: the first tells the second by
//! messages what to do. How it ends differs, and is chosen by `SCENARIO` when it is built.

#![no_std]
#![no_main]

use core::fmt::Write;
use core::sync::atomic::{AtomicUsize, Ordering::Relaxed};

use abi::{Error, right, slot};
use program::{
    Console, call, copy, copy_into, delete, exit, inspect, move_slot, receive, reply,
    reply_and_receive, revoke, start, yield_turn,
};

const READ_WRITE: u8 = right::READ | right::WRITE;
const BOTH: u8 = right::SEND | right::RECEIVE;

/// What the second program is asked.
#[derive(Clone, Copy)]
#[repr(usize)]
enum Request {
    /// Answers with what it has in `OWN`, and where that is.
    Own = 1,
    /// Tries what must not work with the capability to answer. Then answers, twice.
    Misuse,
    /// Answers from another slot than the capability came into.
    Move,
    /// Does not answer, but deletes the capability to.
    Drop,
    /// Answers, and then calls by its second endpoint, where nobody receives.
    Call,
    /// Answers with how often a call and a receive of its own were ended.
    Gone,
    /// Ends as the scenario has it.
    End,
}

/// At the same address in both programs.
static OWN: AtomicUsize = AtomicUsize::new(0);

/// The first program has the second one's thread.
#[unsafe(no_mangle)]
extern "C" fn _start() -> ! {
    match inspect(slot::SECOND_THREAD) {
        Ok(_) => first(),
        Err(_) => second(),
    }
}

fn ask(request: Request) -> Result<[usize; 2], Error> {
    let answer = call(slot::ENDPOINT, [request as usize, 0, 0, 0, 0])?;
    Ok([answer[0], answer[1]])
}

/// The first program's copies of the endpoints, from which the second one's are copied.
const RECEIVE_COPY: usize = 16;
const SEND_COPY: usize = 17;

fn give_endpoint() {
    let given = copy_into(
        slot::SECOND_CAP_TABLE,
        slot::ENDPOINT,
        RECEIVE_COPY,
        right::RECEIVE,
    );
    assert_eq!(given, Ok(0));
}

fn first() -> ! {
    OWN.store(1, Relaxed);
    let table = slot::SECOND_CAP_TABLE;
    let console = copy_into(table, slot::CONSOLE, slot::CONSOLE, READ_WRITE);
    assert_eq!(console, Ok(0));
    assert_eq!(copy(RECEIVE_COPY, slot::ENDPOINT, BOTH), Ok(0));
    assert_eq!(copy(SEND_COPY, slot::ENDPOINT_2, BOTH), Ok(0));
    give_endpoint();
    let second = copy_into(table, slot::ENDPOINT_2, SEND_COPY, right::SEND);
    assert_eq!(second, Ok(0));
    assert!(start(slot::SECOND_THREAD).is_ok());

    let address = &raw const OWN as usize;
    // More than once for `counts_the_cycles_of_a_call`, which wants the caches warm.
    for _ in 0..10 {
        assert_eq!(ask(Request::Own), Ok([2, address]));
    }
    assert_eq!(OWN.load(Relaxed), 1);

    assert_eq!(ask(Request::Misuse), Ok([1, 0]));
    assert_eq!(ask(Request::Move), Ok([2, 0]));
    assert_eq!(ask(Request::Drop), Err(Error::Gone));

    // It calls once this one lets it.
    assert_eq!(ask(Request::Call), Ok([0, 0]));
    yield_turn();
    assert_eq!(revoke(SEND_COPY), Ok(0));
    assert_eq!(ask(Request::Gone), Ok([1, 0]));

    // It receives now, and does so again once it can.
    yield_turn();
    assert_eq!(revoke(RECEIVE_COPY), Ok(0));
    give_endpoint();
    assert_eq!(ask(Request::Gone), Ok([1, 1]));

    end()
}

fn end() -> ! {
    let _ = writeln!(Console, "the messages are right");
    if env!("SCENARIO") == "loop" {
        assert_eq!(ask(Request::End), Ok([0, 0]));
        // Each of these returns once the other's turn has been ended for it.
        (0..3).for_each(|_| yield_turn());
        let _ = writeln!(Console, "the first program still gets its turns");
        exit(0)
    }
    assert_eq!(ask(Request::End), Err(Error::Gone));
    let _ = writeln!(Console, "its answer is gone");
    let _ = receive(slot::ENDPOINT, 20);
    unreachable!()
}

const REPLY: usize = 20;

fn second() -> ! {
    OWN.store(2, Relaxed);
    let mut gone = [0; 2];
    let mut request = receive(slot::ENDPOINT, REPLY);
    loop {
        let Ok((message, _)) = request else {
            assert_eq!(request, Err(Error::Gone));
            gone[1] += 1;
            request = receive(slot::ENDPOINT, REPLY);
            continue;
        };
        let asked = |request: Request| message[0] == request as usize;
        let answer = if asked(Request::Own) {
            [OWN.load(Relaxed), &raw const OWN as usize]
        } else if asked(Request::Gone) {
            gone
        } else {
            if asked(Request::Misuse) {
                misuse();
            } else if asked(Request::Move) {
                assert_eq!(move_slot(REPLY + 1, REPLY), Ok(0));
                assert_eq!(reply(REPLY, [0; 5]), Err(Error::BadSlot));
                assert_eq!(reply(REPLY + 1, [2, 0, 0, 0, 0]), Ok(()));
            } else if asked(Request::Drop) {
                assert_eq!(delete(REPLY), Ok(0));
            } else if asked(Request::Call) {
                assert_eq!(reply(REPLY, [0; 5]), Ok(()));
                assert_eq!(call(slot::ENDPOINT_2, [0; 5]), Err(Error::Gone));
                gone[0] += 1;
            } else {
                end_second();
            }
            request = receive(slot::ENDPOINT, REPLY);
            continue;
        };
        let answer = [answer[0], answer[1], 0, 0, 0];
        request = reply_and_receive(REPLY, answer, slot::ENDPOINT);
    }
}

fn misuse() {
    assert_eq!(copy(REPLY + 1, REPLY, BOTH), Err(Error::BadArgument));
    // The endpoints have one right each here.
    let in_use = receive(slot::ENDPOINT, REPLY);
    assert_eq!(in_use, Err(Error::SlotInUse));
    assert_eq!(call(slot::ENDPOINT, [0; 5]), Err(Error::NoRight));
    let received = receive(slot::ENDPOINT_2, REPLY + 1);
    assert_eq!(received, Err(Error::NoRight));
    let received = reply_and_receive(REPLY, [0; 5], slot::ENDPOINT_2);
    assert_eq!(received, Err(Error::NoRight));
    // Which has not answered.
    assert_eq!(reply(REPLY, [1, 0, 0, 0, 0]), Ok(()));
    assert_eq!(reply(REPLY, [3, 0, 0, 0, 0]), Err(Error::BadSlot));
}

fn end_second() {
    match env!("SCENARIO") {
        "exit" => exit(7),
        "fault" => {
            // SAFETY: none, as there is nothing. That is the point of it.
            unsafe { core::arch::asm!("ld zero, 0(zero)") }
        }
        "loop" => {
            assert_eq!(reply(REPLY, [0; 5]), Ok(()));
            #[allow(clippy::empty_loop, reason = "it is not to do anything")]
            loop {}
        }
        _ => unreachable!(),
    }
}
