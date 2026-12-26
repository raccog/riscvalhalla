use std::sync::mpsc::{Receiver, Sender, channel};

use super::*;

/// Of all lengths, and no two that follow each other are the same.
fn frame(number: usize) -> Vec<u8> {
    (0..number * 367 % (FRAME + 1))
        .map(|at| (number * 31 + at * 7) as u8)
        .collect()
}

#[test]
fn keeps_frames_as_they_are() {
    let queue = Queue::<3>::new();
    let (mut producer, mut consumer) = (Producer::new(&queue), Consumer::new(&queue));
    // One end has its bytes aligned, and then the other.
    #[repr(align(8))]
    struct Aligned([u8; FRAME + 1]);
    for offset in [0, 1] {
        for number in 0..2000 {
            let mut from = Aligned([0; FRAME + 1]);
            let sent = frame(number);
            let sent_from = &mut from.0[offset..offset + sent.len()];
            sent_from.copy_from_slice(&sent);
            assert!(producer.send(sent_from));
            let mut to = Aligned([0xa5; FRAME + 1]);
            let place: &mut [u8; FRAME] = (&mut to.0[1 - offset..][..FRAME]).try_into().unwrap();
            assert_eq!(consumer.receive(place), Some(sent.len()));
            assert_eq!(place[..sent.len()], sent);
            assert!(place[sent.len()..].iter().all(|&byte| byte == 0xa5));
        }
    }
    assert!(!producer.send(&[0; FRAME + 1]));
}

#[test]
fn tells_only_when_it_has_to() {
    let queue = Queue::<2>::new();
    let (mut producer, mut consumer) = (Producer::new(&queue), Consumer::new(&queue));
    let mut buffer = [0; FRAME];
    assert_eq!(consumer.receive(&mut buffer), None);
    assert!(!producer.take_news());
    assert!(producer.send(&[1]) && producer.send(&[2]));
    assert!(producer.take_news() && !producer.take_news());
    // Nobody has found it full.
    assert_eq!(consumer.receive(&mut buffer), Some(1));
    assert!(!consumer.take_news());
    assert!(producer.send(&[3]) && !producer.send(&[4]));
    assert_eq!(consumer.receive(&mut buffer), Some(1));
    assert!(consumer.take_news() && !consumer.take_news());
    assert_eq!(consumer.receive(&mut buffer), Some(1));
    assert_eq!((buffer[0], consumer.take_news()), (3, false));
}

/// Whatever the other program writes.
#[test]
fn stays_within_the_queue() {
    let queue = Queue::<3>::new();
    let (mut producer, mut consumer) = (Producer::new(&queue), Consumer::new(&queue));
    let mut buffer = [0; FRAME];
    for junk in [1, 7, usize::MAX / 2, usize::MAX] {
        queue.put.0.store(junk, Relaxed);
        queue.taken.0.0.store(junk, Relaxed);
        queue
            .slots
            .iter()
            .for_each(|slot| slot.length.store(junk, Relaxed));
        for _ in 0..10 {
            let length = consumer.receive(&mut buffer);
            assert!(length.is_none_or(|length| length <= FRAME));
            producer.send(&buffer);
        }
    }
}

/// Two threads that sleep until they are told, as the programs do. If one is not told when it has
/// to be, this does not end.
#[test]
fn loses_nothing_between_threads() {
    const FRAMES: usize = 50_000;
    let queue = Queue::<4>::new();
    let (to_consumer, for_consumer): (Sender<()>, Receiver<()>) = channel();
    let (to_producer, for_producer) = channel();
    std::thread::scope(|scope| {
        let queue = &queue;
        scope.spawn(move || {
            let mut producer = Producer::new(queue);
            for number in 0..FRAMES {
                while !producer.send(&frame(number)) {
                    if producer.take_news() {
                        to_consumer.send(()).unwrap();
                    }
                    for_producer.recv().unwrap();
                }
            }
            to_consumer.send(()).unwrap();
        });
        let mut consumer = Consumer::new(queue);
        let mut buffer = [0; FRAME];
        for number in 0..FRAMES {
            let length = loop {
                if let Some(length) = consumer.receive(&mut buffer) {
                    break length;
                }
                for_consumer.recv().unwrap();
            };
            assert_eq!(buffer[..length], frame(number));
            if consumer.take_news() {
                // The other may have ended.
                let _ = to_producer.send(());
            }
        }
    });
}
