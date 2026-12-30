//! A network with one other computer, the gateway. It gives the board an address by DHCP, answers
//! ARP, and sends one ping whenever the board has got its address, so that frames go both ways.

#![cfg_attr(not(test), no_std)]

pub mod visitors;

use ip::arp::{self, Operation};
use ip::dhcp::{CLIENT_PORT, SERVER_PORT};
use ip::dns::{CLASS_IN, HEADER_LEN as DNS_HEADER_LEN, SERVER_PORT as DNS_PORT, TYPE_A};
use ip::tcp::{FLAG_ACK, FLAG_FIN, FLAG_PSH, FLAG_RST, FLAG_SYN, MSS, Segment, write_segment};
use ip::{FRAME, ethernet, icmp, ipv4, udp};
use visitors::Visitors;

pub const MAC: [u8; 6] = [0x02, 0, 0, 0, 0, 0x02];
/// These are as in QEMU's network.
pub const GATEWAY: [u8; 4] = [10, 0, 2, 2];
pub const BOARD: [u8; 4] = [10, 0, 2, 15];
const MASK: [u8; 4] = [255, 255, 255, 0];
const LEASE_SECONDS: u32 = 24 * 60 * 60;
const BROADCAST: [u8; 4] = [255; 4];

const PING: icmp::Packet = icmp::Packet::EchoRequest {
    id: 1,
    seq: 1,
    data: b"is anybody there?",
};

/// Of a DHCP message: where its options are, before which there is this, and those used here.
const OPTIONS: usize = 240;
const COOKIE: [u8; 4] = [0x63, 0x82, 0x53, 0x63];
const DHCP_LENGTH: usize = 300;
const KIND: u8 = 53;
const DISCOVER: u8 = 1;
const OFFER: u8 = 2;
const REQUEST: u8 = 3;
const ACK: u8 = 5;

pub struct Network {
    /// How many pings have been answered.
    pub answered: usize,
    /// Only where they are wanted. They come with `tick`.
    pub visitors: Option<Visitors>,
    /// The board's MAC address, once it has an IP address.
    board: Option<[u8; 6]>,
    /// The next frame.
    frame: [u8; FRAME],
}

impl Default for Network {
    fn default() -> Self {
        Self::new()
    }
}

impl Network {
    pub const fn new() -> Self {
        Self {
            answered: 0,
            visitors: None,
            board: None,
            frame: [0; FRAME],
        }
    }

    /// The board has sent this. What it gets for that goes to `send`.
    pub fn take(&mut self, frame: &[u8], send: &mut impl FnMut(&[u8])) {
        // What is not understood is ignored, as anywhere.
        let _ = self.answer(frame, send);
    }

    /// Now and then, for the visitors.
    pub fn tick(&mut self, send: &mut impl FnMut(&[u8])) {
        if let (Some(visitors), Some(board)) = (&mut self.visitors, self.board) {
            visitors.tick(board, &mut self.frame, send);
        }
    }

    fn answer(&mut self, frame: &[u8], send: &mut impl FnMut(&[u8])) -> Option<()> {
        let frame = ethernet::Frame::parse(frame)?;
        if !ethernet::is_for(frame.dst, MAC) {
            return None;
        }
        if frame.ethertype == ethernet::ETHERTYPE_ARP {
            return self.answer_arp(&arp::Packet::parse(frame.payload)?, send);
        }
        if frame.ethertype != ethernet::ETHERTYPE_IPV4 {
            return None;
        }
        let packet = ipv4::Packet::parse(frame.payload)?;
        match packet.protocol {
            ipv4::PROTO_UDP => {
                let datagram = udp::Packet::parse(packet.src, packet.dst, packet.payload)?;
                if datagram.dst_port == SERVER_PORT {
                    self.answer_dhcp(frame.src, datagram.payload, send)?;
                } else if packet.dst == GATEWAY && datagram.dst_port == DNS_PORT {
                    self.answer_dns(frame.src, packet.src, datagram.src_port, datagram.payload, send)?;
                } else if packet.dst == GATEWAY && datagram.dst_port == 123 {
                    self.answer_ntp(frame.src, packet.src, datagram.src_port, datagram.payload, send)?;
                } else if packet.dst == GATEWAY && datagram.dst_port == 7 {
                    self.echo_udp(frame.src, packet.src, datagram.src_port, datagram.payload, send)?;
                }
            }
            ipv4::PROTO_ICMP if packet.dst == GATEWAY => {
                let reply = icmp::Packet::parse(packet.payload)?;
                let icmp::Packet::EchoRequest { data, .. } = PING else {
                    return None;
                };
                let (id, seq) = (1, 1);
                self.answered += usize::from(reply == icmp::Packet::EchoReply { id, seq, data });
            }
            ipv4::PROTO_TCP if packet.dst == GATEWAY => {
                if let Some(seg) = Segment::parse(packet.src, packet.dst, packet.payload) {
                    if seg.dst_port == 7 {
                        return self.echo_tcp(frame.src, packet.src, &seg, send);
                    }
                    if seg.dst_port == 9 {
                        return self.refuse_tcp(frame.src, packet.src, &seg, send);
                    }
                    if seg.dst_port == 80 {
                        return self.answer_http(frame.src, packet.src, &seg, send);
                    }
                }
                let visitors = self.visitors.as_mut()?;
                visitors.take(frame.src, &packet, &mut self.frame, send)?;
            }
            _ => {}
        }
        Some(())
    }

    fn answer_arp(&mut self, packet: &arp::Packet, send: &mut impl FnMut(&[u8])) -> Option<()> {
        if packet.target_ip != GATEWAY {
            return None;
        }
        match packet.operation {
            Operation::Request => {
                self.send_arp(Operation::Reply, packet.sender_mac, packet.sender_ip, send)
            }
            // It has asked for the board only to do this.
            Operation::Reply => {
                self.board = Some(packet.sender_mac);
                self.send_ping(packet.sender_mac, send)
            }
        }
    }

    fn send_arp(
        &mut self,
        operation: Operation,
        target_mac: [u8; 6],
        target_ip: [u8; 4],
        send: &mut impl FnMut(&[u8]),
    ) -> Option<()> {
        let to = match operation {
            Operation::Request => ethernet::BROADCAST,
            Operation::Reply => target_mac,
        };
        let packet = arp::Packet {
            operation,
            sender_mac: MAC,
            sender_ip: GATEWAY,
            target_mac,
            target_ip,
        };
        let length = arp::write_frame(&mut self.frame, to, MAC, &packet)?;
        send(&self.frame[..length]);
        Some(())
    }

    fn send_ping(&mut self, to: [u8; 6], send: &mut impl FnMut(&[u8])) -> Option<()> {
        let mut message = [0; 64];
        let length = PING.write(&mut message)?;
        let (all, protocol) = (&mut self.frame, ipv4::PROTO_ICMP);
        let payload = ipv4::write_frame(all, to, MAC, GATEWAY, BOARD, protocol, 0, length)?;
        payload.copy_from_slice(&message[..length]);
        send(&self.frame[..ethernet::HEADER_LEN + ipv4::HEADER_LEN + length]);
        Some(())
    }

    fn answer_dhcp(
        &mut self,
        to: [u8; 6],
        asked: &[u8],
        send: &mut impl FnMut(&[u8]),
    ) -> Option<()> {
        let kind = match dhcp_kind(asked)? {
            DISCOVER => OFFER,
            REQUEST => ACK,
            _ => return None,
        };
        let mut message = [0; DHCP_LENGTH];
        // What it has asked with, but for the first byte and the addresses: its number, flags, and
        // MAC address.
        message[..12].copy_from_slice(&asked[..12]);
        message[28..44].copy_from_slice(&asked[28..44]);
        message[0] = 2;
        message[16..20].copy_from_slice(&BOARD);
        message[OPTIONS - 4..OPTIONS].copy_from_slice(&COOKIE);
        let mut at = OPTIONS;
        for (option, value) in [
            (KIND, &[kind][..]),
            (54, &GATEWAY), // the server
            (51, &LEASE_SECONDS.to_be_bytes()),
            (1, &MASK),
            (3, &GATEWAY),
            (6, &GATEWAY), // DNS server
            (255, &[]),
        ] {
            message[at..at + 2].copy_from_slice(&[option, value.len() as u8]);
            message[at + 2..at + 2 + value.len()].copy_from_slice(value);
            at += 2 + value.len();
        }
        let length = udp::HEADER_LEN + DHCP_LENGTH;
        let (all, protocol) = (&mut self.frame, ipv4::PROTO_UDP);
        let payload = ipv4::write_frame(all, to, MAC, GATEWAY, BROADCAST, protocol, 0, length)?;
        udp::write(
            payload,
            GATEWAY,
            BROADCAST,
            SERVER_PORT,
            CLIENT_PORT,
            &message,
        )?;
        send(&self.frame[..ethernet::HEADER_LEN + ipv4::HEADER_LEN + length]);
        if kind == ACK {
            self.send_arp(Operation::Request, [0; 6], BOARD, send)?;
        }
        Some(())
    }

    /// Minimal DNS responder: resolves `gateway.lan` to `GATEWAY`, everything else to NXDOMAIN.
    fn answer_dns(
        &mut self,
        to_mac: [u8; 6],
        to_ip: [u8; 4],
        to_port: u16,
        query: &[u8],
        send: &mut impl FnMut(&[u8]),
    ) -> Option<()> {
        if query.len() < DNS_HEADER_LEN || query.len() > 256 {
            return None;
        }
        let mut name = [0u8; ip::dns::MAX_NAME_LEN];
        let (len, after_name) = ip::dns::decode_name(query, DNS_HEADER_LEN, &mut name)?;
        let q_end = after_name.checked_add(4)?;
        if q_end > query.len() {
            return None;
        }
        let is_gateway = &name[..len] == b"gateway.lan";
        let mut resp = [0u8; 300];
        resp[0..2].copy_from_slice(&query[0..2]); // ID
        let flags: u16 = if is_gateway { 0x8180 } else { 0x8183 };
        resp[2..4].copy_from_slice(&flags.to_be_bytes());
        resp[4..6].copy_from_slice(&1u16.to_be_bytes()); // QDCOUNT
        resp[6..8].copy_from_slice(&u16::from(is_gateway).to_be_bytes()); // ANCOUNT
        resp[12..q_end].copy_from_slice(&query[12..q_end]);
        let mut at = q_end;
        if is_gateway {
            let answer: [u8; 16] = [
                0xc0,
                0x0c,
                (TYPE_A >> 8) as u8,
                TYPE_A as u8,
                (CLASS_IN >> 8) as u8,
                CLASS_IN as u8,
                0,
                0,
                0,
                60, // TTL = 60s
                0,
                4, // RDLENGTH = 4
                GATEWAY[0],
                GATEWAY[1],
                GATEWAY[2],
                GATEWAY[3],
            ];
            resp[at..at + answer.len()].copy_from_slice(&answer);
            at += answer.len();
        }
        self.send_udp(to_mac, to_ip, DNS_PORT, to_port, &resp[..at], send)
    }

    fn echo_udp(
        &mut self,
        to_mac: [u8; 6],
        to_ip: [u8; 4],
        to_port: u16,
        payload: &[u8],
        send: &mut impl FnMut(&[u8]),
    ) -> Option<()> {
        self.send_udp(to_mac, to_ip, 7, to_port, payload, send)
    }

    /// Minimal SNTPv4 server on port 123: returns 2026-12-30 12:00:00.500 UTC (stratum 1).
    fn answer_ntp(
        &mut self,
        to_mac: [u8; 6],
        to_ip: [u8; 4],
        to_port: u16,
        payload: &[u8],
        send: &mut impl FnMut(&[u8]),
    ) -> Option<()> {
        if payload.len() < 48 {
            return None;
        }
        // Unix 2026-12-30 12:00:00 UTC = 1_798_632_000; + 2_208_988_800 = 4_007_620_800.
        const NTP_SECS: u32 = 4_007_620_800;
        const NTP_FRAC: u32 = 0x8000_0000; // .500s
        let mut resp = [0u8; 48];
        resp[0] = 0x24; // LI=0, VN=4, Mode=4 (server)
        resp[1] = 1; // Stratum 1
        resp[24..32].copy_from_slice(&payload[40..48]); // Originate timestamp
        resp[32..36].copy_from_slice(&NTP_SECS.to_be_bytes());
        resp[36..40].copy_from_slice(&NTP_FRAC.to_be_bytes());
        resp[40..44].copy_from_slice(&NTP_SECS.to_be_bytes());
        resp[44..48].copy_from_slice(&NTP_FRAC.to_be_bytes());
        self.send_udp(to_mac, to_ip, 123, to_port, &resp, send)
    }

    fn send_udp(
        &mut self,
        to_mac: [u8; 6],
        to_ip: [u8; 4],
        src_port: u16,
        dst_port: u16,
        payload: &[u8],
        send: &mut impl FnMut(&[u8]),
    ) -> Option<()> {
        let length = udp::HEADER_LEN.checked_add(payload.len())?;
        let ip_payload = ipv4::write_frame(
            &mut self.frame,
            to_mac,
            MAC,
            GATEWAY,
            to_ip,
            ipv4::PROTO_UDP,
            0,
            length,
        )?;
        udp::write(ip_payload, GATEWAY, to_ip, src_port, dst_port, payload)?;
        send(&self.frame[..ethernet::HEADER_LEN + ipv4::HEADER_LEN + length]);
        Some(())
    }

    /// Minimal TCP echo on port 7 for outbound client tests.
    fn echo_tcp(
        &mut self,
        to_mac: [u8; 6],
        to_ip: [u8; 4],
        seg: &Segment<'_>,
        send: &mut impl FnMut(&[u8]),
    ) -> Option<()> {
        if seg.flags & FLAG_RST != 0 {
            return Some(());
        }
        let (seq, ack, flags, mss, data) = if seg.flags & FLAG_SYN != 0 {
            (
                1000,
                seg.seq.wrapping_add(1),
                FLAG_SYN | FLAG_ACK,
                Some(MSS),
                &[][..],
            )
        } else if seg.flags & FLAG_FIN != 0 {
            (
                seg.ack,
                seg.seq.wrapping_add(seg.seg_len()),
                FLAG_FIN | FLAG_ACK,
                None,
                &[][..],
            )
        } else if !seg.payload.is_empty() {
            (
                seg.ack,
                seg.seq.wrapping_add(seg.payload.len() as u32),
                FLAG_ACK | FLAG_PSH,
                None,
                seg.payload,
            )
        } else {
            return Some(());
        };
        let len = write_segment(
            &mut self.frame,
            to_mac,
            MAC,
            GATEWAY,
            to_ip,
            0,
            seg.dst_port,
            seg.src_port,
            seq,
            ack,
            flags,
            4096,
            mss,
            data,
        )?;
        send(&self.frame[..len]);
        Some(())
    }

    /// Refuses TCP connections to port 9 with RST|ACK.
    fn refuse_tcp(
        &mut self,
        to_mac: [u8; 6],
        to_ip: [u8; 4],
        seg: &Segment<'_>,
        send: &mut impl FnMut(&[u8]),
    ) -> Option<()> {
        if seg.flags & FLAG_RST != 0 {
            return Some(());
        }
        let len = write_segment(
            &mut self.frame,
            to_mac,
            MAC,
            GATEWAY,
            to_ip,
            0,
            seg.dst_port,
            seg.src_port,
            0,
            seg.seq.wrapping_add(seg.seg_len()),
            FLAG_RST | FLAG_ACK,
            0,
            None,
            &[],
        )?;
        send(&self.frame[..len]);
        Some(())
    }

    /// Minimal HTTP/1.1 responder on port 80 for testing `fetch` (plain, chunked, redirect, 404).
    fn answer_http(
        &mut self,
        to_mac: [u8; 6],
        to_ip: [u8; 4],
        seg: &Segment<'_>,
        send: &mut impl FnMut(&[u8]),
    ) -> Option<()> {
        if seg.flags & FLAG_RST != 0 {
            return Some(());
        }
        let (seq, ack, flags, mss, data): (u32, u32, u8, Option<u16>, &[u8]) =
            if seg.flags & FLAG_SYN != 0 {
                (
                    2000,
                    seg.seq.wrapping_add(1),
                    FLAG_SYN | FLAG_ACK,
                    Some(MSS),
                    &[],
                )
            } else if !seg.payload.is_empty() {
                let response: &[u8] = if seg.payload.starts_with(b"GET /hello.txt ") {
                    b"HTTP/1.1 200 OK\r\nContent-Length: 20\r\nConnection: close\r\n\r\nhello from gateway!\n"
                } else if seg.payload.starts_with(b"GET /chunked ") {
                    b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n6\r\nchunk1\r\n8\r\n-chunk2\n\r\n0\r\n\r\n"
                } else if seg.payload.starts_with(b"GET /redirect ") {
                    b"HTTP/1.1 302 Found\r\nLocation: /hello.txt\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                } else {
                    b"HTTP/1.1 404 Not Found\r\nContent-Length: 9\r\nConnection: close\r\n\r\nnot found"
                };
                (
                    seg.ack,
                    seg.seq.wrapping_add(seg.payload.len() as u32),
                    FLAG_ACK | FLAG_PSH | FLAG_FIN,
                    None,
                    response,
                )
            } else if seg.flags & FLAG_FIN != 0 {
                (
                    seg.ack,
                    seg.seq.wrapping_add(seg.seg_len()),
                    FLAG_ACK,
                    None,
                    &[],
                )
            } else {
                return Some(());
            };
        let len = write_segment(
            &mut self.frame,
            to_mac,
            MAC,
            GATEWAY,
            to_ip,
            0,
            seg.dst_port,
            seg.src_port,
            seq,
            ack,
            flags,
            4096,
            mss,
            data,
        )?;
        send(&self.frame[..len]);
        Some(())
    }
}

/// None if it is no question.
fn dhcp_kind(message: &[u8]) -> Option<u8> {
    let (start, mut options) = message.split_at_checked(OPTIONS)?;
    if start[0] != 1 || start[OPTIONS - 4..] != COOKIE {
        return None;
    }
    loop {
        options = match *options {
            [0, ref rest @ ..] => rest,
            [KIND, 1, kind, ..] => return Some(kind),
            [255, ..] => return None,
            [_, length, ref rest @ ..] => rest.get(usize::from(length)..)?,
            _ => return None,
        }
    }
}

#[cfg(test)]
mod tests;
