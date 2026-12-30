use super::*;

impl Tcp {
    fn is_listening(&self, port: u16) -> bool {
        port != 0 && self.listeners.contains(&port)
    }

    fn alloc_slot(&mut self) -> Option<usize> {
        if let Some(idx) = self.connections.iter().position(|slot| slot.is_none()) {
            return Some(idx);
        }
        // Reclaim the oldest TIME_WAIT connection if all slots are occupied.
        self.connections
            .iter()
            .enumerate()
            .filter_map(|(idx, slot)| {
                let conn = slot.as_ref()?;
                (conn.state == ConnState::TimeWait).then_some((idx, conn.state_timer.unwrap_or(0)))
            })
            .min_by_key(|&(_, deadline)| deadline)
            .map(|(idx, _)| idx)
    }

    fn open_passive(
        &mut self,
        idx: usize,
        src_mac: [u8; 6],
        src_ip: [u8; 4],
        dst_ip: [u8; 4],
        seg: &Segment<'_>,
        now: u64,
    ) {
        let generation = self.next_generation;
        self.next_generation = self.next_generation.wrapping_add(1).max(1);
        let iss = self.initial_sequence((dst_ip, seg.dst_port), (src_ip, seg.src_port), now);
        let peer_mss = seg.mss.unwrap_or(DEFAULT_PEER_MSS);
        let mut conn = TcpConn::new_syn_received(
            generation,
            seg.dst_port,
            src_ip,
            seg.src_port,
            src_mac,
            iss,
            seg.seq,
            peer_mss,
        );
        conn.snd_wnd = seg.window;
        self.connections[idx] = Some(conn);
    }

    fn handle_existing(
        &mut self,
        idx: usize,
        src_mac: [u8; 6],
        src_ip: [u8; 4],
        seg: &Segment<'_>,
        now: u64,
    ) -> Option<PendingRst> {
        let conn = self.connections[idx].as_mut().unwrap();
        conn.peer_mac = src_mac;

        // 1. Handle RST (validate sequence number falls in receive window).
        if seg.flags & FLAG_RST != 0 {
            let win_end = conn.rcv_nxt.wrapping_add(u32::from(conn.rcv_wnd()));
            if seq_ge(seg.seq, conn.rcv_nxt) && seq_le(seg.seq, win_end) {
                conn.enter_closed();
            }
            return None;
        }

        // 2. State-specific handling.
        match conn.state {
            ConnState::SynReceived => {
                // Duplicate SYN from peer -> resend SYN-ACK.
                if seg.flags & FLAG_SYN != 0 && seg.flags & FLAG_ACK == 0 {
                    if seg.seq.wrapping_add(1) == conn.rcv_nxt {
                        conn.syn_ack_needed = true;
                    }
                    return None;
                }
                if seg.flags & FLAG_ACK == 0 {
                    return None;
                }
                let expected_ack = conn.snd_una.wrapping_add(1);
                if seg.ack != expected_ack {
                    return Some(PendingRst {
                        dst_mac: src_mac,
                        dst_ip: src_ip,
                        src_port: seg.dst_port,
                        dst_port: seg.src_port,
                        seq: seg.ack,
                        ack: 0,
                        flags: FLAG_RST,
                    });
                }
                // Handshake complete!
                conn.snd_una = expected_ack;
                conn.snd_nxt = expected_ack;
                conn.snd_wnd = seg.window;
                conn.syn_ack_needed = false;
                conn.clear_rto();
                conn.state = ConnState::Established;
                // Process any payload or FIN carried on the completing ACK.
                if !seg.payload.is_empty() || seg.flags & FLAG_FIN != 0 {
                    conn.receive_data_and_fin(seg, now);
                }
                None
            }
            ConnState::TimeWait => {
                // Re-ACK any duplicate FIN or in-window segment and refresh TIME_WAIT.
                if seg.flags & FLAG_FIN != 0 || !seg.payload.is_empty() {
                    conn.ack_needed = true;
                    conn.state_timer = Some(now.saturating_add(TIME_WAIT_DURATION));
                }
                None
            }
            ConnState::Established
            | ConnState::CloseWait
            | ConnState::FinWait1
            | ConnState::FinWait2
            | ConnState::Closing
            | ConnState::LastAck => {
                // Unexpected SYN inside an open connection -> challenge ACK (RFC 5961).
                if seg.flags & FLAG_SYN != 0 {
                    conn.ack_needed = true;
                    return None;
                }
                if seg.flags & FLAG_ACK == 0 {
                    return None;
                }
                if !conn.handle_ack(seg, now) {
                    return None;
                }
                if matches!(
                    conn.state,
                    ConnState::Established | ConnState::FinWait1 | ConnState::FinWait2
                ) {
                    conn.receive_data_and_fin(seg, now);
                }
                None
            }
            ConnState::Closed => None,
        }
    }

    /// Handles an incoming validated IPv4 TCP segment addressed to our local IP.
    pub fn receive(
        &mut self,
        src_mac: [u8; 6],
        src_ip: [u8; 4],
        dst_ip: [u8; 4],
        payload: &[u8],
        now: u64,
    ) {
        let Some(seg) = Segment::parse(src_ip, dst_ip, payload) else {
            return;
        };

        // 1. Match an existing connection by 4-tuple (dst_port, src_ip, src_port).
        let existing = self.connections.iter().position(|slot| {
            slot.as_ref().is_some_and(|c| {
                c.state != ConnState::Closed
                    && c.local_port == seg.dst_port
                    && c.remote_ip == src_ip
                    && c.remote_port == seg.src_port
            })
        });

        if let Some(idx) = existing {
            // Allow a fresh SYN to supersede a TIME_WAIT connection (RFC 9293).
            if self.connections[idx].as_ref().unwrap().state == ConnState::TimeWait
                && seg.flags & (FLAG_SYN | FLAG_ACK | FLAG_RST) == FLAG_SYN
                && seq_gt(seg.seq, self.connections[idx].as_ref().unwrap().rcv_nxt)
                && self.is_listening(seg.dst_port)
            {
                self.connections[idx] = None;
                self.open_passive(idx, src_mac, src_ip, dst_ip, &seg, now);
                return;
            }

            let rst = self.handle_existing(idx, src_mac, src_ip, &seg, now);
            if let Some(rst) = rst {
                self.enqueue_rst(rst);
            }
            if self.connections[idx]
                .as_ref()
                .is_some_and(TcpConn::can_free)
            {
                self.connections[idx] = None;
            }
            return;
        }

        // 2. No matching connection: check for passive open (SYN without ACK/RST) on a listener.
        if seg.flags & FLAG_RST != 0 {
            return;
        }
        if seg.flags & FLAG_ACK != 0 {
            self.enqueue_rst(PendingRst {
                dst_mac: src_mac,
                dst_ip: src_ip,
                src_port: seg.dst_port,
                dst_port: seg.src_port,
                seq: seg.ack,
                ack: 0,
                flags: FLAG_RST,
            });
            return;
        }
        if seg.flags & FLAG_SYN != 0 && self.is_listening(seg.dst_port) {
            if let Some(idx) = self.alloc_slot() {
                self.open_passive(idx, src_mac, src_ip, dst_ip, &seg, now);
            }
            return;
        }

        // Closed port (or non-SYN without ACK): respond with RST|ACK.
        self.enqueue_rst(PendingRst {
            dst_mac: src_mac,
            dst_ip: src_ip,
            src_port: seg.dst_port,
            dst_port: seg.src_port,
            seq: 0,
            ack: seg.seq.wrapping_add(seg.seg_len()),
            flags: FLAG_RST | FLAG_ACK,
        });
    }
}
