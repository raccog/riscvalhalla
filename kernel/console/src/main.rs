//! The console server. It prints what others send it, as `abi::console` says. The kernel still
//! drives the serial line.

#![no_std]
#![no_main]

use abi::{console, slot};
use program::{Message, bytes, exit, receive, reply_and_receive, write};

/// Where the capabilities to answer come.
const REPLY: usize = 16;

#[unsafe(no_mangle)]
extern "C" fn _start() -> ! {
    let mut request = receive(slot::ENDPOINT, REPLY);
    // Until its endpoint is taken away.
    while let Ok((message, label)) = request {
        let answer = [answer(message, label), 0, 0, 0, 0];
        request = reply_and_receive(REPLY, answer, slot::ENDPOINT);
    }
    exit(1)
}

fn answer([request, words @ ..]: Message, label: usize) -> usize {
    match (request % 256, request / 256) {
        (console::PRINT, count @ 1..=console::MOST) => {
            let bytes = bytes(words);
            let parts = bytes[..count].chunks(16);
            // A part is written whole or not at all.
            parts
                .map_while(|part| write(slot::CONSOLE, part).ok())
                .sum()
        }
        (console::LABEL, 0) => label,
        _ => 0,
    }
}
