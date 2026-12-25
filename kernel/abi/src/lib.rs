//! What the kernel and its programs agree on. A system call is an ECALL with these registers:
//!
//! | register | on the call | on return |
//! | --- | --- | --- |
//! | a7 | the operation | the same |
//! | a0 | the slot of the capability to use | 0, or an `Error` |
//! | a1 | first argument | the result, or 0 |
//! | a2 to a6 | more arguments | the same, but for messages |
//!
//! All other registers stay as they are. A message is what a1 to a5 have, and only a call that
//! succeeds changes a2 to a6.

#![no_std]

/// The operations. The first hexadecimal digit is for the kind of object.
pub mod operation {
    /// To a slot of this table, from one of the caller's table, with these rights at most.
    pub const CAP_TABLE_COPY: usize = 0x10;
    /// To a slot of this table, from one of the caller's table.
    pub const CAP_TABLE_MOVE: usize = 0x11;
    /// Empties a slot. What was copied from it stays.
    pub const CAP_TABLE_DELETE: usize = 0x12;
    /// Deletes all that was copied from a slot, and from those copies, in any table.
    pub const CAP_TABLE_REVOKE: usize = 0x13;
    /// What is in a slot: its `kind`, and its rights from bit 8 on.
    pub const CAP_TABLE_INSPECT: usize = 0x14;
    /// As `CAP_TABLE_COPY`, of an endpoint that has no label, and a label for the copy.
    pub const CAP_TABLE_LABEL: usize = 0x15;
    /// Takes how many bytes, 1 to 16, and the bytes in the next two registers, the first in the
    /// lowest bits. Returns how many it has sent.
    pub const CONSOLE_WRITE: usize = 0x20;
    /// Returns a byte.
    pub const CONSOLE_READ: usize = 0x21;
    /// Of the caller. Takes a code, which the kernel prints.
    pub const THREAD_EXIT: usize = 0x30;
    /// Of a thread that has never run.
    pub const THREAD_START: usize = 0x31;
    /// Of the caller. Returns after all others that can run had a turn.
    pub const THREAD_YIELD: usize = 0x32;
    /// Sends a message, and waits for the answer, which is another. a6 is to be 0.
    pub const ENDPOINT_CALL: usize = 0x60;
    /// Takes an empty slot of the caller's table, and waits for a message. The slot then has the
    /// capability to answer it, and a6 the label that it came with. a2 is to be 0.
    pub const ENDPOINT_RECEIVE: usize = 0x61;
    /// Answers with a message, once.
    pub const REPLY_SEND: usize = 0x90;
    /// The same, and then receives from the endpoint in the slot that a6 has. The capability to
    /// answer the next message comes into the same slot as this one's.
    pub const REPLY_SEND_AND_RECEIVE: usize = 0x91;
}

/// Kinds of objects, as `CAP_TABLE_INSPECT` has them.
pub mod kind {
    pub const CAP_TABLE: usize = 1;
    pub const CONSOLE: usize = 2;
    pub const THREAD: usize = 3;
    pub const ADDRESS_SPACE: usize = 4;
    pub const ENDPOINT: usize = 6;
    pub const REPLY: usize = 9;
}

/// A byte of rights. What a bit allows depends on the kind of object.
pub mod right {
    /// Of a table and the console.
    pub const READ: u8 = 1 << 0;
    pub const WRITE: u8 = 1 << 1;
    /// Of a thread.
    pub const CONTROL: u8 = 1 << 0;
    /// Of an address space.
    pub const MAP: u8 = 1 << 0;
    /// Of an endpoint and an answer.
    pub const SEND: u8 = 1 << 0;
    /// Of an endpoint.
    pub const RECEIVE: u8 = 1 << 1;
}

/// Where programs find their capabilities. Slot 0 is always empty, in every table. The second
/// program starts with the first three, and the first one gives it the rest.
pub mod slot {
    pub const CAP_TABLE: usize = 1;
    pub const ADDRESS_SPACE: usize = 2;
    pub const THREAD: usize = 3;
    pub const CONSOLE: usize = 4;
    /// Two endpoints. The console server receives from the first.
    pub const ENDPOINT: usize = 5;
    pub const ENDPOINT_2: usize = 6;
    /// What the second program is. Its thread is to be started.
    pub const SECOND_CAP_TABLE: usize = 8;
    pub const SECOND_ADDRESS_SPACE: usize = 9;
    pub const SECOND_THREAD: usize = 10;
}

/// What the console server is asked, in a1. It answers anything else with 0.
pub mod console {
    /// Prints. Added to this are 256 times how many bytes, which are at most 32, in a2 to a5.
    /// The answer is how many it has printed.
    pub const PRINT: usize = 1;
    pub const MOST: usize = 32;
    /// Answers with the caller's label.
    pub const LABEL: usize = 2;
}

/// Why a system call did nothing. The kernel looks for these in the order of the first four.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(usize)]
pub enum Error {
    /// The slot is empty, or there is none of this number.
    BadSlot = 1,
    /// The capability is to another kind of object.
    WrongKind = 2,
    /// The capability does not have the right to this.
    NoRight = 3,
    /// An argument is invalid, or there is no such operation.
    BadArgument = 4,
    /// The slot to write to is not empty.
    SlotInUse = 5,
    /// Not now, but maybe later.
    WouldBlock = 6,
    /// What the call was waiting for was taken away.
    Gone = 7,
}

impl Error {
    pub const ALL: [Self; 7] = [
        Self::BadSlot,
        Self::WrongKind,
        Self::NoRight,
        Self::BadArgument,
        Self::SlotInUse,
        Self::WouldBlock,
        Self::Gone,
    ];
}
