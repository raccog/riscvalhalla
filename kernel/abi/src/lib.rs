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

/// Ticks of `time` in a second, which programs may read. Nothing tells the kernel, so it is a
/// build setting: 12 MHz is the board's. In simulation a second means nothing.
pub const TIME_HZ: usize = match option_env!("KERNEL_TIME_HZ") {
    None => 12_000_000,
    Some(text) => match usize::from_str_radix(text, 10) {
        Ok(frequency) => frequency,
        Err(_) => panic!("KERNEL_TIME_HZ is not a number"),
    },
};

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
    /// Gives an address space its name, once: a1 has how many bytes, 1 to `LONGEST_NAME`, and a2
    /// to a5 have them, the first lowest. Only printable ASCII without spaces is allowed.
    pub const ADDRESS_SPACE_NAME: usize = 0x20;
    /// Of the caller. Takes a code, which the kernel prints.
    pub const THREAD_EXIT: usize = 0x30;
    /// Of a thread that has never run. Takes the address of its first instruction, its stack
    /// pointer, and what it finds in a0. If the first is 0, it starts as the kernel has set it up.
    pub const THREAD_START: usize = 0x31;
    /// Of the caller. Returns after all others that can run had a turn.
    pub const THREAD_YIELD: usize = 0x32;
    /// Of the caller. Takes the slot of a notification, or 0 for none. From then on, a receive
    /// also ends with `Error::Signalled` when that has signals, which are then in a1.
    pub const THREAD_BIND: usize = 0x33;
    /// Makes an object: takes its `kind`, an empty slot of the caller's table, and how many pages it
    /// is to have. For a thread these are followed by the slots of its table and its address
    /// space. The memory can be used again once all that descends from the capability has gone.
    pub const UNTYPED_RETYPE: usize = 0x40;
    /// Takes the slot of an address space, an address for programs, and rights, but not both to
    /// write and to execute. The capability can be mapped once.
    pub const FRAME_MAP: usize = 0x50;
    pub const FRAME_UNMAP: usize = 0x51;
    /// Sends a message, and waits for the answer, which is another. a6 has the slots for
    /// capabilities, see `slots`.
    pub const ENDPOINT_CALL: usize = 0x60;
    /// Takes an empty slot of the caller's table, and waits for a message. The slot then has the
    /// capability to answer it, and a6 the label that it came with. a2 has
    /// another empty slot, for a capability that may come with the message, or 0.
    pub const ENDPOINT_RECEIVE: usize = 0x61;
    /// Takes signals, bits 0 to 62, and gives them to the thread that the notification is bound to.
    pub const NOTIFICATION_SIGNAL: usize = 0x70;
    /// Of what is bound to the caller. Waits for signals, and returns and clears them.
    pub const NOTIFICATION_WAIT: usize = 0x71;
    /// Takes the `time` for the signal `TIMER`, or all ones for none.
    pub const NOTIFICATION_SET_TIMER: usize = 0x72;
    /// Takes the slot of a notification, and which of its bits the interrupt is to set, 0 to 62.
    pub const IRQ_BIND: usize = 0x80;
    /// The interrupt can come again. It does so at once if the device still asks for it.
    pub const IRQ_ACKNOWLEDGE: usize = 0x81;
    /// Answers with a message, once. a6 has the slot of a capability to give with it, or 0.
    pub const REPLY_SEND: usize = 0x90;
    /// The same, and then receives from the endpoint in the slot that bits 0 to 7 of a6 have. Those
    /// above are `slots`. The capability to answer the next message comes into the same slot as this
    /// one's.
    pub const REPLY_SEND_AND_RECEIVE: usize = 0x91;
}

/// The slots of a capability to give with a message, and of one to accept with the next that
/// comes, which has to be empty. Either can be 0, for none.
///
/// Who accepts gets a copy that descends from the one given, so that can be revoked. Nothing says
/// whether one came but that the slot is not empty any more. If nobody accepts it, or the slot
/// has been filled meanwhile, the message comes without it.
pub const fn slots(give: usize, accept: usize) -> usize {
    give | accept << 8
}

/// The longest name that an address space can have, in bytes.
pub const LONGEST_NAME: usize = 32;

/// Where programs can have their pages.
pub const PROGRAMS: core::ops::Range<usize> = 0x1_0000_0000..0x3e_0000_0000;

/// Where programs have their stacks. The page below is always free.
pub const STACK: core::ops::Range<usize> = 0x1_3fff_0000..0x1_4000_0000;

/// Where the programs that the kernel starts have pages of devices.
pub const DEVICES: core::ops::Range<usize> = 0x1_8000_0000..0x1_8020_0000;

/// In the flags of a segment of a program's ELF file, among those that are for the system: the
/// tags of what is there are checked, if the core has memory tagging.
pub const TAGGED_SEGMENT: usize = 1 << 20;

/// For `FRAME_MAP`, beside `READ` and `WRITE`, but not a right: tags are checked there, which are all 0
/// at first, if the core has memory tagging. What they need comes out of the address space's pages
/// for tables, as `pages_for_tags` has it. Each address space has tags of its own for a frame.
pub const TAGGED: u8 = 1 << 7;

/// The most pages that an address space needs for the tags of what is mapped at `start..end`: 4 KiB
/// of tags are for 128 KiB, also for the page on each side, and they have page tables too.
pub const fn pages_for_tags(start: usize, end: usize) -> usize {
    const PAGE: usize = 4096;
    let (first, last) = ((start - PAGE) / 32 / PAGE, end / 32 / PAGE);
    // One of the lower tables is for 64 MiB, and one of the upper for 32 GiB.
    let lower = last / 512 - first / 512 + 1;
    let upper = last / 512 / 512 - first / 512 / 512 + 1;
    last - first + 1 + lower + upper
}

/// The ELF note with a program's version.
pub mod note {
    pub const NAME: &[u8; 8] = b"program\0";
    pub const VERSION: u32 = 1;
    /// Zeroes are behind a shorter one.
    pub const LONGEST_VERSION: usize = 16;
}

/// The signal of a notification's own timer.
pub const TIMER: usize = 1 << 63;

/// Kinds of objects, as `CAP_TABLE_INSPECT` has them.
pub mod kind {
    pub const CAP_TABLE: usize = 1;
    pub const THREAD: usize = 3;
    pub const ADDRESS_SPACE: usize = 4;
    pub const FRAME: usize = 5;
    pub const ENDPOINT: usize = 6;
    pub const NOTIFICATION: usize = 7;
    pub const IRQ: usize = 8;
    pub const REPLY: usize = 9;
    pub const UNTYPED: usize = 10;
}

/// A byte of rights. What a bit allows depends on the kind of object.
pub mod right {
    /// Of a table and a frame.
    pub const READ: u8 = 1 << 0;
    pub const WRITE: u8 = 1 << 1;
    /// Of a frame.
    pub const EXECUTE: u8 = 1 << 2;
    /// Of memory to make objects of.
    pub const RETYPE: u8 = 1 << 0;
    /// Of a thread and an interrupt.
    pub const CONTROL: u8 = 1 << 0;
    /// Of an address space.
    pub const MAP: u8 = 1 << 0;
    /// Of an endpoint and an answer.
    pub const SEND: u8 = 1 << 0;
    /// Of an endpoint.
    pub const RECEIVE: u8 = 1 << 1;
    /// Of a notification.
    pub const SIGNAL: u8 = 1 << 0;
    pub const WAIT: u8 = 1 << 1;
}

/// Where programs find their capabilities. Slot 0 is always empty, in every table. The second
/// program starts with the first three, and the first one gives it the rest.
pub mod slot {
    pub const CAP_TABLE: usize = 1;
    pub const ADDRESS_SPACE: usize = 2;
    pub const THREAD: usize = 3;
    /// The memory that the kernel does not need. Only the first program has it.
    pub const UNTYPED: usize = 4;
    /// Two endpoints. The console server receives from the first.
    pub const ENDPOINT: usize = 5;
    pub const ENDPOINT_2: usize = 6;
    pub const ENDPOINT_3: usize = 7;
    /// What the second program is. Its thread is to be started.
    pub const SECOND_CAP_TABLE: usize = 8;
    pub const SECOND_ADDRESS_SPACE: usize = 9;
    pub const SECOND_THREAD: usize = 10;
    /// The serial line: a frame, its interrupt, and a notification for that.
    pub const UART: usize = 11;
    pub const UART_IRQ: usize = 12;
    pub const NOTIFICATION: usize = 13;
    /// What the third program is, if there is one. It is the Ethernet driver.
    pub const THIRD_CAP_TABLE: usize = 32;
    pub const THIRD_ADDRESS_SPACE: usize = 33;
    pub const THIRD_THREAD: usize = 34;
    /// What the Ethernet driver gets: where it receives requests, the controller, its interrupt, and
    /// a notification for that.
    pub const ETHERNET_ENDPOINT: usize = 35;
    pub const ETHERNET: usize = 36;
    pub const ETHERNET_IRQ: usize = 37;
    pub const ETHERNET_NOTIFICATION: usize = 38;
    /// The memory in which frames go between the driver and the network server, which both have. Each
    /// has the other's notification too, to say that there is something new.
    pub const FRAMES: usize = 39;
    /// What the network server is, where it receives requests, and its notification.
    pub const FOURTH_CAP_TABLE: usize = 40;
    pub const FOURTH_ADDRESS_SPACE: usize = 41;
    pub const FOURTH_THREAD: usize = 42;
    pub const NETWORK_ENDPOINT: usize = 43;
    pub const NETWORK_NOTIFICATION: usize = 44;
    /// What the serial shell is, and a notification for its timer.
    pub const FIFTH_CAP_TABLE: usize = 45;
    pub const FIFTH_ADDRESS_SPACE: usize = 46;
    pub const FIFTH_THREAD: usize = 47;
    pub const FIFTH_NOTIFICATION: usize = 48;
    /// What the network shell is, and a notification for its timer.
    pub const SIXTH_CAP_TABLE: usize = 49;
    pub const SIXTH_ADDRESS_SPACE: usize = 50;
    pub const SIXTH_THREAD: usize = 51;
    pub const SIXTH_NOTIFICATION: usize = 52;
    /// What the entropy server is and gets: where it receives requests, the device with the samples of
    /// the ring oscillators, and a notification for its timer.
    pub const SEVENTH_CAP_TABLE: usize = 53;
    pub const SEVENTH_ADDRESS_SPACE: usize = 54;
    pub const SEVENTH_THREAD: usize = 55;
    pub const ENTROPY_ENDPOINT: usize = 56;
    pub const ENTROPY: usize = 57;
    pub const ENTROPY_NOTIFICATION: usize = 58;
    /// What the SSH server is and gets: where it receives the shell's requests, a notification for news
    /// from the network server and its timer, and the page with the board's secret. The last is
    /// there only if the board has that page.
    pub const EIGHTH_CAP_TABLE: usize = 59;
    pub const EIGHTH_ADDRESS_SPACE: usize = 60;
    pub const EIGHTH_THREAD: usize = 61;
    pub const SSH_ENDPOINT: usize = 14;
    pub const SSH_NOTIFICATION: usize = 15;
    pub const SECRET: usize = 62;
    /// A read-only page with what the kernel knows of the hardware, as `Hardware`. Both the first
    /// program and the shells have it here.
    pub const HARDWARE: usize = 63;
    /// What the driver of the SD card is, and the card's controller.
    pub const NINTH_CAP_TABLE: usize = 19;
    pub const NINTH_ADDRESS_SPACE: usize = 25;
    pub const NINTH_THREAD: usize = 26;
    pub const CARD: usize = 27;
    /// What the file server is.
    pub const TENTH_CAP_TABLE: usize = 28;
    pub const TENTH_ADDRESS_SPACE: usize = 29;
    pub const TENTH_THREAD: usize = 30;
    /// The first program makes these itself, when it does not need the slots any more: where the driver
    /// receives requests, a notification for its timer, the memory by which sectors go between the two,
    /// and where the file server receives.
    pub const CARD_ENDPOINT: usize = 31;
    pub const CARD_NOTIFICATION: usize = 20;
    pub const SECTORS: usize = 21;
    pub const FILES_ENDPOINT: usize = 22;
    /// In the file server's own table: the memory for what it knows of the volume.
    pub const FILES_MEMORY: usize = 4;
    /// In the SSH server's own table: its TCP port.
    pub const SSH_PORT: usize = 4;
    /// Shared 4 KiB page between the network server and the SSH server.
    pub const SSH_NET_BUFFER: usize = 20;
    /// Shared 4 KiB page between the SSH server and its login shell (in the SSH server's table).
    pub const SSH_SHELL_BUFFER: usize = 21;
    /// The same page in the SSH shell's own table (absent in the serial shell).
    pub const TERMINAL_BUFFER: usize = 54;
    /// In the shell's own table: that notification, and an endpoint of the network server by which it
    /// can ask how the network is, and open ports for programs. Its terminal is `ENDPOINT`.
    pub const SHELL_NOTIFICATION: usize = 4;
    pub const NETWORK: usize = 6;
    /// Of a shell: the memory for the programs that it starts.
    pub const MEMORY: usize = 7;
    /// The root of the volume, by the file server.
    pub const FILES: usize = 56;
    /// Of a shell, for the programs that it starts: the entropy server.
    pub const RANDOM: usize = 60;
}

/// What the console server is asked, in a1. It answers anything else with 0.
pub mod console {
    /// Prints. Added to this are 256 times how many bytes, which are at most 32, in a2 to a5.
    /// The answer is how many it has taken, and comes once it has room for them.
    pub const PRINT: usize = 1;
    pub const MOST: usize = 32;
    /// Answers with the caller's label.
    pub const LABEL: usize = 2;
    /// Answers with how many bytes are in a2 to a5, 1 to 32, once something has been typed.
    pub const READ: usize = 3;
    /// Waits until somebody has connected, and answers with who has to show what is typed. For the
    /// serial line that is at once, and `SHOWS_NOTHING`. When a connection has ended, a print and a
    /// read are answered with 0.
    pub const ACCEPT: usize = 4;
    pub const SHOWS_ITSELF: usize = 1;
    pub const SHOWS_NOTHING: usize = 2;
    /// As `SHOWS_NOTHING`, and the visitor has logged in already.
    pub const LOGGED_IN: usize = 3;
    /// The same, but there is one command to run, and no prompt. How long it is comes in a2, at most
    /// `LONGEST_COMMAND` bytes.
    pub const COMMANDED: usize = 4;
    pub const LONGEST_COMMAND: usize = 256;
    /// Answers with a part of the command, as to `READ`. Added to this are 256 times which part, each
    /// of `MOST` bytes but the last.
    pub const COMMAND: usize = 7;
    /// The answer to a `READ` if nothing more will be typed, but somebody is still there. It comes
    /// once. The next `READ` waits until nobody is, and is answered with 0.
    pub const INPUT_OVER: usize = MOST + 2;
    /// Ends the connection, and forgets what has come and was not read. Answers with 1. A read that
    /// still waits is answered with 0. a2 has what came of the session, where 0 is that all went
    /// well, for a server that can pass that on.
    pub const CLOSE: usize = 5;
    /// Only a shell has this, for a program that it has started, which is over. a2 has what came of
    /// it. There is no answer.
    pub const END: usize = 32;

    /// These never wait. Only the network server has them, and only for `network::SSH_PORT`. After an
    /// answer that means "not now" it gives the notification of who asked the signal
    /// `network::SSH_NEWS`, once it is worth asking again.
    ///
    /// Answers with 1 if somebody has connected, and with 0 if not.
    pub const ACCEPT_NOW: usize = 8;
    /// As `READ`, but with 0 if nothing has come yet, and with `ENDED` if nothing more will.
    pub const READ_NOW: usize = 9;
    /// As `PRINT`, but answers with how many bytes there was room for, 0 or more, or with `ENDED`.
    pub const PRINT_NOW: usize = 10;
    /// The same, but the next request comes at once, so there is no need to send this before that.
    pub const PRINT_PART: usize = 11;
    pub const ENDED: usize = MOST + 1;
    /// Bulk 4 KiB shared-page transfers (between `network` ↔ `ssh-server` and `ssh-server` ↔ `shell`).
    /// `READ_BUFFER`: a2 = max bytes (`1..=BUFFER`), answers with count, 0, `ENDED_BUFFER`, or `INPUT_OVER_BUFFER`.
    /// `PRINT_BUFFER`: a2 = count (`1..=BUFFER`), a3 = 1 if more follows else 0, answers with count or `ENDED_BUFFER`.
    pub const BUFFER: usize = 4096;
    pub const READ_BUFFER: usize = 12;
    pub const PRINT_BUFFER: usize = 13;
    pub const ENDED_BUFFER: usize = BUFFER + 1;
    pub const INPUT_OVER_BUFFER: usize = BUFFER + 2;
}

/// What the Ethernet driver is asked, in a1, or what simulates one. It answers anything else with 0.
/// Frames go another way, by the memory `slot::FRAMES`.
pub mod ethernet {
    /// Answers with the MAC address, the first of its six numbers highest.
    pub const ADDRESS: usize = 1;
    /// Turns the controller on. Answers with 1.
    pub const START: usize = 2;
    /// Answers as to `network::COUNTERS`.
    pub const COUNTERS: usize = 3;
    /// Has it fault, in the kernels that test.
    pub const FAULT: usize = 4;
    /// The signals of its notification: from the controller, and from the network server, which has
    /// something to send or has made room.
    pub const INTERRUPT: usize = 1 << 0;
    pub const NEWS: usize = 1 << 1;
}

/// What the network server is asked, in a1. It answers anything else with 0. It is to have the
/// console server's requests too, for connections, so these are apart from them.
pub mod network {
    /// Answers with the board's IP address, the first of its four numbers highest, or 0 if it has
    /// none.
    pub const ADDRESS: usize = 6;
    /// Answers with how many frames it has received and sent, how many came damaged, and how often
    /// some were lost as there was no buffer.
    pub const COUNTERS: usize = 64;
    /// Has it fault, in the kernels that test.
    pub const FAULT: usize = 65;
    /// The signal of its notification by which the driver says that there is something new.
    pub const NEWS: usize = 1 << 0;
    /// The label of the network server's endpoint by which ports can be opened for programs. Those below
    /// are the TCP ports of the SSH server and the shell, with the console server's requests. Those
    /// above stand for what was opened, and each is used once.
    pub const OPENER: usize = 1 << 16;
    /// TCP port for the network login shell.
    pub const SHELL_PORT: usize = 23;
    /// TCP port of the SSH server, and the signal of its notification by which the network server says
    /// that something it could not do before may work now.
    pub const SSH_PORT: usize = 22;
    pub const SSH_NEWS: usize = 1 << 0;

    /// From here to `PORTS`: what programs do with ports and connections. These never wait. a1 of an
    /// answer has `DONE`, `NOT_NOW`, or an `Error`, and 256 times how many bytes or ports are in a2
    /// to a5. After `NOT_NOW`, and after a write that took less than all, the port's notification
    /// gets the signal `PORT_NEWS` once it is worth asking again.
    ///
    /// By `OPENER`: opens the TCP port in a2, and gives a capability to it.
    pub const LISTEN: usize = 66;
    /// To a port. Brings the notification that is to be signalled.
    pub const TELL: usize = 67;
    /// To a port. Gives a capability to a connection that has come.
    pub const ACCEPT: usize = 68;
    /// To a connection. Answers with up to `MOST` bytes. None are that no more will come.
    pub const READ: usize = 69;
    /// To a connection. Added to this are 256 times how many bytes, 1 to `MOST`, which are in a2 to a5.
    /// Answers with how many of them there was room for.
    pub const WRITE: usize = 70;
    /// The same, but the next request comes at once, so there is no need to send this before that.
    pub const WRITE_PART: usize = 71;
    /// To a connection. Answers with the other end's address in a2, the first of its four numbers
    /// highest, and its port in a3.
    pub const VISITOR: usize = 72;
    /// To a connection: what was written is still sent. Or to a port: all its connections are aborted.
    pub const CLOSE: usize = 73;
    /// To a connection. It ends at once, so the other end sees that something is missing.
    pub const ABORT: usize = 74;
    /// By `OPENER`: answers with the ports that something listens on, of programs or not.
    pub const PORTS: usize = 75;
    /// Answers with the board's MAC address, the first of its six numbers highest.
    pub const MAC: usize = 76;

    /// Client-side networking for programs (`run --net`), starting at 80. All requests are
    /// non-blocking and use the same `DONE` / `NOT_NOW` / `Error` convention as above. After
    /// `NOT_NOW`, the client's notification (registered with `TELL`) gets `CLIENT_NEWS` once it is
    /// worth asking again.
    ///
    /// By `OPENER`: opens a client-network capability for a program, giving it with the answer.
    /// Closing that capability closes all outbound connections, UDP sockets, and DNS queries opened
    /// through it.
    pub const OPEN_CLIENT: usize = 80;
    /// To a client. Starts an outbound TCP connection to the IPv4 address in a2 (first octet
    /// highest) and port in a3, giving a connection capability with the answer and its local port
    /// in a2. `READ`, `WRITE`, `WRITE_PART`, `VISITOR`, `CLOSE` and `ABORT` work on it just like on
    /// an accepted connection.
    pub const CONNECT: usize = 81;
    /// To a TCP connection. Answers `NOT_NOW` while its handshake is in progress, `DONE` with its
    /// local port in a2 once connected, or `Error::Closed` if refused, timed out, or closed.
    pub const CONNECTED: usize = 82;
    /// To a client. Binds a UDP socket to the local port in a2 (0 for an ephemeral port), giving a
    /// socket capability with the answer and the bound port in a2.
    pub const UDP_BIND: usize = 83;
    /// To a UDP socket. Appends 1 to `MOST` bytes (count * 256 in a1, bytes in a2 to a5) to the
    /// socket's outgoing datagram buffer, up to 1,472 bytes.
    pub const UDP_SEND_PART: usize = 84;
    /// To a UDP socket. Sends the staged datagram (plus 0 to `UDP_INLINE` bytes in a4 to a5, with
    /// `count * 256` in a1) to the IPv4 address in a2 and port in a3. Answers `NOT_NOW` if the
    /// outgoing queue is full, or `DONE` with 256 times the total datagram length.
    pub const UDP_SEND: usize = 85;
    /// To a UDP socket. Pops the next received datagram into the socket's read buffer. Answers
    /// `NOT_NOW` if none has arrived, or `DONE` with 256 times its length, the sender's IPv4
    /// address in a2, and its port in a3. Read its bytes with `READ` (up to `MOST` per call).
    pub const UDP_RECV: usize = 86;
    /// To a client. Appends 1 to `MOST` bytes (count * 256 in a1, bytes in a2 to a5) to the
    /// staged domain name for the next `DNS_RESOLVE`, up to 253 bytes.
    pub const DNS_NAME: usize = 87;
    /// To a client. Appends 0 to `MOST` final bytes of the domain name (count * 256 in a1, bytes
    /// in a2 to a5) and starts resolving it to an IPv4 address, giving a DNS query capability with
    /// the answer.
    pub const DNS_RESOLVE: usize = 88;
    /// To a DNS query. Answers `NOT_NOW` while pending, `DONE` with the resolved IPv4 address in
    /// a2 (first octet highest) once resolved, or an `Error` on failure. Consumes the query when
    /// complete.
    pub const DNS_POLL: usize = 89;

    pub const MOST: usize = 32;
    pub const UDP_INLINE: usize = 16;
    pub const PORT_NEWS: usize = 1 << 0;
    pub const CLIENT_NEWS: usize = 1 << 1;
    pub const DONE: usize = 1;
    pub const NOT_NOW: usize = 2;

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    #[repr(usize)]
    pub enum Error {
        /// By either end, or with its port.
        Closed = 3,
        /// Something has this port.
        Busy = 4,
        /// Ports, connections, sockets, or queries are full.
        TooMany = 5,
        /// There is no port with this number.
        BadPort = 6,
        /// The capability is to something else.
        WrongKind = 7,
        /// The destination address is invalid or unreachable.
        BadAddress = 8,
        /// The board has no IP address or DNS server yet.
        NoAddress = 9,
        /// The datagram or domain name is too long.
        TooLarge = 10,
        /// The domain name is not valid.
        BadName = 11,
        /// The domain name does not exist or has no IPv4 record.
        NotFound = 12,
        /// The request timed out.
        Timeout = 13,
        /// The remote server reported a failure.
        Failed = 14,
    }

    impl Error {
        pub const ALL: [Self; 12] = [
            Self::Closed,
            Self::Busy,
            Self::TooMany,
            Self::BadPort,
            Self::WrongKind,
            Self::BadAddress,
            Self::NoAddress,
            Self::TooLarge,
            Self::BadName,
            Self::NotFound,
            Self::Timeout,
            Self::Failed,
        ];
    }
}

/// What the entropy server is asked, in a1. It answers anything else with 0.
pub mod entropy {
    /// Answers with 32, and that many random bytes in a2 to a5, or with 0 if too few of the ring
    /// oscillators are good. In the first 0.2 s or so after its start this waits.
    pub const RANDOM: usize = 7;
    /// Answers with 1, how many ring oscillators are good in a2, how many there are in a3, and the
    /// fewest needed for random numbers in a4.
    pub const STATUS: usize = 9;
}

/// What the driver of the SD card is asked, in a1. It answers anything else with 0, and what it could do
/// with `DONE`. Sectors have 512 bytes, and go by the memory `slot::SECTORS`, from its start.
pub mod card {
    /// Sets up the card that is in the slot, if there was an error since the last time. Answers in a2
    /// with how many sectors it has. After an error other than `MEDIA`, nothing else works before this.
    pub const START: usize = 1;
    /// a2 has the first sector, and a3 how many, up to `MOST`.
    pub const READ: usize = 2;
    pub const WRITE: usize = 3;
    /// Returns once all that was written is there for good.
    pub const FLUSH: usize = 4;
    pub const MOST: usize = 8;
    pub const DONE: usize = 1;
    /// A sector could not be read, though the card itself still answers.
    pub const MEDIA: usize = 2;
}

/// What the file server is asked. It sees by the label of the capability which directory or file it is
/// about, and gives another one with some answers.
///
/// a1 has the request, 256 times how many bytes are in a2 to a5, up to `MOST`, and 65536 times what
/// applies of `READ_ONLY` and `LIMITED`. The answer has `DONE` in a1, or an `Error`, or 0 if that
/// was no request, and 256 times how many bytes are in a2 to a5.
///
/// Bytes with a request to a directory are a name in it, or the end of one. It can have several parts
/// with `/` between them, but no `..`. So nothing that is not in the directory has a name.
pub mod files {
    pub const MOST: usize = 32;
    pub const LONGEST_NAME: usize = 255;

    /// Brings the next bytes of a name that is too long to come with the request itself.
    pub const NAME: usize = 1;
    /// These give a capability, and answer with the size of the file, in a2.
    ///
    /// To a file, to read it. Nobody can replace or remove it until it is closed.
    pub const OPEN: usize = 2;
    /// To a directory. Without a name it is another capability to the same.
    pub const OPEN_DIRECTORY: usize = 3;
    /// To a new, empty file, to write it. Nobody sees it until `COMMIT`.
    pub const CREATE: usize = 4;
    /// The same, but it begins as the file that is there.
    pub const EXTEND: usize = 5;
    pub const REMOVE: usize = 6;
    /// The name is two, with a 0 between them. A file takes the place of another at once.
    pub const RENAME: usize = 7;
    pub const MAKE_DIRECTORY: usize = 8;
    /// Of a directory. a2 has the number of an entry, or 0. Answers with that of the next one, or with 0
    /// if there is none, with its kind and size in a3 and a4, and how long its name is in a5.
    pub const LIST: usize = 9;
    pub const FILE: usize = 1;
    pub const DIRECTORY: usize = 2;
    /// Answers with bytes of the name of the entry whose number is in a2, from the place in a3.
    pub const ENTRY_NAME: usize = 10;
    /// Answers with the kind and size of what has this name, in a3 and a4, as `LIST` does. Without a name
    /// that is the directory itself.
    pub const ABOUT: usize = 11;
    /// Answers with how many 512-byte sectors the card has in a2, how many 4 KiB blocks the volume
    /// has in a3, and how many of them are free in a4.
    pub const VOLUME: usize = 12;

    /// Answers with bytes of a file from the offset in a2, as many as there are.
    pub const READ: usize = 16;
    /// Adds bytes to the end of a new file.
    pub const WRITE: usize = 17;
    /// Makes that visible under its name, in place of an old one, and closes it. After an error it is
    /// still open.
    pub const COMMIT: usize = 18;
    /// Of anything that was opened, with all that was opened through it. A new file is then forgotten.
    pub const CLOSE: usize = 19;
    /// Attaches a caller-owned 4 KiB `FRAME` capability (`READ | WRITE`) to an open file for bulk
    /// `READ_BUFFER` / `WRITE_BUFFER` transfers. Freed automatically when the file is closed.
    pub const SET_BUFFER: usize = 20;
    /// Reads up to a3 bytes (`1..=BUFFER_SIZE`) at offset a2 into the attached buffer; answers `[DONE, count, ...]`.
    pub const READ_BUFFER: usize = 21;
    /// Appends a2 bytes (`1..=BUFFER_SIZE`) from the attached buffer; answers `[DONE, ...]`.
    pub const WRITE_BUFFER: usize = 22;
    pub const BUFFER_SIZE: usize = 4096;

    /// With `OPEN_DIRECTORY`: nothing can be changed by way of it.
    pub const READ_ONLY: usize = 1 << 0;
    /// The same: only `MOST_OPEN` things can be open through it.
    pub const LIMITED: usize = 1 << 1;
    pub const MOST_OPEN: usize = 8;

    /// The labels up to this stand for the root of the volume. Each shell has another, as names are
    /// gathered for each.
    pub const LAST_ROOT: usize = 8;

    pub const DONE: usize = 1;

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    #[repr(usize)]
    pub enum Error {
        /// It was closed, or what it was opened through.
        Closed = 2,
        /// The card cannot be read or written, or is not there any more. All that was open is closed.
        Failed = 3,
        /// What is on the card is not as it should be.
        Damaged = 4,
        NotFound = 5,
        BadName = 6,
        /// Of files and directories, or of those to read and those to write.
        WrongKind = 7,
        ReadOnly = 8,
        /// Something else has it open.
        Busy = 9,
        AlreadyExists = 10,
        NotEmpty = 11,
        /// There is no room on the card.
        Full = 12,
        TooLarge = 13,
        TooManyOpen = 14,
        /// There would be more than 32 directories in each other.
        TooDeep = 15,
    }

    impl Error {
        pub const ALL: [Self; 14] = [
            Self::Closed,
            Self::Failed,
            Self::Damaged,
            Self::NotFound,
            Self::BadName,
            Self::WrongKind,
            Self::ReadOnly,
            Self::Busy,
            Self::AlreadyExists,
            Self::NotEmpty,
            Self::Full,
            Self::TooLarge,
            Self::TooManyOpen,
            Self::TooDeep,
        ];
    }
}

/// What the kernel puts into the page of `slot::HARDWARE` at boot. Every field is a word so there
/// is no padding and any bit pattern is valid to read from a mapped frame.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hardware {
    /// Machine ISA CSR (`misa`), read on core 0 at boot.
    pub misa: usize,
    /// Machine identification CSRs (`mvendorid`, `marchid`, `mimpid`).
    pub mvendorid: usize,
    pub marchid: usize,
    pub mimpid: usize,
    /// How many cores came up at boot.
    pub cores: usize,
    /// Paging mode from `satp` (8 for Sv39).
    pub satp_mode: usize,
    /// Bits of `hardware`.
    pub flags: usize,
    /// Ticks of `time` in a second (`TIME_HZ`).
    pub time_hz: usize,
    /// Physical RAM base, size in bytes, page size in bytes, and pages left for programs at boot.
    pub ram_base: usize,
    pub ram_size: usize,
    pub page_size: usize,
    pub free_pages: usize,
}

/// Bits of `Hardware::flags`.
pub mod hardware {
    /// The core supports Zimt 4-bit memory tagging.
    pub const MEMORY_TAGGING: usize = 1 << 0;
    /// The board has the 32-byte secret page at `0x100b_0000`.
    pub const BOARD_SECRET: usize = 1 << 1;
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
    /// Not now, but maybe later. No operation returns this now.
    WouldBlock = 6,
    /// What the call was waiting for was taken away.
    Gone = 7,
    /// A signal ended the wait. a1 has all that there were.
    Signalled = 8,
    /// There is too little left of what the object is to be made of, or of the pages that an
    /// address space has for its tables.
    NoMemory = 9,
}

impl Error {
    pub const ALL: [Self; 9] = [
        Self::BadSlot,
        Self::WrongKind,
        Self::NoRight,
        Self::BadArgument,
        Self::SlotInUse,
        Self::WouldBlock,
        Self::Gone,
        Self::Signalled,
        Self::NoMemory,
    ];
}
