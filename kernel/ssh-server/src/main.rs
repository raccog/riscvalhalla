//! The SSH server, between the network server and a login shell, which cannot tell it from the console
//! server. `ssh/` has the protocol. This has the connection, one at a time, the random numbers, the
//! host key, and the clock: it waits in one place, for the shell, for news from the network server,
//! and for its timer.

#![no_std]
#![no_main]

mod random;
mod shell;

use core::fmt::Write;

use abi::{DEVICES, TIME_HZ, console, right, slot};
use program::{Server, bind_thread, bytes, call, delete, exit, map, set_timer, time, unmap};
use shell::{Outcome, Shell};
use ssh::public_key::PublicKey;
use ssh::{BUFFER, Ended, HostKey, Session, fingerprint, host_key, host_key_of};

/// Who may log in. build.rs makes it.
static ALLOWED: &[PublicKey] = include!(concat!(env!("OUT_DIR"), "/keys.rs"));

const _: () = assert!(ssh::LONGEST_COMMAND == console::LONGEST_COMMAND);

/// A visitor has so long to log in and to ask for a shell, or one who says nothing would keep out all
/// others.
const TIME_TO_LOG_IN: usize = 30 * TIME_HZ;
/// And so long to take what is left and to hang up once the shell has ended.
const TIME_TO_LEAVE: usize = 5 * TIME_HZ;

const NEVER: usize = usize::MAX;

/// Mapped 4 KiB shared pages: one with the network server, one with the SSH login shell.
const NET_BUF_VA: usize = DEVICES.start + 4096;
pub(crate) const SHELL_BUF_VA: usize = DEVICES.start + 2 * 4096;

program::version!();

#[unsafe(no_mangle)]
extern "C" fn _start() -> ! {
    if bind_thread(slot::SSH_NOTIFICATION).is_err() {
        exit(2)
    }
    let Some(random) = random::fresh() else {
        let _ = writeln!(Server, "SSH does not start, as there are no random numbers");
        exit(1)
    };
    let (key, origin) = match board_secret() {
        Some(secret) => (host_key_of(&secret), "from the board's secret"),
        None => (
            host_key(&random),
            "a new one at each start, as the board has no secret",
        ),
    };
    if map(slot::SSH_NET_BUFFER, NET_BUF_VA, right::READ | right::WRITE).is_err()
        || map(
            slot::SSH_SHELL_BUFFER,
            SHELL_BUF_VA,
            right::READ | right::WRITE,
        )
        .is_err()
    {
        exit(2)
    }
    // This opens the port. Nobody can have come yet, but whoever reads the line below may do so at
    // once, and would be refused.
    let _ = call(slot::SSH_PORT, [console::ACCEPT_NOW, 0, 0, 0, 0]);
    let _ = writeln!(
        Server,
        "the SSH host key is SHA256:{}, {origin}",
        core::str::from_utf8(&fingerprint(&key)).unwrap_or("?")
    );
    let mut shell = Shell::new();
    loop {
        wait_for_visitor(&mut shell);
        let _ = serve(&mut shell, &key);
        let _ = call(slot::SSH_PORT, [console::CLOSE, 0, 0, 0, 0]);
        // The shell may still be busy for who has left. The next is not to see that.
        while shell.is_open() {
            if shell.answer(None) == Ok(Outcome::Nothing) {
                let _ = shell.wait(None);
            }
        }
    }
}

/// None if the board has no page for it, or nothing in there. Afterwards this program cannot get at
/// it any more.
fn board_secret() -> Option<[u8; 32]> {
    map(slot::SECRET, DEVICES.start, right::READ).ok()?;
    let page = DEVICES.start as *const [usize; 4];
    // SAFETY: it is mapped there, and never changes.
    let secret = unsafe { page.read_volatile() };
    let _ = unmap(slot::SECRET);
    let _ = delete(slot::SECRET);
    (secret != [0; 4]).then(|| bytes(secret))
}

fn wait_for_visitor(shell: &mut Shell) {
    let _ = set_timer(slot::SSH_NOTIFICATION, NEVER);
    loop {
        match call(slot::SSH_PORT, [console::ACCEPT_NOW, 0, 0, 0, 0]) {
            Ok([0, ..]) => {}
            Ok(_) => return,
            // The network server has ended.
            Err(_) => exit(1),
        }
        if shell.answer(None) == Ok(Outcome::Nothing) {
            let _ = shell.wait(None);
        }
    }
}

/// Bytes that have come, and that the session has no room for yet.
struct Received {
    bytes: [u8; console::BUFFER],
    next: usize,
    end: usize,
}

/// Until the visitor or the shell ends it, or the time is up.
fn serve(shell: &mut Shell, key: &HostKey) -> Result<(), Ended> {
    let (mut input, mut output) = ([0; BUFFER], [0; BUFFER]);
    let mut session = Session::new(&mut input, &mut output, key, ALLOWED);
    let mut received = Received {
        bytes: [0; console::BUFFER],
        next: 0,
        end: 0,
    };
    let mut deadline = time() + TIME_TO_LOG_IN;
    // The status, once the shell has ended.
    let mut leaves_with = None;
    let mut has_exited = false;
    // After it has said that there is nothing, the network server signals when there is something.
    let mut has_news = true;
    // When the timer ends the wait, or nothing that is known.
    let mut timer = None;
    loop {
        let mut next_packet = None;
        if time() >= deadline {
            return Err(Ended);
        }
        // Before anything that could need them.
        if !random::fill() {
            let _ = writeln!(Server, "SSH: there are no more random numbers");
            return Err(Ended);
        }
        session.advance()?;
        // Also of one that is leaving. `ssh` hangs up by itself, and if this closed the connection before
        // that, while something still comes, it would say that the connection broke.
        let mut has_moved = take_input(&mut session, &mut received, &mut has_news)?;
        if leaves_with.is_none() {
            match shell.answer(Some(&mut session))? {
                Outcome::Nothing => {}
                Outcome::Something => has_moved = true,
                Outcome::Closed(status) => {
                    leaves_with = Some(status);
                    deadline = time() + TIME_TO_LEAVE;
                }
            }
            if shell.is_open() {
                deadline = NEVER;
                let (has_sent, again) = shell.send(&mut session)?;
                has_moved |= has_sent;
                next_packet = again;
            }
        }
        if let Some(status) = leaves_with
            && !has_exited
        {
            // Or `ssh` would take it for a connection that broke.
            has_exited = session.exit(status)?;
            has_moved |= has_exited;
        }
        has_moved |= send_output(&mut session)?;
        if has_moved {
            continue;
        }
        let wake = next_packet.map_or(deadline, |at| at.min(deadline));
        if timer != Some(wake) {
            timer = Some(wake);
            let _ = set_timer(slot::SSH_NOTIFICATION, wake);
        }
        let (signalled, outcome) = shell.wait(leaves_with.is_none().then_some(&mut session))?;
        if signalled {
            has_news = true;
            timer = None;
        } else if let Outcome::Closed(status) = outcome {
            leaves_with = Some(status);
            deadline = time() + TIME_TO_LEAVE;
        }
    }
}

/// At most until a packet is complete. Returns whether there was anything.
fn take_input(
    session: &mut Session,
    received: &mut Received,
    has_news: &mut bool,
) -> Result<bool, Ended> {
    let mut has_moved = false;
    while session.can_receive() {
        if received.next < received.end {
            let taken = session.receive(&received.bytes[received.next..received.end])?;
            if taken == 0 {
                break;
            }
            received.next += taken;
            has_moved = true;
            continue;
        }
        if !*has_news {
            break;
        }
        let answer = call(slot::SSH_PORT, [console::READ_BUFFER, console::BUFFER, 0, 0, 0]);
        let [count, ..] = answer.map_err(|_| Ended)?;
        match count {
            0 => {
                *has_news = false;
                break;
            }
            1..=console::BUFFER => {
                // SAFETY: `NET_BUF_VA` is mapped READ|WRITE and the network server has finished writing.
                let net_buf =
                    unsafe { core::slice::from_raw_parts(NET_BUF_VA as *const u8, count) };
                let taken = session.receive(net_buf)?;
                if taken < count {
                    let rest = count - taken;
                    received.bytes[..rest].copy_from_slice(&net_buf[taken..count]);
                    received.next = 0;
                    received.end = rest;
                }
                if taken == 0 {
                    break;
                }
                has_moved = true;
            }
            _ => return Err(Ended),
        }
    }
    Ok(has_moved)
}

/// As much as there is room for. Returns whether that was anything.
fn send_output(session: &mut Session) -> Result<bool, Ended> {
    let mut has_moved = false;
    loop {
        let data = session.to_send();
        let part = &data[..data.len().min(console::BUFFER)];
        if part.is_empty() {
            return Ok(has_moved);
        }
        let more = usize::from(part.len() < data.len());
        // SAFETY: `NET_BUF_VA` is mapped READ|WRITE and the network server reads it only during `call`.
        unsafe {
            core::slice::from_raw_parts_mut(NET_BUF_VA as *mut u8, part.len())
                .copy_from_slice(part);
        }
        let answer = call(slot::SSH_PORT, [console::PRINT_BUFFER, part.len(), more, 0, 0])
            .map_err(|_| Ended)?;
        let count = answer[0];
        if count > part.len() {
            return Err(Ended);
        }
        let is_full = count < part.len();
        session.sent(count);
        has_moved |= count > 0;
        if is_full {
            return Ok(has_moved);
        }
    }
}
