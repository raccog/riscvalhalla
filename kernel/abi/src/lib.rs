//! What the kernel and its programs agree on. A system call is an ECALL with these registers:
//!
//! | register | on the call | on return |
//! | --- | --- | --- |
//! | a7 | the operation | the same |
//! | a0 | the slot of the capability to use | 0, or an `Error` |
//! | a1 | first argument | the result, or 0 |
//! | a2 to a5 | more arguments | the same |
//!
//! All other registers stay as they are.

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
    /// Takes how many bytes, 1 to 16, and the bytes in the next two registers, the first in the
    /// lowest bits. Returns how many it has sent.
    pub const CONSOLE_WRITE: usize = 0x20;
    /// Returns a byte.
    pub const CONSOLE_READ: usize = 0x21;
    /// Takes a code, which the kernel prints.
    pub const THREAD_EXIT: usize = 0x30;
}

/// Kinds of objects, as `CAP_TABLE_INSPECT` has them.
pub mod kind {
    pub const CAP_TABLE: usize = 1;
    pub const CONSOLE: usize = 2;
    pub const THREAD: usize = 3;
    pub const ADDRESS_SPACE: usize = 4;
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
}

/// Where the first program finds its capabilities. Slot 0 is always empty, in every table.
pub mod slot {
    pub const CAP_TABLE: usize = 1;
    pub const ADDRESS_SPACE: usize = 2;
    pub const THREAD: usize = 3;
    pub const CONSOLE: usize = 4;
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
}

impl Error {
    pub const ALL: [Self; 6] = [
        Self::BadSlot,
        Self::WrongKind,
        Self::NoRight,
        Self::BadArgument,
        Self::SlotInUse,
        Self::WouldBlock,
    ];
}
