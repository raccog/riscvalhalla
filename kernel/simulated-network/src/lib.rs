//! A network with one other computer, the gateway. It gives the board an address by DHCP, answers
//! ARP, and sends one ping whenever the board has got its address, so that frames go both ways.

#![cfg_attr(not(test), no_std)]

pub mod visitors;

use ip::arp::{self, Operation};
use ip::dhcp::{CLIENT_PORT, SERVER_PORT};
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
