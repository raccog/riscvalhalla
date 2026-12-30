use super::*;

impl Tcp {
    pub fn is_listening(&self, port: u16) -> bool {
        self.listener(port).is_some()
    }

    fn listener(&self, port: u16) -> Option<Listener> {
        let mut all = self.listeners.iter().flatten();
        all.find(|listener| listener.port == port).copied()
    }

    /// A place for a connection to this port. If its limit is reached, or all are taken, that is one of
    /// those that count and have finished.
    fn alloc_slot(&self, to: Listener) -> Option<usize> {
        let count = |is_one: &dyn Fn(&TcpConn) -> bool| {
            self.connections
                .iter()
                .flatten()
                .filter(|conn| is_one(conn))
                .count()
        };
        if to.for_program {
            let same_port = |conn: &TcpConn| conn.local_port == to.port;
            let same_kind = |conn: &TcpConn| conn.for_program;
            if count(&same_port) >= MOST_FOR_PORT {
                return self.oldest_finished(same_port);
            }
            if count(&same_kind) >= MOST_FOR_PROGRAMS {
                return self.oldest_finished(same_kind);
            }
        }
        let free = self.connections.iter().position(Option::is_none);
        free.or_else(|| self.oldest_finished(|_| true))
    }

    /// A place for an outbound connection. Respects `MOST_FOR_PROGRAMS` when `for_program` is set.
    pub(super) fn alloc_outbound_slot(&self, for_program: bool) -> Option<usize> {
        if for_program {
            let same_kind = |conn: &TcpConn| conn.for_program;
            let count = self
                .connections
                .iter()
                .flatten()
                .filter(|conn| same_kind(conn))
                .count();
            if count >= MOST_FOR_PROGRAMS {
                return self.oldest_finished(same_kind);
            }
        }
        let free = self.connections.iter().position(Option::is_none);
        free.or_else(|| self.oldest_finished(|_| true))
    }

    pub(super) fn alloc_ephemeral_port(&mut self) -> Option<u16> {
        for _ in 0..EPHEMERAL_COUNT {
            let port = self.next_ephemeral;
            let next_offset = (port - EPHEMERAL_START + 1) % EPHEMERAL_COUNT;
            self.next_ephemeral = EPHEMERAL_START + next_offset;
            let in_use = self.is_listening(port)
                || self
                    .connections
                    .iter()
                    .flatten()
                    .any(|conn| conn.state != ConnState::Closed && conn.local_port == port);
            if !in_use {
                return Some(port);
            }
        }
        None
    }

    /// Before the place is given to another. Else a peer that has just closed would send that again, and
    /// get a reset.
    pub(super) fn acknowledge_last(&mut self, idx: usize) {
        let conn = self.connections[idx].as_ref();
        let ack = conn
            .filter(|conn| conn.ack_needed)
            .and_then(|conn| {
                Some(PendingRst {
                    dst_mac: conn.peer_mac?,
                    dst_ip: conn.remote_ip,
                    src_port: conn.local_port,
                    dst_port: conn.remote_port,
                    seq: conn.snd_nxt,
                    ack: conn.rcv_nxt,
                    flags: FLAG_ACK,
                })
            });
        if let Some(ack) = ack {
            self.enqueue_rst(ack);
        }
    }

    fn oldest_finished(&self, is_one: impl Fn(&TcpConn) -> bool) -> Option<usize> {
        let connections = self.connections.iter().enumerate();
        connections
            .filter_map(|(idx, slot)| {
                let conn = slot.as_ref().filter(|conn| is_one(conn))?;
                // First those where the peer has closed too.
                Some((conn.state != ConnState::TimeWait, conn.finished()?, idx))
            })
            .min()
            .map(|(_, _, idx)| idx)
    }

    /// Not a part of its callers, as the connection is on the stack before it is in its place.
    #[allow(clippy::too_many_arguments)]
    #[inline(never)]
    fn open_passive(
        &mut self,
        idx: usize,
        listener: Listener,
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
            listener,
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

    /// Not a part of its callers, as the connection is on the stack before it is in its place.
    #[allow(clippy::too_many_arguments)]
    #[inline(never)]
    pub(super) fn open_active(
        &mut self,
        idx: usize,
        generation: usize,
        local_port: u16,
        for_program: bool,
        remote_ip: [u8; 4],
        remote_port: u16,
        next_hop: [u8; 4],
        peer_mac: Option<[u8; 6]>,
        iss: u32,
        now: u64,
    ) {
        let conn = TcpConn::new_syn_sent(
            generation,
            local_port,
            for_program,
            remote_ip,
            remote_port,
            next_hop,
            peer_mac,
            iss,
            now,
        );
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
        conn.peer_mac = Some(src_mac);

        // Active open (SYN-SENT) has its own RFC 9293 §3.10.7.3 ACK/RST/SYN checks because
        // `rcv_nxt` is not synchronized yet.
        if conn.state == ConnState::SynSent {
            let expected_ack = conn.snd_una.wrapping_add(1);
            if seg.flags & FLAG_ACK != 0
                && (conn.snd_nxt == conn.snd_una || seg.ack != expected_ack)
            {
                if seg.flags & FLAG_RST != 0 {
                    return None;
                }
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
            if seg.flags & FLAG_RST != 0 {
                if seg.flags & FLAG_ACK != 0 {
                    conn.enter_closed();
                }
                return None;
            }
            if seg.flags & FLAG_SYN != 0 {
                conn.rcv_nxt = seg.seq.wrapping_add(1);
                conn.peer_mss = seg
                    .mss
                    .unwrap_or(DEFAULT_PEER_MSS)
                    .clamp(DEFAULT_PEER_MSS, MSS);
                conn.snd_wnd = seg.window;
                conn.syn_needed = false;
                if seg.flags & FLAG_ACK != 0 {
                    conn.snd_una = expected_ack;
                    conn.snd_nxt = expected_ack;
                    conn.clear_rto();
                    conn.state = ConnState::Established;
                    conn.ack_needed = true;
                    if !seg.payload.is_empty() || seg.flags & FLAG_FIN != 0 {
                        conn.receive_data_and_fin(seg, now);
                    }
                } else {
                    // Simultaneous open (RFC 9293).
                    conn.state = ConnState::SynReceived;
                    conn.syn_ack_needed = true;
                    conn.clear_rto();
                }
            }
            return None;
        }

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
            ConnState::SynSent => unreachable!(),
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

    /// Ends a connection at once, so that the peer sees that something is missing.
    pub fn abort(&mut self, connection: Connection) {
        let Some(conn) = self.conn(connection) else {
            return;
        };
        let rst = (conn.state != ConnState::Closed && conn.state != ConnState::SynSent)
            .then_some(())
            .and_then(|()| {
                Some(PendingRst {
                    dst_mac: conn.peer_mac?,
                    dst_ip: conn.remote_ip,
                    src_port: conn.local_port,
                    dst_port: conn.remote_port,
                    seq: conn.snd_nxt,
                    ack: conn.rcv_nxt,
                    flags: FLAG_RST | FLAG_ACK,
                })
            });
        // If there is no room for it, the next segment from the peer gets one.
        if let Some(rst) = rst {
            self.enqueue_rst(rst);
        }
        if let Some((idx, _)) = decode_handle(connection) {
            self.connections[idx] = None;
        }
    }

    /// The address and port of the peer.
    pub fn peer(&self, of: Connection) -> Option<([u8; 4], u16)> {
        self.conn(of).map(|conn| (conn.remote_ip, conn.remote_port))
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
                && let Some(listener) = self.listener(seg.dst_port)
            {
                self.connections[idx] = None;
                self.open_passive(idx, listener, src_mac, src_ip, dst_ip, &seg, now);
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
        if seg.flags & FLAG_SYN != 0
            && let Some(listener) = self.listener(seg.dst_port)
        {
            // Without a place for it, the peer tries again by itself.
            if let Some(idx) = self.alloc_slot(listener) {
                self.acknowledge_last(idx);
                self.open_passive(idx, listener, src_mac, src_ip, dst_ip, &seg, now);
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
