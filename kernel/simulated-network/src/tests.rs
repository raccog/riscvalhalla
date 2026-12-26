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
