//! System calls. `abi` says which there are. Each uses a capability of the caller, and nothing
//! is done before all of these hold, which are looked at in this order: there is a capability in
//! the slot, it is to an object of the right kind, it has the right to the operation, and the
//! arguments are valid.

use abi::{Error, operation, right};
use capability::thread::{Endpoint, Scheduler, Thread};
use capability::{Capability, Object, Slot, Table};

use crate::uart::Uart;
use crate::{println, trap};

/// Makes the system call that the running thread's registers ask for, and writes what it
/// returns. Another thread may be running then.
pub fn call(scheduler: &Scheduler<'static>, thread: &'static Thread<'static>) {
    let x = |number: usize| thread.context.registers[number].get();
    let pc = thread.context.pc.get();
    // Past the ECALL, before the thread may have to wait.
    thread.context.pc.set(pc + 4);
    let call = Call {
        scheduler,
        thread,
        operation: x(17),
        arguments: [x(11), x(12), x(13), x(14), x(15), x(16)],
    };
    match call.make(x(10)) {
        Ok(Outcome::Done(result)) => thread.set_result(Ok(result)),
        Ok(Outcome::Left) => {}
        // Which then finds less to do. The interrupt is taken before that, as soon as user mode
        // has interrupts on.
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
    scheduler: &'k Scheduler<'static>,
    /// The caller.
    thread: &'static Thread<'static>,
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
        let capability = self.thread.table.get(slot)?;
        match self.operation {
            operation::CAP_TABLE_COPY..=operation::CAP_TABLE_LABEL => {
                let Object::CapTable(target) = capability.object else {
                    return Err(Error::WrongKind);
                };
                self.cap_table(capability, target)
            }
            operation::CONSOLE_WRITE | operation::CONSOLE_READ => {
                let Object::Console = capability.object else {
                    return Err(Error::WrongKind);
                };
                self.console(capability)
            }
            operation::THREAD_EXIT..=operation::THREAD_YIELD => {
                let Object::Thread(thread) = capability.object else {
                    return Err(Error::WrongKind);
                };
                allow(capability, right::CONTROL)?;
                self.control(thread)
            }
            operation::ENDPOINT_CALL => {
                let by = self.endpoint(slot, right::SEND)?;
                if self.arguments[5] != 0 {
                    return Err(Error::BadArgument);
                }
                self.scheduler.call(by.slot, by.endpoint, by.label);
                Ok(Outcome::Left)
            }
            operation::ENDPOINT_RECEIVE => {
                let by = self.endpoint(slot, right::RECEIVE)?;
                let [reply, reserved, ..] = self.arguments;
                if reserved != 0 {
                    return Err(Error::BadArgument);
                }
                let reply = self.thread.table.slot(reply)?;
                self.scheduler.receive(by.slot, by.endpoint, reply)?;
                Ok(Outcome::Left)
            }
            operation::REPLY_SEND | operation::REPLY_SEND_AND_RECEIVE => {
                let Object::Reply(caller) = capability.object else {
                    return Err(Error::WrongKind);
                };
                allow(capability, right::SEND)?;
                let slot = self.thread.table.slot(slot)?;
                if self.operation == operation::REPLY_SEND {
                    self.scheduler.reply(slot, caller);
                    return Ok(Outcome::Done(0));
                }
                let by = self.endpoint(self.arguments[5], right::RECEIVE)?;
                self.scheduler
                    .reply_and_receive(slot, caller, by.slot, by.endpoint);
                Ok(Outcome::Left)
            }
            _ => Err(Error::BadArgument),
        }
    }

    fn endpoint(&self, slot: usize, right: u8) -> Result<Through, Error> {
        let capability = self.thread.table.get(slot)?;
        let Object::Endpoint(endpoint, label) = capability.object else {
            return Err(Error::WrongKind);
        };
        allow(capability, right)?;
        Ok(Through {
            slot: self.thread.table.slot(slot)?,
            endpoint,
            label,
        })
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
        let source = || self.thread.table.slot(source);
        let rights = || u8::try_from(rights).map_err(|_| Error::BadArgument);
        match self.operation {
            operation::CAP_TABLE_COPY => source()?.copy_to(slot, rights()?)?,
            operation::CAP_TABLE_LABEL => source()?.label_to(slot, rights()?, label)?,
            operation::CAP_TABLE_MOVE => self.scheduler.move_slot(source()?, slot)?,
            operation::CAP_TABLE_DELETE => self.scheduler.delete(slot)?,
            operation::CAP_TABLE_REVOKE => {
                if !self.scheduler.revoke(slot, trap::interrupt_is_pending)? {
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
            return Ok(Outcome::Done(0));
        }
        if !core::ptr::eq(thread, self.thread) {
            return Err(Error::BadArgument);
        }
        if self.operation == operation::THREAD_EXIT {
            println!("program {} exited with {}", thread.id, self.arguments[0]);
            self.scheduler.exit();
            return Ok(Outcome::Left);
        }
        self.scheduler.end_turn();
        Ok(Outcome::Done(0))
    }

    fn console(&self, capability: Capability) -> Result<Outcome, Error> {
        if self.operation == operation::CONSOLE_READ {
            allow(capability, right::READ)?;
            let byte = Uart.receive().ok_or(Error::WouldBlock)?;
            return Ok(Outcome::Done(byte.into()));
        }
        allow(capability, right::WRITE)?;
        let [count, low, high, ..] = self.arguments;
        let mut bytes = [0; 16];
        bytes[..8].copy_from_slice(&low.to_le_bytes());
        bytes[8..].copy_from_slice(&high.to_le_bytes());
        let bytes = match count {
            0 => return Err(Error::BadArgument),
            _ => bytes.get(..count).ok_or(Error::BadArgument)?,
        };
        match Uart.send_all(bytes) {
            true => Ok(Outcome::Done(count)),
            false => Err(Error::WouldBlock),
        }
    }
}
