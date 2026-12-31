//! System calls. `abi` says which there are. Each uses a capability of the caller, and nothing
//! is done before all of these hold, which are looked at in this order: there is a capability in
//! the slot, it is to an object of the right kind, it has the right to the operation, and the
//! arguments are valid.

use abi::{Error, kind, operation, right};
use capability::memory::{New, Space};
use capability::thread::signal::Notification;
use capability::thread::{Carries, Endpoint, Thread};
use capability::{Capability, Frame, Object, Slot, Table};

use crate::paging::Permissions;
use crate::user::Scheduler;
use crate::{paging, report, trap, user};

/// Makes the system call that the running thread's registers ask for, and writes what it
/// returns. Another thread may be running then.
pub fn call(scheduler: &Scheduler, thread: &'static Thread<'static>) {
    let x = |number: usize| thread.context.registers[number].get();
    let pc = thread.context.pc.get();
    // Past the ECALL, before the thread may have to wait.
    thread.context.pc.set(pc + 4);
    let Some(table) = thread.table.get() else {
        unreachable!("it does not run without a table")
    };
    let call = Call {
        scheduler,
        thread,
        table,
        operation: x(17),
        arguments: [x(11), x(12), x(13), x(14), x(15), x(16)],
    };
    match call.make(x(10)) {
        Ok(Outcome::Done(result)) => thread.set_result(Ok(result)),
        Ok(Outcome::Left) => {}
        // Which then finds less to do. The interrupt is taken before that, as soon as user mode
        // has interrupts on, or the other core has the lock before.
        Ok(Outcome::Again) => thread.context.pc.set(pc),
        Err(error) => thread.set_result(Err(error)),
    }
}

enum Outcome {
    /// The call is done, with this result.
    Done(usize),
    /// The scheduler has written what there is to write, or will do so.
    Left,
    /// The call is to be made again, as it stopped for an interrupt.
    Again,
}

struct Call<'k> {
    scheduler: &'k Scheduler,
    /// The caller.
    thread: &'static Thread<'static>,
    table: &'static Table<'static>,
    operation: usize,
    /// a1 to a6
    arguments: [usize; 6],
}

fn allow(capability: Capability, right: u8) -> Result<(), Error> {
    match capability.rights & right {
        0 => Err(Error::NoRight),
        _ => Ok(()),
    }
}

/// An endpoint, by a slot of the caller's table.
struct Through {
    slot: &'static Slot<'static>,
    endpoint: &'static Endpoint<'static>,
    label: usize,
}

impl Call<'_> {
    fn make(&self, slot: usize) -> Result<Outcome, Error> {
        let capability = self.table.get(slot)?;
        match self.operation {
            operation::CAP_TABLE_COPY..=operation::CAP_TABLE_LABEL => {
                let Object::CapTable(target) = capability.object else {
                    return Err(Error::WrongKind);
                };
                self.cap_table(capability, target)
            }
            operation::ADDRESS_SPACE_NAME => {
                let Object::AddressSpace(space) = capability.object else {
                    return Err(Error::WrongKind);
                };
                allow(capability, right::MAP)?;
                self.name_space(space)
            }
            operation::THREAD_EXIT..=operation::THREAD_BIND => {
                let Object::Thread(thread) = capability.object else {
                    return Err(Error::WrongKind);
                };
                allow(capability, right::CONTROL)?;
                self.control(thread)
            }
            operation::UNTYPED_RETYPE => {
                let Object::Untyped(_) = capability.object else {
                    return Err(Error::WrongKind);
                };
                allow(capability, right::RETYPE)?;
                self.retype(self.table.slot(slot)?)
            }
            operation::FRAME_MAP | operation::FRAME_UNMAP => {
                let Object::Frame(frame) = capability.object else {
                    return Err(Error::WrongKind);
                };
                self.frame(capability, self.table.slot(slot)?, frame)
            }
            operation::NOTIFICATION_SIGNAL => {
                let (_, notification) = self.notification(slot, right::SIGNAL)?;
                self.scheduler
                    .give_signals(notification, self.arguments[0])?;
                Ok(Outcome::Done(0))
            }
            operation::NOTIFICATION_WAIT | operation::NOTIFICATION_SET_TIMER => {
                let (slot, notification) = self.notification(slot, right::WAIT)?;
                if self.operation == operation::NOTIFICATION_SET_TIMER {
                    self.scheduler.set_timer(notification, self.arguments[0]);
                    return Ok(Outcome::Done(0));
                }
                let signals = self.scheduler.wait_for_signals(slot, notification)?;
                Ok(signals.map_or(Outcome::Left, Outcome::Done))
            }
            operation::IRQ_BIND | operation::IRQ_ACKNOWLEDGE => {
                let Object::Irq(irq) = capability.object else {
                    return Err(Error::WrongKind);
                };
                allow(capability, right::CONTROL)?;
                if self.operation == operation::IRQ_ACKNOWLEDGE {
                    self.scheduler.acknowledge(irq)?;
                    return Ok(Outcome::Done(0));
                }
                let [notification, signal, ..] = self.arguments;
                let (by, notification) = self.notification(notification, right::SIGNAL)?;
                // The last one is the timer's.
                if signal >= 63 {
                    return Err(Error::BadArgument);
                }
                let slots = [self.table.slot(slot)?, by];
                self.scheduler
                    .bind_irq(irq, notification, 1 << signal, slots)?;
                Ok(Outcome::Done(0))
            }
            operation::ENDPOINT_CALL => {
                let by = self.endpoint(slot, right::SEND)?;
                let carries = self.carries(self.arguments[5])?;
                self.scheduler
                    .call(by.slot, by.endpoint, by.label, carries)?;
                Ok(Outcome::Left)
            }
            operation::ENDPOINT_RECEIVE => {
                let by = self.endpoint(slot, right::RECEIVE)?;
                let [reply, accept, ..] = self.arguments;
                let reply = self.table.slot(reply)?;
                let accept = self.slot_or_none(accept)?;
                self.scheduler
                    .receive(by.slot, by.endpoint, reply, accept)?;
                Ok(Outcome::Left)
            }
            operation::REPLY_SEND | operation::REPLY_SEND_AND_RECEIVE => {
                let Object::Reply(caller) = capability.object else {
                    return Err(Error::WrongKind);
                };
                allow(capability, right::SEND)?;
                let slot = self.table.slot(slot)?;
                let slots = self.arguments[5];
                if self.operation == operation::REPLY_SEND {
                    let give = self.slot_or_none(slots)?;
                    self.scheduler.reply(slot, caller, give)?;
                    return Ok(Outcome::Done(0));
                }
                let by = self.endpoint(slots & 0xff, right::RECEIVE)?;
                let carries = self.carries(slots >> 8)?;
                self.scheduler
                    .reply_and_receive(slot, caller, by.slot, by.endpoint, carries)?;
                Ok(Outcome::Left)
            }
            _ => Err(Error::BadArgument),
        }
    }

    /// Of `abi::slots`.
    fn carries(&self, slots: usize) -> Result<Carries<'static>, Error> {
        if slots >> 16 != 0 {
            return Err(Error::BadArgument);
        }
        Ok(Carries {
            give: self.slot_or_none(slots & 0xff)?,
            accept: self.slot_or_none(slots >> 8)?,
        })
    }

    fn slot_or_none(&self, number: usize) -> Result<Option<&'static Slot<'static>>, Error> {
        match number {
            0 => Ok(None),
            _ => self.table.slot(number).map(Some),
        }
    }

    /// Of the memory in this slot. Apart, as what it needs on the stack would slow down the others.
    #[inline(never)]
    fn retype(&self, from: &'static Slot<'static>) -> Result<Outcome, Error> {
        let [kind, to, pages, table, space, ..] = self.arguments;
        let new = match kind {
            kind::CAP_TABLE => New::CapTable,
            kind::ADDRESS_SPACE => New::AddressSpace,
            kind::FRAME => New::Frame,
            kind::ENDPOINT => New::Endpoint,
            kind::NOTIFICATION => New::Notification,
            kind::UNTYPED => New::Untyped,
            kind::THREAD => {
                let table = self.table.get(table)?;
                let Object::CapTable(whose) = table.object else {
                    return Err(Error::WrongKind);
                };
                allow(table, right::WRITE)?;
                New::Thread {
                    table: whose,
                    space: self.space(space)?,
                    context: user::new_context(0),
                }
            }
            _ => return Err(Error::BadArgument),
        };
        let to = self.table.slot(to)?;
        let stop = trap::is_waited_for;
        Ok(match self.scheduler.retype(from, to, new, pages, stop)? {
            true => Outcome::Done(0),
            false => Outcome::Again,
        })
    }

    fn name_space(&self, space: &Space) -> Result<Outcome, Error> {
        let [length, w0, w1, w2, w3, ..] = self.arguments;
        if !(1..=abi::LONGEST_NAME).contains(&length) {
            return Err(Error::BadArgument);
        }
        let mut bytes = [0; abi::LONGEST_NAME];
        for (chunk, word) in bytes.chunks_exact_mut(8).zip([w0, w1, w2, w3]) {
            chunk.copy_from_slice(&word.to_le_bytes());
        }
        space.set_name(&bytes[..length])?;
        Ok(Outcome::Done(0))
    }

    /// An address space that the caller may map something into.
    fn space(&self, slot: usize) -> Result<&'static Space<'static>, Error> {
        let capability = self.table.get(slot)?;
        let Object::AddressSpace(space) = capability.object else {
            return Err(Error::WrongKind);
        };
        allow(capability, right::MAP)?;
        Ok(space)
    }

    fn endpoint(&self, slot: usize, right: u8) -> Result<Through, Error> {
        let capability = self.table.get(slot)?;
        let Object::Endpoint(endpoint, label) = capability.object else {
            return Err(Error::WrongKind);
        };
        allow(capability, right)?;
        Ok(Through {
            slot: self.table.slot(slot)?,
            endpoint,
            label,
        })
    }

    fn notification(
        &self,
        slot: usize,
        right: u8,
    ) -> Result<(&'static Slot<'static>, &'static Notification<'static>), Error> {
        let capability = self.table.get(slot)?;
        let Object::Notification(notification) = capability.object else {
            return Err(Error::WrongKind);
        };
        allow(capability, right)?;
        Ok((self.table.slot(slot)?, notification))
    }

    fn frame(
        &self,
        capability: Capability,
        slot: &'static Slot<'static>,
        frame: Frame,
    ) -> Result<Outcome, Error> {
        if self.operation == operation::FRAME_UNMAP {
            self.scheduler.unmap(frame);
            slot.set_frame(frame.unmapped());
            return Ok(Outcome::Done(0));
        }
        let [space, address, rights, ..] = self.arguments;
        let rights = u8::try_from(rights).map_err(|_| Error::BadArgument)?;
        let (tagged, rights) = (rights & abi::TAGGED != 0, rights & !abi::TAGGED);
        if rights & !capability.rights != 0 {
            return Err(Error::NoRight);
        }
        let space = self.space(space)?;
        const READ_WRITE: u8 = right::READ | right::WRITE;
        const READ_EXECUTE: u8 = right::READ | right::EXECUTE;
        let permissions = match rights {
            READ_WRITE if tagged => Permissions::user_tagged(),
            _ if tagged => return Err(Error::BadArgument),
            right::READ => Permissions::USER_CONSTANTS,
            READ_WRITE => Permissions::USER_DATA,
            READ_EXECUTE => Permissions::USER_CODE,
            // Sv39 has no pages that can only be written, and what a program writes should not run.
            _ => return Err(Error::BadArgument),
        };
        if self.scheduler.space_of(frame).is_some() {
            return Err(Error::SlotInUse);
        }
        slot.set_frame(paging::map_frame(space, address, frame, permissions)?);
        Ok(Outcome::Done(0))
    }

    /// `target` is the table that the capability is to.
    fn cap_table(
        &self,
        capability: Capability,
        target: &'static Table<'static>,
    ) -> Result<Outcome, Error> {
        allow(
            capability,
            match self.operation {
                operation::CAP_TABLE_INSPECT => right::READ,
                _ => right::WRITE,
            },
        )?;
        let [slot, source, rights, label, ..] = self.arguments;
        let slot = target.slot(slot)?;
        let source = || self.table.slot(source);
        let rights = || u8::try_from(rights).map_err(|_| Error::BadArgument);
        match self.operation {
            operation::CAP_TABLE_COPY => source()?.copy_to(slot, rights()?)?,
            operation::CAP_TABLE_LABEL => source()?.label_to(slot, rights()?, label)?,
            operation::CAP_TABLE_MOVE => self.scheduler.move_slot(source()?, slot)?,
            operation::CAP_TABLE_DELETE => self.scheduler.delete(slot)?,
            operation::CAP_TABLE_REVOKE => {
                if !self.scheduler.revoke(slot, trap::is_waited_for)? {
                    return Ok(Outcome::Again);
                }
            }
            _ => {
                let capability = slot.get().ok_or(Error::BadSlot)?;
                let rights = usize::from(capability.rights);
                return Ok(Outcome::Done(rights << 8 | capability.object.kind()));
            }
        }
        Ok(Outcome::Done(0))
    }

    fn control(&self, thread: &'static Thread<'static>) -> Result<Outcome, Error> {
        if self.operation == operation::THREAD_START {
            self.scheduler.start(thread)?;
            let [pc, sp, value, ..] = self.arguments;
            if pc != 0 {
                let registers = &thread.context.registers;
                thread.context.pc.set(pc);
                registers[2].set(sp);
                registers[10].set(value);
            }
            return Ok(Outcome::Done(0));
        }
        if !core::ptr::eq(thread, self.thread) {
            return Err(Error::BadArgument);
        }
        if self.operation == operation::THREAD_EXIT {
            report!(
                "program {} exited with {}",
                user::program_name(thread),
                self.arguments[0]
            );
            self.scheduler.exit();
            return Ok(Outcome::Left);
        }
        if self.operation == operation::THREAD_YIELD {
            self.scheduler.end_turn();
        } else if self.arguments[0] == 0 {
            self.scheduler.unbind_thread();
        } else {
            let (slot, notification) = self.notification(self.arguments[0], right::WAIT)?;
            self.scheduler.bind_thread(slot, notification)?;
        }
        Ok(Outcome::Done(0))
    }
}
