//! The SSH server on this machine, for real clients, with a shell that sends back each line:
//!
//!     cargo run --target $(rustc --print host-tuple) -p ssh --example server -- PORT KEY.pub
//!
//! It is as the one in `ssh-server/`, but for how it gets and sends bytes.

use std::collections::VecDeque;
use std::io::{ErrorKind, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::time::{Duration, Instant};

use ssh::{BUFFER, Ended, HostKey, Session};

fn main() {
    let arguments: Vec<String> = std::env::args().collect();
    let file = std::fs::read_to_string(&arguments[2]).unwrap();
    let allowed: Vec<_> = file
        .lines()
        .map(|line| ssh::public_key::parse_line(line).unwrap())
        .collect();
    let host_key = ssh::host_key_of(&[7; 32]);
    let listener = TcpListener::bind(("127.0.0.1", arguments[1].parse().unwrap())).unwrap();
    println!(
        "SHA256:{}",
        String::from_utf8_lossy(&ssh::fingerprint(&host_key))
    );
    for stream in listener.incoming() {
        let mut stream = stream.unwrap();
        println!("{:?}", serve(&mut stream, &host_key, &allowed));
        // Closing it before all has been read would take back what was sent.
        let _ = stream.set_nonblocking(false);
        let _ = stream.set_read_timeout(Some(Duration::from_secs(1)));
        let _ = stream.shutdown(Shutdown::Write);
        while matches!(stream.read(&mut [0; 1000]), Ok(1..)) {}
    }
}

fn serve(stream: &mut TcpStream, host_key: &HostKey, allowed: &[[u8; 32]]) -> Result<(), Ended> {
    stream.set_nonblocking(true).unwrap();
    let (mut input, mut output) = ([0; BUFFER], [0; BUFFER]);
    let mut session = Session::new(&mut input, &mut output, host_key, allowed);
    let start = Instant::now();
    let (mut chunk, mut to_print, mut line) =
        (Vec::new(), VecDeque::from([b"> ".to_vec()]), Vec::new());
    let (mut leaving, mut has_exited) = (false, false);
    loop {
        session.advance()?;
        let mut moved = false;
        if chunk.is_empty() && session.can_receive() {
            let mut bytes = [0; 32];
            match stream.read(&mut bytes) {
                Ok(0) => return Ok(()),
                Ok(count) => chunk = bytes[..count].to_vec(),
                Err(error) if error.kind() == ErrorKind::WouldBlock => {}
                Err(_) => return Err(Ended),
            }
        }
        if !chunk.is_empty() {
            let taken = session.receive(&chunk)?;
            chunk.drain(..taken);
            moved |= taken > 0;
        }
        if session.has_shell() && !has_exited {
            let mut bytes = [0; 32];
            match session.read(&mut bytes)? {
                None => {}
                Some(0) => leaving = true,
                Some(count) => {
                    moved = true;
                    for &byte in &bytes[..count] {
                        line.push(byte);
                        if !matches!(byte, b'\r' | b'\n') {
                            to_print.push_back(vec![byte]);
                        } else {
                            leaving |= line.starts_with(b"exit");
                            line.splice(0..0, *b"\r\n");
                            line.extend(b"\n> ");
                            to_print.extend(line.chunks(32).map(<[u8]>::to_vec));
                            line.clear();
                        }
                    }
                }
            }
            // One piece at a time, as the board's shell has it.
            if let Some(piece) = to_print.front_mut() {
                let printed = session.write(piece)?;
                piece.drain(..printed);
                if piece.is_empty() {
                    to_print.pop_front();
                }
                moved |= printed > 0;
            }
        } else if start.elapsed() > Duration::from_secs(30) {
            return Err(Ended);
        }
        while !session.to_send().is_empty() {
            match stream.write(session.to_send()) {
                Ok(count) => session.sent(count),
                Err(error) if error.kind() == ErrorKind::WouldBlock => break,
                Err(_) => return Err(Ended),
            }
            moved = true;
        }
        if leaving && to_print.is_empty() && !has_exited {
            has_exited = session.exit(0)?;
            continue;
        }
        if has_exited && session.to_send().is_empty() {
            return Ok(());
        }
        if !moved {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}
