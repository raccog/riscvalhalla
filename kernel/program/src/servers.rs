use super::*;

/// Leaves this program only the right to call by the endpoint in this slot, once a server can receive
/// from it. A call then ends if the server does, and does not wait for this program.
fn only_call(endpoint: usize) -> Result<(), Error> {
    const SPARE: usize = 16;
    copy(SPARE, endpoint, right::SEND)?;
    delete(endpoint)?;
    move_slot(endpoint, SPARE).map(|_| ())
}

/// Gives the second program what the console server needs, and starts it.
pub fn start_console_server() -> Result<(), Error> {
    for (slot, rights) in [
        (slot::ENDPOINT, right::RECEIVE),
        (slot::UART, right::READ | right::WRITE),
        (slot::UART_IRQ, right::CONTROL),
        (slot::NOTIFICATION, right::SIGNAL | right::WAIT),
    ] {
        copy_into(slot::SECOND_CAP_TABLE, slot, slot, rights)?;
    }
    only_call(slot::ENDPOINT)?;
    start(slot::SECOND_THREAD).map(|_| ())
}

/// The same for the third program and the Ethernet driver, or what simulates one. It can print too.
/// That one has no use for the controller, but nothing here knows which of them it is.
pub fn start_ethernet_driver() -> Result<(), Error> {
    give_console(slot::THIRD_CAP_TABLE, slot::THIRD_THREAD)?;
    for (slot, rights) in [
        (slot::ETHERNET_ENDPOINT, right::RECEIVE),
        (slot::ETHERNET, right::READ | right::WRITE),
        (slot::ETHERNET_IRQ, right::CONTROL),
        (slot::ETHERNET_NOTIFICATION, right::SIGNAL | right::WAIT),
        (slot::FRAMES, right::READ | right::WRITE),
        (slot::NETWORK_NOTIFICATION, right::SIGNAL),
    ] {
        copy_into(slot::THIRD_CAP_TABLE, slot, slot, rights)?;
    }
    only_call(slot::ETHERNET_ENDPOINT)?;
    start(slot::THIRD_THREAD).map(|_| ())
}

/// Gives the program with this table and thread what the entropy server needs, and starts it.
pub fn start_entropy_server(table: usize, thread: usize) -> Result<(), Error> {
    for (slot, rights) in [
        (slot::ENTROPY_ENDPOINT, right::RECEIVE),
        (slot::ENTROPY, right::READ | right::WRITE),
        (slot::ENTROPY_NOTIFICATION, right::SIGNAL | right::WAIT),
    ] {
        copy_into(table, slot, slot, rights)?;
    }
    only_call(slot::ENTROPY_ENDPOINT)?;
    start(thread).map(|_| ())
}

/// The same for the fourth program and the network server, if the driver is still there. Returns
/// whether it is. Without it, all calls to the network server end with `Gone`. With the IP stack it
/// asks the entropy server, which has to be started before.
pub fn start_network_server() -> Result<bool, Error> {
    match call(slot::ETHERNET_ENDPOINT, [ethernet::ADDRESS, 0, 0, 0, 0]) {
        Ok(_) => {}
        Err(Error::Gone) => {
            only_call(slot::NETWORK_ENDPOINT)?;
            return Ok(false);
        }
        Err(error) => return Err(error),
    }
    give_console(slot::FOURTH_CAP_TABLE, slot::FOURTH_THREAD)?;
    for (slot, rights) in [
        // It makes the capabilities to ports and connections of this.
        (slot::NETWORK_ENDPOINT, right::SEND | right::RECEIVE),
        (slot::NETWORK_NOTIFICATION, right::SIGNAL | right::WAIT),
        (slot::FRAMES, right::READ | right::WRITE),
        (slot::ETHERNET_ENDPOINT, right::SEND),
        (slot::ETHERNET_NOTIFICATION, right::SIGNAL),
        (slot::ENTROPY_ENDPOINT, right::SEND),
    ] {
        copy_into(slot::FOURTH_CAP_TABLE, slot, slot, rights)?;
    }
    only_call(slot::NETWORK_ENDPOINT)?;
    start(slot::FOURTH_THREAD).map(|_| true)
}

/// Makes what the driver of the SD card and the file server need beside what the kernel has made, gives
/// it to the ninth program and the tenth, and starts them. The driver ends if there is no card. Then
/// the file server is not started, and all calls to it end with `Gone`. Returns whether it is there.
pub fn start_file_server() -> Result<bool, Error> {
    // What the file server knows of the volume, and some for the kernel's tables.
    const MEMORY_PAGES: usize = (2 << 20) >> 12;
    const MEMORY: usize = 16;
    use abi::kind;
    for (slot, kind) in [
        (slot::CARD_ENDPOINT, kind::ENDPOINT),
        (slot::CARD_NOTIFICATION, kind::NOTIFICATION),
        (slot::SECTORS, kind::FRAME),
        (slot::FILES_ENDPOINT, kind::ENDPOINT),
    ] {
        retype(slot::UNTYPED, kind, slot, 1)?;
    }
    give_console(slot::NINTH_CAP_TABLE, 9)?;
    for (slot, rights) in [
        (slot::CARD_ENDPOINT, right::RECEIVE),
        (slot::CARD, right::READ | right::WRITE),
        (slot::CARD_NOTIFICATION, right::WAIT),
        (slot::SECTORS, right::READ | right::WRITE),
    ] {
        copy_into(slot::NINTH_CAP_TABLE, slot, slot, rights)?;
    }
    only_call(slot::CARD_ENDPOINT)?;
    start(slot::NINTH_THREAD)?;
    match call(slot::CARD_ENDPOINT, [abi::card::START, 0, 0, 0, 0]) {
        Ok(_) => {}
        Err(Error::Gone) => {
            only_call(slot::FILES_ENDPOINT)?;
            return Ok(false);
        }
        Err(error) => return Err(error),
    }

    give_console(slot::TENTH_CAP_TABLE, 10)?;
    for (slot, rights) in [
        (slot::CARD_ENDPOINT, right::SEND),
        (slot::SECTORS, right::READ | right::WRITE),
        // It makes the capabilities to files of this.
        (slot::FILES_ENDPOINT, right::SEND | right::RECEIVE),
    ] {
        copy_into(slot::TENTH_CAP_TABLE, slot, slot, rights)?;
    }
    retype(slot::UNTYPED, kind::UNTYPED, MEMORY, MEMORY_PAGES)?;
    let memory = [slot::FILES_MEMORY, MEMORY, 0, 0];
    table(operation::CAP_TABLE_MOVE, slot::TENTH_CAP_TABLE, memory)?;
    only_call(slot::FILES_ENDPOINT)?;
    start(slot::TENTH_THREAD).map(|_| true)
}

/// Gives the eighth program what the SSH server needs, among it the page with the board's secret, which
/// this program does not have any more then, and starts it. The entropy server and the network server
/// have to be started before.
pub fn start_ssh_server() -> Result<(), Error> {
    const LABELLED: usize = 16;
    const TABLE: usize = slot::EIGHTH_CAP_TABLE;
    give_console(TABLE, slot::EIGHTH_THREAD)?;
    label(
        LABELLED,
        slot::NETWORK_ENDPOINT,
        right::SEND,
        abi::network::SSH_PORT,
    )?;
    copy_into(TABLE, slot::SSH_PORT, LABELLED, right::SEND)?;
    delete(LABELLED)?;
    for (slot, rights) in [
        (slot::SSH_ENDPOINT, right::RECEIVE),
        (slot::SSH_NOTIFICATION, right::SIGNAL | right::WAIT),
        (slot::ENTROPY_ENDPOINT, right::SEND),
    ] {
        copy_into(TABLE, slot, slot, rights)?;
    }
    copy_into(
        slot::FOURTH_CAP_TABLE,
        slot::SSH_NOTIFICATION,
        slot::SSH_NOTIFICATION,
        right::SIGNAL,
    )?;
    // Two 4 KiB shared pages for bulk SSH transfers: network <-> ssh-server, and ssh-server <-> ssh-shell.
    let rw = right::READ | right::WRITE;
    retype(slot::UNTYPED, abi::kind::FRAME, LABELLED, 1)?;
    copy_into(slot::FOURTH_CAP_TABLE, slot::SSH_NET_BUFFER, LABELLED, rw)?;
    copy_into(TABLE, slot::SSH_NET_BUFFER, LABELLED, rw)?;
    delete(LABELLED)?;
    retype(slot::UNTYPED, abi::kind::FRAME, LABELLED, 1)?;
    copy_into(TABLE, slot::SSH_SHELL_BUFFER, LABELLED, rw)?;
    copy_into(slot::SIXTH_CAP_TABLE, slot::TERMINAL_BUFFER, LABELLED, rw)?;
    delete(LABELLED)?;
    let secret = [slot::SECRET, slot::SECRET, 0, 0];
    match table(operation::CAP_TABLE_MOVE, TABLE, secret) {
        // Not every board has that page.
        Ok(_) | Err(Error::BadSlot) => {}
        Err(error) => return Err(error),
    }
    only_call(slot::SSH_ENDPOINT)?;
    start(slot::EIGHTH_THREAD).map(|_| ())
}

/// Lets a program print, with this label.
fn give_console(table: usize, number: usize) -> Result<(), Error> {
    const LABELLED: usize = 17;
    label(LABELLED, slot::ENDPOINT, right::SEND, number)?;
    copy_into(table, slot::ENDPOINT, LABELLED, right::SEND)?;
    delete(LABELLED).map(|_| ())
}

/// The same for the fifth program and the shell, on the serial line.
pub fn start_shell() -> Result<(), Error> {
    start_shell_instance(
        slot::FIFTH_CAP_TABLE,
        slot::FIFTH_THREAD,
        slot::FIFTH_NOTIFICATION,
        slot::ENDPOINT,
        4,
        1,
    )
}

/// The same for the sixth program and the shell, by way of the SSH server.
pub fn start_ssh_shell() -> Result<(), Error> {
    start_shell_instance(
        slot::SIXTH_CAP_TABLE,
        slot::SIXTH_THREAD,
        slot::SIXTH_NOTIFICATION,
        slot::SSH_ENDPOINT,
        5,
        2,
    )
}

/// The same for the sixth program and the shell, over the network on TCP port 23.
pub fn start_network_shell() -> Result<(), Error> {
    start_shell_instance(
        slot::SIXTH_CAP_TABLE,
        slot::SIXTH_THREAD,
        slot::SIXTH_NOTIFICATION,
        slot::NETWORK_ENDPOINT,
        abi::network::SHELL_PORT,
        2,
    )
}

fn start_shell_instance(
    table: usize,
    thread: usize,
    notification: usize,
    terminal_endpoint: usize,
    terminal_label: usize,
    files_label: usize,
) -> Result<(), Error> {
    const LABELLED: usize = 16;
    // Enough for a program of some megabytes, and one shell cannot take it from the other.
    const PAGES: usize = (16 << 20) >> 12;
    retype(slot::UNTYPED, abi::kind::UNTYPED, LABELLED, PAGES)?;
    let memory = [slot::MEMORY, LABELLED, 0, 0];
    self::table(operation::CAP_TABLE_MOVE, table, memory)?;
    copy_into(table, slot::RANDOM, slot::ENTROPY_ENDPOINT, right::SEND)?;
    copy_into(table, slot::HARDWARE, slot::HARDWARE, right::READ)?;
    for (to, from, number) in [
        (slot::ENDPOINT, terminal_endpoint, terminal_label),
        (slot::NETWORK, slot::NETWORK_ENDPOINT, abi::network::OPENER),
        (slot::FILES, slot::FILES_ENDPOINT, files_label),
    ] {
        label(LABELLED, from, right::SEND, number)?;
        copy_into(table, to, LABELLED, right::SEND)?;
        delete(LABELLED)?;
    }
    copy_into(table, slot::SHELL_NOTIFICATION, notification, right::WAIT)?;
    start(thread).map(|_| ())
}
