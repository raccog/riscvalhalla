//! OpenCores Ethernet MAC model (`rtl/soc/ethernet.sv`) for the Rust simulator.
//!
//! Speaks the same Unix-domain datagram socket pair (`{name}.board` <-> `{name}.host`) as
//! `rtl/tb/soc_sim.cpp` and `tools/simnet.py`, so `tools/simnet.py` and `tests/soc/ssh_test.py`
//! can connect directly to the simulator.

use std::any::Any;
use std::collections::VecDeque;
use std::fs;
use std::io::ErrorKind;
use std::os::unix::net::UnixDatagram;
use std::path::PathBuf;

use crate::bus::{BusError, Device};

// MODER bits
const MODER_RXEN: u32 = 1 << 0;
const MODER_TXEN: u32 = 1 << 1;
const MODER_NO_BROADCAST: u32 = 1 << 3;
const MODER_PROMISCUOUS: u32 = 1 << 5;
const MODER_CRCEN: u32 = 1 << 13;
const MODER_PAD: u32 = 1 << 15;
const MODER_RECSMALL: u32 = 1 << 16;

// INT_SOURCE / INT_MASK bits
const INT_TXB: u32 = 1 << 0;
const INT_RXB: u32 = 1 << 2;
const INT_RXE: u32 = 1 << 3;
const INT_BUSY: u32 = 1 << 4;

// Buffer descriptor bits
const BD_TX_CRC: u32 = 1 << 11;
const BD_TX_PAD: u32 = 1 << 12;
const BD_WRAP: u32 = 1 << 13;
const BD_IRQ: u32 = 1 << 14;
const BD_READY: u32 = 1 << 15;

const MIN_FRAME: usize = 64;
const MAX_FRAME: usize = 1536;
const PACKET_MEM_OFFSET: u64 = 0x8000;
const PACKET_MEM_SIZE: usize = 32 * 1024;
const NUM_BDS: usize = 32;

/// Unix datagram socket link compatible with `tools/simnet.py` and `soc_sim.cpp`.
struct UnixLink {
    socket: UnixDatagram,
    own_path: PathBuf,
    peer_path: PathBuf,
}

impl UnixLink {
    fn open(name: &str) -> Result<Self, String> {
        let own_path = PathBuf::from(format!("{name}.board"));
        let peer_path = PathBuf::from(format!("{name}.host"));
        let _ = fs::remove_file(&own_path);
        let socket = UnixDatagram::bind(&own_path)
            .map_err(|e| format!("failed to bind Ethernet socket {}: {e}", own_path.display()))?;
        socket
            .set_nonblocking(true)
            .map_err(|e| format!("failed to set Ethernet socket nonblocking: {e}"))?;
        Ok(Self {
            socket,
            own_path,
            peer_path,
        })
    }

    fn send(&self, frame: &[u8]) {
        // As on a cable, a frame dropped by a busy/missing peer is silently ignored.
        let _ = self.socket.send_to(frame, &self.peer_path);
    }

    fn recv(&self, buf: &mut [u8]) -> Option<usize> {
        match self.socket.recv(buf) {
            Ok(n) if n > 0 => Some(n),
            Err(e) if e.kind() == ErrorKind::WouldBlock => None,
            _ => None,
        }
    }
}

impl Drop for UnixLink {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.own_path);
    }
}

/// IEEE 802.3 Ethernet CRC-32 (LSB-first, polynomial 0xedb8_8320).
fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for &b in bytes {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = (crc >> 1) ^ if (crc & 1) != 0 { 0xedb8_8320 } else { 0 };
        }
    }
    !crc
}

/// Multicast hash index matching `rtl/soc/ethernet.sv` line 370 (top 6 bits of raw CRC over
/// destination MAC, bit-reversed).
fn multicast_hash_bit(dst: &[u8; 6]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for &b in dst {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = (crc >> 1) ^ if (crc & 1) != 0 { 0xedb8_8320 } else { 0 };
        }
    }
    ((crc & 0x3f) as u8).reverse_bits() as u32 >> 2
}

/// OpenCores Ethernet MAC at `0x1009_0000` (64 KiB, PLIC IRQ 7).
pub struct Ethernet {
    moder: u32,
    int_source: u32,
    int_mask: u32,
    tx_bd_num: u8,
    mii_div: u8,
    mii_phy: u8,
    mii_reg: u8,
    mii_tx: u16,
    mii_rx: u16,
    mac: u64,
    hash: u64,
    bd_status: [u32; NUM_BDS],
    bd_address: [u32; NUM_BDS],
    tx_index: usize,
    rx_index: usize,
    ram: Vec<u8>,
    link: Option<UnixLink>,
    /// Optional in-memory queues for unit tests when no Unix socket is attached.
    rx_queue: VecDeque<Vec<u8>>,
    tx_queue: VecDeque<Vec<u8>>,
}

impl Ethernet {
    /// Creates an Ethernet controller connected to `{net_name}.board` / `{net_name}.host`.
    pub fn connect(net_name: &str) -> Result<Self, String> {
        let link = UnixLink::open(net_name)?;
        Ok(Self::with_link(Some(link)))
    }

    /// Creates a disconnected Ethernet controller (queues frames in memory for tests).
    pub fn new_offline() -> Self {
        Self::with_link(None)
    }

    fn with_link(link: Option<UnixLink>) -> Self {
        Self {
            moder: 0x0a000,
            int_source: 0,
            int_mask: 0,
            tx_bd_num: 0x40,
            mii_div: 0x64,
            mii_phy: 0,
            mii_reg: 0,
            mii_tx: 0,
            mii_rx: 0,
            mac: 0,
            hash: 0,
            bd_status: [0; NUM_BDS],
            bd_address: [0; NUM_BDS],
            tx_index: 0,
            rx_index: 0,
            ram: vec![0; PACKET_MEM_SIZE],
            link,
            rx_queue: VecDeque::new(),
            tx_queue: VecDeque::new(),
        }
    }

    /// Polls the Unix datagram socket (or in-memory queue) for incoming frames and delivers any
    /// ready frames into RX descriptors. Returns `true` if any frame was processed.
    pub fn poll(&mut self) -> bool {
        let mut activity = false;
        self.drain_tx();

        let mut buf = [0u8; 2048];
        for _ in 0..16 {
            let frame = if let Some(ref link) = self.link {
                let Some(n) = link.recv(&mut buf) else {
                    break;
                };
                &buf[..n]
            } else {
                break;
            };
            self.deliver_rx(frame);
            activity = true;
        }
        while let Some(frame) = self.rx_queue.pop_front() {
            self.deliver_rx(&frame);
            activity = true;
        }
        activity
    }

    /// Pushes a raw Ethernet frame (without 4-byte FCS) into the in-memory RX queue (for tests).
    pub fn push_rx_frame(&mut self, frame: Vec<u8>) {
        self.rx_queue.push_back(frame);
    }

    /// Pops a transmitted raw Ethernet frame (without 4-byte FCS) from the in-memory TX queue.
    pub fn pop_tx_frame(&mut self) -> Option<Vec<u8>> {
        self.tx_queue.pop_front()
    }

    fn drain_tx(&mut self) {
        if (self.moder & MODER_TXEN) == 0 {
            return;
        }
        for _ in 0..NUM_BDS {
            let status = self.bd_status[self.tx_index];
            if (status & BD_READY) == 0 {
                break;
            }
            let length = (status >> 16) as usize;
            let base = (self.bd_address[self.tx_index] as usize) & (PACKET_MEM_SIZE - 1);
            let pad = (status & BD_TX_PAD) != 0 || (self.moder & MODER_PAD) != 0;
            let wire_len = if pad {
                length.max(MIN_FRAME - 4)
            } else {
                length
            };
            let mut frame = vec![0u8; wire_len];
            for (i, byte) in frame.iter_mut().take(length).enumerate() {
                *byte = self.ram[(base + i) & (PACKET_MEM_SIZE - 1)];
            }
            // Note: `soc_sim.cpp` strips the 4-byte FCS before sending to `{net}.host`, so we
            // send the payload (with padding if enabled) without appending FCS.
            let _crc_enabled = (status & BD_TX_CRC) != 0 || (self.moder & MODER_CRCEN) != 0;
            if let Some(ref link) = self.link {
                link.send(&frame);
            } else {
                self.tx_queue.push_back(frame);
            }
            self.bd_status[self.tx_index] = status & !0x0000_81ff;
            if (status & BD_IRQ) != 0 {
                self.int_source |= INT_TXB;
            }
            self.tx_index = if (status & BD_WRAP) != 0 {
                0
            } else {
                (self.tx_index + 1) & (NUM_BDS - 1)
            };
        }
    }

    fn deliver_rx(&mut self, raw: &[u8]) {
        if (self.moder & MODER_RXEN) == 0 || raw.len() < 6 {
            return;
        }
        // Pad frames shorter than 60 bytes to 60 bytes, matching `soc_sim.cpp`.
        let mut frame = Vec::with_capacity(raw.len().max(MIN_FRAME - 4) + 4);
        frame.extend_from_slice(raw);
        if frame.len() < MIN_FRAME - 4 {
            frame.resize(MIN_FRAME - 4, 0);
        }
        let fcs = crc32(&frame);
        frame.extend_from_slice(&fcs.to_le_bytes());

        let dst: [u8; 6] = frame[..6].try_into().unwrap();
        let target = u64::from_be_bytes([0, 0, dst[0], dst[1], dst[2], dst[3], dst[4], dst[5]]);
        let is_broadcast = dst == [0xff; 6];
        let is_group = (dst[0] & 1) != 0;
        let matched = if is_broadcast {
            (self.moder & MODER_NO_BROADCAST) == 0
        } else if is_group {
            ((self.hash >> multicast_hash_bit(&dst)) & 1) != 0
        } else {
            target == (self.mac & 0xffff_ffff_ffff)
        };
        let short = frame.len() < MIN_FRAME;
        let long = frame.len() > MAX_FRAME;
        let wanted = (matched || (self.moder & MODER_PROMISCUOUS) != 0)
            && (!short || ((self.moder & MODER_RECSMALL) != 0 && frame.len() >= 6));
        if !wanted {
            return;
        }

        let status = self.bd_status[self.rx_index];
        if (status & BD_READY) == 0 {
            self.int_source |= INT_BUSY;
            return;
        }

        let base = (self.bd_address[self.rx_index] as usize) & (PACKET_MEM_SIZE - 8);
        let store_len = frame.len().min(MAX_FRAME);
        for (i, &b) in frame[..store_len].iter().enumerate() {
            self.ram[(base + i) & (PACKET_MEM_SIZE - 1)] = b;
        }
        let count = frame.len().min(0xfff) as u32;
        let err_bits = (u32::from(!matched) << 7) | (u32::from(long) << 3) | (u32::from(short) << 2);
        self.bd_status[self.rx_index] = (count << 16) | (status & 0x6000) | err_bits;
        if (status & BD_IRQ) != 0 {
            if short || long {
                self.int_source |= INT_RXE;
            } else {
                self.int_source |= INT_RXB;
            }
        }
        self.rx_index = if (status & BD_WRAP) != 0 {
            (self.tx_bd_num as usize) & (NUM_BDS - 1)
        } else {
            (self.rx_index + 1) & (NUM_BDS - 1)
        };
    }

    fn read_mii(&self) -> u16 {
        // Report a standard 100BASE-TX full-duplex link-up LAN8720A PHY on address 0/1.
        match self.mii_reg {
            0 => 0x3100, // BMCR: 100M, Auto-neg enabled, Full Duplex
            1 => 0x782d, // BMSR: 100FD/HD, 10FD/HD, Auto-neg complete, Link up
            2 => 0x0007, // PHYID1 (SMSC)
            3 => 0xc0f1, // PHYID2 (LAN8720A)
            4 => 0x01e1, // ANAR
            5 => 0x45e1, // ANLPAR: 100FD link partner
            31 => 0x1058, // LAN8720A Special Control/Status: 100M FD
            _ => 0,
        }
    }

    fn read_reg(&self, offset: u64) -> u32 {
        if (0x400..0x500).contains(&offset) {
            let idx = ((offset - 0x400) / 8) as usize;
            return if (offset & 4) == 0 {
                self.bd_status[idx]
            } else {
                self.bd_address[idx]
            };
        }
        match offset {
            0x000 => self.moder,
            0x004 => self.int_source,
            0x008 => self.int_mask,
            0x018 => ((MIN_FRAME as u32) << 16) | (MAX_FRAME as u32),
            0x020 => u32::from(self.tx_bd_num),
            0x028 => u32::from(self.mii_div),
            0x030 => (u32::from(self.mii_reg) << 8) | u32::from(self.mii_phy),
            0x034 => u32::from(self.mii_tx),
            0x038 => u32::from(self.mii_rx),
            0x03c => 0, // MIISTATUS: never busy
            0x040 => self.mac as u32,
            0x044 => (self.mac >> 32) as u32,
            0x048 => self.hash as u32,
            0x04c => (self.hash >> 32) as u32,
            _ => 0,
        }
    }

    fn write_reg(&mut self, offset: u64, value: u32) {
        if (0x400..0x500).contains(&offset) {
            let idx = ((offset - 0x400) / 8) as usize;
            if (offset & 4) == 0 {
                self.bd_status[idx] = value;
                if idx < (self.tx_bd_num as usize) {
                    self.drain_tx();
                }
            } else {
                self.bd_address[idx] = value;
            }
            return;
        }
        match offset {
            0x000 => {
                self.moder = value & 0x1_ffff;
                if (self.moder & MODER_TXEN) == 0 {
                    self.tx_index = 0;
                }
                if (self.moder & MODER_RXEN) == 0 {
                    self.rx_index = (self.tx_bd_num as usize) & (NUM_BDS - 1);
                }
                self.drain_tx();
            }
            0x004 => self.int_source &= !(value & 0x7f),
            0x008 => self.int_mask = value & 0x7f,
            0x020 => {
                self.tx_bd_num = value as u8;
                if (self.moder & MODER_RXEN) == 0 {
                    self.rx_index = (self.tx_bd_num as usize) & (NUM_BDS - 1);
                }
            }
            0x028 => self.mii_div = value as u8,
            0x02c => {
                if (value & 2) != 0 {
                    self.mii_rx = self.read_mii();
                }
            }
            0x030 => {
                self.mii_phy = (value & 0x1f) as u8;
                self.mii_reg = ((value >> 8) & 0x1f) as u8;
            }
            0x034 => self.mii_tx = value as u16,
            0x040 => self.mac = (self.mac & 0xffff_0000_0000) | u64::from(value),
            0x044 => self.mac = (self.mac & 0xffff_ffff) | (u64::from(value & 0xffff) << 32),
            0x048 => self.hash = (self.hash & 0xffff_ffff_0000_0000) | u64::from(value),
            0x04c => self.hash = (self.hash & 0xffff_ffff) | (u64::from(value) << 32),
            _ => {}
        }
    }
}

impl Device for Ethernet {
    fn read(&mut self, offset: u64, len: u64) -> Result<u64, BusError> {
        if offset >= PACKET_MEM_OFFSET {
            let off = (offset - PACKET_MEM_OFFSET) as usize;
            if len == 0 || len > 8 || off + len as usize > PACKET_MEM_SIZE {
                return Err(BusError);
            }
            let mut val = 0u64;
            for i in 0..len as usize {
                val |= u64::from(self.ram[off + i]) << (8 * i);
            }
            return Ok(val);
        }
        if len != 4 || !offset.is_multiple_of(4) {
            return Err(BusError);
        }
        Ok(u64::from(self.read_reg(offset)))
    }

    fn write(&mut self, offset: u64, len: u64, value: u64) -> Result<(), BusError> {
        if offset >= PACKET_MEM_OFFSET {
            let off = (offset - PACKET_MEM_OFFSET) as usize;
            if len == 0 || len > 8 || off + len as usize > PACKET_MEM_SIZE {
                return Err(BusError);
            }
            for i in 0..len as usize {
                self.ram[off + i] = (value >> (8 * i)) as u8;
            }
            return Ok(());
        }
        if len != 4 || !offset.is_multiple_of(4) {
            return Err(BusError);
        }
        self.write_reg(offset, value as u32);
        Ok(())
    }

    fn irq_pending(&self) -> bool {
        (self.int_source & self.int_mask) != 0
    }

    fn reset(&mut self) {
        self.moder = 0x0a000;
        self.int_source = 0;
        self.int_mask = 0;
        self.tx_bd_num = 0x40;
        self.mii_div = 0x64;
        self.mii_phy = 0;
        self.mii_reg = 0;
        self.mii_tx = 0;
        self.mii_rx = 0;
        self.mac = 0;
        self.hash = 0;
        self.tx_index = 0;
        self.rx_index = 0;
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tx_and_rx_frames_and_irqs() {
        let mut eth = Ethernet::new_offline();
        // Configure MAC 02:72:76:68:61:37, 4 TX BDs, RX BD 4 at packet memory 0x9000.
        eth.write(0x44, 4, 0x0272).unwrap();
        eth.write(0x40, 4, 0x7668_6137).unwrap();
        eth.write(0x20, 4, 4).unwrap();
        eth.write(0x08, 4, u64::from(INT_TXB | INT_RXB)).unwrap();
        // TX BD 0 at 0x8000, RX BD 4 at 0x9000.
        eth.write(0x404, 4, 0x8000).unwrap();
        eth.write(0x424, 4, 0x9000).unwrap();
        eth.write(0x420, 4, u64::from(BD_READY | BD_IRQ | BD_WRAP))
            .unwrap();
        eth.write(0x00, 4, u64::from(MODER_RXEN | MODER_TXEN | MODER_CRCEN | MODER_PAD))
            .unwrap();

        // Write a 20-byte frame into TX buffer 0 and trigger TX.
        let payload = [0xffu8; 20];
        for (i, &b) in payload.iter().enumerate() {
            eth.write(PACKET_MEM_OFFSET + i as u64, 1, u64::from(b))
                .unwrap();
        }
        eth.write(0x400, 4, u64::from((20 << 16) | BD_READY | BD_IRQ | BD_WRAP))
            .unwrap();
        let sent = eth.pop_tx_frame().expect("frame should be transmitted");
        assert_eq!(sent.len(), 60, "short frame should be padded to 60 bytes");
        assert_eq!(&sent[..20], &payload);
        assert!(eth.irq_pending());
        assert_eq!(eth.read(0x04, 4).unwrap() as u32 & INT_TXB, INT_TXB);
        eth.write(0x04, 4, u64::from(INT_TXB)).unwrap();
        assert!(!eth.irq_pending());

        // Receive a frame addressed to our MAC.
        let mut incoming = vec![0x02, 0x72, 0x76, 0x68, 0x61, 0x37, 1, 2, 3, 4, 5, 6, 0x08, 0x00];
        incoming.extend_from_slice(&[0xaa; 46]);
        eth.push_rx_frame(incoming.clone());
        assert!(eth.poll());
        assert!(eth.irq_pending());
        let rx_status = eth.read(0x420, 4).unwrap() as u32;
        assert_eq!(rx_status & BD_READY, 0);
        assert_eq!((rx_status >> 16) as usize, 64); // 60 + 4-byte FCS
        let word = eth.read(0x9000, 8).unwrap().to_le_bytes();
        assert_eq!(&word[..6], &[0x02, 0x72, 0x76, 0x68, 0x61, 0x37]);
    }
}
