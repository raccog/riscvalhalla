mod client;

use crate::arp::{
    self, CACHE_TTL, FRAME_LEN, MAX_ATTEMPTS, Operation, Packet, RETRY_INTERVAL,
};
use crate::checksum::{self, Checksum};
use crate::dhcp::{
    CLIENT_PORT, DEFAULT_LEASE_SECS, INITIAL_RETRY, MAX_REQUEST_ATTEMPTS, MESSAGE_LEN, SERVER_PORT,
};
use crate::ethernet::{self, BROADCAST, ETHERTYPE_ARP, ETHERTYPE_IPV4, Frame};
use crate::fake::FakeLink;
use crate::icmp;
use crate::ipv4;
use crate::tcp::{
    self, CLOSE_TIMEOUT, FLAG_ACK, FLAG_FIN, FLAG_PSH, FLAG_RST, FLAG_SYN, INITIAL_RTO,
    MAX_CONNECTIONS, MAX_LISTENERS, MAX_RETRIES, MOST_FOR_PORT, MOST_FOR_PROGRAMS, MSS,
    RX_BUF_SIZE, TIME_WAIT_DURATION, TX_BUF_SIZE,
};
use crate::udp;
use crate::{Connection, FRAME, Link, Stack, parse_ipv4};

const MAC: [u8; 6] = [0x02, 0x72, 0x76, 0x68, 0x61, 0x37];
const IP: [u8; 4] = [10, 1, 2, 77];

const PEER_MAC: [u8; 6] = [0x02, 0x00, 0x00, 0x00, 0x00, 0x01];
const PEER_IP: [u8; 4] = [10, 1, 2, 3];

const OTHER_IP: [u8; 4] = [10, 1, 2, 99];

/// What a stack is given, with this number for the IDs.
fn random(ids: u64) -> [u8; 32] {
    let mut random = [0x5a; 32];
    random[..8].copy_from_slice(&ids.to_le_bytes());
    random
}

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
    let mut stack = Stack::with_address(MAC, random(1), IP);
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
        let mut stack = Stack::with_address(MAC, random(1), IP);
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
    let mut stack = Stack::with_address(MAC, random(1), IP);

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
    let mut stack = Stack::with_address(MAC, random(1), IP);

    link.put(&arp_request(BROADCAST, PEER_MAC, PEER_IP, OTHER_IP, true));
    let next = stack.poll(&mut link, 1_000);

    assert_eq!(next, None);
    assert!(link.sent.is_empty());
    assert_eq!(stack.arp_lookup(PEER_IP, 1_000), None);
}

#[test]
fn ignores_arp_when_no_address_set() {
    let mut link = FakeLink::new();
    let mut stack = Stack::new(MAC, random(1));
    stack.set_address(None);
    assert_eq!(stack.address(), None);

    link.put(&arp_request(BROADCAST, PEER_MAC, PEER_IP, IP, true));
    stack.poll(&mut link, 0);

    assert!(link.sent.is_empty());
    assert_eq!(stack.arp_lookup(PEER_IP, 0), None);
}

#[test]
fn ignores_arp_addressed_to_another_mac() {
    let mut link = FakeLink::new();
    let mut stack = Stack::with_address(MAC, random(1), IP);
    let other_mac = [0x02, 0xaa, 0xbb, 0xcc, 0xdd, 0xee];

    link.put(&arp_request(other_mac, PEER_MAC, PEER_IP, IP, true));
    stack.poll(&mut link, 0);

    assert!(link.sent.is_empty());
    assert_eq!(stack.arp_lookup(PEER_IP, 0), None);
}

#[test]
fn replies_to_arp_probe_without_caching_zero_ip() {
    let mut link = FakeLink::new();
    let mut stack = Stack::with_address(MAC, random(1), IP);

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
    let mut stack = Stack::with_address(MAC, random(1), IP);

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
    let mut stack = Stack::with_address(MAC, random(1), IP);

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
    let mut stack = Stack::with_address(MAC, random(1), IP);

    link.put(&arp_reply(MAC, PEER_MAC, PEER_IP, MAC, IP));
    stack.poll(&mut link, 100);

    assert!(link.sent.is_empty());
    assert_eq!(stack.arp_lookup(PEER_IP, 100), Some(PEER_MAC));
}

#[test]
fn arp_cache_expires_after_ttl() {
    let mut link = FakeLink::new();
    let mut stack = Stack::with_address(MAC, random(1), IP);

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
    let mut stack = Stack::with_address(MAC, random(1), IP);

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
    let mut stack = Stack::with_address(MAC, random(1), IP);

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
    let mut stack = Stack::with_address(MAC, random(1), IP);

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
    let mut stack = Stack::with_address(MAC, random(1), IP);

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
    let mut stack = Stack::with_address(MAC, random(1), IP);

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
    let mut stack = Stack::with_address(MAC, random(1), IP);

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
    let mut a = Stack::with_address(MAC, random(1), IP);
    let mut b = Stack::with_address(PEER_MAC, random(2), PEER_IP);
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
    let mut stack = Stack::with_address(MAC, random(42), IP);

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
    let mut stack = Stack::with_address(MAC, random(1), IP);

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
    let mut stack = Stack::with_address(MAC, random(1), IP);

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
    let mut stack = Stack::with_address(MAC, random(1), IP);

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
    let mut stack = Stack::with_address(MAC, random(1), IP);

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
    let mut stack = Stack::with_address(MAC, random(1), IP);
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
    let mut unconfigured = Stack::new(MAC, random(1));
    unconfigured.set_address(None);
    link.put(&build_icmp_frame(MAC, PEER_MAC, PEER_IP, IP, 0, echo));
    unconfigured.poll(&mut link, 0);
    assert!(link.sent.is_empty());
}

#[test]
fn icmp_echo_checksum_boundary_values() {
    let mut link = FakeLink::new();
    let mut stack = Stack::with_address(MAC, random(1), IP);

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
    let mut stack = Stack::with_address(MAC, random(1), IP);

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

#[test]
fn udp_roundtrip_and_checksum_validation() {
    let src_ip = PEER_IP;
    let dst_ip = IP;
    let payload = b"hello odd";

    let mut buf = [0u8; 64];
    let len = udp::write(&mut buf, src_ip, dst_ip, 12345, 54321, payload).unwrap();
    assert_eq!(len, udp::HEADER_LEN + payload.len());
    // Non-zero checksum is written and validates.
    assert_ne!(&buf[6..8], &[0, 0]);
    assert_eq!(
        udp::Packet::parse(src_ip, dst_ip, &buf[..len]),
        Some(udp::Packet {
            src_port: 12345,
            dst_port: 54321,
            payload,
        })
    );

    // Zero checksum in IPv4 means omitted and must be accepted.
    let mut no_sum = buf;
    no_sum[6..8].copy_from_slice(&[0, 0]);
    assert_eq!(
        udp::Packet::parse(src_ip, dst_ip, &no_sum[..len]),
        Some(udp::Packet {
            src_port: 12345,
            dst_port: 54321,
            payload,
        })
    );

    // Corrupted checksum (flip bit in payload or header) is rejected.
    let mut bad_sum = buf;
    bad_sum[len - 1] ^= 0x01;
    assert_eq!(udp::Packet::parse(src_ip, dst_ip, &bad_sum[..len]), None);
    let mut bad_ip = buf;
    assert_eq!(
        udp::Packet::parse([10, 1, 2, 4], dst_ip, &bad_ip[..len]),
        None
    );

    // Truncated header, length < 8, or length > buffer are rejected.
    assert_eq!(udp::Packet::parse(src_ip, dst_ip, &buf[..7]), None);
    bad_ip[4..6].copy_from_slice(&7u16.to_be_bytes());
    assert_eq!(udp::Packet::parse(src_ip, dst_ip, &bad_ip[..len]), None);
    bad_ip[4..6].copy_from_slice(&((len + 1) as u16).to_be_bytes());
    assert_eq!(udp::Packet::parse(src_ip, dst_ip, &bad_ip[..len]), None);

    // When the one's-complement checksum folds to 0x0000, UDP transmits 0xffff (RFC 768).
    let mut zero_case = [0u8; 16];
    // Choose payload so pseudo-header + header + payload sums to 0xffff -> !(0xffff) = 0 -> 0xffff.
    let s_ip = [0, 0, 0, 0];
    let d_ip = [0, 0, 0, 0];
    // Pseudo-header: proto=17 (0x0011), len=10 (0x000a) -> sum = 0x001b.
    // UDP header: src=0, dst=0, len=10 (0x000a), sum=0 -> total so far = 0x0025.
    // Payload word 0xffda gives total = 0xffff!
    let zlen = udp::write(&mut zero_case, s_ip, d_ip, 0, 0, &[0xff, 0xda]).unwrap();
    assert_eq!(&zero_case[6..8], &[0xff, 0xff]);
    assert!(udp::Packet::parse(s_ip, d_ip, &zero_case[..zlen]).is_some());
}

/// Parsed client DHCP request, used by `FakeDhcpServer` in tests.
struct ClientDhcp {
    dst_mac: [u8; 6],
    src_ip: [u8; 4],
    dst_ip: [u8; 4],
    xid: u32,
    secs: u16,
    flags: u16,
    ciaddr: [u8; 4],
    chaddr: [u8; 6],
    msg_type: u8,
    requested_ip: Option<[u8; 4]>,
    server_id: Option<[u8; 4]>,
}

fn parse_client_dhcp(frame_bytes: &[u8]) -> ClientDhcp {
    let eth = Frame::parse(frame_bytes).expect("valid ethernet frame");
    assert_eq!(eth.ethertype, ETHERTYPE_IPV4);
    let ip = ipv4::Packet::parse(eth.payload).expect("valid IPv4 packet");
    assert_eq!(ip.protocol, ipv4::PROTO_UDP);
    let udp_pkt = udp::Packet::parse(ip.src, ip.dst, ip.payload).expect("valid UDP datagram");
    assert_eq!(udp_pkt.src_port, CLIENT_PORT);
    assert_eq!(udp_pkt.dst_port, SERVER_PORT);

    let d = udp_pkt.payload;
    assert_eq!(d.len(), MESSAGE_LEN);
    assert_eq!(&d[0..4], &[1, 1, 6, 0]);
    assert_eq!(&d[236..240], &[0x63, 0x82, 0x53, 0x63]);

    let mut msg_type = None;
    let mut requested_ip = None;
    let mut server_id = None;
    let mut at = 240;
    while at < d.len() {
        match d[at] {
            0 => at += 1,
            255 => break,
            code => {
                let len = usize::from(d[at + 1]);
                let val = &d[at + 2..at + 2 + len];
                match code {
                    53 => msg_type = Some(val[0]),
                    50 => requested_ip = Some(val.try_into().unwrap()),
                    54 => server_id = Some(val.try_into().unwrap()),
                    _ => {}
                }
                at += 2 + len;
            }
        }
    }

    ClientDhcp {
        dst_mac: eth.dst,
        src_ip: ip.src,
        dst_ip: ip.dst,
        xid: u32::from_be_bytes([d[4], d[5], d[6], d[7]]),
        secs: u16::from_be_bytes([d[8], d[9]]),
        flags: u16::from_be_bytes([d[10], d[11]]),
        ciaddr: d[12..16].try_into().unwrap(),
        chaddr: d[28..34].try_into().unwrap(),
        msg_type: msg_type.expect("DHCP message type option"),
        requested_ip,
        server_id,
    }
}

struct FakeDhcpServer {
    mac: [u8; 6],
    ip: [u8; 4],
    offered_ip: [u8; 4],
    subnet_mask: Option<[u8; 4]>,
    router: Option<[u8; 4]>,
    lease_secs: Option<u32>,
    zero_udp_checksum: bool,
}

impl FakeDhcpServer {
    fn new() -> Self {
        Self {
            mac: PEER_MAC,
            ip: PEER_IP,
            offered_ip: IP,
            subnet_mask: Some([255, 255, 255, 0]),
            router: Some([10, 1, 2, 1]),
            lease_secs: Some(60),
            zero_udp_checksum: false,
        }
    }

    fn build_reply(&self, req: &ClientDhcp, msg_type: u8, xid: u32, chaddr: [u8; 6]) -> Vec<u8> {
        let mut dhcp = vec![0u8; 240];
        dhcp[0..4].copy_from_slice(&[2, 1, 6, 0]);
        dhcp[4..8].copy_from_slice(&xid.to_be_bytes());
        dhcp[10..12].copy_from_slice(&req.flags.to_be_bytes());
        if msg_type != 6 {
            dhcp[16..20].copy_from_slice(&self.offered_ip);
        }
        dhcp[28..34].copy_from_slice(&chaddr);
        dhcp[236..240].copy_from_slice(&[0x63, 0x82, 0x53, 0x63]);

        // Include pad bytes like netboot_test.py.
        dhcp.extend_from_slice(&[0, 0]);
        dhcp.extend_from_slice(&[53, 1, msg_type]);
        dhcp.extend_from_slice(&[54, 4]);
        dhcp.extend_from_slice(&self.ip);
        if msg_type != 6 {
            if let Some(mask) = self.subnet_mask {
                dhcp.extend_from_slice(&[1, 4]);
                dhcp.extend_from_slice(&mask);
            }
            if let Some(router) = self.router {
                dhcp.extend_from_slice(&[3, 4]);
                dhcp.extend_from_slice(&router);
            }
            if let Some(secs) = self.lease_secs {
                dhcp.extend_from_slice(&[51, 4]);
                dhcp.extend_from_slice(&secs.to_be_bytes());
            }
        }
        dhcp.push(255);

        let (dst_mac, dst_ip) = if req.flags & 0x8000 != 0 || req.ciaddr == [0, 0, 0, 0] {
            (BROADCAST, [255, 255, 255, 255])
        } else {
            (chaddr, req.ciaddr)
        };

        let udp_len = udp::HEADER_LEN + dhcp.len();
        let mut frame = vec![0u8; ethernet::HEADER_LEN + ipv4::HEADER_LEN + udp_len];
        let ip_payload = ipv4::write_frame(
            &mut frame,
            dst_mac,
            self.mac,
            self.ip,
            dst_ip,
            ipv4::PROTO_UDP,
            1,
            udp_len,
        )
        .unwrap();
        udp::write(ip_payload, self.ip, dst_ip, SERVER_PORT, CLIENT_PORT, &dhcp).unwrap();
        if self.zero_udp_checksum {
            ip_payload[6..8].copy_from_slice(&[0, 0]);
        }
        frame
    }

    fn respond(&self, frame_bytes: &[u8]) -> Vec<u8> {
        let req = parse_client_dhcp(frame_bytes);
        let reply_type = match req.msg_type {
            1 => 2, // DISCOVER -> OFFER
            3 => 5, // REQUEST -> ACK
            other => panic!("unexpected DHCP message type {other}"),
        };
        self.build_reply(&req, reply_type, req.xid, req.chaddr)
    }
}

#[test]
fn dhcp_acquires_lease_and_answers_arp_and_ping() {
    let server = FakeDhcpServer::new();
    let mut link = FakeLink::new();
    let mut stack = Stack::new(MAC, random(12345));
    assert_eq!(stack.address(), None);

    // First poll sends DHCPDISCOVER immediately.
    let t0 = 500_000;
    let next = stack.poll(&mut link, t0);
    assert_eq!(next, Some(t0 + INITIAL_RETRY));
    assert_eq!(link.sent.len(), 1);
    let discover = parse_client_dhcp(&link.sent[0]);
    assert_eq!(discover.msg_type, 1);
    assert_eq!(discover.dst_mac, BROADCAST);
    assert_eq!(discover.src_ip, [0, 0, 0, 0]);
    assert_eq!(discover.dst_ip, [255, 255, 255, 255]);
    assert_eq!(discover.flags, 0x8000);
    assert_eq!(discover.chaddr, MAC);
    assert_eq!(discover.secs, 0);

    // Deliver OFFER -> stack sends DHCPREQUEST in the same poll.
    let offer = server.respond(&link.sent.remove(0));
    link.put(&offer);
    let t1 = t0 + 10_000;
    let next = stack.poll(&mut link, t1);
    assert_eq!(stack.address(), None);
    assert_eq!(next, Some(t1 + INITIAL_RETRY));
    assert_eq!(link.sent.len(), 1);
    let request = parse_client_dhcp(&link.sent[0]);
    assert_eq!(request.msg_type, 3);
    assert_eq!(request.xid, discover.xid);
    assert_eq!(request.requested_ip, Some(IP));
    assert_eq!(request.server_id, Some(PEER_IP));

    // Deliver ACK -> stack binds to the leased IP and sets T1 timer (30s for 60s lease).
    let ack = server.respond(&link.sent.remove(0));
    link.put(&ack);
    let t2 = t1 + 10_000;
    let next = stack.poll(&mut link, t2);
    assert_eq!(stack.address(), Some(IP));
    assert_eq!(stack.subnet_mask(), Some([255, 255, 255, 0]));
    assert_eq!(stack.router(), Some([10, 1, 2, 1]));
    assert_eq!(next, Some(t2 + 30_000_000));
    assert!(link.sent.is_empty());

    // Now ARP and ICMP echo work immediately on the leased IP.
    link.put(&arp_request(BROADCAST, PEER_MAC, PEER_IP, IP, true));
    link.put(&build_icmp_frame(
        MAC,
        PEER_MAC,
        PEER_IP,
        IP,
        0x4000,
        icmp::Packet::EchoRequest {
            id: 9,
            seq: 1,
            data: b"dhcp-ok",
        },
    ));
    stack.poll(&mut link, t2 + 1_000);
    assert_eq!(link.sent.len(), 2);
    assert_eq!(Frame::parse(&link.sent[0]).unwrap().ethertype, ETHERTYPE_ARP);
    let ping_ip = ipv4::Packet::parse(Frame::parse(&link.sent[1]).unwrap().payload).unwrap();
    assert_eq!(
        icmp::Packet::parse(ping_ip.payload),
        Some(icmp::Packet::EchoReply {
            id: 9,
            seq: 1,
            data: b"dhcp-ok",
        })
    );
}

#[test]
fn dhcp_handles_lost_and_repeated_answers() {
    let server = FakeDhcpServer::new();
    let mut link = FakeLink::new();
    let mut stack = Stack::new(MAC, random(77));

    // 1st DISCOVER is lost.
    let t0 = 1_000_000;
    assert_eq!(stack.poll(&mut link, t0), Some(t0 + INITIAL_RETRY));
    let d1 = parse_client_dhcp(&link.sent.remove(0));
    assert_eq!(d1.secs, 0);

    // 2nd DISCOVER sent after 1s with backoff increasing to 2s and secs = 1.
    let t1 = t0 + INITIAL_RETRY;
    assert_eq!(stack.poll(&mut link, t1), Some(t1 + INITIAL_RETRY * 2));
    let d2_raw = link.sent.remove(0);
    let d2 = parse_client_dhcp(&d2_raw);
    assert_eq!(d2.xid, d1.xid);
    assert_eq!(d2.secs, 1);

    // Deliver stray OFFER (wrong xid), stray OFFER (wrong MAC), and TWO duplicate valid OFFERs.
    link.put(&server.build_reply(&d2, 2, d2.xid ^ 1, MAC));
    link.put(&server.build_reply(&d2, 2, d2.xid, [0x02, 0x11, 0x22, 0x33, 0x44, 0x55]));
    let offer = server.respond(&d2_raw);
    link.put(&offer);
    link.put(&offer);

    let t2 = t1 + 50_000;
    assert_eq!(stack.poll(&mut link, t2), Some(t2 + INITIAL_RETRY));
    assert_eq!(link.sent.len(), 1);
    let r1 = parse_client_dhcp(&link.sent.remove(0));
    assert_eq!(r1.msg_type, 3);

    // 1st REQUEST is lost; another late duplicate OFFER arrives and must be ignored.
    link.put(&offer);
    let t3 = t2 + INITIAL_RETRY;
    assert_eq!(stack.poll(&mut link, t3), Some(t3 + INITIAL_RETRY * 2));
    assert_eq!(link.sent.len(), 1);
    let r2_raw = link.sent.remove(0);
    let r2 = parse_client_dhcp(&r2_raw);
    assert_eq!(r2.msg_type, 3);
    assert_eq!(r2.xid, d2.xid);

    // Deliver duplicate ACKs: first binds, second is ignored without altering state.
    let ack = server.respond(&r2_raw);
    link.put(&ack);
    link.put(&ack);
    let t4 = t3 + 20_000;
    assert_eq!(stack.poll(&mut link, t4), Some(t4 + 30_000_000));
    assert_eq!(stack.address(), Some(IP));
    assert!(link.sent.is_empty());
}

#[test]
fn dhcp_falls_back_to_discover_after_request_timeouts() {
    let server = FakeDhcpServer::new();
    let mut link = FakeLink::new();
    let mut stack = Stack::new(MAC, random(99));

    let mut now = 0u64;
    stack.poll(&mut link, now);
    let d1_raw = link.sent.remove(0);
    let d1 = parse_client_dhcp(&d1_raw);

    // Server sends OFFER, then drops every REQUEST.
    link.put(&server.respond(&d1_raw));
    for attempt in 0..MAX_REQUEST_ATTEMPTS {
        let next = stack.poll(&mut link, now).expect("retry timer");
        assert_eq!(link.sent.len(), 1, "attempt {attempt}");
        let req = parse_client_dhcp(&link.sent.remove(0));
        assert_eq!(req.msg_type, 3);
        assert_eq!(req.xid, d1.xid);
        now = next;
    }

    // Final REQUEST timeout falls back to DISCOVER with a brand new xid.
    let next = stack.poll(&mut link, now);
    assert_eq!(next, Some(now + INITIAL_RETRY));
    assert_eq!(link.sent.len(), 1);
    let d2_raw = link.sent.remove(0);
    let d2 = parse_client_dhcp(&d2_raw);
    assert_eq!(d2.msg_type, 1);
    assert_ne!(d2.xid, d1.xid);

    // Now the server answers normally and the stack completes the lease.
    link.put(&server.respond(&d2_raw));
    stack.poll(&mut link, now + 10_000);
    let r = link.sent.remove(0);
    link.put(&server.respond(&r));
    stack.poll(&mut link, now + 20_000);
    assert_eq!(stack.address(), Some(IP));
}

#[test]
fn dhcp_handles_nak_in_requesting() {
    let server = FakeDhcpServer::new();
    let mut link = FakeLink::new();
    let mut stack = Stack::new(MAC, random(5));

    stack.poll(&mut link, 0);
    let d1_raw = link.sent.remove(0);
    let d1 = parse_client_dhcp(&d1_raw);

    link.put(&server.respond(&d1_raw));
    stack.poll(&mut link, 10_000);
    let r1 = parse_client_dhcp(&link.sent.remove(0));

    // Server sends NAK -> stack immediately restarts DISCOVER with a fresh xid.
    link.put(&server.build_reply(&r1, 6, r1.xid, MAC));
    stack.poll(&mut link, 20_000);
    assert_eq!(stack.address(), None);
    assert_eq!(link.sent.len(), 1);
    let d2 = parse_client_dhcp(&link.sent[0]);
    assert_eq!(d2.msg_type, 1);
    assert_ne!(d2.xid, d1.xid);
}

#[test]
fn dhcp_renews_at_t1_rebinds_at_t2_and_expires() {
    let server = FakeDhcpServer::new();
    let mut link = FakeLink::new();
    let mut stack = Stack::new(MAC, random(314));

    // Acquire a 60-second lease at t = 1_000_000.
    let t_bind = 1_000_000;
    stack.poll(&mut link, t_bind);
    let d = link.sent.remove(0);
    link.put(&server.respond(&d));
    stack.poll(&mut link, t_bind);
    let r = link.sent.remove(0);
    link.put(&server.respond(&r));
    let t1 = stack.poll(&mut link, t_bind).expect("T1 timer");
    assert_eq!(t1, t_bind + 30_000_000);
    assert_eq!(stack.address(), Some(IP));

    // At T1 (30s): client sends unicast REQUEST directly to server with ciaddr = IP, no opt 50/54.
    let next = stack.poll(&mut link, t1);
    assert_eq!(next, Some(t1 + INITIAL_RETRY));
    assert_eq!(stack.address(), Some(IP));
    assert_eq!(link.sent.len(), 1);
    let renew_raw = link.sent.remove(0);
    let renew = parse_client_dhcp(&renew_raw);
    assert_eq!(renew.msg_type, 3);
    assert_eq!(renew.dst_mac, PEER_MAC);
    assert_eq!(renew.src_ip, IP);
    assert_eq!(renew.dst_ip, PEER_IP);
    assert_eq!(renew.ciaddr, IP);
    assert_eq!(renew.flags, 0);
    assert_eq!(renew.requested_ip, None);
    assert_eq!(renew.server_id, None);

    // Server ACKs renewal -> lease extends by another 60s (T1 = t_renew + 30s).
    let t_renewed = t1 + 5_000;
    link.put(&server.respond(&renew_raw));
    let next_t1 = stack.poll(&mut link, t_renewed).expect("new T1 timer");
    assert_eq!(next_t1, t_renewed + 30_000_000);
    assert_eq!(stack.address(), Some(IP));

    // Now simulate server going silent through Renewing -> Rebinding (T2 = 52s) -> Expiry (60s).
    let t2 = t_renewed + 52_000_000;
    let t_exp = t_renewed + 60_000_000;
    stack.poll(&mut link, next_t1);
    let renew2 = parse_client_dhcp(&link.sent.remove(0));
    assert_eq!(renew2.dst_mac, PEER_MAC);

    // At T2: client transitions to Rebinding and broadcasts REQUEST with ciaddr = IP.
    let next = stack.poll(&mut link, t2);
    assert_eq!(next, Some(t2 + INITIAL_RETRY));
    assert_eq!(stack.address(), Some(IP));
    let rebind = parse_client_dhcp(&link.sent.remove(0));
    assert_eq!(rebind.msg_type, 3);
    assert_eq!(rebind.dst_mac, BROADCAST);
    assert_eq!(rebind.src_ip, IP);
    assert_eq!(rebind.dst_ip, [255, 255, 255, 255]);
    assert_eq!(rebind.ciaddr, IP);
    assert_eq!(rebind.flags, 0x8000);
    assert_eq!(rebind.requested_ip, None);
    assert_eq!(rebind.server_id, None);

    // At expiry: lease is dropped, address becomes None, and client sends fresh DISCOVER.
    let next = stack.poll(&mut link, t_exp);
    assert_eq!(stack.address(), None);
    assert_eq!(next, Some(t_exp + INITIAL_RETRY));
    assert_eq!(link.sent.len(), 1);
    let rediscover = parse_client_dhcp(&link.sent[0]);
    assert_eq!(rediscover.msg_type, 1);
}

#[test]
fn dhcp_releases_address_on_nak_during_renew() {
    let server = FakeDhcpServer::new();
    let mut link = FakeLink::new();
    let mut stack = Stack::new(MAC, random(42));

    stack.poll(&mut link, 0);
    let d = link.sent.remove(0);
    link.put(&server.respond(&d));
    stack.poll(&mut link, 0);
    let r = link.sent.remove(0);
    link.put(&server.respond(&r));
    let t1 = stack.poll(&mut link, 0).unwrap();
    assert_eq!(stack.address(), Some(IP));

    stack.poll(&mut link, t1);
    let renew = parse_client_dhcp(&link.sent.remove(0));

    // Server rejects renewal with NAK.
    link.put(&server.build_reply(&renew, 6, renew.xid, MAC));
    stack.poll(&mut link, t1 + 1_000);
    assert_eq!(stack.address(), None);
    assert_eq!(link.sent.len(), 1);
    assert_eq!(parse_client_dhcp(&link.sent[0]).msg_type, 1);
}

#[test]
fn dhcp_works_when_server_omits_lease_time_and_udp_checksum() {
    // Matches tests/soc/netboot_test.py's minimal DHCP server.
    let server = FakeDhcpServer {
        router: None,
        lease_secs: None,
        zero_udp_checksum: true,
        ..FakeDhcpServer::new()
    };
    let mut link = FakeLink::new();
    let mut stack = Stack::new(MAC, random(7));

    stack.poll(&mut link, 0);
    let d = link.sent.remove(0);
    link.put(&server.respond(&d));
    stack.poll(&mut link, 1_000);
    let r = link.sent.remove(0);
    link.put(&server.respond(&r));
    let next = stack.poll(&mut link, 2_000);

    assert_eq!(stack.address(), Some(IP));
    assert_eq!(stack.subnet_mask(), Some([255, 255, 255, 0]));
    assert_eq!(stack.router(), None);
    assert_eq!(
        next,
        Some(2_000 + u64::from(DEFAULT_LEASE_SECS / 2) * 1_000_000)
    );
}

#[test]
fn dhcp_retries_when_link_is_full() {
    let mut link = FakeLink::new();
    let mut stack = Stack::new(MAC, random(1));

    link.room = 0;
    // TX full: nothing sent and no busy-loop timer returned.
    assert_eq!(stack.poll(&mut link, 100), None);
    assert!(link.sent.is_empty());

    // Once TX room opens up, DHCPDISCOVER goes out immediately.
    link.room = 1;
    assert_eq!(stack.poll(&mut link, 200), Some(200 + INITIAL_RETRY));
    assert_eq!(link.sent.len(), 1);
    assert_eq!(parse_client_dhcp(&link.sent[0]).msg_type, 1);
}

#[allow(clippy::too_many_arguments)]
fn build_tcp_frame(
    src_mac: [u8; 6],
    dst_mac: [u8; 6],
    src_ip: [u8; 4],
    dst_ip: [u8; 4],
    src_port: u16,
    dst_port: u16,
    seq: u32,
    ack: u32,
    flags: u8,
    window: u16,
    mss: Option<u16>,
    payload: &[u8],
) -> Vec<u8> {
    let mut buf = vec![0u8; FRAME];
    let len = tcp::write_segment(
        &mut buf, dst_mac, src_mac, src_ip, dst_ip, 1, src_port, dst_port, seq, ack, flags, window,
        mss, payload,
    )
    .unwrap();
    buf.truncate(len);
    buf
}

struct OwnedTcp {
    dst_port: u16,
    seq: u32,
    ack: u32,
    flags: u8,
    window: u16,
    mss: Option<u16>,
    payload: Vec<u8>,
}

fn parse_tcp_frame(frame_bytes: &[u8]) -> ((), OwnedTcp) {
    let eth = Frame::parse(frame_bytes).expect("valid ethernet");
    assert_eq!(eth.ethertype, ETHERTYPE_IPV4);
    let ip = ipv4::Packet::parse(eth.payload).expect("valid ipv4");
    assert_eq!(ip.protocol, ipv4::PROTO_TCP);
    let seg = tcp::Segment::parse(ip.src, ip.dst, ip.payload).expect("valid tcp");
    (
        (),
        OwnedTcp {
            dst_port: seg.dst_port,
            seq: seg.seq,
            ack: seg.ack,
            flags: seg.flags,
            window: seg.window,
            mss: seg.mss,
            payload: seg.payload.to_vec(),
        },
    )
}

/// Completes a clean 3-way handshake from `PEER_IP:client_port` to `IP:server_port`, returning
/// `(connection, client_next_seq, server_next_seq)`.
fn tcp_connect(
    stack: &mut Stack,
    link: &mut FakeLink,
    client_port: u16,
    server_port: u16,
    client_iss: u32,
    window: u16,
    now: u64,
) -> (Connection, u32, u32) {
    link.put(&build_tcp_frame(
        PEER_MAC,
        MAC,
        PEER_IP,
        IP,
        client_port,
        server_port,
        client_iss,
        0,
        FLAG_SYN,
        window,
        Some(MSS),
        &[],
    ));
    stack.poll(link, now);
    assert_eq!(link.sent.len(), 1);
    let (_, syn_ack) = parse_tcp_frame(&link.sent.remove(0));
    assert_eq!(syn_ack.flags, FLAG_SYN | FLAG_ACK);
    assert_eq!(syn_ack.ack, client_iss.wrapping_add(1));
    assert_eq!(syn_ack.mss, Some(MSS));

    let client_seq = client_iss.wrapping_add(1);
    let server_seq = syn_ack.seq.wrapping_add(1);
    link.put(&build_tcp_frame(
        PEER_MAC,
        MAC,
        PEER_IP,
        IP,
        client_port,
        server_port,
        client_seq,
        server_seq,
        FLAG_ACK,
        window,
        None,
        &[],
    ));
    stack.poll(link, now + 100);
    assert!(link.sent.is_empty());
    let conn = stack.accept(server_port).expect("accepted connection");
    (conn, client_seq, server_seq)
}

#[test]
fn tcp_handshake_echo_and_graceful_close() {
    let mut link = FakeLink::new();
    let mut stack = Stack::with_address(MAC, random(1), IP);
    assert!(stack.listen(23));
    assert_eq!(stack.accept(23), None);

    let (conn, mut c_seq, mut s_seq) = tcp_connect(&mut stack, &mut link, 40_000, 23, 1_000, 4096, 0);
    // Second accept returns None until another connection opens.
    assert_eq!(stack.accept(23), None);
    let mut buf = [0u8; 64];
    assert_eq!(stack.read(conn, &mut buf), None);

    // Client sends a line.
    let line = b"hello microkernel\n";
    link.put(&build_tcp_frame(
        PEER_MAC,
        MAC,
        PEER_IP,
        IP,
        40_000,
        23,
        c_seq,
        s_seq,
        FLAG_ACK | FLAG_PSH,
        4096,
        None,
        line,
    ));
    c_seq = c_seq.wrapping_add(line.len() as u32);
    stack.poll(&mut link, 1_000);
    // Stack ACKs the received line.
    assert_eq!(link.sent.len(), 1);
    let (_, ack) = parse_tcp_frame(&link.sent.remove(0));
    assert_eq!(ack.flags, FLAG_ACK);
    assert_eq!(ack.ack, c_seq);

    // Server reads and echoes the line back.
    assert_eq!(stack.read(conn, &mut buf), Some(line.len()));
    assert_eq!(&buf[..line.len()], line);
    assert_eq!(stack.read(conn, &mut buf), None);
    assert_eq!(stack.write(conn, line), line.len());
    stack.poll(&mut link, 2_000);

    assert_eq!(link.sent.len(), 1);
    let (_, data_seg) = parse_tcp_frame(&link.sent.remove(0));
    assert_eq!(data_seg.seq, s_seq);
    assert_eq!(data_seg.ack, c_seq);
    assert_eq!(data_seg.flags, FLAG_ACK | FLAG_PSH);
    assert_eq!(data_seg.payload, line);
    s_seq = s_seq.wrapping_add(line.len() as u32);

    // Client ACKs echoed data and sends FIN.
    link.put(&build_tcp_frame(
        PEER_MAC,
        MAC,
        PEER_IP,
        IP,
        40_000,
        23,
        c_seq,
        s_seq,
        FLAG_ACK | FLAG_FIN,
        4096,
        None,
        &[],
    ));
    c_seq = c_seq.wrapping_add(1);
    stack.poll(&mut link, 3_000);
    assert_eq!(link.sent.len(), 1);
    let (_, fin_ack) = parse_tcp_frame(&link.sent.remove(0));
    assert_eq!(fin_ack.flags, FLAG_ACK);
    assert_eq!(fin_ack.ack, c_seq);

    // Application sees EOF and closes its side -> stack sends FIN.
    assert_eq!(stack.read(conn, &mut buf), Some(0));
    stack.close(conn);
    stack.poll(&mut link, 4_000);
    assert_eq!(link.sent.len(), 1);
    let (_, our_fin) = parse_tcp_frame(&link.sent.remove(0));
    assert_eq!(our_fin.flags, FLAG_ACK | FLAG_FIN);
    assert_eq!(our_fin.seq, s_seq);
    s_seq = s_seq.wrapping_add(1);

    // Client ACKs our FIN -> connection fully closed.
    link.put(&build_tcp_frame(
        PEER_MAC,
        MAC,
        PEER_IP,
        IP,
        40_000,
        23,
        c_seq,
        s_seq,
        FLAG_ACK,
        4096,
        None,
        &[],
    ));
    assert_eq!(stack.poll(&mut link, 5_000), None);
    assert!(link.sent.is_empty());
    // Stale handle is closed.
    assert_eq!(stack.read(conn, &mut buf), Some(0));
    assert_eq!(stack.write(conn, b"x"), 0);
}

#[test]
fn tcp_server_initiated_close_flushes_pending_data() {
    let mut link = FakeLink::new();
    let mut stack = Stack::with_address(MAC, random(2), IP);
    assert!(stack.listen(80));

    let (conn, mut c_seq, mut s_seq) = tcp_connect(&mut stack, &mut link, 41_000, 80, 500, 4096, 0);

    // Write goodbye payload and immediately call close() before poll().
    let msg = b"goodbye";
    assert_eq!(stack.write(conn, msg), msg.len());
    stack.close(conn);
    assert_eq!(stack.write(conn, b"more"), 0);

    let timer = stack.poll(&mut link, 1_000);
    assert!(timer.is_some());
    assert_eq!(link.sent.len(), 1);
    let (_, seg) = parse_tcp_frame(&link.sent.remove(0));
    assert_eq!(seg.seq, s_seq);
    assert_eq!(seg.payload, msg);
    assert_eq!(seg.flags, FLAG_ACK | FLAG_PSH | FLAG_FIN);
    s_seq = s_seq.wrapping_add(msg.len() as u32 + 1);

    // Client ACKs our data + FIN and sends its own FIN in one segment.
    link.put(&build_tcp_frame(
        PEER_MAC,
        MAC,
        PEER_IP,
        IP,
        41_000,
        80,
        c_seq,
        s_seq,
        FLAG_ACK | FLAG_FIN,
        4096,
        None,
        &[],
    ));
    c_seq = c_seq.wrapping_add(1);
    let tw_end = stack.poll(&mut link, 2_000);
    assert_eq!(tw_end, Some(2_000 + TIME_WAIT_DURATION));
    assert_eq!(link.sent.len(), 1);
    let (_, final_ack) = parse_tcp_frame(&link.sent.remove(0));
    assert_eq!(final_ack.flags, FLAG_ACK);
    assert_eq!(final_ack.ack, c_seq);

    // After TIME_WAIT expires, timer is cleared and slot is freed.
    assert_eq!(stack.poll(&mut link, 2_000 + TIME_WAIT_DURATION), None);
    assert!(link.sent.is_empty());
}

#[test]
fn tcp_rst_on_closed_port_and_bad_checksum_dropped() {
    let mut link = FakeLink::new();
    let mut stack = Stack::with_address(MAC, random(3), IP);
    assert!(stack.listen(23));

    // SYN to closed port 9999 -> RST|ACK.
    link.put(&build_tcp_frame(
        PEER_MAC, MAC, PEER_IP, IP, 50_000, 9999, 777, 0, FLAG_SYN, 4096, None, &[],
    ));
    stack.poll(&mut link, 0);
    assert_eq!(link.sent.len(), 1);
    let (_, rst) = parse_tcp_frame(&link.sent.remove(0));
    assert_eq!(rst.flags, FLAG_RST | FLAG_ACK);
    assert_eq!(rst.seq, 0);
    assert_eq!(rst.ack, 778);

    // Stray ACK to closed port -> RST with seq = seg.ack.
    link.put(&build_tcp_frame(
        PEER_MAC, MAC, PEER_IP, IP, 50_001, 9999, 10, 4242, FLAG_ACK, 4096, None, &[],
    ));
    stack.poll(&mut link, 100);
    assert_eq!(link.sent.len(), 1);
    let (_, rst) = parse_tcp_frame(&link.sent.remove(0));
    assert_eq!(rst.flags, FLAG_RST);
    assert_eq!(rst.seq, 4242);

    // RST to closed port -> no response.
    link.put(&build_tcp_frame(
        PEER_MAC, MAC, PEER_IP, IP, 50_002, 9999, 10, 0, FLAG_RST, 0, None, &[],
    ));
    // Bad TCP checksum -> silently dropped.
    let mut bad = build_tcp_frame(
        PEER_MAC, MAC, PEER_IP, IP, 50_003, 23, 10, 0, FLAG_SYN, 4096, None, &[],
    );
    *bad.last_mut().unwrap() ^= 0xff;
    link.put(&bad);
    stack.poll(&mut link, 200);
    assert!(link.sent.is_empty());

    // RST on an active connection transitions it to Closed; read returns Some(0) until close().
    let (conn, c_seq, s_seq) = tcp_connect(&mut stack, &mut link, 50_004, 23, 100, 4096, 300);
    link.put(&build_tcp_frame(
        PEER_MAC, MAC, PEER_IP, IP, 50_004, 23, c_seq, s_seq, FLAG_RST, 0, None, &[],
    ));
    stack.poll(&mut link, 400);
    assert!(link.sent.is_empty());
    let mut buf = [0u8; 8];
    assert_eq!(stack.read(conn, &mut buf), Some(0));
    assert_eq!(stack.write(conn, b"nope"), 0);
    stack.close(conn);
}

#[test]
fn tcp_listen_limits_and_multiple_connections() {
    let mut link = FakeLink::new();
    let mut stack = Stack::with_address(MAC, random(4), IP);

    assert!(!stack.listen(0));
    for p in 1..=MAX_LISTENERS as u16 {
        assert!(stack.listen(1000 + p));
    }
    // Re-listening on an existing port is idempotent.
    assert!(stack.listen(1001));
    // Beyond MAX_LISTENERS returns false.
    assert!(!stack.listen(2000));

    // Open MAX_CONNECTIONS concurrent connections.
    let mut conns = Vec::new();
    for i in 0..MAX_CONNECTIONS {
        let port = 1001 + (i % MAX_LISTENERS) as u16;
        let (conn, c_seq, s_seq) =
            tcp_connect(&mut stack, &mut link, 30_000 + i as u16, port, 100 * i as u32, 4096, 0);
        conns.push((conn, port, 30_000 + i as u16, c_seq, s_seq));
    }

    // Send distinct messages on each connection and verify isolation.
    for (i, &(conn, port, c_port, c_seq, s_seq)) in conns.iter().enumerate() {
        let payload = [b'A' + i as u8; 16];
        link.put(&build_tcp_frame(
            PEER_MAC, MAC, PEER_IP, IP, c_port, port, c_seq, s_seq, FLAG_ACK, 4096, None, &payload,
        ));
        stack.poll(&mut link, 1_000);
        link.sent.clear();
        let mut buf = [0u8; 32];
        assert_eq!(stack.read(conn, &mut buf), Some(16));
        assert_eq!(&buf[..16], &payload);
    }

    // Close all connections via RST and confirm a fresh connection can reuse the slots.
    for &(conn, port, c_port, c_seq, s_seq) in &conns {
        link.put(&build_tcp_frame(
            PEER_MAC,
            MAC,
            PEER_IP,
            IP,
            c_port,
            port,
            c_seq + 16,
            s_seq,
            FLAG_RST,
            0,
            None,
            &[],
        ));
        stack.poll(&mut link, 2_000);
        stack.close(conn);
    }
    let (reused, _, _) = tcp_connect(&mut stack, &mut link, 39_999, 1001, 999, 4096, 3_000);
    // Old handle from slot 0 must NOT read from or close the new connection!
    assert_ne!(reused, conns[0].0);
    let mut buf = [0u8; 8];
    assert_eq!(stack.read(conns[0].0, &mut buf), Some(0));
    stack.close(conns[0].0);
    assert_eq!(stack.read(reused, &mut buf), None);
}

#[test]
fn tcp_out_of_order_overlapping_reassembly_and_ooo_fin() {
    let mut link = FakeLink::new();
    let mut stack = Stack::with_address(MAC, random(5), IP);
    assert!(stack.listen(23));

    let (conn, c_seq, s_seq) = tcp_connect(&mut stack, &mut link, 42_000, 23, 10_000, 4096, 0);
    let full: Vec<u8> = (0..30u8).collect();

    // Send [20..30) + FIN first (both OOO!).
    link.put(&build_tcp_frame(
        PEER_MAC,
        MAC,
        PEER_IP,
        IP,
        42_000,
        23,
        c_seq + 20,
        s_seq,
        FLAG_ACK | FLAG_FIN,
        4096,
        None,
        &full[20..30],
    ));
    // Send [10..20) next.
    link.put(&build_tcp_frame(
        PEER_MAC,
        MAC,
        PEER_IP,
        IP,
        42_000,
        23,
        c_seq + 10,
        s_seq,
        FLAG_ACK,
        4096,
        None,
        &full[10..20],
    ));
    // Send overlapping [5..15) next.
    link.put(&build_tcp_frame(
        PEER_MAC,
        MAC,
        PEER_IP,
        IP,
        42_000,
        23,
        c_seq + 5,
        s_seq,
        FLAG_ACK,
        4096,
        None,
        &full[5..15],
    ));
    stack.poll(&mut link, 1_000);
    // ACK must still name c_seq (gap [0..5) missing).
    assert_eq!(link.sent.len(), 1);
    let (_, dup_ack) = parse_tcp_frame(&link.sent.remove(0));
    assert_eq!(dup_ack.ack, c_seq);
    let mut out = [0u8; 64];
    assert_eq!(stack.read(conn, &mut out), None);

    // Now fill [0..5) -> all 30 bytes AND the buffered FIN become contiguous!
    link.put(&build_tcp_frame(
        PEER_MAC,
        MAC,
        PEER_IP,
        IP,
        42_000,
        23,
        c_seq,
        s_seq,
        FLAG_ACK,
        4096,
        None,
        &full[0..5],
    ));
    stack.poll(&mut link, 2_000);
    assert_eq!(link.sent.len(), 1);
    let (_, ack) = parse_tcp_frame(&link.sent.remove(0));
    assert_eq!(ack.ack, c_seq + 31); // 30 bytes + 1 for FIN

    // Read in two pieces; EOF only after all 30 bytes are drained.
    assert_eq!(stack.read(conn, &mut out[..12]), Some(12));
    assert_eq!(&out[..12], &full[..12]);
    assert_eq!(stack.read(conn, &mut out[12..]), Some(18));
    assert_eq!(&out[..30], &full[..]);
    assert_eq!(stack.read(conn, &mut out), Some(0));
}

#[test]
fn tcp_retransmits_syn_ack_data_and_fast_retransmits() {
    let mut link = FakeLink::new();
    let mut stack = Stack::with_address(MAC, random(6), IP);
    assert!(stack.listen(23));

    // 1. Drop initial SYN-ACK -> RTO retransmits identical SYN-ACK.
    link.put(&build_tcp_frame(
        PEER_MAC, MAC, PEER_IP, IP, 43_000, 23, 5_000, 0, FLAG_SYN, 4096, Some(MSS), &[],
    ));
    let t1 = stack.poll(&mut link, 1_000).expect("SYN-ACK RTO");
    assert_eq!(t1, 1_000 + INITIAL_RTO);
    let (_, first_sa) = parse_tcp_frame(&link.sent.remove(0));

    let t2 = stack.poll(&mut link, t1).expect("backoff RTO");
    assert_eq!(t2, t1 + INITIAL_RTO * 2);
    assert_eq!(link.sent.len(), 1);
    let (_, retry_sa) = parse_tcp_frame(&link.sent.remove(0));
    assert_eq!(retry_sa.seq, first_sa.seq);
    assert_eq!(retry_sa.ack, first_sa.ack);

    // Complete handshake.
    let c_seq = 5_001;
    let s_seq = first_sa.seq.wrapping_add(1);
    link.put(&build_tcp_frame(
        PEER_MAC, MAC, PEER_IP, IP, 43_000, 23, c_seq, s_seq, FLAG_ACK, 4096, None, &[],
    ));
    stack.poll(&mut link, t1 + 100);
    let conn = stack.accept(23).unwrap();

    // 2. Write two segments; pretend segment 1 is lost and client sends 3 dup-ACKs for s_seq.
    let data = vec![0x42u8; 2000];
    assert_eq!(stack.write(conn, &data), 2000);
    let rto = stack.poll(&mut link, t1 + 200).unwrap();
    assert_eq!(link.sent.len(), 2); // 1460 + 540 bytes
    let (_, seg1) = parse_tcp_frame(&link.sent[0]);
    assert_eq!(seg1.seq, s_seq);
    assert_eq!(seg1.payload.len(), usize::from(MSS));
    link.sent.clear();

    // Send 3 duplicate ACKs before RTO -> immediate fast retransmit of seg1!
    for i in 0..3 {
        link.put(&build_tcp_frame(
            PEER_MAC,
            MAC,
            PEER_IP,
            IP,
            43_000,
            23,
            c_seq,
            s_seq,
            FLAG_ACK,
            4096,
            None,
            &[],
        ));
        stack.poll(&mut link, t1 + 300 + i * 10);
    }
    assert!(t1 + 320 < rto);
    assert_eq!(link.sent.len(), 1);
    let (_, fast_rtx) = parse_tcp_frame(&link.sent.remove(0));
    assert_eq!(fast_rtx.seq, s_seq);
    assert_eq!(fast_rtx.payload.len(), usize::from(MSS));

    // 3. Drop everything until MAX_RETRIES -> connection declared lost.
    let mut now = t1 + 320;
    for _ in 0..=MAX_RETRIES {
        let Some(next) = stack.poll(&mut link, now) else {
            break;
        };
        link.sent.clear();
        now = next;
    }
    stack.poll(&mut link, now);
    let mut buf = [0u8; 16];
    assert_eq!(stack.read(conn, &mut buf), Some(0));
    stack.close(conn);
}

#[test]
fn tcp_window_update_and_zero_window_probe() {
    let mut link = FakeLink::new();
    let mut stack = Stack::with_address(MAC, random(7), IP);
    assert!(stack.listen(23));

    let (conn, mut c_seq, s_seq) = tcp_connect(&mut stack, &mut link, 44_000, 23, 2_000, 4096, 0);

    // 1. Fill the stack's RX buffer completely -> advertised window drops to 0.
    let mut remaining = RX_BUF_SIZE;
    while remaining > 0 {
        let chunk = remaining.min(1024);
        link.put(&build_tcp_frame(
            PEER_MAC,
            MAC,
            PEER_IP,
            IP,
            44_000,
            23,
            c_seq,
            s_seq,
            FLAG_ACK,
            4096,
            None,
            &vec![0xaa; chunk],
        ));
        c_seq = c_seq.wrapping_add(chunk as u32);
        remaining -= chunk;
    }
    stack.poll(&mut link, 1_000);
    let (_, ack) = parse_tcp_frame(&link.sent.pop().unwrap());
    link.sent.clear();
    assert_eq!(ack.ack, c_seq);
    assert_eq!(ack.window, 0);

    // Reading RX buffer triggers an immediate window-update ACK on next poll.
    let mut rx = vec![0u8; RX_BUF_SIZE];
    assert_eq!(stack.read(conn, &mut rx), Some(RX_BUF_SIZE));
    stack.poll(&mut link, 2_000);
    assert_eq!(link.sent.len(), 1);
    let (_, win_upd) = parse_tcp_frame(&link.sent.remove(0));
    assert_eq!(win_upd.flags, FLAG_ACK);
    assert_eq!(win_upd.window, RX_BUF_SIZE as u16);

    // 2. Peer shrinks its window to 0 while server has data to send -> zero-window probe!
    link.put(&build_tcp_frame(
        PEER_MAC, MAC, PEER_IP, IP, 44_000, 23, c_seq, s_seq, FLAG_ACK, 0, None, &[],
    ));
    stack.poll(&mut link, 3_000);
    assert!(link.sent.is_empty());

    assert_eq!(stack.write(conn, b"probe-me"), 8);
    let probe_at = stack.poll(&mut link, 4_000).expect("probe timer armed");
    assert!(link.sent.is_empty()); // Held back while peer window == 0.

    // At probe timeout, stack sends a 1-byte zero-window probe.
    stack.poll(&mut link, probe_at);
    assert_eq!(link.sent.len(), 1);
    let (_, probe) = parse_tcp_frame(&link.sent.remove(0));
    assert_eq!(probe.seq, s_seq);
    assert_eq!(probe.payload, b"p");

    // Peer opens window (without having accepted the probe byte) -> stack immediately sends all 8!
    link.put(&build_tcp_frame(
        PEER_MAC, MAC, PEER_IP, IP, 44_000, 23, c_seq, s_seq, FLAG_ACK, 4096, None, &[],
    ));
    stack.poll(&mut link, probe_at + 100);
    assert!(!link.sent.is_empty());
    let mut collected = vec![0u8; 8];
    let mut covered = [false; 8];
    for raw in link.sent.drain(..) {
        let (_, seg) = parse_tcp_frame(&raw);
        let off = seg.seq.wrapping_sub(s_seq) as usize;
        for (k, &b) in seg.payload.iter().enumerate() {
            collected[off + k] = b;
            covered[off + k] = true;
        }
    }
    assert!(covered.iter().all(|&c| c));
    assert_eq!(&collected, b"probe-me");
}

/// The number that the server's side of a new connection starts from.
fn initial_sequence(random: [u8; 32], address: [u8; 4], port: u16, now: u64) -> u32 {
    let mut link = FakeLink::new();
    let mut stack = Stack::with_address(MAC, random, address);
    assert!(stack.listen(23));
    link.put(&build_tcp_frame(
        PEER_MAC,
        MAC,
        PEER_IP,
        address,
        port,
        23,
        1000,
        0,
        FLAG_SYN,
        4096,
        None,
        &[],
    ));
    stack.poll(&mut link, now);
    parse_tcp_frame(&link.sent.remove(0)).1.seq
}

#[test]
fn tcp_initial_sequence_numbers_follow_rfc_6528() {
    const SECOND: u64 = 1_000_000;
    let random: [u8; 32] = core::array::from_fn(|i| i as u8);
    let first = initial_sequence(random, IP, 40_000, SECOND);
    // Worked out with Python's hashlib.
    assert_eq!(first, 0xb80e_02a7);
    // The same two ends go on from there with the time, 250,000 a second.
    let later = initial_sequence(random, IP, 40_000, 3 * SECOND);
    assert_eq!(later.wrapping_sub(first), 500_000);

    // What others can see says nothing of it, and everything else changes it.
    let mut other_ids = random;
    other_ids[..8].fill(0xff);
    assert_eq!(initial_sequence(other_ids, IP, 40_000, SECOND), first);
    assert_ne!(initial_sequence(random, IP, 40_001, SECOND), first);
    assert_ne!(initial_sequence(random, OTHER_IP, 40_000, SECOND), first);
    for i in 8..32 {
        let mut other = random;
        other[i] ^= 1;
        assert_ne!(initial_sequence(other, IP, 40_000, SECOND), first, "{i}");
    }
}

#[test]
fn tcp_sequence_number_wraparound() {
    let mut link = FakeLink::new();
    let mut stack = Stack::with_address(MAC, random(8), IP);
    assert!(stack.listen(23));

    // Start client ISN just before u32::MAX so data + OOO + FIN wrap across 0.
    let iss = u32::MAX - 10;
    let (conn, c_seq, s_seq) = tcp_connect(&mut stack, &mut link, 45_000, 23, iss, 4096, 0);
    let data = b"0123456789abcdefghij"; // 20 bytes wrapping across 0

    // Send second half [10..20) + FIN first (wrapped past 0), then first half [0..10).
    link.put(&build_tcp_frame(
        PEER_MAC,
        MAC,
        PEER_IP,
        IP,
        45_000,
        23,
        c_seq.wrapping_add(10),
        s_seq,
        FLAG_ACK | FLAG_FIN,
        4096,
        None,
        &data[10..20],
    ));
    stack.poll(&mut link, 1_000);
    link.sent.clear();

    link.put(&build_tcp_frame(
        PEER_MAC,
        MAC,
        PEER_IP,
        IP,
        45_000,
        23,
        c_seq,
        s_seq,
        FLAG_ACK,
        4096,
        None,
        &data[0..10],
    ));
    stack.poll(&mut link, 2_000);
    let (_, ack) = parse_tcp_frame(&link.sent.remove(0));
    assert_eq!(ack.ack, c_seq.wrapping_add(21));

    let mut out = [0u8; 32];
    assert_eq!(stack.read(conn, &mut out), Some(20));
    assert_eq!(&out[..20], data);
    assert_eq!(stack.read(conn, &mut out), Some(0));
}

#[test]
fn tcp_large_transfer_over_lossy_reordering_duplicating_link() {
    use std::collections::BTreeMap;

    // Small deterministic PRNG (xorshift64).
    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            let mut x = self.0;
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            self.0 = x;
            x
        }
        fn pct(&mut self, percent: u64) -> bool {
            self.next() % 100 < percent
        }
    }

    // Deliver frames through a bad wire: ~12% drop, ~12% duplicate, ~20% reorder.
    fn deliver_bad_wire(rng: &mut Rng, mut frames: Vec<Vec<u8>>, held: &mut Vec<Vec<u8>>) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        // Flush any previously held frames.
        out.append(held);
        for frame in frames.drain(..) {
            if rng.pct(12) {
                continue; // lost!
            }
            if rng.pct(12) {
                out.push(frame.clone()); // duplicate!
            }
            if rng.pct(20) {
                held.push(frame); // delayed / reordered!
            } else {
                out.push(frame);
            }
        }
        out
    }

    for seed in [1u64, 2, 3] {
        let mut rng = Rng(seed ^ 0xdead_beef_cafe_babe);
        let mut link = FakeLink::new();
        let mut stack = Stack::with_address(MAC, random(seed), IP);
        assert!(stack.listen(23));

        // 32 KiB payload with distinct pattern.
        let total = 32 * 1024;
        let to_send: Vec<u8> = (0..total).map(|i| ((i * 31 + seed as usize) & 0xff) as u8).collect();
        let mut server_echo_buf = Vec::new();
        let mut server_conn: Option<Connection> = None;
        let mut server_closed = false;

        // Simple test peer TCP client with sliding window, OOO reassembly, and retransmit.
        let c_port = 55_000 + seed as u16;
        let c_iss = 0xffff_f000u32.wrapping_add(seed as u32 * 1000); // forces wraparound too!
        let mut c_snd_una = c_iss;
        let mut c_snd_nxt = c_iss;
        let mut c_syn_acked = false;
        let mut c_fin_sent = false;
        let mut c_fin_acked = false;
        let mut c_rcv_nxt: Option<u32> = None;
        let mut c_ooo: BTreeMap<u32, u8> = BTreeMap::new();
        let mut c_received: Vec<u8> = Vec::new();
        let mut c_peer_fin = false;
        let mut c_peer_wnd: u16 = 0;
        let mut c_rto_at: u64 = 0;

        let mut held_to_server = Vec::new();
        let mut held_to_client = Vec::new();
        let mut now: u64 = 0;

        for _step in 0..20_000 {
            let mut client_out = Vec::new();

            // Client transmission logic.
            if !c_syn_acked {
                if now >= c_rto_at {
                    client_out.push(build_tcp_frame(
                        PEER_MAC, MAC, PEER_IP, IP, c_port, 23, c_iss, 0, FLAG_SYN, 4096,
                        Some(MSS), &[],
                    ));
                    c_snd_nxt = c_iss.wrapping_add(1);
                    c_rto_at = now + 200_000;
                }
            } else if let Some(rcv_nxt) = c_rcv_nxt {
                let sent_offset = c_snd_nxt.wrapping_sub(c_iss.wrapping_add(1)) as usize;
                let acked_offset = c_snd_una.wrapping_sub(c_iss.wrapping_add(1)) as usize;

                // Retransmit oldest unacked segment on client timeout.
                if c_snd_una != c_snd_nxt && now >= c_rto_at {
                    if acked_offset < total {
                        let end = (acked_offset + 512).min(total);
                        client_out.push(build_tcp_frame(
                            PEER_MAC,
                            MAC,
                            PEER_IP,
                            IP,
                            c_port,
                            23,
                            c_snd_una,
                            rcv_nxt,
                            FLAG_ACK,
                            4096,
                            None,
                            &to_send[acked_offset..end],
                        ));
                    } else if c_fin_sent && !c_fin_acked {
                        client_out.push(build_tcp_frame(
                            PEER_MAC,
                            MAC,
                            PEER_IP,
                            IP,
                            c_port,
                            23,
                            c_snd_una,
                            rcv_nxt,
                            FLAG_ACK | FLAG_FIN,
                            4096,
                            None,
                            &[],
                        ));
                    }
                    c_rto_at = now + 200_000;
                }

                // Send new chunks within peer window.
                let in_flight = c_snd_nxt.wrapping_sub(c_snd_una) as usize;
                let room = usize::from(c_peer_wnd).saturating_sub(in_flight);
                if sent_offset < total && room > 0 {
                    let chunk = (total - sent_offset).min(room).min(700);
                    client_out.push(build_tcp_frame(
                        PEER_MAC,
                        MAC,
                        PEER_IP,
                        IP,
                        c_port,
                        23,
                        c_snd_nxt,
                        rcv_nxt,
                        FLAG_ACK,
                        4096,
                        None,
                        &to_send[sent_offset..sent_offset + chunk],
                    ));
                    c_snd_nxt = c_snd_nxt.wrapping_add(chunk as u32);
                    c_rto_at = now + 200_000;
                } else if sent_offset == total && !c_fin_sent {
                    client_out.push(build_tcp_frame(
                        PEER_MAC,
                        MAC,
                        PEER_IP,
                        IP,
                        c_port,
                        23,
                        c_snd_nxt,
                        rcv_nxt,
                        FLAG_ACK | FLAG_FIN,
                        4096,
                        None,
                        &[],
                    ));
                    c_snd_nxt = c_snd_nxt.wrapping_add(1);
                    c_fin_sent = true;
                    c_rto_at = now + 200_000;
                }
            }

            // Deliver client -> server through bad wire.
            for frame in deliver_bad_wire(&mut rng, client_out, &mut held_to_server) {
                link.put(&frame);
            }

            // Step server stack + echo application.
            stack.poll(&mut link, now);
            if server_conn.is_none() {
                server_conn = stack.accept(23);
            }
            if let Some(conn) = server_conn
                && !server_closed
            {
                let mut tmp = [0u8; 512];
                loop {
                    match stack.read(conn, &mut tmp) {
                        Some(0) => {
                            if server_echo_buf.is_empty() {
                                stack.close(conn);
                                server_closed = true;
                            }
                            break;
                        }
                        Some(n) => server_echo_buf.extend_from_slice(&tmp[..n]),
                        None => break,
                    }
                }
                if !server_echo_buf.is_empty() {
                    let wrote = stack.write(conn, &server_echo_buf);
                    server_echo_buf.drain(..wrote);
                }
                // Poll again so echoed bytes go out promptly.
                stack.poll(&mut link, now);
            }

            // Deliver server -> client through bad wire.
            let server_out: Vec<Vec<u8>> = link.sent.drain(..).collect();
            let mut client_acks = Vec::new();
            for frame in deliver_bad_wire(&mut rng, server_out, &mut held_to_client) {
                let (_, seg) = parse_tcp_frame(&frame);
                if seg.flags & FLAG_SYN != 0 && seg.flags & FLAG_ACK != 0 {
                    if !c_syn_acked && seg.ack == c_iss.wrapping_add(1) {
                        c_syn_acked = true;
                        c_snd_una = seg.ack;
                        c_rcv_nxt = Some(seg.seq.wrapping_add(1));
                        c_peer_wnd = seg.window;
                    }
                    if let Some(rcv_nxt) = c_rcv_nxt {
                        client_acks.push(build_tcp_frame(
                            PEER_MAC, MAC, PEER_IP, IP, c_port, 23, c_snd_nxt, rcv_nxt, FLAG_ACK,
                            4096, None, &[],
                        ));
                    }
                    continue;
                }
                if !c_syn_acked {
                    continue;
                }
                if seg.flags & FLAG_ACK != 0 {
                    let delta = seg.ack.wrapping_sub(c_snd_una) as i32;
                    let max_delta = c_snd_nxt.wrapping_sub(c_snd_una) as i32;
                    if delta > 0 && delta <= max_delta {
                        c_snd_una = seg.ack;
                        c_rto_at = now + 200_000;
                        if c_fin_sent && c_snd_una == c_snd_nxt {
                            c_fin_acked = true;
                        }
                    }
                    c_peer_wnd = seg.window;
                }
                if let Some(mut rcv_nxt) = c_rcv_nxt {
                    let mut need_ack = !seg.payload.is_empty() || seg.flags & FLAG_FIN != 0;
                    for (i, &b) in seg.payload.iter().enumerate() {
                        let s = seg.seq.wrapping_add(i as u32);
                        if (s.wrapping_sub(rcv_nxt) as i32) >= 0 {
                            c_ooo.insert(s, b);
                        }
                    }
                    while let Some(b) = c_ooo.remove(&rcv_nxt) {
                        c_received.push(b);
                        rcv_nxt = rcv_nxt.wrapping_add(1);
                    }
                    if seg.flags & FLAG_FIN != 0
                        && !c_peer_fin
                        && seg.seq.wrapping_add(seg.payload.len() as u32) == rcv_nxt
                    {
                        c_peer_fin = true;
                        rcv_nxt = rcv_nxt.wrapping_add(1);
                        need_ack = true;
                    }
                    c_rcv_nxt = Some(rcv_nxt);
                    if need_ack {
                        client_acks.push(build_tcp_frame(
                            PEER_MAC, MAC, PEER_IP, IP, c_port, 23, c_snd_nxt, rcv_nxt, FLAG_ACK,
                            4096, None, &[],
                        ));
                    }
                }
            }
            for frame in deliver_bad_wire(&mut rng, client_acks, &mut held_to_server) {
                link.put(&frame);
            }

            if c_fin_acked && c_peer_fin {
                break;
            }
            now += 25_000; // 25 ms per simulated tick
        }

        assert!(c_fin_acked, "seed {seed}: client FIN was not ACKed");
        assert!(c_peer_fin, "seed {seed}: server FIN did not arrive");
        assert_eq!(c_received.len(), to_send.len(), "seed {seed}: byte count mismatch");
        assert_eq!(c_received, to_send, "seed {seed}: echoed bytes corrupted");
    }
}

#[test]
fn tcp_can_write_distinguishes_full_buffer_from_closed() {
    let mut link = FakeLink::new();
    let mut stack = Stack::with_address(MAC, random(9), IP);
    assert!(stack.listen(23));

    let (conn, c_seq, s_seq) = tcp_connect(&mut stack, &mut link, 46_000, 23, 1_000, 4096, 0);
    assert!(stack.can_write(conn));

    // Fill the entire send buffer: write returns 0, but can_write is still true.
    let full = vec![b'x'; TX_BUF_SIZE];
    assert_eq!(stack.write(conn, &full), TX_BUF_SIZE);
    assert_eq!(stack.write(conn, b"more"), 0);
    assert!(stack.can_write(conn));

    // After peer sends RST, can_write becomes false.
    link.put(&build_tcp_frame(
        PEER_MAC, MAC, PEER_IP, IP, 46_000, 23, c_seq, s_seq, FLAG_RST, 0, None, &[],
    ));
    stack.poll(&mut link, 1_000);
    assert!(!stack.can_write(conn));
    stack.close(conn);
    assert!(!stack.can_write(conn));
}

/// What the network server asks before it tells the SSH server that there is news.
#[test]
fn tcp_says_what_would_work() {
    let mut link = FakeLink::new();
    let mut stack = Stack::with_address(MAC, random(6), IP);
    assert!(stack.listen(22));
    assert!(!stack.is_waiting(22));
    // Not before the connection is open, nor for another port.
    link.put(&build_tcp_frame(
        PEER_MAC, MAC, PEER_IP, IP, 50_000, 22, 99, 0, FLAG_SYN, 4096, None, &[],
    ));
    stack.poll(&mut link, 0);
    assert!(!stack.is_waiting(22));
    let (_, syn_ack) = parse_tcp_frame(&link.sent.remove(0));
    let sequence = syn_ack.seq.wrapping_add(1);
    let mut send = |stack: &mut Stack, seq, ack, flags, data: &[u8]| {
        link.put(&build_tcp_frame(
            PEER_MAC, MAC, PEER_IP, IP, 50_000, 22, seq, ack, flags, 4096, None, data,
        ));
        stack.poll(&mut link, 1);
    };
    send(&mut stack, 100, sequence, FLAG_ACK, &[]);
    assert!(stack.is_waiting(22) && !stack.is_waiting(23));
    let conn = stack.accept(22).unwrap();
    assert!(!stack.is_waiting(22));

    assert!(!stack.can_read(conn));
    send(&mut stack, 100, sequence, FLAG_ACK, b"ab");
    assert!(stack.can_read(conn));
    assert_eq!(stack.read(conn, &mut [0; 8]), Some(2));
    assert!(!stack.can_read(conn));

    assert!(stack.has_room(conn));
    assert_eq!(stack.write(conn, &[0; TX_BUF_SIZE + 1]), TX_BUF_SIZE);
    assert!(!stack.has_room(conn) && stack.can_write(conn));
    send(&mut stack, 102, sequence.wrapping_add(1), FLAG_ACK, &[]);
    assert!(!stack.has_room(conn), "nothing of that was sent yet, so this acknowledges nothing");
    send(&mut stack, 102, sequence.wrapping_add(1), FLAG_ACK, &[]);
    assert!(stack.has_room(conn));

    // That nothing more comes can be read too.
    send(&mut stack, 102, sequence, FLAG_ACK | FLAG_FIN, &[]);
    assert!(stack.can_read(conn) && stack.has_room(conn));
    send(&mut stack, 103, sequence, FLAG_RST, &[]);
    assert!(stack.can_read(conn) && !stack.has_room(conn) && !stack.can_write(conn));
    stack.close(conn);
    assert!(stack.can_read(conn) && !stack.has_room(conn));
}

/// Whether there is an answer to a SYN from this port.
fn tcp_is_let_in(stack: &mut Stack, link: &mut FakeLink, from: u16, port: u16, now: u64) -> bool {
    link.sent.clear();
    link.put(&build_tcp_frame(
        PEER_MAC,
        MAC,
        PEER_IP,
        IP,
        from,
        port,
        99,
        0,
        FLAG_SYN,
        4096,
        None,
        &[],
    ));
    stack.poll(link, now);
    let sent = core::mem::take(&mut link.sent);
    sent.iter().any(|frame| {
        let (_, segment) = parse_tcp_frame(frame);
        segment.dst_port == from && segment.flags == FLAG_SYN | FLAG_ACK
    })
}

#[test]
fn tcp_visitors_of_programs_leave_room_for_others() {
    let mut link = FakeLink::new();
    let mut stack = Stack::with_address(MAC, random(7), IP);
    assert!(stack.listen(22));
    assert!(!stack.listen_for_program(22) && !stack.listen_for_program(0));
    assert!(stack.listen_for_program(80) && stack.listen_for_program(81));
    assert!(!stack.listen_for_program(80));
    assert_eq!(stack.ports().collect::<Vec<_>>(), [22, 80, 81]);

    // Whether or not a connection was accepted.
    for from in 1..=MOST_FOR_PORT as u16 {
        tcp_connect(&mut stack, &mut link, from, 80, 5, 4096, 0);
    }
    assert!(!tcp_is_let_in(&mut stack, &mut link, 100, 80, 0));
    for from in 1..=(MOST_FOR_PROGRAMS - MOST_FOR_PORT) as u16 {
        assert!(tcp_is_let_in(&mut stack, &mut link, 200 + from, 81, 0));
    }
    assert!(!tcp_is_let_in(&mut stack, &mut link, 300, 81, 0));
    for from in 1..=(MAX_CONNECTIONS - MOST_FOR_PROGRAMS) as u16 {
        assert!(tcp_is_let_in(&mut stack, &mut link, 400 + from, 22, 0));
    }
    assert!(!tcp_is_let_in(&mut stack, &mut link, 500, 22, 0));
}

/// One who never closes keeps no place after the board has closed, if another wants it.
#[test]
fn tcp_a_closed_connection_makes_room() {
    let mut link = FakeLink::new();
    let mut stack = Stack::with_address(MAC, random(7), IP);
    assert!(stack.listen(22) && stack.listen_for_program(80));
    let connections: Vec<_> = (1..=MOST_FOR_PORT as u16)
        .map(|from| {
            (
                from,
                tcp_connect(&mut stack, &mut link, from, 80, 5, 4096, 0),
            )
        })
        .collect();
    let (from, (conn, c_seq, s_seq)) = connections[1];
    stack.close(conn);
    stack.poll(&mut link, 1);
    // Not until it is known that all has arrived.
    assert!(!tcp_is_let_in(&mut stack, &mut link, 100, 80, 2));
    let acknowledged = s_seq.wrapping_add(1);
    link.put(&build_tcp_frame(
        PEER_MAC,
        MAC,
        PEER_IP,
        IP,
        from,
        80,
        c_seq,
        acknowledged,
        FLAG_ACK,
        4096,
        None,
        &[],
    ));
    stack.poll(&mut link, 3);
    assert!(tcp_is_let_in(&mut stack, &mut link, 100, 80, 4));
    assert!(!tcp_is_let_in(&mut stack, &mut link, 101, 80, 5));
    // The others are as they were.
    for (_, (conn, ..)) in connections.iter().filter(|(of, _)| *of != from) {
        assert!(stack.can_write(*conn));
    }
}

/// Its peer would else repeat that it has closed too, and get a reset.
#[test]
fn tcp_acknowledges_before_the_place_is_for_another() {
    let mut link = FakeLink::new();
    let mut stack = Stack::with_address(MAC, random(7), IP);
    assert!(stack.listen_for_program(80));
    let mut connections = (1..=MOST_FOR_PORT as u16)
        .map(|from| tcp_connect(&mut stack, &mut link, from, 80, 5, 4096, 0));
    let (conn, c_seq, s_seq) = connections.next().unwrap();
    assert_eq!(connections.count(), MOST_FOR_PORT - 1);
    stack.close(conn);
    stack.poll(&mut link, 1);
    link.sent.clear();
    // Both come at once.
    let acknowledged = s_seq.wrapping_add(1);
    let fin = FLAG_FIN | FLAG_ACK;
    for (from, seq, ack, flags) in [(1, c_seq, acknowledged, fin), (100, 5, 0, FLAG_SYN)] {
        link.put(&build_tcp_frame(
            PEER_MAC, MAC, PEER_IP, IP, from, 80, seq, ack, flags, 4096, None, &[],
        ));
    }
    stack.poll(&mut link, 2);
    let sent = core::mem::take(&mut link.sent);
    let sent: Vec<_> = sent.iter().map(|frame| parse_tcp_frame(frame).1).collect();
    let [last, first] = &sent[..] else {
        panic!("{} segments", sent.len());
    };
    assert_eq!((last.dst_port, last.flags), (1, FLAG_ACK));
    assert_eq!((last.seq, last.ack), (acknowledged, c_seq.wrapping_add(1)));
    assert_eq!((first.dst_port, first.flags), (100, FLAG_SYN | FLAG_ACK));
}

#[test]
fn tcp_unlisten_aborts_and_the_port_is_free() {
    let mut link = FakeLink::new();
    let mut stack = Stack::with_address(MAC, random(7), IP);
    assert!(stack.listen(22) && stack.listen_for_program(80));
    let (ssh, ..) = tcp_connect(&mut stack, &mut link, 1, 22, 5, 4096, 0);
    let (closed, ..) = tcp_connect(&mut stack, &mut link, 2, 80, 5, 4096, 0);
    let (open, c_seq, s_seq) = tcp_connect(&mut stack, &mut link, 3, 80, 5, 4096, 0);
    assert_eq!(stack.peer(open), Some((PEER_IP, 3)));
    // One that nobody has accepted.
    assert!(tcp_is_let_in(&mut stack, &mut link, 4, 80, 0));
    assert_eq!(stack.write(closed, b"all"), 3);
    stack.close(closed);
    assert_eq!(stack.write(open, b"some"), 4);
    stack.poll(&mut link, 1);
    link.sent.clear();

    stack.unlisten(80);
    stack.poll(&mut link, 2);
    let sent = core::mem::take(&mut link.sent);
    let resets: Vec<_> = sent.iter().map(|frame| parse_tcp_frame(frame).1).collect();
    assert_eq!(
        resets.iter().map(|rst| rst.dst_port).collect::<Vec<_>>(),
        [3, 4]
    );
    assert!(resets.iter().all(|rst| rst.flags == FLAG_RST | FLAG_ACK));
    // Where the peer accepts it.
    assert_eq!(
        (resets[0].seq, resets[0].ack),
        (s_seq.wrapping_add(4), c_seq)
    );
    assert_eq!(stack.read(open, &mut [0; 8]), Some(0));
    assert!(!stack.can_write(open) && stack.can_write(ssh));
    assert!(!tcp_is_let_in(&mut stack, &mut link, 5, 80, 3));

    // What was closed before is sent again, as nothing has acknowledged it.
    stack.poll(&mut link, 1 + INITIAL_RTO);
    let sent = link.sent.iter().map(|frame| parse_tcp_frame(frame).1);
    assert!(sent.into_iter().any(|segment| segment.payload == b"all"));

    link.sent.clear();
    // The next has the port at once, and the old handle is for nothing there.
    assert!(stack.listen_for_program(80));
    let (new, ..) = tcp_connect(&mut stack, &mut link, 3, 80, 500, 4096, 2 + INITIAL_RTO);
    stack.abort(open);
    stack.close(open);
    assert!(stack.can_write(new) && stack.peer(open).is_none());
    stack.abort(new);
    assert!(!stack.can_write(new));
}

/// A peer that takes a byte now and then.
#[test]
fn tcp_close_takes_no_longer_than_a_minute() {
    let mut link = FakeLink::new();
    let mut stack = Stack::with_address(MAC, random(7), IP);
    assert!(stack.listen_for_program(80));
    let mut peers = Vec::new();
    for from in 1..=MOST_FOR_PORT as u16 {
        let (conn, c_seq, s_seq) = tcp_connect(&mut stack, &mut link, from, 80, 5, 1, 0);
        peers.push((conn, from, c_seq, s_seq));
    }
    for (conn, ..) in &peers {
        assert_eq!(stack.write(*conn, &[1; 1000]), 1000);
        stack.close(*conn);
    }
    stack.poll(&mut link, 0);
    let mut now = 1;
    while now < CLOSE_TIMEOUT {
        for (_, from, seq, ack) in &mut peers {
            *ack = ack.wrapping_add(1);
            link.put(&build_tcp_frame(
                PEER_MAC,
                MAC,
                PEER_IP,
                IP,
                *from,
                80,
                *seq,
                *ack,
                FLAG_ACK,
                1,
                None,
                &[],
            ));
        }
        stack.poll(&mut link, now);
        assert!(!tcp_is_let_in(&mut stack, &mut link, 100, 80, now));
        now += 200_000;
    }
    stack.poll(&mut link, now + 1);
    assert!(tcp_is_let_in(&mut stack, &mut link, 100, 80, now + 2));
}
