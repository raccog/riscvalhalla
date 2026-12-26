//! The console server: it drives the serial line, and prints and reads for others, as
//! `abi::console` says. It waits in one place, for requests and for the UART's interrupt.
//!
//! A request that cannot be answered yet stays in a table, with the capability to answer it. So one
//! program can wait for a key while others print.

#![no_std]
#![no_main]

mod queue;
mod uart;

use abi::{DEVICES, console, right, slot};
use program::{
    Message, Received, acknowledge, bind_irq, bind_thread, bytes, exit, map, move_slot, receive,
    reply, reply_and_receive, words,
};
use queue::Queue;
use uart::Uart;

/// Where the capability to answer comes, and from which slot on those are that wait.
const REPLY: usize = 16;
const WAITING: usize = 24;
/// How many answers can wait. A request beyond that is answered with 0.
const MOST_WAITING: usize = 8;

#[derive(Clone, Copy)]
enum Request {
    /// These bytes, and how many.
    Print([u8; console::MOST], usize),
    Read,
}

struct Server {
    uart: Uart,
    to_send: Queue<1024>,
    typed: Queue<256>,
    /// The oldest is first, and has no gaps before it. Each has the slot to answer by.
    waiting: [Option<(Request, usize)>; MOST_WAITING],
}

program::version!();

#[unsafe(no_mangle)]
extern "C" fn _start() -> ! {
    let ready = map(slot::UART, DEVICES.start, right::READ | right::WRITE)
        .and_then(|()| bind_thread(slot::NOTIFICATION))
        .and_then(|()| bind_irq(slot::UART_IRQ, slot::NOTIFICATION, 0));
    if ready.is_err() {
        exit(2)
    }
    let mut server = Server {
        // SAFETY: the UART is mapped there now, and only this uses it.
        uart: unsafe { Uart::new(DEVICES.start) },
        to_send: Queue::new(),
        typed: Queue::new(),
        waiting: [None; MOST_WAITING],
    };
    let mut received = receive(slot::ENDPOINT, REPLY);
    loop {
        let answer = match received {
            Ok(Received::Message(message, label)) => server.request(message, label),
            // There is only the one.
            Ok(Received::Signals(_)) => {
                server.serve_uart();
                let _ = acknowledge(slot::UART_IRQ);
                None
            }
            // What it needs was taken away.
            Err(_) => exit(1),
        };
        received = match answer {
            Some(answer) => reply_and_receive(REPLY, answer, slot::ENDPOINT),
            None => receive(slot::ENDPOINT, REPLY),
        };
    }
}

fn number(answer: usize) -> Message {
    [answer, 0, 0, 0, 0]
}

impl Server {
    /// Returns the answer, or none if it has to wait.
    fn request(&mut self, [request, words @ ..]: Message, label: usize) -> Option<Message> {
        let request = match (request % 256, request / 256) {
            (console::PRINT, count @ 1..=console::MOST) => Request::Print(bytes(words), count),
            (console::READ, 0) => Request::Read,
            (console::LABEL, 0) => return Some(number(label)),
            // Somebody is always there, but shows nothing.
            (console::ACCEPT, 0) => return Some(number(console::SHOWS_NOTHING)),
            (console::CLOSE, 0) => {
                while self.typed.pop().is_some() {}
                self.end_reads();
                return Some(number(1));
            }
            _ => return Some(number(0)),
        };
        // Those of one kind are answered in the order in which they came.
        let is_print = |request: &Request| matches!(request, Request::Print(..));
        let same = |(other, _): &(Request, usize)| is_print(other) == is_print(&request);
        if !self.waiting.iter().flatten().any(same)
            && let Some(answer) = self.try_to_answer(request)
        {
            self.send();
            return Some(answer);
        }
        let Some(place) = self.waiting.iter().position(Option::is_none) else {
            return Some(number(0));
        };
        let in_use = |slot: &usize| self.waiting.iter().flatten().any(|(_, by)| by == slot);
        let mut slots = WAITING..WAITING + MOST_WAITING;
        let slot = slots.find(|slot| !in_use(slot))?;
        if move_slot(slot, REPLY).is_err() {
            return Some(number(0));
        }
        self.waiting[place] = Some((request, slot));
        None
    }

    /// Whoever reads for a session that is over would else get what is typed in the next.
    fn end_reads(&mut self) {
        for waiting in &mut self.waiting {
            if let Some((_, slot)) =
                waiting.take_if(|(request, _)| matches!(request, Request::Read))
            {
                let _ = reply(slot, number(0));
            }
        }
    }

    fn try_to_answer(&mut self, request: Request) -> Option<Message> {
        match request {
            Request::Print(bytes, count) => {
                if self.to_send.room() < count {
                    return None;
                }
                for &byte in &bytes[..count] {
                    // On the board, tools/board.py takes these two for the end of the program.
                    if !matches!(byte, 0x04 | 0x15) {
                        self.to_send.push(byte);
                    }
                }
                Some(number(count))
            }
            Request::Read => {
                let mut bytes = [0; console::MOST];
                let mut count = 0;
                while count < bytes.len()
                    && let Some(byte) = self.typed.pop()
                {
                    bytes[count] = byte;
                    count += 1;
                }
                let [a, b, c, d] = words(&bytes);
                (count > 0).then_some([count, a, b, c, d])
            }
        }
    }

    /// Does what the UART interrupts for, and answers who waited for that.
    fn serve_uart(&mut self) {
        while let Some(byte) = self.uart.receive() {
            // What nobody reads is lost once this is full, as it would be in the UART.
            if self.typed.room() > 0 {
                self.typed.push(byte);
            }
        }
        self.send();
        let mut kept = [None; MOST_WAITING];
        let mut count = 0;
        // Whether one that prints, and one that reads, has to wait on.
        let mut stuck = [false; 2];
        for (request, slot) in core::mem::replace(&mut self.waiting, [None; MOST_WAITING])
            .into_iter()
            .flatten()
        {
            let stuck = &mut stuck[usize::from(matches!(request, Request::Read))];
            if !*stuck && let Some(answer) = self.try_to_answer(request) {
                // Whoever asked cannot have gone, as it waits.
                let _ = reply(slot, answer);
                continue;
            }
            *stuck = true;
            kept[count] = Some((request, slot));
            count += 1;
        }
        self.waiting = kept;
        self.send();
    }

    /// Fills the UART if it is empty. It interrupts when it is so again, if there is more.
    fn send(&mut self) {
        if self.uart.can_send() {
            for _ in 0..uart::FIFO {
                let Some(byte) = self.to_send.pop() else {
                    break;
                };
                self.uart.send(byte);
            }
        }
        self.uart.interrupt_when_empty(!self.to_send.is_empty());
    }
}
