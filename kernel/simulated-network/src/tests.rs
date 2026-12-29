use std::collections::VecDeque;

use ip::{Link, Stack};

use super::*;

/// This network, and the board's IP stack on it.
struct Wire {
    network: Network,
    to_board: VecDeque<Vec<u8>>,
}

impl Link for Wire {
    fn receive(&mut self, frame: &mut [u8; FRAME]) -> Option<usize> {
        let next = self.to_board.pop_front()?;
        frame[..next.len()].copy_from_slice(&next);
        Some(next.len())
    }

    fn send(&mut self, frame: &[u8]) -> bool {
        let to_board = &mut self.to_board;
        self.network
            .take(frame, &mut |answer| to_board.push_back(answer.into()));
        true
    }
}

#[test]
fn gives_an_address_and_pings() {
    let mut wire = Wire {
        network: Network::new(),
        to_board: VecDeque::new(),
    };
    let mut stack = Stack::new([2, 1, 1, 1, 1, 1], [1; 32]);
    // Without any time to wait for a second try.
    for _ in 0..10 {
        stack.poll(&mut wire, 0);
    }
    assert_eq!(stack.address(), Some(BOARD));
    assert_eq!(stack.router(), Some(GATEWAY));
    assert_eq!(stack.subnet_mask(), Some(MASK));
    assert_eq!(wire.network.answered, 1);
    assert_eq!(stack.arp_resolve(GATEWAY, 0), Some(MAC));
}

/// Whatever comes, and however much of it.
#[test]
fn takes_any_frame() {
    let mut network = Network::new();
    let mut sent: Vec<Vec<u8>> = Vec::new();
    let mut stack = Stack::new([2, 1, 1, 1, 1, 1], [1; 32]);
    struct Keeps<'a>(&'a mut Vec<Vec<u8>>);
    impl Link for Keeps<'_> {
        fn receive(&mut self, _: &mut [u8; FRAME]) -> Option<usize> {
            None
        }
        fn send(&mut self, frame: &[u8]) -> bool {
            self.0.push(frame.into());
            true
        }
    }
    stack.poll(&mut Keeps(&mut sent), 0);
    let discover = sent.pop().unwrap();
    let mut answers = 0;
    for length in 0..=discover.len() {
        network.take(&discover[..length], &mut |_| answers += 1);
    }
    assert_eq!(answers, 1);
    let udp = ethernet::HEADER_LEN + ipv4::HEADER_LEN + udp::HEADER_LEN;
    let message = &discover[udp..];
    assert_eq!(dhcp_kind(message), Some(DISCOVER));
    for length in 0..OPTIONS + 3 {
        assert_eq!(dhcp_kind(&message[..length]), None);
    }
}

/// With a server that knows less than `web`, but closes as that does.
#[test]
fn visitors_look_at_what_they_get() {
    let mut wire = Wire {
        network: Network::new(),
        to_board: VecDeque::new(),
    };
    wire.network.visitors = Some(Visitors::new());
    let mut stack = Stack::new([2, 1, 1, 1, 1, 1], [1; 32]);
    let mut open = Vec::new();
    for now in 0..3000 {
        let Wire { network, to_board } = &mut wire;
        network.tick(&mut |frame| to_board.push_back(frame.into()));
        // They knock before it is there too.
        if now == 100 {
            assert!(stack.listen_for_program(80));
        }
        stack.poll(&mut wire, now * 20_000);
        open.extend(stack.accept(80));
        open.retain(|&visitor| {
            let mut request = [0; 100];
            let count = match stack.read(visitor, &mut request) {
                None => return true,
                Some(count) => count,
            };
            let request = str::from_utf8(&request[..count]).unwrap();
            let status = match request.split(' ').next().unwrap() {
                "POST" => 405,
                "what" => 400,
                _ if request.contains("..") => 400,
                _ if request.contains("/none") || request.contains("/a ") => 404,
                _ => 200,
            };
            let mut answer =
                format!("HTTP/1.1 {status} x\r\nContent-Length: 1000\r\n\r\n").into_bytes();
            if !request.starts_with("HEAD") {
                // One of them gets a wrong byte near the end of the test.
                let wrong = if now > 2900 { 999 } else { 1000 };
                answer.extend((0..1000).map(|at| visitors::byte(at) ^ u8::from(at == wrong)));
            }
            assert_eq!(stack.write(visitor, &answer), answer.len());
            stack.close(visitor);
            false
        });
        stack.poll(&mut wire, now * 20_000);
        let visitors = wire.network.visitors.as_ref().unwrap();
        assert!(
            now > 2900 || visitors.wrong.is_none(),
            "{:?}",
            visitors.wrong
        );
    }
    let visitors = wire.network.visitors.unwrap();
    assert!(visitors.right > 500, "{}", visitors.right);
    assert_eq!(visitors.wrong.unwrap().1, "a wrong byte");
}

/// Whatever is lost, no visitor has to wait for long until the server takes it again.
#[test]
fn visitors_come_back_after_frames_are_lost() {
    struct Lossy(Wire, u32);
    impl Lossy {
        fn loses(&mut self) -> bool {
            self.1 = self.1.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            // The network gives its address only once.
            self.0.network.board.is_some() && self.1 >> 16 & 15 == 0
        }
    }
    impl Link for Lossy {
        fn receive(&mut self, frame: &mut [u8; FRAME]) -> Option<usize> {
            loop {
                let length = self.0.receive(frame)?;
                if !self.loses() {
                    return Some(length);
                }
            }
        }
        fn send(&mut self, frame: &[u8]) -> bool {
            self.loses() || self.0.send(frame)
        }
    }
    let network = Network::new();
    let to_board = VecDeque::new();
    let mut wire = Lossy(Wire { network, to_board }, 1);
    wire.0.network.visitors = Some(Visitors::new());
    let mut stack = Stack::new([2, 1, 1, 1, 1, 1], [1; 32]);
    assert!(stack.listen_for_program(80));
    let mut last = [None; 3];
    // Five minutes.
    for now in 0..15_000_u64 {
        let Wire { network, to_board } = &mut wire.0;
        network.tick(&mut |frame| to_board.push_back(frame.into()));
        stack.poll(&mut wire, now * 20_000);
        while let Some(visitor) = stack.accept(80) {
            let (_, port) = stack.peer(visitor).unwrap();
            last[usize::from(port - 50_000)] = Some(now);
            // It has not looked at what was asked, so the visitors complain, but come again.
            stack.write(visitor, b"HTTP/1.1 200 x\r\nContent-Length: 0\r\n\r\n");
            stack.close(visitor);
        }
        stack.poll(&mut wire, now * 20_000);
        for last in last.iter().flatten() {
            assert!(now - last < 15 * 50, "a visitor has waited for 15 s");
        }
    }
    assert!(last.iter().all(Option::is_some));
}
