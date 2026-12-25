use crate::fake::FakeLink;
use crate::{FRAME, Link, Stack};

const MAC: [u8; 6] = [0x02, 0x72, 0x76, 0x68, 0x61, 0x37];

/// They are of an EtherType for experiments, which a stack has no answer to.
#[test]
fn takes_every_frame() {
    let mut link = FakeLink::new();
    let mut stack = Stack::new(MAC, 1);
    let mut frame = [0; FRAME];
    frame[..6].copy_from_slice(&MAC);
    frame[12..14].copy_from_slice(&[0x88, 0xb5]);
    for length in [60, 61, FRAME] {
        link.put(&frame[..length]);
    }
    stack.poll(&mut link, 0);
    assert!(link.incoming.is_empty());
    assert!(link.sent.is_empty());
}

#[test]
fn the_fake_link_keeps_the_order_and_can_be_full() {
    let mut link = FakeLink::new();
    link.put(&[1; 60]);
    link.put(&[2; 61]);
    let mut frame = [0; FRAME];
    assert_eq!(link.receive(&mut frame), Some(60));
    assert_eq!(frame[..60], [1; 60]);
    assert_eq!(link.receive(&mut frame), Some(61));
    assert_eq!(link.receive(&mut frame), None);
    link.room = 1;
    assert!(link.send(&[3; 60]));
    assert!(!link.send(&[4; 60]));
    assert_eq!(link.sent, [[3; 60]]);
}
