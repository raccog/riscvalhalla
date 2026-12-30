use super::*;
use crate::dns::{
    self, CLASS_IN, DnsError, DnsResult, INITIAL_RETRY as DNS_INITIAL_RETRY,
    MAX_ATTEMPTS as DNS_MAX_ATTEMPTS, QUERY_TIMEOUT as DNS_QUERY_TIMEOUT,
    SERVER_PORT as DNS_SERVER_PORT, TYPE_A, TYPE_CNAME,
};
use crate::ipv4;
use crate::udp::{ARP_TIMEOUT as UDP_ARP_TIMEOUT, MAX_PAYLOAD as UDP_MAX_PAYLOAD, MAX_SOCKETS};

const ROUTER_MAC: [u8; 6] = [0x02, 0x00, 0x00, 0x00, 0x00, 0xfe];
const ROUTER_IP: [u8; 4] = [10, 1, 2, 1];
const MASK_24: [u8; 4] = [255, 255, 255, 0];
const DNS_IP: [u8; 4] = [8, 8, 8, 8];
const REMOTE_IP: [u8; 4] = [93, 184, 216, 34];
const NTP_IP: [u8; 4] = [129, 6, 15, 28];

/// Exchanges all pending frames between two `Stack` instances for one round.
fn exchange(
    a: &mut Stack,
    link_a: &mut FakeLink,
    b: &mut Stack,
    link_b: &mut FakeLink,
    now: u64,
) {
    a.poll(link_a, now);
    for frame in std::mem::take(&mut link_a.sent) {
        link_b.put(&frame);
    }
    b.poll(link_b, now);
    for frame in std::mem::take(&mut link_b.sent) {
        link_a.put(&frame);
    }
}

/// Parses an Ethernet + IPv4 + UDP frame into `(dst_mac, src_ip, dst_ip, src_port, dst_port, payload)`.
fn parse_udp_frame(frame_bytes: &[u8]) -> ([u8; 6], [u8; 4], [u8; 4], u16, u16, Vec<u8>) {
    let eth = Frame::parse(frame_bytes).expect("valid ethernet frame");
    assert_eq!(eth.ethertype, ETHERTYPE_IPV4);
    let ip = ipv4::Packet::parse(eth.payload).expect("valid IPv4 packet");
    assert_eq!(ip.protocol, ipv4::PROTO_UDP);
    let pkt = udp::Packet::parse(ip.src, ip.dst, ip.payload).expect("valid UDP datagram");
    (
        eth.dst,
        ip.src,
        ip.dst,
        pkt.src_port,
        pkt.dst_port,
        pkt.payload.to_vec(),
    )
}

#[allow(clippy::too_many_arguments)]
fn build_udp_frame(
    dst_mac: [u8; 6],
    src_mac: [u8; 6],
    src_ip: [u8; 4],
    dst_ip: [u8; 4],
    src_port: u16,
    dst_port: u16,
    payload: &[u8],
) -> Vec<u8> {
    let udp_len = udp::HEADER_LEN + payload.len();
    let mut frame = vec![0u8; ethernet::HEADER_LEN + ipv4::HEADER_LEN + udp_len];
    let ip_payload = ipv4::write_frame(
        &mut frame,
        dst_mac,
        src_mac,
        src_ip,
        dst_ip,
        ipv4::PROTO_UDP,
        1,
        udp_len,
    )
    .unwrap();
    udp::write(ip_payload, src_ip, dst_ip, src_port, dst_port, payload).unwrap();
    frame
}

fn encode_dns_name(name: &str) -> Vec<u8> {
    let mut out = Vec::new();
    for label in name.split('.') {
        out.push(label.len() as u8);
        out.extend_from_slice(label.as_bytes());
    }
    out.push(0);
    out
}

/// Builds a DNS response packet echoing the question from `query_payload`.
fn build_dns_response(
    query_payload: &[u8],
    flags: u16,
    answers: &[(Vec<u8>, u16, u32, Vec<u8>)],
) -> Vec<u8> {
    assert!(query_payload.len() >= 12);
    let mut resp = Vec::new();
    resp.extend_from_slice(&query_payload[0..2]); // ID
    resp.extend_from_slice(&flags.to_be_bytes());
    resp.extend_from_slice(&1u16.to_be_bytes()); // QDCOUNT
    resp.extend_from_slice(&(answers.len() as u16).to_be_bytes()); // ANCOUNT
    resp.extend_from_slice(&0u16.to_be_bytes()); // NSCOUNT
    resp.extend_from_slice(&0u16.to_be_bytes()); // ARCOUNT
    // Echo question section verbatim.
    resp.extend_from_slice(&query_payload[12..]);
    for (name_wire, rtype, ttl, rdata) in answers {
        resp.extend_from_slice(name_wire);
        resp.extend_from_slice(&rtype.to_be_bytes());
        resp.extend_from_slice(&CLASS_IN.to_be_bytes());
        resp.extend_from_slice(&ttl.to_be_bytes());
        resp.extend_from_slice(&(rdata.len() as u16).to_be_bytes());
        resp.extend_from_slice(rdata);
    }
    resp
}

/// Pre-populates `stack`'s ARP cache with `(ip -> mac)`.
fn seed_arp(stack: &mut Stack, link: &mut FakeLink, ip: [u8; 4], mac: [u8; 6], now: u64) {
    link.put(&arp_reply(MAC, mac, ip, MAC, IP));
    stack.poll(link, now);
    link.sent.clear();
}

// =========================================================================
// 1. DHCP Option 6 (DNS) + IPv4 Next-Hop Routing
// =========================================================================

#[test]
fn dhcp_learns_dns_server_and_requests_option_6() {
    let mut link = FakeLink::new();
    let mut stack = Stack::new(MAC, random(11));

    let t0 = 100_000;
    stack.poll(&mut link, t0);
    assert_eq!(link.sent.len(), 1);

    // Verify DISCOVER includes Option 6 (DNS) in Option 55 (Parameter Request List).
    let (_, _, _, _, _, payload) = parse_udp_frame(&link.sent[0]);
    let mut found_dns_in_prl = false;
    let mut at = 240;
    while at < payload.len() {
        match payload[at] {
            0 => at += 1,
            255 => break,
            code => {
                let len = usize::from(payload[at + 1]);
                let val = &payload[at + 2..at + 2 + len];
                if code == 55 && val.contains(&6) {
                    found_dns_in_prl = true;
                }
                at += 2 + len;
            }
        }
    }
    assert!(found_dns_in_prl, "DHCPDISCOVER must request Option 6 (DNS)");

    // Build custom OFFER + ACK containing Option 6 with [0.0.0.0, 8.8.8.8, 1.1.1.1].
    let build_reply_with_dns = |req_frame: &[u8], msg_type: u8| {
        let req = parse_client_dhcp(req_frame);
        let mut dhcp = vec![0u8; 240];
        dhcp[0..4].copy_from_slice(&[2, 1, 6, 0]);
        dhcp[4..8].copy_from_slice(&req.xid.to_be_bytes());
        dhcp[10..12].copy_from_slice(&req.flags.to_be_bytes());
        dhcp[16..20].copy_from_slice(&IP);
        dhcp[28..34].copy_from_slice(&req.chaddr);
        dhcp[236..240].copy_from_slice(&[0x63, 0x82, 0x53, 0x63]);
        dhcp.extend_from_slice(&[53, 1, msg_type]);
        dhcp.extend_from_slice(&[54, 4]);
        dhcp.extend_from_slice(&ROUTER_IP);
        dhcp.extend_from_slice(&[1, 4]);
        dhcp.extend_from_slice(&MASK_24);
        dhcp.extend_from_slice(&[3, 4]);
        dhcp.extend_from_slice(&ROUTER_IP);
        // Option 6: non-unicast first entry skipped, picks 8.8.8.8.
        dhcp.extend_from_slice(&[6, 12, 0, 0, 0, 0, 8, 8, 8, 8, 1, 1, 1, 1]);
        dhcp.extend_from_slice(&[51, 4]);
        dhcp.extend_from_slice(&60u32.to_be_bytes());
        dhcp.push(255);
        build_udp_frame(
            BROADCAST,
            ROUTER_MAC,
            ROUTER_IP,
            [255, 255, 255, 255],
            SERVER_PORT,
            CLIENT_PORT,
            &dhcp,
        )
    };

    let offer = build_reply_with_dns(&link.sent.remove(0), 2);
    link.put(&offer);
    stack.poll(&mut link, t0 + 1_000);
    assert_eq!(link.sent.len(), 1);

    let ack = build_reply_with_dns(&link.sent.remove(0), 5);
    link.put(&ack);
    stack.poll(&mut link, t0 + 2_000);

    assert_eq!(stack.address(), Some(IP));
    assert_eq!(stack.subnet_mask(), Some(MASK_24));
    assert_eq!(stack.router(), Some(ROUTER_IP));
    assert_eq!(stack.dns_server(), Some(DNS_IP));

    // Static override takes precedence and clearing it falls back to DHCP lease.
    stack.set_dns_server(Some([1, 1, 1, 1]));
    assert_eq!(stack.dns_server(), Some([1, 1, 1, 1]));
    stack.set_dns_server(None);
    assert_eq!(stack.dns_server(), Some(DNS_IP));

    // Lease expiration clears learned DNS/router/mask.
    stack.poll(&mut link, t0 + 2_000 + 60_000_000);
    assert_eq!(stack.address(), None);
    assert_eq!(stack.dns_server(), None);
    assert_eq!(stack.router(), None);
    assert_eq!(stack.subnet_mask(), None);
}

#[test]
fn ipv4_next_hop_routes_local_and_off_subnet() {
    assert!(ipv4::same_subnet([10, 1, 2, 77], [10, 1, 2, 3], MASK_24));
    assert!(!ipv4::same_subnet([10, 1, 2, 77], [10, 1, 3, 3], MASK_24));

    let mut stack = Stack::with_address(MAC, random(1), IP);
    // Without a subnet mask, any valid unicast is treated as on-link.
    assert_eq!(stack.next_hop(PEER_IP), Some(PEER_IP));
    assert_eq!(stack.next_hop(REMOTE_IP), Some(REMOTE_IP));
    // Rejects own IP, unspecified, loopback, multicast, broadcast.
    assert_eq!(stack.next_hop(IP), None);
    assert_eq!(stack.next_hop([0, 0, 0, 0]), None);
    assert_eq!(stack.next_hop([127, 0, 0, 1]), None);
    assert_eq!(stack.next_hop([224, 0, 0, 1]), None);
    assert_eq!(stack.next_hop([255, 255, 255, 255]), None);

    // With subnet mask but no router: local works, off-subnet fails.
    stack.set_subnet_mask(Some(MASK_24));
    assert_eq!(stack.next_hop(PEER_IP), Some(PEER_IP));
    assert_eq!(stack.next_hop(REMOTE_IP), None);

    // With router configured: off-subnet routes through router.
    stack.set_router(Some(ROUTER_IP));
    assert_eq!(stack.next_hop(PEER_IP), Some(PEER_IP));
    assert_eq!(stack.next_hop(REMOTE_IP), Some(ROUTER_IP));
}

// =========================================================================
// 2. Outbound TCP (Active Open)
// =========================================================================

#[test]
fn tcp_client_connects_over_arp_to_listening_stack_and_transfers_http() {
    let mut client = Stack::with_address(MAC, random(101), IP);
    let mut server = Stack::with_address(PEER_MAC, random(202), PEER_IP);
    let mut client_link = FakeLink::new();
    let mut server_link = FakeLink::new();

    assert!(server.listen(80));

    let mut now = 1_000_000;
    let c_conn = client.connect(PEER_IP, 80, now).expect("connect starts");
    assert!(client.is_connecting(c_conn));
    assert!(!client.is_connected(c_conn));
    assert!(client.can_write(c_conn));
    assert!(!client.has_room(c_conn));
    assert!(!client.can_read(c_conn));
    assert_eq!(client.read(c_conn, &mut [0; 16]), None);
    assert_eq!(client.write(c_conn, b"early"), 0);
    let local_port = client.local_port(c_conn).unwrap();
    assert!(local_port >= 49152);
    assert_eq!(client.peer(c_conn), Some((PEER_IP, 80)));

    // Round 1: client sends ARP request; server answers with ARP reply.
    exchange(&mut client, &mut client_link, &mut server, &mut server_link, now);
    // Round 2: client receives ARP reply -> sends SYN; server sends SYN-ACK.
    now += 1_000;
    exchange(&mut client, &mut client_link, &mut server, &mut server_link, now);
    // Round 3: client receives SYN-ACK -> Established + sends ACK; server completes handshake.
    now += 1_000;
    exchange(&mut client, &mut client_link, &mut server, &mut server_link, now);

    assert!(!client.is_connecting(c_conn));
    assert!(client.is_connected(c_conn));
    assert!(client.has_room(c_conn));
    let s_conn = server.accept(80).expect("server accepted client");
    assert_eq!(server.peer(s_conn), Some((IP, local_port)));

    // Client sends HTTP/1.0 GET request.
    let request = b"GET /program.elf HTTP/1.0\r\nHost: files.lan\r\n\r\n";
    assert_eq!(client.write(c_conn, request), request.len());

    // Prepare an HTTP response with a 12 KiB binary body (larger than TX/RX buffers).
    let mut expected_resp = b"HTTP/1.0 200 OK\r\nContent-Length: 12288\r\n\r\n".to_vec();
    for i in 0..12288u32 {
        expected_resp.push((i.wrapping_mul(37) ^ (i >> 5)) as u8);
    }

    let mut req_received = Vec::new();
    let mut resp_received = Vec::new();
    let mut resp_sent = 0usize;
    let mut server_closed = false;

    for _ in 0..200 {
        now += 1_000;
        exchange(&mut client, &mut client_link, &mut server, &mut server_link, now);

        let mut buf = [0u8; 512];
        while let Some(n) = server.read(s_conn, &mut buf) {
            if n == 0 {
                break;
            }
            req_received.extend_from_slice(&buf[..n]);
        }

        if req_received == request {
            if resp_sent < expected_resp.len() {
                let n = server.write(s_conn, &expected_resp[resp_sent..]);
                resp_sent += n;
            } else if !server_closed {
                server.close(s_conn);
                server_closed = true;
            }
        }

        while let Some(n) = client.read(c_conn, &mut buf) {
            if n == 0 {
                client.close(c_conn);
                break;
            }
            resp_received.extend_from_slice(&buf[..n]);
        }
        if resp_received.len() == expected_resp.len() && !client.can_write(c_conn) {
            break;
        }
    }

    assert_eq!(req_received, request);
    assert_eq!(resp_received, expected_resp);
}

#[test]
fn tcp_client_routes_off_subnet_through_gateway() {
    let mut link = FakeLink::new();
    let mut stack = Stack::with_address(MAC, random(3), IP);
    stack.set_subnet_mask(Some(MASK_24));
    stack.set_router(Some(ROUTER_IP));

    let t0 = 50_000;
    let conn = stack.connect(REMOTE_IP, 80, t0).unwrap();
    let local_port = stack.local_port(conn).unwrap();
    stack.poll(&mut link, t0);

    // Must ARP for the gateway, NOT REMOTE_IP.
    assert_eq!(link.sent.len(), 1);
    let arp_frame = link.sent.remove(0);
    let arp_eth = Frame::parse(&arp_frame).unwrap();
    assert_eq!(arp_eth.ethertype, ETHERTYPE_ARP);
    let arp_pkt = arp::Packet::parse(arp_eth.payload).unwrap();
    assert_eq!(arp_pkt.target_ip, ROUTER_IP);

    // Deliver gateway ARP reply -> SYN is sent to ROUTER_MAC with IPv4 dst = REMOTE_IP.
    link.put(&arp_reply(MAC, ROUTER_MAC, ROUTER_IP, MAC, IP));
    stack.poll(&mut link, t0 + 1_000);
    assert_eq!(link.sent.len(), 1);
    let syn_frame = link.sent.remove(0);
    let syn_eth = Frame::parse(&syn_frame).unwrap();
    assert_eq!(syn_eth.dst, ROUTER_MAC);
    let syn_ip = ipv4::Packet::parse(syn_eth.payload).unwrap();
    assert_eq!(syn_ip.src, IP);
    assert_eq!(syn_ip.dst, REMOTE_IP);
    let syn_seg = tcp::Segment::parse(syn_ip.src, syn_ip.dst, syn_ip.payload).unwrap();
    assert_eq!(syn_seg.flags, FLAG_SYN);
    assert_eq!(syn_seg.src_port, local_port);
    assert_eq!(syn_seg.dst_port, 80);
    assert_eq!(syn_seg.mss, Some(MSS));

    // Deliver SYN-ACK from REMOTE_IP via ROUTER_MAC -> Established + ACK to ROUTER_MAC.
    let syn_ack = build_tcp_frame(
        ROUTER_MAC,
        MAC,
        REMOTE_IP,
        IP,
        80,
        local_port,
        9000,
        syn_seg.seq.wrapping_add(1),
        FLAG_SYN | FLAG_ACK,
        4096,
        Some(1400),
        &[],
    );
    link.put(&syn_ack);
    stack.poll(&mut link, t0 + 2_000);
    assert!(stack.is_connected(conn));
    assert_eq!(link.sent.len(), 1);
    let ack_frame = link.sent.remove(0);
    let ack_eth = Frame::parse(&ack_frame).unwrap();
    assert_eq!(ack_eth.dst, ROUTER_MAC);
}

#[test]
fn tcp_client_handles_connection_refused_rst_and_ignores_bogus_rst() {
    let mut link = FakeLink::new();
    let mut stack = Stack::with_address(MAC, random(4), IP);
    seed_arp(&mut stack, &mut link, PEER_IP, PEER_MAC, 0);

    let conn = stack.connect(PEER_IP, 8080, 1_000).unwrap();
    let local_port = stack.local_port(conn).unwrap();
    stack.poll(&mut link, 1_000);
    assert_eq!(link.sent.len(), 1);
    let (_, syn) = parse_tcp_frame(&link.sent.remove(0));
    assert_eq!(syn.flags, FLAG_SYN);

    // 1. RST without ACK must be ignored in SYN-SENT (RFC 9293).
    link.put(&build_tcp_frame(
        PEER_MAC,
        MAC,
        PEER_IP,
        IP,
        8080,
        local_port,
        0,
        0,
        FLAG_RST,
        0,
        None,
        &[],
    ));
    // 2. RST|ACK with wrong ack must be ignored.
    link.put(&build_tcp_frame(
        PEER_MAC,
        MAC,
        PEER_IP,
        IP,
        8080,
        local_port,
        0,
        syn.seq.wrapping_add(99),
        FLAG_RST | FLAG_ACK,
        0,
        None,
        &[],
    ));
    stack.poll(&mut link, 2_000);
    assert!(stack.is_connecting(conn));
    assert!(link.sent.is_empty());

    // 3. Valid RST|ACK acknowledging our SYN closes the connection.
    link.put(&build_tcp_frame(
        PEER_MAC,
        MAC,
        PEER_IP,
        IP,
        8080,
        local_port,
        0,
        syn.seq.wrapping_add(1),
        FLAG_RST | FLAG_ACK,
        0,
        None,
        &[],
    ));
    stack.poll(&mut link, 3_000);
    assert!(!stack.is_connecting(conn));
    assert!(!stack.is_connected(conn));
    assert!(!stack.can_write(conn));
    assert!(stack.can_read(conn));
    assert_eq!(stack.read(conn, &mut [0; 8]), Some(0));
    stack.close(conn);
}

#[test]
fn tcp_client_retransmits_syn_and_times_out() {
    let mut link = FakeLink::new();
    let mut stack = Stack::with_address(MAC, random(5), IP);
    seed_arp(&mut stack, &mut link, PEER_IP, PEER_MAC, 0);

    let mut now = 10_000;
    let conn = stack.connect(PEER_IP, 80, now).unwrap();
    let mut next = stack.poll(&mut link, now);
    assert_eq!(link.sent.len(), 1);
    assert_eq!(next, Some(now + INITIAL_RTO));
    link.sent.clear();

    // Advance through all MAX_RETRIES SYN retransmissions.
    let mut syn_retransmits = 0;
    while let Some(t) = next {
        now = t;
        next = stack.poll(&mut link, now);
        if !link.sent.is_empty() {
            assert_eq!(link.sent.len(), 1);
            let (_, seg) = parse_tcp_frame(&link.sent.remove(0));
            assert_eq!(seg.flags, FLAG_SYN);
            syn_retransmits += 1;
        }
        if !stack.is_connecting(conn) {
            break;
        }
    }
    assert_eq!(syn_retransmits, MAX_RETRIES);
    assert!(!stack.is_connecting(conn));
    assert!(!stack.is_connected(conn));
    assert!(!stack.can_write(conn));
    assert_eq!(stack.read(conn, &mut [0; 8]), Some(0));
    stack.close(conn);
}

#[test]
fn tcp_client_times_out_when_arp_never_resolves() {
    let mut link = FakeLink::new();
    let mut stack = Stack::with_address(MAC, random(6), IP);

    let mut now = 0;
    let conn = stack.connect(PEER_IP, 80, now).unwrap();
    let mut next = stack.poll(&mut link, now);
    // Only ARP request sent, no TCP SYN.
    assert_eq!(link.sent.len(), 1);
    assert_eq!(Frame::parse(&link.sent.remove(0)).unwrap().ethertype, ETHERTYPE_ARP);

    let mut steps = 0;
    while let Some(t) = next {
        now = t;
        next = stack.poll(&mut link, now);
        for f in link.sent.drain(..) {
            assert_eq!(Frame::parse(&f).unwrap().ethertype, ETHERTYPE_ARP);
        }
        steps += 1;
        assert!(steps < 100, "ARP timeout must complete promptly");
        if !stack.is_connecting(conn) {
            break;
        }
    }
    assert!(!stack.is_connecting(conn));
    assert!(!stack.can_write(conn));
    assert_eq!(stack.read(conn, &mut [0; 8]), Some(0));
    stack.close(conn);
}

#[test]
fn tcp_client_close_during_syn_sent_and_simultaneous_open() {
    let mut link = FakeLink::new();
    let mut stack = Stack::with_address(MAC, random(7), IP);
    seed_arp(&mut stack, &mut link, PEER_IP, PEER_MAC, 0);

    // Close during SYN-SENT frees slot without sending FIN or RST.
    let c1 = stack.connect(PEER_IP, 80, 1_000).unwrap();
    stack.poll(&mut link, 1_000);
    link.sent.clear();
    stack.close(c1);
    stack.poll(&mut link, 2_000);
    assert!(link.sent.is_empty());
    assert!(!stack.can_write(c1));

    // Simultaneous open: peer sends SYN (no ACK) while we are in SYN-SENT.
    let c2 = stack.connect(PEER_IP, 9000, 3_000).unwrap();
    let local_port = stack.local_port(c2).unwrap();
    stack.poll(&mut link, 3_000);
    let (_, our_syn) = parse_tcp_frame(&link.sent.remove(0));

    link.put(&build_tcp_frame(
        PEER_MAC,
        MAC,
        PEER_IP,
        IP,
        9000,
        local_port,
        7777,
        0,
        FLAG_SYN,
        4096,
        Some(1460),
        &[],
    ));
    stack.poll(&mut link, 4_000);
    assert_eq!(link.sent.len(), 1);
    let (_, syn_ack) = parse_tcp_frame(&link.sent.remove(0));
    assert_eq!(syn_ack.flags, FLAG_SYN | FLAG_ACK);
    assert_eq!(syn_ack.seq, our_syn.seq);
    assert_eq!(syn_ack.ack, 7778);

    // Peer sends ACK -> Established!
    link.put(&build_tcp_frame(
        PEER_MAC,
        MAC,
        PEER_IP,
        IP,
        9000,
        local_port,
        7778,
        our_syn.seq.wrapping_add(1),
        FLAG_ACK,
        4096,
        None,
        &[],
    ));
    stack.poll(&mut link, 5_000);
    assert!(stack.is_connected(c2));
    stack.abort(c2);
}

#[test]
fn tcp_client_respects_program_limits_and_ephemeral_ports() {
    let mut link = FakeLink::new();
    let mut stack = Stack::with_address(MAC, random(8), IP);
    seed_arp(&mut stack, &mut link, PEER_IP, PEER_MAC, 0);

    let mut prog_conns = Vec::new();
    for i in 0..MOST_FOR_PROGRAMS {
        let c = stack
            .connect_for_program(PEER_IP, 8000 + i as u16, 1_000)
            .expect("program connection fits");
        prog_conns.push(c);
    }
    // 7th program connection is refused so system/SSH slots stay available.
    assert_eq!(stack.connect_for_program(PEER_IP, 9000, 1_000), None);
    // System outbound connections still get the remaining slots!
    let mut sys_conns = Vec::new();
    for i in MOST_FOR_PROGRAMS..MAX_CONNECTIONS {
        sys_conns.push(
            stack
                .connect(PEER_IP, 9100 + i as u16, 1_000)
                .expect("system connection fits"),
        );
    }
    assert_eq!(stack.connect(PEER_IP, 9999, 1_000), None);

    // All ephemeral ports are unique and in 49152..=65535.
    let mut ports: Vec<u16> = prog_conns
        .iter()
        .chain(sys_conns.iter())
        .map(|&c| stack.local_port(c).unwrap())
        .collect();
    for &p in &ports {
        assert!(p >= 49152);
    }
    ports.sort_unstable();
    ports.dedup();
    assert_eq!(ports.len(), MAX_CONNECTIONS);
}

#[test]
fn tcp_client_lossy_reordering_transfer() {
    let mut client = Stack::with_address(MAC, random(401), IP);
    let mut server = Stack::with_address(PEER_MAC, random(402), PEER_IP);
    let mut client_link = FakeLink::new();
    let mut server_link = FakeLink::new();
    assert!(server.listen(8080));

    let mut seed = 0x1234_5678_9abc_def0u64;
    let mut next_rand = || {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        seed >> 33
    };

    let mut now = 0u64;
    let c_conn = client.connect(PEER_IP, 8080, now).unwrap();
    let tx_c2s: Vec<u8> = (0..10_000u32).map(|i| (i.wrapping_mul(17) ^ 0x5a) as u8).collect();
    let tx_s2c: Vec<u8> = (0..10_000u32).map(|i| (i.wrapping_mul(31) ^ 0xa5) as u8).collect();
    let mut sent_c2s = 0usize;
    let mut sent_s2c = 0usize;
    let mut rx_c2s = Vec::new();
    let mut rx_s2c = Vec::new();
    let mut s_conn = None;
    let mut c_closed = false;
    let mut s_closed = false;
    let mut held_c2s: Vec<Vec<u8>> = Vec::new();
    let mut held_s2c: Vec<Vec<u8>> = Vec::new();

    for _ in 0..4000 {
        now += 20_000;
        client.poll(&mut client_link, now);
        server.poll(&mut server_link, now);

        for f in std::mem::take(&mut client_link.sent) {
            let r = next_rand() % 100;
            if r < 10 {
                // drop 10%
            } else if r < 20 {
                held_c2s.push(f);
            } else if r < 25 {
                server_link.put(&f);
                server_link.put(&f);
            } else {
                server_link.put(&f);
            }
        }
        if !held_c2s.is_empty() && next_rand() % 3 == 0 {
            server_link.put(&held_c2s.remove(0));
        }

        for f in std::mem::take(&mut server_link.sent) {
            let r = next_rand() % 100;
            if r < 10 {
                // drop 10%
            } else if r < 20 {
                held_s2c.push(f);
            } else if r < 25 {
                client_link.put(&f);
                client_link.put(&f);
            } else {
                client_link.put(&f);
            }
        }
        if !held_s2c.is_empty() && next_rand() % 3 == 0 {
            client_link.put(&held_s2c.remove(0));
        }

        if s_conn.is_none() {
            s_conn = server.accept(8080);
        }
        if client.is_connected(c_conn) && sent_c2s < tx_c2s.len() {
            sent_c2s += client.write(c_conn, &tx_c2s[sent_c2s..]);
        }
        let mut buf = [0u8; 512];
        while let Some(n) = client.read(c_conn, &mut buf) {
            if n == 0 {
                break;
            }
            rx_s2c.extend_from_slice(&buf[..n]);
        }
        if let Some(sc) = s_conn {
            if sent_s2c < tx_s2c.len() {
                sent_s2c += server.write(sc, &tx_s2c[sent_s2c..]);
            }
            while let Some(n) = server.read(sc, &mut buf) {
                if n == 0 {
                    break;
                }
                rx_c2s.extend_from_slice(&buf[..n]);
            }
            if sent_s2c == tx_s2c.len() && rx_c2s.len() == tx_c2s.len() && !s_closed {
                server.close(sc);
                s_closed = true;
            }
        }
        if sent_c2s == tx_c2s.len() && rx_s2c.len() == tx_s2c.len() && !c_closed {
            client.close(c_conn);
            c_closed = true;
        }
        if c_closed && s_closed {
            break;
        }
    }

    assert_eq!(rx_c2s, tx_c2s);
    assert_eq!(rx_s2c, tx_s2c);
}

// =========================================================================
// 3. UDP Sockets
// =========================================================================

#[test]
fn udp_ntp_style_request_and_response_with_arp_and_gateway() {
    let mut link = FakeLink::new();
    let mut stack = Stack::with_address(MAC, random(20), IP);
    stack.set_subnet_mask(Some(MASK_24));
    stack.set_router(Some(ROUTER_IP));

    let sock = stack.udp_bind(0).expect("ephemeral UDP bind");
    let local_port = stack.udp_local_port(sock).unwrap();
    assert!(local_port >= 49152);
    assert!(stack.udp_can_send(sock));
    assert!(!stack.udp_can_recv(sock));

    // Standard 48-byte NTPv4 client packet (LI=0, VN=4, Mode=3 -> 0x23).
    let mut ntp_req = [0u8; 48];
    ntp_req[0] = 0x23;
    let t0 = 100_000;
    assert!(stack.udp_send(sock, NTP_IP, 123, &ntp_req, t0));

    // First poll sends ARP request for router (since NTP_IP is off-subnet).
    stack.poll(&mut link, t0);
    assert_eq!(link.sent.len(), 1);
    let arp_frame = link.sent.remove(0);
    let arp_eth = Frame::parse(&arp_frame).unwrap();
    assert_eq!(arp_eth.ethertype, ETHERTYPE_ARP);
    assert_eq!(arp::Packet::parse(arp_eth.payload).unwrap().target_ip, ROUTER_IP);

    // Deliver router ARP reply -> NTP UDP datagram is transmitted immediately.
    link.put(&arp_reply(MAC, ROUTER_MAC, ROUTER_IP, MAC, IP));
    stack.poll(&mut link, t0 + 1_000);
    assert_eq!(link.sent.len(), 1);
    let (dst_mac, src_ip, dst_ip, src_port, dst_port, payload) =
        parse_udp_frame(&link.sent.remove(0));
    assert_eq!(dst_mac, ROUTER_MAC);
    assert_eq!(src_ip, IP);
    assert_eq!(dst_ip, NTP_IP);
    assert_eq!(src_port, local_port);
    assert_eq!(dst_port, 123);
    assert_eq!(payload, ntp_req);

    // Deliver NTPv4 server reply via gateway.
    let mut ntp_resp = [0u8; 48];
    ntp_resp[0] = 0x24; // LI=0, VN=4, Mode=4 (server)
    ntp_resp[1] = 1; // Stratum 1
    // Transmit timestamp bytes 40..44 (e.g. NTP seconds).
    ntp_resp[40..44].copy_from_slice(&0xed00_1234u32.to_be_bytes());
    link.put(&build_udp_frame(
        MAC,
        ROUTER_MAC,
        NTP_IP,
        IP,
        123,
        local_port,
        &ntp_resp,
    ));
    stack.poll(&mut link, t0 + 2_000);

    assert!(stack.udp_can_recv(sock));
    let mut recv_buf = [0u8; 64];
    let (from_ip, from_port, len) = stack.udp_recv(sock, &mut recv_buf).unwrap();
    assert_eq!(from_ip, NTP_IP);
    assert_eq!(from_port, 123);
    assert_eq!(len, 48);
    assert_eq!(&recv_buf[..48], &ntp_resp);
    assert!(!stack.udp_can_recv(sock));

    stack.udp_close(sock);
    assert_eq!(stack.udp_local_port(sock), None);
}

#[test]
fn udp_two_stacks_exchange_datagrams_and_broadcast() {
    let mut a = Stack::with_address(MAC, random(21), IP);
    let mut b = Stack::with_address(PEER_MAC, random(22), PEER_IP);
    let mut link_a = FakeLink::new();
    let mut link_b = FakeLink::new();

    let sock_a = a.udp_bind(5000).unwrap();
    let sock_b = b.udp_bind(6000).unwrap();

    // Unicast A -> B (triggers ARP automatically).
    assert!(a.udp_send(sock_a, PEER_IP, 6000, b"hello udp", 10_000));
    exchange(&mut a, &mut link_a, &mut b, &mut link_b, 10_000);
    exchange(&mut a, &mut link_a, &mut b, &mut link_b, 11_000);

    let mut buf = [0u8; 64];
    let (src_ip, src_port, n) = b.udp_recv(sock_b, &mut buf).unwrap();
    assert_eq!((src_ip, src_port, &buf[..n]), (IP, 5000, &b"hello udp"[..]));

    // Limited broadcast B -> 255.255.255.255:5000 (no ARP needed!).
    assert!(b.udp_send(sock_b, [255, 255, 255, 255], 5000, b"discover!", 12_000));
    b.poll(&mut link_b, 12_000);
    assert_eq!(link_b.sent.len(), 1);
    let eth = Frame::parse(&link_b.sent[0]).unwrap();
    assert_eq!(eth.dst, BROADCAST);
    link_a.put(&link_b.sent.remove(0));
    a.poll(&mut link_a, 12_000);

    let (src_ip, src_port, n) = a.udp_recv(sock_a, &mut buf).unwrap();
    assert_eq!(
        (src_ip, src_port, &buf[..n]),
        (PEER_IP, 6000, &b"discover!"[..])
    );
}

#[test]
fn udp_no_head_of_line_blocking_and_arp_expiry() {
    let mut link = FakeLink::new();
    let mut stack = Stack::with_address(MAC, random(23), IP);
    seed_arp(&mut stack, &mut link, PEER_IP, PEER_MAC, 0);

    let sock = stack.udp_bind(7000).unwrap();
    let t0 = 1_000;
    // Queue 1st datagram to unresolved OTHER_IP, 2nd to cached PEER_IP.
    assert!(stack.udp_send(sock, OTHER_IP, 7001, b"waiting", t0));
    assert!(stack.udp_send(sock, PEER_IP, 7002, b"immediate", t0));

    let next = stack.poll(&mut link, t0);
    assert!(next.is_some());
    // Datagram to PEER_IP was sent right away alongside ARP request for OTHER_IP.
    let mut saw_udp_to_peer = false;
    let mut saw_arp_for_other = false;
    for frame in link.sent.drain(..) {
        let eth = Frame::parse(&frame).unwrap();
        if eth.ethertype == ETHERTYPE_ARP {
            assert_eq!(arp::Packet::parse(eth.payload).unwrap().target_ip, OTHER_IP);
            saw_arp_for_other = true;
        } else if eth.ethertype == ETHERTYPE_IPV4 {
            let (_, _, dst_ip, _, dst_port, payload) = parse_udp_frame(&frame);
            assert_eq!((dst_ip, dst_port, payload.as_slice()), (PEER_IP, 7002, &b"immediate"[..]));
            saw_udp_to_peer = true;
        }
    }
    assert!(saw_udp_to_peer && saw_arp_for_other);

    // After UDP_ARP_TIMEOUT, the unresolved datagram expires cleanly.
    stack.poll(&mut link, t0 + UDP_ARP_TIMEOUT);
    link.sent.clear();
    // Even if OTHER_IP later answers ARP, the expired datagram is gone.
    link.put(&arp_reply(MAC, ROUTER_MAC, OTHER_IP, MAC, IP));
    stack.poll(&mut link, t0 + UDP_ARP_TIMEOUT + 1_000);
    assert!(link.sent.is_empty());
}

#[test]
fn udp_limits_truncation_port_conflicts_and_close() {
    let mut link = FakeLink::new();
    let mut stack = Stack::with_address(MAC, random(24), IP);
    seed_arp(&mut stack, &mut link, PEER_IP, PEER_MAC, 0);

    // DHCP client port 68 cannot be bound.
    assert_eq!(stack.udp_bind(CLIENT_PORT), None);

    let s1 = stack.udp_bind(4000).unwrap();
    // Duplicate port rejected.
    assert_eq!(stack.udp_bind(4000), None);
    // Fill remaining socket slots.
    let mut extra = Vec::new();
    for i in 1..MAX_SOCKETS {
        extra.push(stack.udp_bind(4000 + i as u16).unwrap());
    }
    assert_eq!(stack.udp_bind(0), None);

    // Reject oversized payload and port 0.
    let too_big = vec![0xaa; UDP_MAX_PAYLOAD + 1];
    assert!(!stack.udp_send(s1, PEER_IP, 9999, &too_big, 1_000));
    assert!(!stack.udp_send(s1, PEER_IP, 0, b"hi", 1_000));
    // Exact MAX_PAYLOAD succeeds.
    let max_ok = vec![0xbb; UDP_MAX_PAYLOAD];
    assert!(stack.udp_send(s1, PEER_IP, 9999, &max_ok, 1_000));
    stack.poll(&mut link, 1_000);
    assert_eq!(link.sent.len(), 1);
    assert_eq!(parse_udp_frame(&link.sent.remove(0)).5, max_ok);

    // Truncation when caller's recv buffer is smaller than incoming datagram.
    link.put(&build_udp_frame(
        MAC,
        PEER_MAC,
        PEER_IP,
        IP,
        9999,
        4000,
        b"abcdefgh",
    ));
    stack.poll(&mut link, 2_000);
    let mut small = [0u8; 4];
    assert_eq!(stack.udp_recv(s1, &mut small), Some((PEER_IP, 9999, 4)));
    assert_eq!(&small, b"abcd");

    // Closing a socket drops pending TX datagrams and invalidates the handle.
    assert!(stack.udp_send(s1, OTHER_IP, 9999, b"drop-me", 3_000));
    stack.udp_close(s1);
    assert!(!stack.udp_can_send(s1));
    assert!(!stack.udp_send(s1, PEER_IP, 9999, b"stale", 3_000));
    // Slot can be reused and gets a new generation.
    let s1_new = stack.udp_bind(4000).unwrap();
    assert_ne!(s1_new, s1);
    assert_eq!(stack.udp_local_port(s1), None);
    assert_eq!(stack.udp_local_port(s1_new), Some(4000));

    for s in extra {
        stack.udp_close(s);
    }
    stack.udp_close(s1_new);
}

// =========================================================================
// 4. DNS Client, Wire Codec, CNAME, Cache, and Retries
// =========================================================================

#[test]
fn dns_resolves_a_record_caches_and_expires() {
    let mut link = FakeLink::new();
    let mut stack = Stack::with_address(MAC, random(30), IP);
    stack.set_subnet_mask(Some(MASK_24));
    stack.set_router(Some(ROUTER_IP));
    stack.set_dns_server(Some(DNS_IP));

    let t0 = 1_000_000;
    let q = stack.dns_resolve("Files.LAN.", t0).expect("query started");
    assert_eq!(stack.dns_status(q), Some(DnsResult::Pending));
    assert_eq!(stack.dns_take(q), None);

    // Poll 1: sends ARP for gateway.
    stack.poll(&mut link, t0);
    assert_eq!(link.sent.len(), 1);
    assert_eq!(
        arp::Packet::parse(Frame::parse(&link.sent.remove(0)).unwrap().payload)
            .unwrap()
            .target_ip,
        ROUTER_IP
    );

    // Deliver gateway ARP reply -> DNS query sent immediately via gateway.
    link.put(&arp_reply(MAC, ROUTER_MAC, ROUTER_IP, MAC, IP));
    let next = stack.poll(&mut link, t0 + 1_000);
    assert_eq!(next, Some(t0 + 1_000 + DNS_INITIAL_RETRY));
    assert_eq!(link.sent.len(), 1);
    let (dst_mac, src_ip, dst_ip, src_port, dst_port, dns_req) =
        parse_udp_frame(&link.sent.remove(0));
    assert_eq!(dst_mac, ROUTER_MAC);
    assert_eq!(src_ip, IP);
    assert_eq!(dst_ip, DNS_IP);
    assert!(src_port >= 49152);
    assert_eq!(dst_port, DNS_SERVER_PORT);

    // Respond using a compression pointer (0xc0 0x0c) back to the question name, TTL=10s.
    let resp = build_dns_response(
        &dns_req,
        0x8180, // QR=1, RD=1, RA=1, NOERROR
        &[(vec![0xc0, 0x0c], TYPE_A, 10, vec![10, 1, 2, 50])],
    );
    link.put(&build_udp_frame(
        MAC,
        ROUTER_MAC,
        DNS_IP,
        IP,
        DNS_SERVER_PORT,
        src_port,
        &resp,
    ));
    stack.poll(&mut link, t0 + 2_000);

    assert_eq!(stack.dns_status(q), Some(DnsResult::Resolved([10, 1, 2, 50])));
    assert_eq!(stack.dns_take(q), Some(Ok([10, 1, 2, 50])));
    // Consumed handle is now invalid.
    assert_eq!(stack.dns_status(q), None);

    // Case-insensitive cache hit works without any packets.
    assert_eq!(stack.dns_lookup("files.lan", t0 + 5_000_000), Some([10, 1, 2, 50]));
    let q2 = stack.dns_resolve("FILES.LAN", t0 + 5_000_000).unwrap();
    assert_eq!(stack.dns_take(q2), Some(Ok([10, 1, 2, 50])));
    stack.poll(&mut link, t0 + 5_000_000);
    assert!(link.sent.is_empty());

    // After 10s TTL expires, cache misses.
    assert_eq!(stack.dns_lookup("files.lan", t0 + 2_000 + 10_000_000), None);
}

#[test]
fn dns_follows_cname_chain_and_out_of_order_answers() {
    let mut link = FakeLink::new();
    let mut stack = Stack::with_address(MAC, random(31), IP);
    stack.set_dns_server(Some(PEER_IP));
    seed_arp(&mut stack, &mut link, PEER_IP, PEER_MAC, 0);

    let t0 = 10_000;
    let q = stack.dns_resolve("www.example.com", t0).unwrap();
    stack.poll(&mut link, t0);
    let (_, _, _, src_port, _, dns_req) = parse_udp_frame(&link.sent.remove(0));

    // Place the A record BEFORE the CNAME record (out of order!) and use a shorter CNAME TTL.
    let resp = build_dns_response(
        &dns_req,
        0x8180,
        &[
            (encode_dns_name("cdn.example.com"), TYPE_A, 300, REMOTE_IP.to_vec()),
            (
                vec![0xc0, 0x0c], // pointer to www.example.com in question
                TYPE_CNAME,
                5, // shorter TTL (5s) should cap the cached TTL!
                encode_dns_name("cdn.example.com"),
            ),
        ],
    );
    link.put(&build_udp_frame(
        MAC,
        PEER_MAC,
        PEER_IP,
        IP,
        DNS_SERVER_PORT,
        src_port,
        &resp,
    ));
    stack.poll(&mut link, t0 + 1_000);
    assert_eq!(stack.dns_take(q), Some(Ok(REMOTE_IP)));

    // Cached for 5s (the CNAME's TTL), expired at 5s.
    assert_eq!(stack.dns_lookup("www.example.com", t0 + 4_000_000), Some(REMOTE_IP));
    assert_eq!(stack.dns_lookup("www.example.com", t0 + 1_000 + 5_000_000), None);
}

#[test]
fn dns_handles_ipv4_literals_errors_and_invalid_names() {
    let mut link = FakeLink::new();
    let mut stack = Stack::with_address(MAC, random(32), IP);

    // Without DNS server: domain query fails with NoServer, but IPv4 literal resolves immediately!
    assert_eq!(stack.dns_resolve("files.lan", 0), Err(DnsError::NoServer));
    assert_eq!(stack.dns_lookup("10.1.2.3", 0), Some([10, 1, 2, 3]));
    let q_lit = stack.dns_resolve("10.1.2.3", 0).unwrap();
    assert_eq!(stack.dns_take(q_lit), Some(Ok([10, 1, 2, 3])));

    // Invalid names rejected before any network check.
    stack.set_dns_server(Some(PEER_IP));
    seed_arp(&mut stack, &mut link, PEER_IP, PEER_MAC, 0);
    for bad in ["", ".", "a..b", ".leading.com", "bad space.com", &"a".repeat(64)] {
        assert_eq!(stack.dns_resolve(bad, 1_000), Err(DnsError::InvalidName));
    }

    // NXDOMAIN, NOERROR+empty (NoRecords), SERVFAIL, and Truncated (TC=1).
    let cases = [
        ("missing.lan", 0x8183u16, DnsError::NotFound),
        ("aaaa-only.lan", 0x8180u16, DnsError::NoRecords),
        ("broken.lan", 0x8182u16, DnsError::ServerFailure),
        ("huge.lan", 0x8380u16, DnsError::Truncated),
    ];
    let mut now = 10_000;
    for (name, flags, expected_err) in cases {
        let q = stack.dns_resolve(name, now).unwrap();
        stack.poll(&mut link, now);
        let (_, _, _, src_port, _, dns_req) = parse_udp_frame(&link.sent.remove(0));
        let resp = build_dns_response(&dns_req, flags, &[]);
        link.put(&build_udp_frame(
            MAC,
            PEER_MAC,
            PEER_IP,
            IP,
            DNS_SERVER_PORT,
            src_port,
            &resp,
        ));
        now += 1_000;
        stack.poll(&mut link, now);
        assert_eq!(stack.dns_take(q), Some(Err(expected_err)), "case {name}");
    }
}

#[test]
fn dns_ignores_spoofed_mismatched_and_malformed_packets() {
    let mut link = FakeLink::new();
    let mut stack = Stack::with_address(MAC, random(33), IP);
    stack.set_dns_server(Some(PEER_IP));
    seed_arp(&mut stack, &mut link, PEER_IP, PEER_MAC, 0);

    let q = stack.dns_resolve("host.lan", 1_000).unwrap();
    stack.poll(&mut link, 1_000);
    let (_, _, _, src_port, _, dns_req) = parse_udp_frame(&link.sent.remove(0));

    let good_resp = build_dns_response(
        &dns_req,
        0x8180,
        &[(vec![0xc0, 0x0c], TYPE_A, 60, vec![10, 1, 2, 88])],
    );

    // 1. Wrong source IP.
    link.put(&build_udp_frame(
        MAC,
        PEER_MAC,
        OTHER_IP,
        IP,
        DNS_SERVER_PORT,
        src_port,
        &good_resp,
    ));
    // 2. Wrong source port.
    link.put(&build_udp_frame(
        MAC,
        PEER_MAC,
        PEER_IP,
        IP,
        5353,
        src_port,
        &good_resp,
    ));
    // 3. Wrong transaction ID.
    let mut bad_id = good_resp.clone();
    bad_id[0] ^= 0xff;
    link.put(&build_udp_frame(
        MAC,
        PEER_MAC,
        PEER_IP,
        IP,
        DNS_SERVER_PORT,
        src_port,
        &bad_id,
    ));
    // 4. Compression pointer loop (self-pointing 0xc0 0x0c at offset 12).
    let mut loop_pkt = vec![0u8; 20];
    loop_pkt[0..2].copy_from_slice(&dns_req[0..2]);
    loop_pkt[2..4].copy_from_slice(&0x8180u16.to_be_bytes());
    loop_pkt[4..6].copy_from_slice(&1u16.to_be_bytes());
    loop_pkt[12] = 0xc0;
    loop_pkt[13] = 0x0c;
    link.put(&build_udp_frame(
        MAC,
        PEER_MAC,
        PEER_IP,
        IP,
        DNS_SERVER_PORT,
        src_port,
        &loop_pkt,
    ));
    // 5. Out-of-bounds compression pointer in answer section.
    let oob_resp = build_dns_response(
        &dns_req,
        0x8180,
        &[(vec![0xc0, 0xff], TYPE_A, 60, vec![1, 2, 3, 4])],
    );
    link.put(&build_udp_frame(
        MAC,
        PEER_MAC,
        PEER_IP,
        IP,
        DNS_SERVER_PORT,
        src_port,
        &oob_resp,
    ));
    // 6. Verify wire parser directly rejects truncated/looping payloads.
    assert_eq!(dns::parse_response(&loop_pkt, u16::from_be_bytes([dns_req[0], dns_req[1]]), b"host.lan"), None);

    stack.poll(&mut link, 2_000);
    // Query must still be Pending after all spoofed/malformed packets!
    assert_eq!(stack.dns_status(q), Some(DnsResult::Pending));

    // Real answer resolves it cleanly.
    link.put(&build_udp_frame(
        MAC,
        PEER_MAC,
        PEER_IP,
        IP,
        DNS_SERVER_PORT,
        src_port,
        &good_resp,
    ));
    stack.poll(&mut link, 3_000);
    assert_eq!(stack.dns_take(q), Some(Ok([10, 1, 2, 88])));
}

#[test]
fn dns_retries_with_backoff_and_times_out() {
    let mut link = FakeLink::new();
    let mut stack = Stack::with_address(MAC, random(34), IP);
    stack.set_dns_server(Some(PEER_IP));
    seed_arp(&mut stack, &mut link, PEER_IP, PEER_MAC, 0);

    let t0 = 100_000;
    let q = stack.dns_resolve("slow.lan", t0).unwrap();

    // Attempt 1 at t0 -> next retry at t0 + 1s.
    let next = stack.poll(&mut link, t0);
    assert_eq!(link.sent.len(), 1);
    link.sent.clear();
    assert_eq!(next, Some(t0 + DNS_INITIAL_RETRY));

    // Attempt 2 at t0 + 1s -> next retry at t0 + 3s.
    let next = stack.poll(&mut link, t0 + 1_000_000);
    assert_eq!(link.sent.len(), 1);
    link.sent.clear();
    assert_eq!(next, Some(t0 + 3_000_000));

    // Attempt 3 at t0 + 3s -> timeout at t0 + 7s.
    let next = stack.poll(&mut link, t0 + 3_000_000);
    assert_eq!(link.sent.len(), 1);
    link.sent.clear();
    assert_eq!(next, Some(t0 + 7_000_000));
    assert_eq!(stack.dns_status(q), Some(DnsResult::Pending));

    // At t0 + 7s, all DNS_MAX_ATTEMPTS exhausted -> Timeout.
    assert_eq!(DNS_MAX_ATTEMPTS, 3);
    stack.poll(&mut link, t0 + 7_000_000);
    assert!(link.sent.is_empty());
    assert_eq!(stack.dns_take(q), Some(Err(DnsError::Timeout)));

    // Also verify timeout when ARP for DNS server never resolves.
    let mut link2 = FakeLink::new();
    let mut stack2 = Stack::with_address(MAC, random(35), IP);
    stack2.set_dns_server(Some(OTHER_IP));
    let q2 = stack2.dns_resolve("noarp.lan", t0).unwrap();
    stack2.poll(&mut link2, t0);
    assert_eq!(stack2.dns_status(q2), Some(DnsResult::Pending));
    stack2.poll(&mut link2, t0 + DNS_QUERY_TIMEOUT);
    assert_eq!(stack2.dns_take(q2), Some(Err(DnsError::Timeout)));
}

#[test]
fn dns_end_to_end_dhcp_dns_and_http_fetch() {
    let mut client = Stack::new(MAC, random(40));
    let mut server = Stack::with_address(PEER_MAC, random(41), PEER_IP);
    let mut client_link = FakeLink::new();
    let mut server_link = FakeLink::new();

    // Server listens on HTTP port 80 and DNS port 53 (handled by a UDP socket!).
    assert!(server.listen(80));
    let dns_sock = server.udp_bind(DNS_SERVER_PORT).unwrap();

    // Step 1: DHCP gives client IP + mask + router + DNS = PEER_IP.
    let mut now = 10_000;
    client.poll(&mut client_link, now);
    let build_dhcp = |req_frame: &[u8], msg_type: u8| {
        let req = parse_client_dhcp(req_frame);
        let mut dhcp = vec![0u8; 240];
        dhcp[0..4].copy_from_slice(&[2, 1, 6, 0]);
        dhcp[4..8].copy_from_slice(&req.xid.to_be_bytes());
        dhcp[10..12].copy_from_slice(&req.flags.to_be_bytes());
        dhcp[16..20].copy_from_slice(&IP);
        dhcp[28..34].copy_from_slice(&req.chaddr);
        dhcp[236..240].copy_from_slice(&[0x63, 0x82, 0x53, 0x63]);
        dhcp.extend_from_slice(&[53, 1, msg_type, 54, 4]);
        dhcp.extend_from_slice(&PEER_IP);
        dhcp.extend_from_slice(&[1, 4]);
        dhcp.extend_from_slice(&MASK_24);
        dhcp.extend_from_slice(&[3, 4]);
        dhcp.extend_from_slice(&PEER_IP);
        dhcp.extend_from_slice(&[6, 4]);
        dhcp.extend_from_slice(&PEER_IP);
        dhcp.extend_from_slice(&[51, 4]);
        dhcp.extend_from_slice(&3600u32.to_be_bytes());
        dhcp.push(255);
        build_udp_frame(
            BROADCAST,
            PEER_MAC,
            PEER_IP,
            [255, 255, 255, 255],
            SERVER_PORT,
            CLIENT_PORT,
            &dhcp,
        )
    };
    let offer = build_dhcp(&client_link.sent.remove(0), 2);
    client_link.put(&offer);
    now += 1_000;
    client.poll(&mut client_link, now);
    let ack = build_dhcp(&client_link.sent.remove(0), 5);
    client_link.put(&ack);
    now += 1_000;
    client.poll(&mut client_link, now);
    assert_eq!(client.address(), Some(IP));
    assert_eq!(client.dns_server(), Some(PEER_IP));

    // Step 2: Client resolves "repo.lan" against server's UDP socket on port 53!
    let q = client.dns_resolve("repo.lan", now).unwrap();
    let mut dns_answered = false;
    let resolved_ip = loop {
        now += 1_000;
        exchange(&mut client, &mut client_link, &mut server, &mut server_link, now);
        if !dns_answered {
            let mut req_buf = [0u8; 512];
            if let Some((from_ip, from_port, len)) = server.udp_recv(dns_sock, &mut req_buf) {
                let resp = build_dns_response(
                    &req_buf[..len],
                    0x8180,
                    &[(vec![0xc0, 0x0c], TYPE_A, 60, PEER_IP.to_vec())],
                );
                assert!(server.udp_send(dns_sock, from_ip, from_port, &resp, now));
                dns_answered = true;
            }
        }
        if let Some(Ok(ip)) = client.dns_take(q) {
            break ip;
        }
    };
    assert_eq!(resolved_ip, PEER_IP);

    // Step 3: Client connects via TCP to resolved IP:80 (ARP already cached from DNS!).
    let c_conn = client.connect(resolved_ip, 80, now).unwrap();
    let mut s_conn = None;
    let mut received = Vec::new();
    let mut req_sent = false;
    let mut resp_sent = false;
    for _ in 0..50 {
        now += 1_000;
        exchange(&mut client, &mut client_link, &mut server, &mut server_link, now);
        if client.is_connected(c_conn) && !req_sent {
            assert!(client.write(c_conn, b"GET /hi HTTP/1.0\r\n\r\n") > 0);
            req_sent = true;
        }
        if s_conn.is_none() {
            s_conn = server.accept(80);
        }
        if let Some(sc) = s_conn {
            let mut buf = [0u8; 64];
            if !resp_sent && let Some(n) = server.read(sc, &mut buf) && n > 0 {
                assert_eq!(&buf[..n], b"GET /hi HTTP/1.0\r\n\r\n");
                assert!(server.write(sc, b"HTTP/1.0 200 OK\r\n\r\nhello from lan!") > 0);
                server.close(sc);
                resp_sent = true;
            }
        }
        let mut buf = [0u8; 64];
        while let Some(n) = client.read(c_conn, &mut buf) {
            if n == 0 {
                client.close(c_conn);
                break;
            }
            received.extend_from_slice(&buf[..n]);
        }
        if !client.can_write(c_conn) {
            break;
        }
    }
    assert_eq!(received, b"HTTP/1.0 200 OK\r\n\r\nhello from lan!");
}
