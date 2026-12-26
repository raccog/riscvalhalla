//! Capabilities that go with messages. The first program is the client, and has the second share
//! what it has, only by way of messages. Then it takes that back.

use core::fmt::Write;
use core::ptr::{read_volatile, write_volatile};

use abi::{DEVICES, Error, kind, right, slot, slots};
use program::{
    Message, Received, Server, bind_thread, call, call_with, copy, copy_into, delete, inspect, map,
    receive, receive_with, reply, reply_and_receive_with, reply_with, revoke, signal, start, wait,
};

use crate::settle;

/// What the second program is asked. It answers with an `Error`, or 0, unless this says more.
#[derive(Clone, Copy)]
#[repr(usize)]
enum Request {
    /// Answers with what `inspect` says of what came last, or 0 if there is nothing.
    Inspect = 1,
    /// Gives the signals in a2.
    Signal,
    /// Maps the pages, and writes a2 there.
    Map,
    /// Answers with what is in the pages, and gives them, to be read only.
    Give,
    /// Reads from the pages.
    Read,
    /// Answers, and then calls by the endpoint that came.
    CallBack,
    /// Tries to give what cannot be given.
    GiveReply,
    GiveNothing,
    /// Deletes what came, and accepts nothing with the next message.
    AcceptNothing,
}

const READ_WRITE: u8 = right::READ | right::WRITE;
const SIGNALS: usize = slot::ENTROPY_NOTIFICATION;
const HERE: usize = DEVICES.start;
/// Of the first program.
const COPY: usize = 20;
const BACK: usize = 21;
const REPLY: usize = 22;
/// Of the second.
const CAME: usize = 21;
const READ_ONLY: usize = 23;

fn word(address: usize) -> *mut usize {
    address as *mut usize
}

fn ask(request: Request, argument: usize, slots: usize) -> Result<usize, Error> {
    let message = [request as usize, argument, 0, 0, 0];
    call_with(slot::ENDPOINT_2, message, slots).map(|answer| answer[0])
}

fn has(kind: usize, rights: u8) -> usize {
    usize::from(rights) << 8 | kind
}

pub fn first() -> ! {
    let table = slot::THIRD_CAP_TABLE;
    let given = copy_into(table, slot::ENDPOINT_2, slot::ENDPOINT_2, right::RECEIVE);
    assert_eq!(given, Ok(0));
    assert!(start(slot::THIRD_THREAD).is_ok());

    // A notification, of which it gets only the right to signal.
    assert_eq!(bind_thread(SIGNALS), Ok(()));
    assert_eq!(copy(COPY, SIGNALS, right::SIGNAL), Ok(0));
    let came = ask(Request::Inspect, 0, slots(COPY, 0));
    assert_eq!(came, Ok(has(kind::NOTIFICATION, right::SIGNAL)));
    assert_eq!(ask(Request::Signal, 5, 0), Ok(0));
    assert_eq!(wait(SIGNALS), Ok(5));
    assert_eq!(revoke(COPY), Ok(0));
    let gone = Error::BadSlot as usize;
    assert_eq!(ask(Request::Signal, 5, 0), Ok(gone));

    // What is refused is not sent, as the second program would answer.
    let empty = ask(Request::Inspect, 0, slots(BACK, 0));
    assert_eq!(empty, Err(Error::BadSlot));
    let in_use = ask(Request::Inspect, 0, slots(0, COPY));
    assert_eq!(in_use, Err(Error::SlotInUse));
    let refused = Error::BadArgument as usize;
    assert_eq!(ask(Request::GiveReply, 0, slots(0, BACK)), Ok(refused));
    assert_eq!(ask(Request::GiveNothing, 0, slots(0, BACK)), Ok(gone));
    assert_eq!(inspect(BACK), Err(Error::BadSlot));

    // It accepts nothing with the next.
    assert_eq!(ask(Request::AcceptNothing, 0, 0), Ok(0));
    assert_eq!(ask(Request::Inspect, 0, slots(COPY, 0)), Ok(0));

    // An endpoint with a label, by which it calls this one.
    let label = program::label(BACK, slot::ENDPOINT_3, right::SEND, 9);
    assert_eq!(label, Ok(0));
    assert_eq!(ask(Request::CallBack, 0, slots(BACK, 0)), Ok(0));
    let message: Message = [1, 2, 3, 4, 5];
    let received = receive(slot::ENDPOINT_3, REPLY);
    assert_eq!(received, Ok(Received::Message(message, 9)));
    assert_eq!(reply(REPLY, message), Ok(()));
    assert_eq!(ask(Request::AcceptNothing, 0, 0), Ok(0));
    assert_eq!(ask(Request::Inspect, 0, 0), Ok(0));
    assert_eq!(delete(BACK), Ok(0));

    // Pages that both have then. What it gives back is a copy of its copy.
    let pages = slot::FRAMES;
    assert_eq!(map(pages, HERE, READ_WRITE), Ok(()));
    assert_eq!(ask(Request::Map, 77, slots(pages, 0)), Ok(0));
    // SAFETY: they are mapped here, and the other program only runs while this one waits.
    unsafe {
        assert_eq!(read_volatile(word(HERE)), 77);
        write_volatile(word(HERE), 78);
    }
    assert_eq!(ask(Request::Give, 0, slots(0, BACK)), Ok(78));
    assert_eq!(inspect(BACK), Ok(has(kind::FRAME, right::READ)));
    let again = HERE + (1 << 20);
    assert_eq!(map(BACK, again, READ_WRITE), Err(Error::NoRight));
    assert_eq!(map(BACK, again, right::READ), Ok(()));
    // SAFETY: as above.
    assert_eq!(unsafe { read_volatile(word(again)) }, 78);
    assert_eq!(ask(Request::Read, 0, 0), Ok(78));

    let _ = writeln!(Server, "the capabilities are right");
    settle();
    assert_eq!(revoke(pages), Ok(0));
    assert_eq!(inspect(BACK), Err(Error::BadSlot));
    // SAFETY: this program's own are still there.
    assert_eq!(unsafe { read_volatile(word(HERE)) }, 78);
    assert_eq!(ask(Request::Read, 0, 0), Err(Error::Gone));
    let _ = writeln!(Server, "the first program has its pages still");
    settle();
    // SAFETY: none, as nothing is there any more. The kernel is to notice.
    let _ = unsafe { read_volatile(word(again)) };
    unreachable!()
}

pub fn other() -> ! {
    let code = |result: Result<(), Error>| result.map_or_else(|error| error as usize, |_| 0);
    let next = |accept| receive_with(slot::ENDPOINT_2, REPLY, accept);
    let mut request = next(CAME);
    loop {
        let Ok(Received::Message([asked, argument, ..], _)) = request else {
            panic!("{request:?}")
        };
        let is = |request: Request| asked == request as usize;
        // Whether something is there already, which is not to be in the way.
        let accept = |slot| if inspect(slot).is_ok() { 0 } else { slot };
        let mut slots = slots(0, accept(CAME));
        let answer = if is(Request::Inspect) {
            inspect(CAME).unwrap_or(0)
        } else if is(Request::Signal) {
            let given = code(signal(CAME, argument));
            assert!(given != 0 || wait(CAME) == Err(Error::NoRight));
            given
        } else if is(Request::Map) {
            assert_eq!(map(CAME, HERE, READ_WRITE), Ok(()));
            // SAFETY: it has just been mapped.
            unsafe { write_volatile(word(HERE), argument) };
            0
        } else if is(Request::Give) {
            assert_eq!(copy(READ_ONLY, CAME, right::READ), Ok(0));
            slots = abi::slots(READ_ONLY, 0);
            // SAFETY: at worst this program ends.
            unsafe { read_volatile(word(HERE)) }
        } else if is(Request::Read) {
            // SAFETY: as above.
            unsafe { read_volatile(word(HERE)) }
        } else if is(Request::CallBack) {
            assert_eq!(reply(REPLY, [0; 5]), Ok(()));
            assert_eq!(receive(CAME, REPLY), Err(Error::NoRight));
            let message = [1, 2, 3, 4, 5];
            assert_eq!(call(CAME, message), Ok(message));
            request = next(0);
            continue;
        } else if is(Request::GiveReply) {
            code(reply_with(REPLY, [0; 5], REPLY))
        } else if is(Request::GiveNothing) {
            code(reply_with(REPLY, [0; 5], READ_ONLY))
        } else {
            let _ = delete(CAME);
            slots = 0;
            0
        };
        let answer = [answer, 0, 0, 0, 0];
        request = reply_and_receive_with(REPLY, answer, slot::ENDPOINT_2, slots);
    }
}
