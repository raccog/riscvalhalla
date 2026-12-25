use crate::arp::{
    self, CACHE_TTL, FRAME_LEN, MAX_ATTEMPTS, Operation, Packet, RETRY_INTERVAL,
};
use crate::checksum::{self, Checksum};
use crate::ethernet::{self, BROADCAST, ETHERTYPE_ARP, ETHERTYPE_IPV4, Frame};
use crate::fake::FakeLink;
use crate::icmp;
use crate::ipv4;
use crate::{FRAME, Link, Stack, parse_ipv4};

const MAC: [u8; 6] = [0x02, 0x72, 0x76, 0x68, 0x61, 0x37];
const IP: [u8; 4] = [10, 1, 2, 77];

const PEER_MAC: [u8; 6] = [0x02, 0x00, 0x00, 0x00, 0x00, 0x01];
const PEER_IP: [u8; 4] = [10, 1, 2, 3];

const OTHER_IP: [u8; 4] = [10, 1, 2, 99];

fn build_arp_frame(dst: [u8; 6], src: [u8; 6], packet: Packet, padded: bool) -> Vec<u8> {
    let len = if padded { 60 } else { FRAME_LEN };
    let mut frame = vec![0u8; len];
    arp::write_frame(&mut frame, dst, src, &packet).unwrap();
    frame
}

fn arp_request(
    dst: [u8; 6],
    sender_mac: [u8; 6],
    sender_ip: [u8; 4],
    target_ip: [u8; 4],
    padded: bool,
) -> Vec<u8> {
    build_arp_frame(
        dst,
        sender_mac,
        Packet {
            operation: Operation::Request,
            sender_mac,
            sender_ip,
            target_mac: [0; 6],
            target_ip,
        },
        padded,
    )
}

fn arp_reply(
    dst: [u8; 6],
    sender_mac: [u8; 6],
    sender_ip: [u8; 4],
    target_mac: [u8; 6],
    target_ip: [u8; 4],
) -> Vec<u8> {
    build_arp_frame(
        dst,
        sender_mac,
        Packet {
            operation: Operation::Reply,
            sender_mac,
            sender_ip,
            target_mac,
            target_ip,
        },
        false,
    )
}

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

#[test]
fn replies_to_arp_request_for_our_address() {
    for padded in [false, true] {
        let mut link = FakeLink::new();
        let mut stack = Stack::with_address(MAC, 1, IP);
        assert_eq!(stack.address(), Some(IP));

        link.put(&arp_request(BROADCAST, PEER_MAC, PEER_IP, IP, padded));
        let next = stack.poll(&mut link, 1_000);

        assert_eq!(next, None);
        assert!(link.incoming.is_empty());
        assert_eq!(link.sent.len(), 1);
        assert_eq!(link.sent[0].len(), FRAME_LEN);

        // Verify exact wire format.
        let mut expected = Vec::with_capacity(FRAME_LEN);
        expected.extend_from_slice(&PEER_MAC);
        expected.extend_from_slice(&MAC);
        expected.extend_from_slice(&[0x08, 0x06]); // EtherType: ARP
        expected.extend_from_slice(&[0x00, 0x01]); // HTYPE: Ethernet
        expected.extend_from_slice(&[0x08, 0x00]); // PTYPE: IPv4
        expected.extend_from_slice(&[0x06, 0x04]); // HLEN=6, PLEN=4
        expected.extend_from_slice(&[0x00, 0x02]); // OPER: Reply
        expected.extend_from_slice(&MAC);
        expected.extend_from_slice(&IP);
        expected.extend_from_slice(&PEER_MAC);
        expected.extend_from_slice(&PEER_IP);
        assert_eq!(link.sent[0], expected);

        // Sender was learned in the ARP cache.
        assert_eq!(stack.arp_lookup(PEER_IP, 1_000), Some(PEER_MAC));
    }
}

#[test]
fn replies_to_unicast_arp_request() {
    let mut link = FakeLink::new();
    let mut stack = Stack::with_address(MAC, 1, IP);

    link.put(&arp_request(MAC, PEER_MAC, PEER_IP, IP, true));
    stack.poll(&mut link, 500);

    assert_eq!(link.sent.len(), 1);
    let frame = Frame::parse(&link.sent[0]).unwrap();
    assert_eq!(frame.dst, PEER_MAC);
    assert_eq!(frame.src, MAC);
    assert_eq!(frame.ethertype, ETHERTYPE_ARP);
    let reply = Packet::parse(frame.payload).unwrap();
    assert_eq!(
        reply,
        Packet {
            operation: Operation::Reply,
            sender_mac: MAC,
            sender_ip: IP,
            target_mac: PEER_MAC,
            target_ip: PEER_IP,
        }
    );
}

#[test]
fn ignores_arp_request_for_other_address() {
    let mut link = FakeLink::new();
    let mut stack = Stack::with_address(MAC, 1, IP);

    link.put(&arp_request(BROADCAST, PEER_MAC, PEER_IP, OTHER_IP, true));
    let next = stack.poll(&mut link, 1_000);

    assert_eq!(next, None);
    assert!(link.sent.is_empty());
    assert_eq!(stack.arp_lookup(PEER_IP, 1_000), None);
}

#[test]
fn ignores_arp_when_no_address_set() {
    let mut link = FakeLink::new();
    let mut stack = Stack::new(MAC, 1);
    assert_eq!(stack.address(), None);

    link.put(&arp_request(BROADCAST, PEER_MAC, PEER_IP, IP, true));
    stack.poll(&mut link, 0);

    assert!(link.sent.is_empty());
    assert_eq!(stack.arp_lookup(PEER_IP, 0), None);
}

#[test]
fn ignores_arp_addressed_to_another_mac() {
    let mut link = FakeLink::new();
    let mut stack = Stack::with_address(MAC, 1, IP);
    let other_mac = [0x02, 0xaa, 0xbb, 0xcc, 0xdd, 0xee];

    link.put(&arp_request(other_mac, PEER_MAC, PEER_IP, IP, true));
    stack.poll(&mut link, 0);

    assert!(link.sent.is_empty());
    assert_eq!(stack.arp_lookup(PEER_IP, 0), None);
}

#[test]
fn replies_to_arp_probe_without_caching_zero_ip() {
    let mut link = FakeLink::new();
    let mut stack = Stack::with_address(MAC, 1, IP);

    link.put(&arp_request(BROADCAST, PEER_MAC, [0, 0, 0, 0], IP, true));
    stack.poll(&mut link, 100);

    assert_eq!(link.sent.len(), 1);
    let frame = Frame::parse(&link.sent[0]).unwrap();
    let reply = Packet::parse(frame.payload).unwrap();
    assert_eq!(reply.operation, Operation::Reply);
    assert_eq!(reply.sender_mac, MAC);
    assert_eq!(reply.sender_ip, IP);
    assert_eq!(reply.target_mac, PEER_MAC);
    assert_eq!(reply.target_ip, [0, 0, 0, 0]);
    assert_eq!(stack.arp_lookup([0, 0, 0, 0], 100), None);
}

#[test]
fn rejects_malformed_and_invalid_arp_frames() {
    let mut link = FakeLink::new();
    let mut stack = Stack::with_address(MAC, 1, IP);

    // Truncated Ethernet header.
    link.put(&[0xff; 13]);
    // Truncated ARP payload (27 bytes instead of 28).
    let valid = arp_request(BROADCAST, PEER_MAC, PEER_IP, IP, false);
    link.put(&valid[..FRAME_LEN - 1]);

    // Wrong HTYPE (2).
    let mut bad_htype = valid.clone();
    bad_htype[15] = 2;
    link.put(&bad_htype);

    // Wrong PTYPE (IPv6 0x86dd).
    let mut bad_ptype = valid.clone();
    bad_ptype[16..18].copy_from_slice(&[0x86, 0xdd]);
    link.put(&bad_ptype);

    // Wrong HLEN / PLEN.
    let mut bad_hlen = valid.clone();
    bad_hlen[18] = 8;
    link.put(&bad_hlen);
    let mut bad_plen = valid.clone();
    bad_plen[19] = 16;
    link.put(&bad_plen);

    // Unknown operation (0 and 3).
    for op in [0u16, 3u16] {
        let mut bad_op = valid.clone();
        bad_op[20..22].copy_from_slice(&op.to_be_bytes());
        link.put(&bad_op);
    }

    // Invalid sender MACs: zero, broadcast, multicast, and our own MAC.
    let spoof_ip = [10, 1, 2, 55];
    for bad_mac in [
        [0; 6],
        BROADCAST,
        [0x01, 0x00, 0x5e, 0x00, 0x00, 0x01],
        MAC,
    ] {
        link.put(&arp_request(BROADCAST, bad_mac, spoof_ip, IP, false));
    }

    stack.poll(&mut link, 0);
    assert!(link.incoming.is_empty());
    assert!(link.sent.is_empty());
    assert_eq!(stack.arp_lookup(PEER_IP, 0), None);
    assert_eq!(stack.arp_lookup(spoof_ip, 0), None);
}

#[test]
fn updates_existing_cache_entry_from_gratuitous_and_unrelated_arp() {
    let mut link = FakeLink::new();
    let mut stack = Stack::with_address(MAC, 1, IP);

    // First learn PEER_IP via a request targeting us.
    link.put(&arp_request(BROADCAST, PEER_MAC, PEER_IP, IP, false));
    stack.poll(&mut link, 1_000);
    assert_eq!(stack.arp_lookup(PEER_IP, 1_000), Some(PEER_MAC));
    link.sent.clear();

    // Gratuitous ARP from PEER_IP with a new MAC (target_ip == PEER_IP != IP) updates the cache
    // and refreshes its timestamp, without sending a reply.
    let new_mac = [0x02, 0x00, 0x00, 0x00, 0x00, 0x99];
    link.put(&arp_request(BROADCAST, new_mac, PEER_IP, PEER_IP, false));
    stack.poll(&mut link, 30_000_000);
    assert!(link.sent.is_empty());
    assert_eq!(stack.arp_lookup(PEER_IP, 30_000_000), Some(new_mac));
    // Refreshed TTL extends past the original 1_000 + CACHE_TTL.
    assert_eq!(
        stack.arp_lookup(PEER_IP, 30_000_000 + CACHE_TTL - 1),
        Some(new_mac)
    );

    // After the entry expires, unrelated ARP traffic does not resurrect it.
    let expired_at = 30_000_000 + CACHE_TTL;
    link.put(&arp_request(BROADCAST, PEER_MAC, PEER_IP, OTHER_IP, false));
    stack.poll(&mut link, expired_at);
    assert_eq!(stack.arp_lookup(PEER_IP, expired_at), None);
}

#[test]
fn does_not_reply_to_arp_reply() {
    let mut link = FakeLink::new();
    let mut stack = Stack::with_address(MAC, 1, IP);

    link.put(&arp_reply(MAC, PEER_MAC, PEER_IP, MAC, IP));
    stack.poll(&mut link, 100);

    assert!(link.sent.is_empty());
    assert_eq!(stack.arp_lookup(PEER_IP, 100), Some(PEER_MAC));
}

#[test]
fn arp_cache_expires_after_ttl() {
    let mut link = FakeLink::new();
    let mut stack = Stack::with_address(MAC, 1, IP);

    link.put(&arp_reply(MAC, PEER_MAC, PEER_IP, MAC, IP));
    stack.poll(&mut link, 10_000);

    assert_eq!(
        stack.arp_lookup(PEER_IP, 10_000 + CACHE_TTL - 1),
        Some(PEER_MAC)
    );
    assert_eq!(stack.arp_lookup(PEER_IP, 10_000 + CACHE_TTL), None);
}

#[test]
fn arp_cache_evicts_oldest_when_full() {
    let mut link = FakeLink::new();
    let mut stack = Stack::with_address(MAC, 1, IP);

    // Fill all 16 cache slots at increasing timestamps.
    for i in 0..16u8 {
        let mac = [0x02, 0x00, 0x00, 0x00, 0x01, i + 1];
        let ip = [10, 1, 2, 100 + i];
        link.put(&arp_reply(MAC, mac, ip, MAC, IP));
        stack.poll(&mut link, u64::from(i) * 100);
    }
    for i in 0..16u8 {
        let mac = [0x02, 0x00, 0x00, 0x00, 0x01, i + 1];
        let ip = [10, 1, 2, 100 + i];
        assert_eq!(stack.arp_lookup(ip, 2_000), Some(mac));
    }

    // Adding a 17th entry evicts the oldest one (i = 0).
    let extra_mac = [0x02, 0x00, 0x00, 0x00, 0x02, 0x01];
    let extra_ip = [10, 1, 2, 200];
    link.put(&arp_reply(MAC, extra_mac, extra_ip, MAC, IP));
    stack.poll(&mut link, 2_000);

    assert_eq!(stack.arp_lookup([10, 1, 2, 100], 2_000), None);
    assert_eq!(stack.arp_lookup(extra_ip, 2_000), Some(extra_mac));
    for i in 1..16u8 {
        let mac = [0x02, 0x00, 0x00, 0x00, 0x01, i + 1];
        let ip = [10, 1, 2, 100 + i];
        assert_eq!(stack.arp_lookup(ip, 2_000), Some(mac));
    }
}

#[test]
fn resolves_unknown_ip_and_retries_until_reply() {
    let mut link = FakeLink::new();
    let mut stack = Stack::with_address(MAC, 1, IP);

    assert_eq!(stack.arp_resolve(PEER_IP, 1_000), None);
    // Calling resolve again while pending does not queue a second request.
    assert_eq!(stack.arp_resolve(PEER_IP, 1_000), None);

    let next = stack.poll(&mut link, 1_000);
    assert_eq!(next, Some(1_000 + RETRY_INTERVAL));
    assert_eq!(link.sent.len(), 1);
    let frame = Frame::parse(&link.sent[0]).unwrap();
    assert_eq!(frame.dst, BROADCAST);
    assert_eq!(frame.src, MAC);
    assert_eq!(frame.ethertype, ETHERTYPE_ARP);
    assert_eq!(
        Packet::parse(frame.payload).unwrap(),
        Packet {
            operation: Operation::Request,
            sender_mac: MAC,
            sender_ip: IP,
            target_mac: [0; 6],
            target_ip: PEER_IP,
        }
    );

    // Polling before the retry interval does not resend.
    let next = stack.poll(&mut link, 1_000 + RETRY_INTERVAL - 1);
    assert_eq!(next, Some(1_000 + RETRY_INTERVAL));
    assert_eq!(link.sent.len(), 1);

    // Polling at the retry interval sends attempt 2.
    let t2 = 1_000 + RETRY_INTERVAL;
    let next = stack.poll(&mut link, t2);
    assert_eq!(next, Some(t2 + RETRY_INTERVAL));
    assert_eq!(link.sent.len(), 2);

    // Reply arrives right at the next retry deadline: reply is processed first, so no 3rd request
    // is sent and the timer is cleared.
    let t3 = t2 + RETRY_INTERVAL;
    link.put(&arp_reply(MAC, PEER_MAC, PEER_IP, MAC, IP));
    let next = stack.poll(&mut link, t3);
    assert_eq!(next, None);
    assert_eq!(link.sent.len(), 2);
    assert_eq!(stack.arp_resolve(PEER_IP, t3), Some(PEER_MAC));
}

#[test]
fn resolution_times_out_after_max_attempts() {
    let mut link = FakeLink::new();
    let mut stack = Stack::with_address(MAC, 1, IP);

    let mut now = 5_000;
    assert_eq!(stack.arp_resolve(PEER_IP, now), None);

    for attempt in 1..=MAX_ATTEMPTS {
        let next = stack.poll(&mut link, now);
        assert_eq!(link.sent.len(), usize::from(attempt));
        assert_eq!(next, Some(now + RETRY_INTERVAL));
        now += RETRY_INTERVAL;
    }

    // Final deadline expires the pending request without sending another frame.
    let next = stack.poll(&mut link, now);
    assert_eq!(next, None);
    assert_eq!(link.sent.len(), usize::from(MAX_ATTEMPTS));
    assert_eq!(stack.arp_lookup(PEER_IP, now), None);
}

#[test]
fn resolve_ignores_non_unicast_and_own_ip() {
    let mut link = FakeLink::new();
    let mut stack = Stack::with_address(MAC, 1, IP);

    for bad_ip in [
        [0, 0, 0, 0],
        [255, 255, 255, 255],
        [127, 0, 0, 1],
        [224, 0, 0, 1],
        IP,
    ] {
        assert_eq!(stack.arp_resolve(bad_ip, 0), None);
    }
    assert_eq!(stack.poll(&mut link, 0), None);
    assert!(link.sent.is_empty());
}

#[test]
fn queues_arp_replies_when_link_is_full() {
    let mut link = FakeLink::new();
    let mut stack = Stack::with_address(MAC, 1, IP);

    for i in 0..5u8 {
        let mac = [0x02, 0x00, 0x00, 0x00, 0x03, i + 1];
        let ip = [10, 1, 2, 10 + i];
        link.put(&arp_request(BROADCAST, mac, ip, IP, false));
    }
    // Duplicate of the 3rd request while TX will be full: should be deduplicated.
    link.put(&arp_request(
        BROADCAST,
        [0x02, 0x00, 0x00, 0x00, 0x03, 3],
        [10, 1, 2, 12],
        IP,
        false,
    ));

    // Only room for 2 replies right now.
    link.room = 2;
    stack.poll(&mut link, 0);
    // All incoming frames must be drained so RX buffers do not overrun.
    assert!(link.incoming.is_empty());
    assert_eq!(link.sent.len(), 2);

    // Once TX room opens up, the remaining 3 queued replies go out in order.
    link.room = 10;
    stack.poll(&mut link, 100);
    assert_eq!(link.sent.len(), 5);
    for (i, sent) in link.sent.iter().enumerate() {
        let frame = Frame::parse(sent).unwrap();
        let reply = Packet::parse(frame.payload).unwrap();
        assert_eq!(frame.dst, [0x02, 0x00, 0x00, 0x00, 0x03, i as u8 + 1]);
        assert_eq!(reply.target_ip, [10, 1, 2, 10 + i as u8]);
    }
}

#[test]
fn set_address_clears_stale_queued_replies() {
    let mut link = FakeLink::new();
    let mut stack = Stack::with_address(MAC, 1, IP);

    link.room = 0;
    link.put(&arp_request(BROADCAST, PEER_MAC, PEER_IP, IP, false));
    stack.poll(&mut link, 0);
    assert!(link.sent.is_empty());

    // Changing address drops any queued reply for the old IP.
    stack.set_address(Some(OTHER_IP));
    link.room = 10;
    stack.poll(&mut link, 100);
    assert!(link.sent.is_empty());
}

#[test]
fn two_stacks_resolve_each_other() {
    let mut a = Stack::with_address(MAC, 1, IP);
    let mut b = Stack::with_address(PEER_MAC, 2, PEER_IP);
    let mut link_a = FakeLink::new();
    let mut link_b = FakeLink::new();

    // Stack A initiates ARP resolution for B.
    assert_eq!(a.arp_resolve(PEER_IP, 0), None);
    let timer_a = a.poll(&mut link_a, 0);
    assert_eq!(timer_a, Some(RETRY_INTERVAL));
    assert_eq!(link_a.sent.len(), 1);

    // Deliver A's broadcast request to B.
    for frame in link_a.sent.drain(..) {
        link_b.put(&frame);
    }
    assert_eq!(b.poll(&mut link_b, 10), None);
    assert_eq!(link_b.sent.len(), 1);
    assert_eq!(b.arp_lookup(IP, 10), Some(MAC));

    // Deliver B's unicast reply back to A.
    for frame in link_b.sent.drain(..) {
        link_a.put(&frame);
    }
    assert_eq!(a.poll(&mut link_a, 20), None);
    assert!(link_a.sent.is_empty());
    assert_eq!(a.arp_resolve(PEER_IP, 20), Some(PEER_MAC));
}

#[test]
fn parses_ipv4_addresses() {
    assert_eq!(parse_ipv4("10.1.2.77"), Some([10, 1, 2, 77]));
    assert_eq!(parse_ipv4("0.0.0.0"), Some([0, 0, 0, 0]));
    assert_eq!(parse_ipv4("255.255.255.255"), Some([255, 255, 255, 255]));
    assert_eq!(parse_ipv4("192.168.0.1"), Some([192, 168, 0, 1]));

    for bad in [
        "",
        "10.1.2",
        "10.1.2.3.4",
        "10.1.2.256",
        "10.01.2.3",
        "00.1.2.3",
        ".1.2.3",
        "1.2.3.",
        "1.2..3",
        "1.2.3.a",
    ] {
        assert_eq!(parse_ipv4(bad), None, "{bad} should not parse");
    }
}

fn build_icmp_frame(
    dst_mac: [u8; 6],
    src_mac: [u8; 6],
    src_ip: [u8; 4],
    dst_ip: [u8; 4],
    flags_and_offset: u16,
    icmp_packet: icmp::Packet<'_>,
) -> Vec<u8> {
    let data_len = match icmp_packet {
        icmp::Packet::EchoRequest { data, .. } | icmp::Packet::EchoReply { data, .. } => data.len(),
    };
    let icmp_len = icmp::HEADER_LEN + data_len;
    let total = ethernet::HEADER_LEN + ipv4::HEADER_LEN + icmp_len;
    let mut frame = vec![0u8; total];
    let ip_payload = ipv4::write_frame(
        &mut frame,
        dst_mac,
        src_mac,
        src_ip,
        dst_ip,
        ipv4::PROTO_ICMP,
        0x1234,
        icmp_len,
    )
    .unwrap();
    icmp_packet.write(ip_payload).unwrap();
    if flags_and_offset != 0 {
        // Set flags/fragment offset and recompute IPv4 header checksum.
        let ip_hdr = &mut frame[ethernet::HEADER_LEN..ethernet::HEADER_LEN + ipv4::HEADER_LEN];
        ip_hdr[6..8].copy_from_slice(&flags_and_offset.to_be_bytes());
        ip_hdr[10..12].copy_from_slice(&[0, 0]);
        let sum = checksum::compute(ip_hdr);
        ip_hdr[10..12].copy_from_slice(&sum.to_be_bytes());
    }
    frame
}

#[test]
fn checksum_matches_rfc_1071_and_handles_odd_lengths() {
    // Classic IPv4 header example from RFC 1071 / Wikipedia.
    let mut hdr = [
        0x45, 0x00, 0x00, 0x73, 0x00, 0x00, 0x40, 0x00, 0x40, 0x11, 0x00, 0x00, 0xc0, 0xa8, 0x00,
        0x01, 0xc0, 0xa8, 0x00, 0xc7,
    ];
    let sum = checksum::compute(&hdr);
    assert_eq!(sum, 0xb861);
    hdr[10..12].copy_from_slice(&sum.to_be_bytes());
    assert_eq!(checksum::compute(&hdr), 0);

    // Odd-length incremental accumulation must match one-shot computation.
    let data = [0x01, 0x02, 0x03, 0x04, 0x05, 0xfe, 0xff];
    let mut inc = Checksum::new();
    inc.add_bytes(&data[..1]);
    inc.add_bytes(&data[1..4]);
    inc.add_bytes(&data[4..]);
    assert_eq!(inc.finish(), checksum::compute(&data));
}

#[test]
fn replies_to_icmp_echo_request() {
    let mut link = FakeLink::new();
    let mut stack = Stack::with_address(MAC, 42, IP);

    // Empty (padded to 60 bytes with non-zero trailing garbage), 1-byte odd, 56-byte Linux ping
    // with DF set, 57-byte odd, and max-MTU 1472-byte echo.
    let max_data: Vec<u8> = (0..1472).map(|i| (i * 7 + 3) as u8).collect();
    let cases: [(&[u8], u16, u16, u16, bool); 5] = [
        (&[], 0x0001, 1, 0, true),
        (&[0xab], 0x1234, 2, 0x4000, false),
        (&[0x55; 56], 0xabcd, 3, 0x4000, false),
        (&[0x3c; 57], 0xbeef, 4, 0, false),
        (&max_data, 0xffff, 5, 0x4000, false),
    ];

    for (index, &(data, id, seq, flags, pad_with_garbage)) in cases.iter().enumerate() {
        link.sent.clear();
        let mut req = build_icmp_frame(
            MAC,
            PEER_MAC,
            PEER_IP,
            IP,
            flags,
            icmp::Packet::EchoRequest { id, seq, data },
        );
        if pad_with_garbage {
            // Ethernet padding beyond IPv4 total_len must be stripped before ICMP checksum.
            req.resize(60, 0xde);
        }
        link.put(&req);
        assert_eq!(stack.poll(&mut link, 1_000), None);
        assert!(link.incoming.is_empty());
        assert_eq!(link.sent.len(), 1);

        let reply_frame = Frame::parse(&link.sent[0]).unwrap();
        assert_eq!(reply_frame.dst, PEER_MAC);
        assert_eq!(reply_frame.src, MAC);
        assert_eq!(reply_frame.ethertype, ETHERTYPE_IPV4);

        let ip = ipv4::Packet::parse(reply_frame.payload).unwrap();
        assert_eq!(ip.src, IP);
        assert_eq!(ip.dst, PEER_IP);
        assert_eq!(ip.ttl, ipv4::DEFAULT_TTL);
        assert_eq!(ip.protocol, ipv4::PROTO_ICMP);
        assert_eq!(ip.id, 42u16.wrapping_add(index as u16));

        let icmp_reply = icmp::Packet::parse(ip.payload).unwrap();
        assert_eq!(
            icmp_reply,
            icmp::Packet::EchoReply { id, seq, data }
        );
    }
}

#[test]
fn replies_to_icmp_echo_with_ipv4_options() {
    let mut link = FakeLink::new();
    let mut stack = Stack::with_address(MAC, 1, IP);

    let data = b"hello with options";
    let icmp_len = icmp::HEADER_LEN + data.len();
    let ihl_bytes = 24; // IHL = 6 (4 bytes of NOP options)
    let total_ip = ihl_bytes + icmp_len;
    let mut frame = vec![0u8; ethernet::HEADER_LEN + total_ip];
    let eth_payload = ethernet::write_header(&mut frame, MAC, PEER_MAC, ETHERTYPE_IPV4).unwrap();
    eth_payload[0] = 0x46; // Version 4, IHL 6
    eth_payload[2..4].copy_from_slice(&(total_ip as u16).to_be_bytes());
    eth_payload[8] = 64;
    eth_payload[9] = ipv4::PROTO_ICMP;
    eth_payload[12..16].copy_from_slice(&PEER_IP);
    eth_payload[16..20].copy_from_slice(&IP);
    eth_payload[20..24].copy_from_slice(&[1, 1, 1, 1]); // NOP options
    let sum = checksum::compute(&eth_payload[..ihl_bytes]);
    eth_payload[10..12].copy_from_slice(&sum.to_be_bytes());
    icmp::Packet::EchoRequest {
        id: 7,
        seq: 9,
        data,
    }
    .write(&mut eth_payload[ihl_bytes..])
    .unwrap();

    link.put(&frame);
    stack.poll(&mut link, 0);

    assert_eq!(link.sent.len(), 1);
    let reply_frame = Frame::parse(&link.sent[0]).unwrap();
    let ip = ipv4::Packet::parse(reply_frame.payload).unwrap();
    assert_eq!(
        icmp::Packet::parse(ip.payload),
        Some(icmp::Packet::EchoReply {
            id: 7,
            seq: 9,
            data,
        })
    );
}

#[test]
fn drops_ipv4_with_bad_checksum_or_lengths() {
    let mut link = FakeLink::new();
    let mut stack = Stack::with_address(MAC, 1, IP);

    let valid = build_icmp_frame(
        MAC,
        PEER_MAC,
        PEER_IP,
        IP,
        0,
        icmp::Packet::EchoRequest {
            id: 1,
            seq: 1,
            data: b"ping",
        },
    );

    // Truncated IPv4 header (< 20 bytes).
    link.put(&valid[..ethernet::HEADER_LEN + 19]);

    // Wrong IP version (IPv6).
    let mut bad_ver = valid.clone();
    bad_ver[ethernet::HEADER_LEN] = 0x65;
    link.put(&bad_ver);

    // IHL < 5.
    let mut bad_ihl = valid.clone();
    bad_ihl[ethernet::HEADER_LEN] = 0x44;
    let ip_hdr = &mut bad_ihl[ethernet::HEADER_LEN..ethernet::HEADER_LEN + 20];
    ip_hdr[10..12].copy_from_slice(&[0, 0]);
    let s = checksum::compute(ip_hdr);
    ip_hdr[10..12].copy_from_slice(&s.to_be_bytes());
    link.put(&bad_ihl);

    // IHL extends past frame end (IHL = 15 -> 60 bytes, frame payload is 32 bytes).
    let mut huge_ihl = valid.clone();
    huge_ihl[ethernet::HEADER_LEN] = 0x4f;
    link.put(&huge_ihl);

    // total_len < IHL (19 < 20).
    let mut tiny_total = valid.clone();
    {
        let ip_hdr = &mut tiny_total[ethernet::HEADER_LEN..ethernet::HEADER_LEN + 20];
        ip_hdr[2..4].copy_from_slice(&19u16.to_be_bytes());
        ip_hdr[10..12].copy_from_slice(&[0, 0]);
        let s = checksum::compute(ip_hdr);
        ip_hdr[10..12].copy_from_slice(&s.to_be_bytes());
    }
    link.put(&tiny_total);

    // total_len > actual Ethernet payload length (truncated packet).
    let mut truncated_total = valid.clone();
    {
        let ip_hdr = &mut truncated_total[ethernet::HEADER_LEN..ethernet::HEADER_LEN + 20];
        ip_hdr[2..4].copy_from_slice(&100u16.to_be_bytes());
        ip_hdr[10..12].copy_from_slice(&[0, 0]);
        let s = checksum::compute(ip_hdr);
        ip_hdr[10..12].copy_from_slice(&s.to_be_bytes());
    }
    link.put(&truncated_total);

    // Corrupted IPv4 header checksum (flip one bit).
    let mut bad_sum = valid.clone();
    bad_sum[ethernet::HEADER_LEN + 10] ^= 0x01;
    link.put(&bad_sum);

    stack.poll(&mut link, 0);
    assert!(link.incoming.is_empty());
    assert!(link.sent.is_empty());
}

#[test]
fn drops_fragmented_ipv4_packets() {
    let mut link = FakeLink::new();
    let mut stack = Stack::with_address(MAC, 1, IP);

    // MF set with offset 0, non-zero offset, and both MF and offset.
    for flags in [0x2000u16, 0x0001, 0x00b9, 0x2008] {
        link.put(&build_icmp_frame(
            MAC,
            PEER_MAC,
            PEER_IP,
            IP,
            flags,
            icmp::Packet::EchoRequest {
                id: 1,
                seq: 1,
                data: b"frag",
            },
        ));
    }

    stack.poll(&mut link, 0);
    assert!(link.incoming.is_empty());
    assert!(link.sent.is_empty());
}

#[test]
fn drops_icmp_with_bad_checksum_length_type_or_code() {
    let mut link = FakeLink::new();
    let mut stack = Stack::with_address(MAC, 1, IP);

    let valid = build_icmp_frame(
        MAC,
        PEER_MAC,
        PEER_IP,
        IP,
        0,
        icmp::Packet::EchoRequest {
            id: 2,
            seq: 3,
            data: b"odd",
        },
    );

    // Truncated ICMP payload (7 bytes: IPv4 total_len = 27).
    let mut short_icmp = vec![0u8; ethernet::HEADER_LEN + ipv4::HEADER_LEN + 7];
    let p = ipv4::write_frame(
        &mut short_icmp,
        MAC,
        PEER_MAC,
        PEER_IP,
        IP,
        ipv4::PROTO_ICMP,
        1,
        7,
    )
    .unwrap();
    p[0] = icmp::TYPE_ECHO_REQUEST;
    let s = checksum::compute(p);
    p[2..4].copy_from_slice(&s.to_be_bytes());
    link.put(&short_icmp);

    // Bad ICMP checksum: flip bit in header, then in trailing odd payload byte.
    let mut bad_hdr = valid.clone();
    bad_hdr[ethernet::HEADER_LEN + ipv4::HEADER_LEN + 5] ^= 0x01;
    link.put(&bad_hdr);

    let mut bad_tail = valid.clone();
    *bad_tail.last_mut().unwrap() ^= 0x80;
    link.put(&bad_tail);

    // Non-zero code on Echo Request (with valid checksum).
    let mut bad_code = valid.clone();
    {
        let icmp_buf = &mut bad_code[ethernet::HEADER_LEN + ipv4::HEADER_LEN..];
        icmp_buf[1] = 1;
        icmp_buf[2..4].copy_from_slice(&[0, 0]);
        let s = checksum::compute(icmp_buf);
        icmp_buf[2..4].copy_from_slice(&s.to_be_bytes());
    }
    link.put(&bad_code);

    // Echo Reply must not trigger another reply.
    link.put(&build_icmp_frame(
        MAC,
        PEER_MAC,
        PEER_IP,
        IP,
        0,
        icmp::Packet::EchoReply {
            id: 2,
            seq: 3,
            data: b"reply",
        },
    ));

    // Other ICMP type (Destination Unreachable, type 3) with valid checksum.
    let mut dest_unreach = valid.clone();
    {
        let icmp_buf = &mut dest_unreach[ethernet::HEADER_LEN + ipv4::HEADER_LEN..];
        icmp_buf[0] = 3;
        icmp_buf[2..4].copy_from_slice(&[0, 0]);
        let s = checksum::compute(icmp_buf);
        icmp_buf[2..4].copy_from_slice(&s.to_be_bytes());
    }
    link.put(&dest_unreach);

    stack.poll(&mut link, 0);
    assert!(link.incoming.is_empty());
    assert!(link.sent.is_empty());
}

#[test]
fn ignores_ipv4_for_other_or_invalid_addresses() {
    let mut link = FakeLink::new();
    let mut stack = Stack::with_address(MAC, 1, IP);
    let echo = icmp::Packet::EchoRequest {
        id: 1,
        seq: 1,
        data: b"hi",
    };

    // Wrong destination IP (unicast, broadcast, multicast).
    for dst_ip in [OTHER_IP, [255, 255, 255, 255], [224, 0, 0, 1]] {
        link.put(&build_icmp_frame(MAC, PEER_MAC, PEER_IP, dst_ip, 0, echo));
    }

    // Invalid source IP (unspecified, broadcast, multicast, loopback, our own IP).
    for src_ip in [
        [0, 0, 0, 0],
        [255, 255, 255, 255],
        [224, 0, 0, 1],
        [127, 0, 0, 1],
        IP,
    ] {
        link.put(&build_icmp_frame(MAC, PEER_MAC, src_ip, IP, 0, echo));
    }

    // Invalid source MAC (zero, broadcast, multicast, our own MAC).
    for src_mac in [
        [0; 6],
        BROADCAST,
        [0x01, 0x00, 0x5e, 0x00, 0x00, 0x01],
        MAC,
    ] {
        link.put(&build_icmp_frame(MAC, src_mac, PEER_IP, IP, 0, echo));
    }

    // Unknown IPv4 protocol.
    let mut unknown_proto = vec![0u8; ethernet::HEADER_LEN + ipv4::HEADER_LEN + 8];
    ipv4::write_frame(&mut unknown_proto, MAC, PEER_MAC, PEER_IP, IP, 99, 1, 8).unwrap();
    link.put(&unknown_proto);

    stack.poll(&mut link, 0);
    assert!(link.sent.is_empty());

    // No local IP configured.
    let mut unconfigured = Stack::new(MAC, 1);
    link.put(&build_icmp_frame(MAC, PEER_MAC, PEER_IP, IP, 0, echo));
    unconfigured.poll(&mut link, 0);
    assert!(link.sent.is_empty());
}

#[test]
fn icmp_echo_checksum_boundary_values() {
    let mut link = FakeLink::new();
    let mut stack = Stack::with_address(MAC, 1, IP);

    // Request whose checksum is 0x0000: 0x0800 + 0xf7ff = 0xffff -> !0xffff = 0x0000.
    let req_zero_sum = build_icmp_frame(
        MAC,
        PEER_MAC,
        PEER_IP,
        IP,
        0,
        icmp::Packet::EchoRequest {
            id: 0xf7ff,
            seq: 0,
            data: &[],
        },
    );
    assert_eq!(
        &req_zero_sum[ethernet::HEADER_LEN + ipv4::HEADER_LEN + 2..][..2],
        &[0x00, 0x00]
    );
    link.put(&req_zero_sum);

    // Request whose Echo Reply has all-zero fields -> reply checksum is 0xffff.
    link.put(&build_icmp_frame(
        MAC,
        PEER_MAC,
        PEER_IP,
        IP,
        0,
        icmp::Packet::EchoRequest {
            id: 0,
            seq: 0,
            data: &[],
        },
    ));

    stack.poll(&mut link, 0);
    assert_eq!(link.sent.len(), 2);

    let reply0 = ipv4::Packet::parse(Frame::parse(&link.sent[0]).unwrap().payload).unwrap();
    assert_eq!(
        icmp::Packet::parse(reply0.payload),
        Some(icmp::Packet::EchoReply {
            id: 0xf7ff,
            seq: 0,
            data: &[],
        })
    );

    let reply1 = ipv4::Packet::parse(Frame::parse(&link.sent[1]).unwrap().payload).unwrap();
    assert_eq!(&reply1.payload[2..4], &[0xff, 0xff]);
    assert_eq!(
        icmp::Packet::parse(reply1.payload),
        Some(icmp::Packet::EchoReply {
            id: 0,
            seq: 0,
            data: &[],
        })
    );
}

#[test]
fn queues_icmp_reply_when_link_is_full() {
    let mut link = FakeLink::new();
    let mut stack = Stack::with_address(MAC, 1, IP);

    link.room = 0;
    link.put(&build_icmp_frame(
        MAC,
        PEER_MAC,
        PEER_IP,
        IP,
        0,
        icmp::Packet::EchoRequest {
            id: 10,
            seq: 1,
            data: b"wait",
        },
    ));
    stack.poll(&mut link, 0);
    assert!(link.incoming.is_empty());
    assert!(link.sent.is_empty());

    // Once room is available, the queued reply goes out.
    link.room = 1;
    stack.poll(&mut link, 100);
    assert_eq!(link.sent.len(), 1);
    let ip = ipv4::Packet::parse(Frame::parse(&link.sent[0]).unwrap().payload).unwrap();
    assert_eq!(
        icmp::Packet::parse(ip.payload),
        Some(icmp::Packet::EchoReply {
            id: 10,
            seq: 1,
            data: b"wait",
        })
    );

    // Changing address drops any unsent reply built for the old IP.
    link.sent.clear();
    link.room = 0;
    link.put(&build_icmp_frame(
        MAC,
        PEER_MAC,
        PEER_IP,
        IP,
        0,
        icmp::Packet::EchoRequest {
            id: 10,
            seq: 2,
            data: b"stale",
        },
    ));
    stack.poll(&mut link, 200);
    stack.set_address(Some(OTHER_IP));
    link.room = 1;
    stack.poll(&mut link, 300);
    assert!(link.sent.is_empty());
}
