use super::*;

impl TcpConn {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn new_syn_received(
        generation: usize,
        Listener {
            port: local_port,
            for_program,
        }: Listener,
        remote_ip: [u8; 4],
        remote_port: u16,
        peer_mac: [u8; 6],
        iss: u32,
        irs: u32,
        peer_mss: u16,
    ) -> Self {
        Self {
            generation,
            local_port,
            for_program,
            remote_ip,
            remote_port,
            next_hop: remote_ip,
            peer_mac: Some(peer_mac),
            state: ConnState::SynReceived,
            accepted: false,
            app_closed: false,
            snd_una: iss,
            snd_nxt: iss,
            snd_wnd: 0,
            peer_mss: peer_mss.clamp(DEFAULT_PEER_MSS, MSS),
            fin_queued: false,
            tx_buf: [0; TX_BUF_SIZE],
            tx_head: 0,
            tx_len: 0,
            rcv_nxt: irs.wrapping_add(1),
            last_adv_wnd: RX_BUF_SIZE as u16,
            rx_buf: [0; RX_BUF_SIZE],
            rx_head: 0,
            rx_len: 0,
            ooo: [None; MAX_OOO],
            ooo_fin: None,
            syn_needed: false,
            syn_ack_needed: true,
            ack_needed: false,
            retransmit_needed: false,
            probe_needed: false,
            dup_acks: 0,
            rto: INITIAL_RTO,
            rto_at: None,
            retries: 0,
            state_timer: None,
            close_by: None,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn new_syn_sent(
        generation: usize,
        local_port: u16,
        for_program: bool,
        remote_ip: [u8; 4],
        remote_port: u16,
        next_hop: [u8; 4],
        peer_mac: Option<[u8; 6]>,
        iss: u32,
        now: u64,
    ) -> Self {
        Self {
            generation,
            local_port,
            for_program,
            remote_ip,
            remote_port,
            next_hop,
            peer_mac,
            state: ConnState::SynSent,
            accepted: true,
            app_closed: false,
            snd_una: iss,
            snd_nxt: iss,
            snd_wnd: 0,
            peer_mss: DEFAULT_PEER_MSS,
            fin_queued: false,
            tx_buf: [0; TX_BUF_SIZE],
            tx_head: 0,
            tx_len: 0,
            rcv_nxt: 0,
            last_adv_wnd: RX_BUF_SIZE as u16,
            rx_buf: [0; RX_BUF_SIZE],
            rx_head: 0,
            rx_len: 0,
            ooo: [None; MAX_OOO],
            ooo_fin: None,
            syn_needed: true,
            syn_ack_needed: false,
            ack_needed: false,
            retransmit_needed: false,
            probe_needed: false,
            dup_acks: 0,
            rto: INITIAL_RTO,
            rto_at: Some(now.saturating_add(INITIAL_RTO)),
            retries: 0,
            state_timer: None,
            close_by: None,
        }
    }

    pub(super) fn rcv_wnd(&self) -> u16 {
        (RX_BUF_SIZE - self.rx_len) as u16
    }

    /// Sequence number of the FIN byte when `fin_queued` is true.
    pub(super) fn fin_seq(&self) -> u32 {
        self.snd_una.wrapping_add(self.tx_len as u32)
    }

    /// Whether the connection has unacknowledged data, SYN, or FIN in flight.
    pub(super) fn has_in_flight(&self) -> bool {
        self.snd_nxt != self.snd_una
    }

    /// Whether this slot can be reclaimed and reused for a new connection.
    pub(super) fn can_free(&self) -> bool {
        self.state == ConnState::Closed && (self.app_closed || !self.accepted)
    }

    /// Whether it was closed here, and still has to get that and what was written before to the peer.
    pub(super) fn is_closing(&self) -> bool {
        matches!(
            self.state,
            ConnState::FinWait1 | ConnState::Closing | ConnState::LastAck
        )
    }

    /// When it would end by itself, if the peer has all that was sent and nothing is lost with it.
    pub(super) fn finished(&self) -> Option<u64> {
        matches!(self.state, ConnState::TimeWait | ConnState::FinWait2)
            .then(|| self.state_timer.unwrap_or(0))
    }

    pub(super) fn start_or_refresh_rto(&mut self, now: u64) {
        self.rto_at = Some(now.saturating_add(self.rto));
    }

    pub(super) fn clear_rto(&mut self) {
        self.rto = INITIAL_RTO;
        self.rto_at = None;
        self.retries = 0;
        self.retransmit_needed = false;
        self.probe_needed = false;
    }

    fn enter_time_wait(&mut self, now: u64) {
        self.state = ConnState::TimeWait;
        self.clear_rto();
        self.state_timer = Some(now.saturating_add(TIME_WAIT_DURATION));
    }

    pub(super) fn enter_closed(&mut self) {
        self.state = ConnState::Closed;
        self.fin_queued = false;
        self.tx_len = 0;
        self.syn_needed = false;
        self.syn_ack_needed = false;
        self.ack_needed = false;
        self.clear_rto();
        self.state_timer = None;
    }

    pub(super) fn copy_tx_slice(&self, offset: usize, dst: &mut [u8]) {
        let len = dst.len();
        let start = (self.tx_head + offset) % TX_BUF_SIZE;
        let first = len.min(TX_BUF_SIZE - start);
        dst[..first].copy_from_slice(&self.tx_buf[start..start + first]);
        if first < len {
            dst[first..].copy_from_slice(&self.tx_buf[..len - first]);
        }
    }

    fn write_rx_at(&mut self, offset: usize, src: &[u8]) {
        let start = (self.rx_head + self.rx_len + offset) % RX_BUF_SIZE;
        let first = src.len().min(RX_BUF_SIZE - start);
        self.rx_buf[start..start + first].copy_from_slice(&src[..first]);
        if first < src.len() {
            self.rx_buf[..src.len() - first].copy_from_slice(&src[first..]);
        }
    }

    fn record_ooo(&mut self, mut start: u32, mut end: u32) -> bool {
        // Merge with any overlapping or adjacent intervals.
        loop {
            let mut merged = false;
            for slot in &mut self.ooo {
                if let Some((a, b)) = *slot
                    && seq_le(start, b)
                    && seq_le(a, end)
                {
                    if seq_lt(a, start) {
                        start = a;
                    }
                    if seq_gt(b, end) {
                        end = b;
                    }
                    *slot = None;
                    merged = true;
                }
            }
            if !merged {
                break;
            }
        }
        if let Some(slot) = self.ooo.iter_mut().find(|slot| slot.is_none()) {
            *slot = Some((start, end));
            true
        } else {
            false
        }
    }

    fn drain_contiguous_ooo(&mut self) {
        loop {
            let mut advanced = false;
            for slot in &mut self.ooo {
                if let Some((a, b)) = *slot
                    && seq_le(a, self.rcv_nxt)
                {
                    *slot = None;
                    if seq_gt(b, self.rcv_nxt) {
                        let gain = b.wrapping_sub(self.rcv_nxt) as usize;
                        self.rx_len += gain;
                        self.rcv_nxt = b;
                        advanced = true;
                    }
                }
            }
            if !advanced {
                break;
            }
        }
    }

    pub(super) fn receive_data_and_fin(&mut self, seg: &Segment<'_>, now: u64) {
        let wnd = u32::from(self.rcv_wnd());
        let win_end = self.rcv_nxt.wrapping_add(wnd);
        let seg_start = seg.seq;
        let seg_end = seg.seq.wrapping_add(seg.payload.len() as u32);
        let has_fin = seg.flags & FLAG_FIN != 0;

        // Check if segment lies completely outside our receive window.
        let data_in_window = if seg.payload.is_empty() {
            seq_ge(seg_start, self.rcv_nxt) && seq_le(seg_start, win_end)
        } else {
            seq_lt(seg_start, win_end) && seq_gt(seg_end, self.rcv_nxt)
        };

        if !data_in_window {
            // Duplicate / old segment or zero-window probe: respond with ACK.
            if !seg.payload.is_empty() || has_fin {
                self.ack_needed = true;
            }
            return;
        }

        let mut fin_accepted = has_fin && seq_le(seg_end, win_end);
        if !seg.payload.is_empty() {
            let trim_start = if seq_lt(seg_start, self.rcv_nxt) {
                self.rcv_nxt
            } else {
                seg_start
            };
            let trim_end = if seq_gt(seg_end, win_end) {
                fin_accepted = false;
                win_end
            } else {
                seg_end
            };

            if seq_lt(trim_start, trim_end) {
                let src_off = trim_start.wrapping_sub(seg_start) as usize;
                let len = trim_end.wrapping_sub(trim_start) as usize;
                let dst_off = trim_start.wrapping_sub(self.rcv_nxt) as usize;
                let slice = &seg.payload[src_off..src_off + len];

                if dst_off == 0 {
                    self.write_rx_at(0, slice);
                    self.rx_len += len;
                    self.rcv_nxt = trim_end;
                    self.drain_contiguous_ooo();
                } else if self.record_ooo(trim_start, trim_end) {
                    self.write_rx_at(dst_off, slice);
                }
            }
            // ACK every received data segment (including duplicates and OOO for fast retransmit).
            self.ack_needed = true;
        }

        if fin_accepted && seq_ge(seg_end, self.rcv_nxt) {
            self.ooo_fin = Some(seg_end);
            self.ack_needed = true;
        }

        // Consume FIN once rcv_nxt catches up to it.
        if self.ooo_fin == Some(self.rcv_nxt) {
            self.ooo_fin = None;
            self.rcv_nxt = self.rcv_nxt.wrapping_add(1);
            self.ack_needed = true;
            match self.state {
                ConnState::Established => {
                    self.state = ConnState::CloseWait;
                }
                ConnState::FinWait1 => {
                    self.state = ConnState::Closing;
                }
                ConnState::FinWait2 => {
                    self.enter_time_wait(now);
                }
                _ => {}
            }
        }
    }

    pub(super) fn handle_ack(&mut self, seg: &Segment<'_>, now: u64) -> bool {
        // Ignore ACKs for data we have not sent yet.
        if seq_gt(seg.ack, self.snd_nxt) {
            self.ack_needed = true;
            return false;
        }

        if seq_gt(seg.ack, self.snd_una) {
            let mut acked = seg.ack.wrapping_sub(self.snd_una) as usize;
            let data_acked = acked.min(self.tx_len);
            self.tx_head = (self.tx_head + data_acked) % TX_BUF_SIZE;
            self.tx_len -= data_acked;
            acked -= data_acked;

            let mut fin_acked = false;
            if acked > 0 && self.fin_queued {
                self.fin_queued = false;
                fin_acked = true;
            }
            self.snd_una = seg.ack;
            self.snd_wnd = seg.window;
            self.dup_acks = 0;
            self.retries = 0;
            self.rto = INITIAL_RTO;
            self.retransmit_needed = false;
            self.probe_needed = false;

            if fin_acked {
                match self.state {
                    ConnState::FinWait1 => {
                        self.state = ConnState::FinWait2;
                        self.clear_rto();
                        self.state_timer = Some(now.saturating_add(FIN_WAIT_2_TIMEOUT));
                    }
                    ConnState::Closing => {
                        self.enter_time_wait(now);
                    }
                    ConnState::LastAck => {
                        self.enter_closed();
                    }
                    _ => {}
                }
            } else if self.has_in_flight() {
                self.start_or_refresh_rto(now);
            } else {
                self.clear_rto();
                // If unsent data remains and peer window is 0, arm zero-window probe timer.
                if (self.tx_len > 0 || self.fin_queued) && self.snd_wnd == 0 {
                    self.start_or_refresh_rto(now);
                }
            }
        } else if seg.ack == self.snd_una {
            let old_wnd = self.snd_wnd;
            self.snd_wnd = seg.window;
            // Pure duplicate ACK detection for fast retransmit (RFC 5681).
            if seg.payload.is_empty()
                && seg.flags & (FLAG_SYN | FLAG_FIN) == 0
                && seg.window == old_wnd
                && self.has_in_flight()
            {
                self.dup_acks = self.dup_acks.saturating_add(1);
                if self.dup_acks == 3 {
                    self.retransmit_needed = true;
                    self.start_or_refresh_rto(now);
                }
            } else if old_wnd == 0 && seg.window > 0 {
                if self.has_in_flight() {
                    // A zero-window probe byte was dropped by the peer while its window was closed;
                    // resend it right away now that the window opened.
                    self.retransmit_needed = true;
                    self.rto = INITIAL_RTO;
                    self.retries = 0;
                    self.start_or_refresh_rto(now);
                } else {
                    self.clear_rto();
                }
            }
        }
        true
    }

    pub(super) fn advance_time(&mut self, now: u64) {
        if self.is_closing() {
            let by = self
                .close_by
                .get_or_insert(now.saturating_add(CLOSE_TIMEOUT));
            if now >= *by {
                self.enter_closed();
                return;
            }
        }

        if let Some(deadline) = self.state_timer
            && now >= deadline
        {
            match self.state {
                ConnState::TimeWait | ConnState::FinWait2 => {
                    self.enter_closed();
                    return;
                }
                _ => self.state_timer = None,
            }
        }

        if let Some(deadline) = self.rto_at
            && now >= deadline
        {
            if self.retries >= MAX_RETRIES {
                self.enter_closed();
                return;
            }
            self.retries += 1;
            self.rto = (self.rto.saturating_mul(2)).min(MAX_RTO);
            self.rto_at = Some(now.saturating_add(self.rto));
            match self.state {
                ConnState::SynSent => {
                    self.syn_needed = true;
                }
                ConnState::SynReceived => {
                    self.syn_ack_needed = true;
                }
                ConnState::Established
                | ConnState::CloseWait
                | ConnState::FinWait1
                | ConnState::Closing
                | ConnState::LastAck => {
                    if self.has_in_flight() {
                        self.retransmit_needed = true;
                    } else if (self.tx_len > 0 || self.fin_queued) && self.snd_wnd == 0 {
                        self.probe_needed = true;
                    }
                }
                _ => {
                    self.rto_at = None;
                }
            }
        }
    }

    pub(super) fn next_timer(&self, now: u64) -> Option<u64> {
        let close_by = self.close_by.filter(|_| self.is_closing());
        [self.rto_at, self.state_timer, close_by]
            .into_iter()
            .flatten()
            .filter(|&t| t > now)
            .min()
    }
}
