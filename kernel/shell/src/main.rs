//! The login shell: it asks for the password, and then runs commands, for one visitor after the
//! other. By what it reads and prints is up to whoever starts it.

#![no_std]
#![no_main]

mod commands;
mod hardware;
mod inbox;
mod run;
mod sent;
mod terminal;

use core::fmt::Write;

use abi::{TIME_HZ, slot};
use commands::Next;
use inbox::Inbox;
use password::Kept;
use program::{Server, bind_thread, exit, print, set_timer, time, wait};
use sent::Sent;
use terminal::{Ended, LONGEST, Terminal, Typing};

/// None if the kernel was built without a password. build.rs makes it.
static PASSWORD: Option<Kept> = include!(concat!(env!("OUT_DIR"), "/kept.rs"));
const _: () = assert!(password::LONGEST <= LONGEST);

const ATTEMPTS: usize = 3;

program::version!();

#[unsafe(no_mangle)]
extern "C" fn _start() -> ! {
    if bind_thread(slot::SHELL_NOTIFICATION).is_err() {
        exit(2)
    }
    let Ok(inbox) = Inbox::new().and_then(|inbox| run::prepare().map(|()| inbox)) else {
        exit(2)
    };
    let mut sent = Sent::new();
    let mut terminal = Terminal::new(inbox);
    let mut line = [0; LONGEST];
    loop {
        // None if the server has gone. A visitor may leave at any time, and the next is served.
        let Some(length) = terminal.accept(&mut line) else {
            exit(1)
        };
        let status = match terminal.is_commanded {
            true => match commands::run(&mut terminal, &mut sent, &line[..length]) {
                Ok(Next::Prompt(status)) => status,
                Ok(Next::Exit) | Err(Ended) => 0,
            },
            false => {
                let _ = serve(&mut terminal, &mut sent, &mut line);
                0
            }
        };
        terminal.close(status);
    }
}

/// With a prompt.
fn serve(terminal: &mut Terminal, sent: &mut Sent, line: &mut [u8; LONGEST]) -> Result<(), Ended> {
    if terminal.logged_in {
        let _ = writeln!(Server, "help has the commands");
    } else if let Some(password) = &PASSWORD {
        let allowed = log_in(terminal, password, line);
        // It has no business in memory any more.
        core::hint::black_box(&mut *line).fill(0);
        if !allowed? {
            return Ok(());
        }
        let _ = writeln!(Server, "help has the commands");
    }
    loop {
        let _ = print(b"> ");
        let read = terminal.line(line, Typing::Shown)?;
        if read.cut {
            let _ = writeln!(Server, "only the first {LONGEST} bytes of that count");
        }
        if let Next::Exit = commands::run(terminal, sent, &line[..read.length])? {
            return Ok(());
        }
    }
}

fn log_in(
    terminal: &mut Terminal,
    password: &Kept,
    line: &mut [u8; LONGEST],
) -> Result<bool, Ended> {
    for _ in 0..ATTEMPTS {
        let _ = print(b"password: ");
        let read = terminal.line(line, Typing::Hidden)?;
        if password.is(&line[..read.length]) && !read.cut {
            return Ok(true);
        }
        let end = time() + TIME_HZ;
        while time() < end {
            let _ = set_timer(slot::SHELL_NOTIFICATION, end);
            let _ = wait(slot::SHELL_NOTIFICATION);
        }
        let _ = writeln!(Server, "that is not it");
    }
    Ok(false)
}
