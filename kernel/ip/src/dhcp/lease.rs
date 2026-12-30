use super::*;

pub(super) fn build_lease(
    reply: &Reply,
    fallback_server_id: [u8; 4],
    src_ip: [u8; 4],
    fallback_mac: [u8; 6],
    src_mac: [u8; 6],
    now: u64,
) -> Option<Lease> {
    if !ipv4::is_unicast(reply.yiaddr) {
        return None;
    }
    let server_id = reply
        .server_id
        .filter(|&ip| ipv4::is_unicast(ip))
        .or_else(|| ipv4::is_unicast(src_ip).then_some(src_ip))
        .unwrap_or(fallback_server_id);
    let server_mac = if crate::ethernet::is_unicast(src_mac) {
        src_mac
    } else {
        fallback_mac
    };
    let lease_secs = match reply.lease_secs {
        Some(0) | None => DEFAULT_LEASE_SECS,
        Some(secs) => secs,
    };
    let t1_secs = reply
        .t1_secs
        .filter(|&s| s > 0 && s <= lease_secs)
        .unwrap_or((lease_secs / 2).max(1));
    let t2_secs = reply
        .t2_secs
        .filter(|&s| s >= t1_secs && s <= lease_secs)
        .unwrap_or((u64::from(lease_secs) * 7 / 8).max(u64::from(t1_secs)) as u32);

    let to_us = |secs: u32| u64::from(secs).saturating_mul(1_000_000);
    Some(Lease {
        ip: reply.yiaddr,
        subnet_mask: reply.subnet_mask,
        router: reply.router,
        dns: reply.dns,
        server_id,
        server_mac,
        renew_at: now.saturating_add(to_us(t1_secs)),
        rebind_at: now.saturating_add(to_us(t2_secs)),
        expires_at: now.saturating_add(to_us(lease_secs)),
    })
}

pub(super) fn elapsed_secs(started_at: u64, now: u64) -> u16 {
    (now.saturating_sub(started_at) / 1_000_000).min(u64::from(u16::MAX)) as u16
}

pub(super) fn earliest_future(now: u64, a: u64, b: u64) -> Option<u64> {
    match (a > now, b > now) {
        (true, true) => Some(a.min(b)),
        (true, false) => Some(a),
        (false, true) => Some(b),
        (false, false) => None,
    }
}
