//! Proofs with Kani of what becomes of the threads that wait by a capability when that goes.

use super::*;
use crate::memory::proofs::Watch;
use crate::proofs::{NONE, Objects, Slots, State as SlotsState, What, any_slot, leak, number_of};

fn context() -> Context {
    Context {
        registers: [const { Cell::new(0) }; 32],
        pc: Cell::new(0),
        status: Cell::new(0),
        kernel_sp: Cell::new(0),
        kernel_tp: Cell::new(0),
    }
}

/// Without a table and an address space, which nothing here needs.
fn threads<'a, const N: usize>() -> [&'a Thread<'a>; N] {
    leak(|| Thread {
        context: context(),
        id: 1,
        space: Cell::new(None),
        satp: 0,
        table: Cell::new(None),
        state: Cell::new(State::Stopped),
        previous: Cell::new(None),
        next: Cell::new(None),
        through: Cell::new(None),
        reply: Cell::new(None),
        carries: Cell::new(Carries::NOTHING),
        answered_by: Cell::new(None),
        notification: Cell::new(None),
        urgent: Cell::new(false),
        left: Cell::new(0),
        serves: Cell::new(None),
        calls: Cell::new(0),
        next_of_all: Cell::new(None),
    })
}

/// In place of `destroy`. The objects here need nothing done for them, and the checker would go
/// through all that it does for others, each of which can call `delete` again. (`'a: 'a` makes it
/// a parameter that Kani counts.)
fn destroy_nothing<'a: 'a, H: Hardware>(_: &Scheduler<'a, H>, object: Object<'a>) {
    assert!(matches!(object, Object::Endpoint(..) | Object::Reply(_)));
}

fn is_in<const THREADS: usize>(queue: &Queue, thread: &Thread) -> bool {
    let mut at = queue.first.get();
    let mut found = 0;
    for _ in 0..THREADS {
        if let Some(of) = at {
            found += u8::from(core::ptr::addr_eq(of, thread));
            at = of.next.get();
        }
    }
    assert!(at.is_none() && found <= 1);
    found == 1
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Change {
    Delete,
    Move,
}

/// Any slots with one endpoint, and any threads that call or receive by them. Whoever waits by a
/// slot that is emptied gets `Gone`, as does each caller once nobody can receive. All others wait as
/// before.
///
/// A whole `revoke` takes too long here. It does the same for each slot that it empties, and `revokes`
/// in `proofs.rs` shows that it does so once for each.
fn wakes_who_waits<const COUNT: usize, const THREADS: usize>(change: Change) {
    let objects = Objects::new();
    let slots: Slots<COUNT> = leak(|| Slot::EMPTY);
    let to_endpoint = || What::Endpoint {
        number: 0,
        label: kani::any(),
    };
    let before = SlotsState::<COUNT>::any_of(to_endpoint, true, SlotsState::holds);
    before.write(true, &slots, &objects);
    let scheduler = Scheduler::new(Watch::none());
    let endpoint = objects.endpoints[0];

    let threads = threads::<THREADS>();
    // Only one of the queues has anything at a time.
    let state = if kani::any() {
        State::Calling
    } else {
        State::Receiving
    };
    let queue = match state {
        State::Calling => &endpoint.callers,
        _ => &endpoint.receivers,
    };
    let through: [usize; THREADS] = [(); THREADS].map(|_| {
        let by = any_slot::<COUNT>();
        let is_there = kani::any();
        let of = before.0[by];
        kani::assume(!is_there || of.used);
        let right = if state == State::Calling {
            right::SEND
        } else {
            right::RECEIVE
        };
        kani::assume(!is_there || of.rights & right != 0);
        if is_there { by } else { NONE }
    });
    for number in 0..THREADS {
        if through[number] != NONE {
            kani::assume(state != State::Calling || before.ways_to_receive(0) > 0);
            scheduler.wait(threads[number], state, slots[through[number]], queue);
        }
    }

    let (slot, to) = (any_slot::<COUNT>(), any_slot::<COUNT>());
    match change {
        Change::Delete => drop(scheduler.delete(slots[slot])),
        Change::Move => drop(scheduler.move_slot(slots[slot], slots[to])),
    }

    // Which is the number of those slots, as other proofs show.
    let nobody_receives = endpoint.ways_to_receive.get() == 0;
    for (thread, through) in threads.into_iter().zip(through) {
        let is_ready = is_in::<THREADS>(&scheduler.ready, thread);
        let waits = is_in::<THREADS>(queue, thread);
        if through == NONE {
            assert!(thread.state.get() == State::Stopped && !is_ready && !waits);
            continue;
        }
        let by = slots[through];
        let is_over = by.get().is_none() || state == State::Calling && nobody_receives;
        if is_over {
            assert!(thread.state.get() == State::Ready && is_ready && !waits);
            assert!(thread.through.get().is_none());
            assert!(thread.context.registers[A0].get() == Error::Gone as usize);
        } else {
            assert!(thread.state.get() == state && !is_ready && waits);
            assert!(number_of(&slots, thread.through.get()) == through);
        }
        kani::cover!(is_over && by.get().is_some() && change != Change::Move);
        kani::cover!(is_over && by.get().is_none());
        kani::cover!(!is_over);
    }
    assert!(scheduler.urgent.first.get().is_none() && scheduler.running().is_none());
}

#[kani::proof]
#[kani::unwind(4)]
#[kani::stub(Scheduler::destroy, destroy_nothing)]
fn delete_wakes_who_waits() {
    wakes_who_waits::<3, 2>(Change::Delete);
}

#[kani::proof]
#[kani::unwind(4)]
#[kani::stub(Scheduler::destroy, destroy_nothing)]
fn move_wakes_who_waits() {
    wakes_who_waits::<3, 2>(Change::Move);
}

/// A caller always gets an answer, or `Gone`: whoever has the capability to answer can move it, but
/// not lose it.
#[kani::proof]
#[kani::unwind(4)]
#[kani::stub(Scheduler::destroy, destroy_nothing)]
fn a_lost_answer_wakes_the_caller() {
    let scheduler = Scheduler::new(Watch::none());
    let [caller] = threads();
    let slots: Slots<2> = leak(|| Slot::EMPTY);
    caller.state.set(State::AwaitingReply);
    let (object, rights) = (Object::Reply(caller), right::SEND);
    slots[0].create(Capability { object, rights }).unwrap();
    assert!(slots[0].copy_to(slots[1], kani::any()) == Err(Error::BadArgument));
    let moves = kani::any();
    if moves {
        scheduler.move_slot(slots[0], slots[1]).unwrap();
    }
    let at = slots[usize::from(moves)];
    assert!(caller.state.get() == State::AwaitingReply);
    assert!(
        caller
            .answered_by
            .get()
            .is_some_and(|by| core::ptr::eq(by, at))
    );
    scheduler.delete(at).unwrap();
    assert!(caller.state.get() == State::Ready && is_in::<1>(&scheduler.ready, caller));
    assert!(caller.context.registers[A0].get() == Error::Gone as usize);
    assert!(caller.answered_by.get().is_none());
}
