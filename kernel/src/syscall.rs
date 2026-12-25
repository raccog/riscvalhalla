//! System calls. `abi` says which there are. Each uses a capability of the caller, and nothing
//! is done before all of these hold, which are looked at in this order: there is a capability in
//! the slot, it is to an object of the right kind, it has the right to the operation, and the
//! arguments are valid.

use abi::{Error, operation, right};
use capability::{Capability, Object, Table};

use crate::trap;
use crate::uart::Uart;

pub enum Outcome {
    /// The call is done, with this result.
    Done(usize),
    /// The call is to be made again, as it stopped for an interrupt.
    Again,
    /// The thread ends, with this code.
    Exit(usize),
}

/// Makes a system call for the thread that has this table. The arguments are a1 to a5.
pub fn call(
    table: &'static Table<'static>,
    operation: usize,
    slot: usize,
    arguments: [usize; 5],
) -> Result<Outcome, Error> {
    let capability = table.get(slot)?;
    match operation {
        operation::CAP_TABLE_COPY..=operation::CAP_TABLE_INSPECT => {
            let Object::CapTable(target) = capability.object else {
                return Err(Error::WrongKind);
            };
            cap_table(table, capability, target, operation, arguments)
        }
        operation::CONSOLE_WRITE | operation::CONSOLE_READ => {
            let Object::Console = capability.object else {
                return Err(Error::WrongKind);
            };
            console(capability, operation, arguments)
        }
        operation::THREAD_EXIT => {
            // There is one thread, so it is the caller.
            let Object::Thread(_) = capability.object else {
                return Err(Error::WrongKind);
            };
            allow(capability, right::CONTROL)?;
            Ok(Outcome::Exit(arguments[0]))
        }
        _ => Err(Error::BadArgument),
    }
}

fn allow(capability: Capability, right: u8) -> Result<(), Error> {
    match capability.rights & right {
        0 => Err(Error::NoRight),
        _ => Ok(()),
    }
}

/// `target` is the table that the capability is to, and `own` the caller's.
fn cap_table(
    own: &'static Table<'static>,
    capability: Capability,
    target: &'static Table<'static>,
    operation: usize,
    [slot, source, rights, ..]: [usize; 5],
) -> Result<Outcome, Error> {
    allow(
        capability,
        match operation {
            operation::CAP_TABLE_INSPECT => right::READ,
            _ => right::WRITE,
        },
    )?;
    let slot = target.slot(slot)?;
    match operation {
        operation::CAP_TABLE_COPY => {
            let rights = u8::try_from(rights).map_err(|_| Error::BadArgument)?;
            own.slot(source)?.copy_to(slot, rights)?;
        }
        operation::CAP_TABLE_MOVE => own.slot(source)?.move_to(slot)?,
        operation::CAP_TABLE_DELETE => slot.delete()?,
        operation::CAP_TABLE_REVOKE => {
            if !slot.revoke(trap::interrupt_is_pending)? {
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

fn console(
    capability: Capability,
    operation: usize,
    [count, low, high, ..]: [usize; 5],
) -> Result<Outcome, Error> {
    if operation == operation::CONSOLE_READ {
        allow(capability, right::READ)?;
        let byte = Uart.receive().ok_or(Error::WouldBlock)?;
        return Ok(Outcome::Done(byte.into()));
    }
    allow(capability, right::WRITE)?;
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
