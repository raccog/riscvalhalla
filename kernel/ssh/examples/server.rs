//! The SSH server on this machine, for real clients, with a shell that sends back each line:
//!
//!     cargo run --target $(rustc --print host-tuple) -p ssh --example server -- PORT KEY.pub
//!
//! It is as the one in `ssh-server/`, but for how it gets and sends bytes.

use std::io::{ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream};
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
        println!("{:?}", serve(stream.unwrap(), &host_key, &allowed));
    }
}

fn serve(mut stream: TcpStream, host_key: &HostKey, allowed: &[[u8; 32]]) -> Result<(), Ended> {
    stream.set_nonblocking(true).unwrap();
    let (mut input, mut output) = ([0; BUFFER], [0; BUFFER]);
    let mut session = Session::new(&mut input, &mut output, host_key, allowed);
    let start = Instant::now();
    let (mut chunk, mut to_print, mut line) = (Vec::new(), b"> ".to_vec(), Vec::new());
    let mut leaving = false;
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
        if session.has_shell() {
            let mut bytes = [0; 32];
            match session.read(&mut bytes)? {
                None => {}
                Some(0) => leaving = true,
                Some(count) => {
                    moved = true;
                    for &byte in &bytes[..count] {
                        line.push(byte);
                        if matches!(byte, b'\r' | b'\n') {
                            leaving |= line.starts_with(b"exit");
                            to_print.extend_from_slice(b"\r\n");
                            to_print.append(&mut line);
                            to_print.extend_from_slice(b"\n> ");
                        }
                    }
                }
            }
            let printed = session.write(&to_print)?;
            to_print.drain(..printed);
            moved |= printed > 0;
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
        if leaving && to_print.is_empty() && session.to_send().is_empty() {
            return Ok(());
        }
        if !moved {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}
