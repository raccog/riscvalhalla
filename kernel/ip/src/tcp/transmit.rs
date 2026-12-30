use super::*;

/// Flushes all pending segments for a single connection. Returns `false` if `link.send` ran out of
/// room.
#[allow(clippy::too_many_arguments)]
pub(super) fn flush_conn(
    conn: &mut TcpConn,
    link: &mut impl Link,
    tx_buf: &mut [u8],
    scratch: &mut [u8; MSS as usize],
    arp: &mut Arp,
    own_mac: [u8; 6],
    our_ip: [u8; 4],
    ip_id: &mut u16,
    now: u64,
) -> bool {
    enum SendError {
        Encode,
        Full,
    }
    // 0. Active open: resolve next-hop MAC via ARP, then transmit SYN (initial or retransmit).
    if conn.state == ConnState::SynSent {
        if conn.peer_mac.is_none() {
            if let Some(mac) = arp.resolve(conn.next_hop, Some(our_ip), now) {
                conn.peer_mac = Some(mac);
                conn.syn_needed = true;
                conn.rto = INITIAL_RTO;
                conn.rto_at = Some(now.saturating_add(INITIAL_RTO));
            } else {
                return true;
            }
        }
        if conn.syn_needed {
            let peer_mac = conn.peer_mac.unwrap();
            let wnd = conn.rcv_wnd();
            let Some(len) = write_segment(
                tx_buf,
                peer_mac,
                own_mac,
                our_ip,
                conn.remote_ip,
                *ip_id,
                conn.local_port,
                conn.remote_port,
                conn.snd_una,
                0,
                FLAG_SYN,
                wnd,
                Some(MSS),
                &[],
            ) else {
                return true;
            };
            if !link.send(&tx_buf[..len]) {
                return false;
            }
            *ip_id = ip_id.wrapping_add(1);
            conn.last_adv_wnd = wnd;
            conn.syn_needed = false;
            let first_syn = conn.snd_nxt == conn.snd_una;
            conn.snd_nxt = conn.snd_una.wrapping_add(1);
            if first_syn || conn.rto_at.is_none() {
                conn.start_or_refresh_rto(now);
            }
        }
        return true;
    }

    let Some(peer_mac) = conn.peer_mac else {
        return true;
    };
    let mut send = |conn: &mut TcpConn, seq, flags, mss, data: &[u8]| {
        let wnd = conn.rcv_wnd();
        let len = write_segment(
            tx_buf,
            peer_mac,
            own_mac,
            our_ip,
            conn.remote_ip,
            *ip_id,
            conn.local_port,
            conn.remote_port,
            seq,
            conn.rcv_nxt,
            flags,
            wnd,
            mss,
            data,
        )
        .ok_or(SendError::Encode)?;
        if !link.send(&tx_buf[..len]) {
            return Err(SendError::Full);
        }
        *ip_id = ip_id.wrapping_add(1);
        conn.last_adv_wnd = wnd;
        Ok(())
    };
    // 1. SYN-ACK (initial or retransmit).
    if conn.state == ConnState::SynReceived && conn.syn_ack_needed {
        match send(conn, conn.snd_una, FLAG_SYN | FLAG_ACK, Some(MSS), &[]) {
            Ok(()) => {}
            Err(SendError::Full) => return false,
            Err(SendError::Encode) => return true,
        }
        conn.syn_ack_needed = false;

        conn.snd_nxt = conn.snd_una.wrapping_add(1);
        if conn.rto_at.is_none() {
            conn.start_or_refresh_rto(now);
        }
        return true;
    }

    // 2. Retransmit the oldest unacknowledged segment (RTO or 3 dup-ACK fast retransmit).
    if conn.retransmit_needed && conn.has_in_flight() {
        let in_flight_seq = conn.snd_nxt.wrapping_sub(conn.snd_una) as usize;
        let data_len = conn
            .tx_len
            .min(in_flight_seq)
            .min(usize::from(conn.peer_mss));
        let send_fin =
            conn.fin_queued && data_len == conn.tx_len && seq_gt(conn.snd_nxt, conn.fin_seq());
        let mut flags = FLAG_ACK;
        if data_len > 0 && data_len == conn.tx_len {
            flags |= FLAG_PSH;
        }
        if send_fin {
            flags |= FLAG_FIN;
        }
        conn.copy_tx_slice(0, &mut scratch[..data_len]);
        match send(conn, conn.snd_una, flags, None, &scratch[..data_len]) {
            Ok(()) => {}
            Err(SendError::Full) => return false,
            Err(SendError::Encode) => return true,
        }
        conn.retransmit_needed = false;
        conn.ack_needed = false;
    }

    // 3. Zero-window probe (1 byte of unsent data when peer window is 0).
    if conn.probe_needed && !conn.has_in_flight() && conn.snd_wnd == 0 && conn.tx_len > 0 {
        conn.copy_tx_slice(0, &mut scratch[..1]);
        match send(conn, conn.snd_una, FLAG_ACK, None, &scratch[..1]) {
            Ok(()) => {}
            Err(SendError::Full) => return false,
            Err(SendError::Encode) => return true,
        }
        conn.probe_needed = false;
        conn.ack_needed = false;

        // Advance snd_nxt by 1 so an ACK for the probed byte is accepted properly.
        conn.snd_nxt = conn.snd_una.wrapping_add(1);
    }

    // 4. Send new data (and FIN once all buffered data is sent) within the peer's window.
    if matches!(
        conn.state,
        ConnState::Established
            | ConnState::CloseWait
            | ConnState::FinWait1
            | ConnState::Closing
            | ConnState::LastAck
    ) {
        loop {
            let in_flight = conn.snd_nxt.wrapping_sub(conn.snd_una) as usize;
            let data_in_flight = in_flight.min(conn.tx_len);
            let unsent = conn.tx_len - data_in_flight;
            let fin_unsent = conn.fin_queued && conn.snd_nxt == conn.fin_seq();
            let eff_wnd = usize::from(conn.snd_wnd).saturating_sub(data_in_flight);

            let data_len = unsent.min(eff_wnd).min(usize::from(conn.peer_mss));
            let send_fin = conn.fin_queued
                && (data_in_flight + data_len == conn.tx_len)
                && (fin_unsent || (data_len > 0 && seq_le(conn.snd_nxt, conn.fin_seq())));

            if data_len == 0 && !send_fin {
                // Arm zero-window probe timer if data is waiting on a closed peer window.
                if unsent > 0 && conn.snd_wnd == 0 && !conn.has_in_flight() && conn.rto_at.is_none()
                {
                    conn.start_or_refresh_rto(now);
                }
                break;
            }

            let mut flags = FLAG_ACK;
            if data_len > 0 && data_in_flight + data_len == conn.tx_len {
                flags |= FLAG_PSH;
            }
            if send_fin {
                flags |= FLAG_FIN;
            }
            conn.copy_tx_slice(data_in_flight, &mut scratch[..data_len]);
            match send(conn, conn.snd_nxt, flags, None, &scratch[..data_len]) {
                Ok(()) => {}
                Err(SendError::Full) => return false,
                Err(SendError::Encode) => break,
            }
            conn.snd_nxt = conn
                .snd_nxt
                .wrapping_add(data_len as u32 + u32::from(send_fin));
            conn.ack_needed = false;

            if conn.rto_at.is_none() {
                conn.start_or_refresh_rto(now);
            }
        }
    }

    // 5. Pure ACK if nothing above already carried one.
    if conn.ack_needed {
        match send(conn, conn.snd_nxt, FLAG_ACK, None, &[]) {
            Ok(()) => {}
            Err(SendError::Full) => return false,
            Err(SendError::Encode) => return true,
        }
        conn.ack_needed = false;
    }

    true
}
