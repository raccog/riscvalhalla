//! Non-blocking DNS client (RFC 1035) over UDP/IPv4 with caching, CNAME following, and
//! exponential backoff retries. No heap allocation, initialized in place.

mod wire;

pub use wire::*;

use crate::arp::Arp;
use crate::{Link, ethernet, ipv4, parse_ipv4, udp};

/// Maximum concurrent DNS queries.
pub const MAX_QUERIES: usize = 4;

/// Number of cached domain-to-IPv4 resolutions.
pub const CACHE_SIZE: usize = 8;

/// Initial retry interval in microseconds (1 second).
pub const INITIAL_RETRY: u64 = 1_000_000;

/// Maximum retry interval in microseconds (4 seconds).
pub const MAX_RETRY: u64 = 4_000_000;

/// Maximum transmission attempts before timing out a query.
pub const MAX_ATTEMPTS: u8 = 3;

/// Overall timeout if ARP never resolves the DNS server or gateway (7.5 seconds).
pub const QUERY_TIMEOUT: u64 = 7_500_000;

/// Maximum TTL retained in the local cache (1 hour).
pub const MAX_CACHE_TTL_SECS: u32 = 3600;

/// Ephemeral UDP source port range for DNS queries (RFC 5452).
const EPHEMERAL_START: u16 = 49152;
const EPHEMERAL_COUNT: u16 = 16384;

/// Names an active or completed DNS query.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct DnsQuery(pub usize);

/// Why a DNS query could not start or did not resolve to an IPv4 address.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DnsError {
    /// Server reported NXDOMAIN (name does not exist).
    NotFound,
    /// Server reported NOERROR but returned no IPv4 `A` record.
    NoRecords,
    /// Server returned SERVFAIL, REFUSED, FORMERR, or another error rcode.
    ServerFailure,
    /// Retries exhausted or DNS server / gateway unreachable.
    Timeout,
    /// Response was truncated without providing an `A` record.
    Truncated,
    /// Domain name failed RFC 1035 syntax validation.
    InvalidName,
    /// No local IP address or routable DNS server is configured.
    NoServer,
    /// All query slots are currently in use.
    TooMany,
}

/// Current state of a DNS query.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DnsResult {
    Pending,
    Resolved([u8; 4]),
    Failed(DnsError),
}

#[derive(Clone, Copy)]
struct QuerySlot {
    /// 0 when unused.
    generation: usize,
    tx_id: u16,
    local_port: u16,
    server_ip: [u8; 4],
    next_hop: [u8; 4],
    name: [u8; MAX_NAME_LEN],
    name_len: u8,
    status: DnsResult,
    next_send: u64,
    retry_delay: u64,
    deadline: u64,
    attempts: u8,
}

#[derive(Clone, Copy)]
struct CacheEntry {
    valid: bool,
    name: [u8; MAX_NAME_LEN],
    name_len: u8,
    ip: [u8; 4],
    expires_at: u64,
}

/// DNS resolver state: pending queries and TTL-bounded answer cache.
pub struct Dns {
    rng: u64,
    next_generation: usize,
    queries: [QuerySlot; MAX_QUERIES],
    cache: [CacheEntry; CACHE_SIZE],
}

impl Dns {
    /// Initializes `place` in place without staging large arrays on the caller's stack.
    ///
    /// # Safety
    ///
    /// `place` must be valid for writes.
    pub(crate) unsafe fn write_to(place: *mut Self, seed: u64) {
        let empty_query = QuerySlot {
            generation: 0,
            tx_id: 0,
            local_port: 0,
            server_ip: [0; 4],
            next_hop: [0; 4],
            name: [0; MAX_NAME_LEN],
            name_len: 0,
            status: DnsResult::Pending,
            next_send: 0,
            retry_delay: 0,
            deadline: 0,
            attempts: 0,
        };
        let empty_cache = CacheEntry {
            valid: false,
            name: [0; MAX_NAME_LEN],
            name_len: 0,
            ip: [0; 4],
            expires_at: 0,
        };
        // SAFETY: `place` is valid for writes and every field is initialized below.
        unsafe {
            (&raw mut (*place).rng).write(seed ^ 0x243f_6a88_85a3_08d3);
            (&raw mut (*place).next_generation).write(1);
            let queries = (&raw mut (*place).queries).cast::<QuerySlot>();
            for i in 0..MAX_QUERIES {
                queries.add(i).write(empty_query);
            }
            let cache = (&raw mut (*place).cache).cast::<CacheEntry>();
            for i in 0..CACHE_SIZE {
                cache.add(i).write(empty_cache);
            }
        }
    }

    /// Clears cached answers and fails pending queries when the local IPv4 address changes.
    pub fn on_address_change(&mut self) {
        for entry in &mut self.cache {
            entry.valid = false;
        }
        for slot in &mut self.queries {
            if slot.generation != 0 && slot.status == DnsResult::Pending {
                slot.status = DnsResult::Failed(DnsError::NoServer);
            }
        }
    }

    /// Whether an in-flight DNS query is using `port` as its local UDP source port.
    pub fn is_port_in_use(&self, port: u16) -> bool {
        self.queries.iter().any(|slot| {
            slot.generation != 0 && slot.status == DnsResult::Pending && slot.local_port == port
        })
    }

    /// Looks up `name` synchronously from IPv4 literals and the fresh local DNS cache.
    pub fn lookup(&self, name: &str, now: u64) -> Option<[u8; 4]> {
        if let Some(ip) = parse_ipv4(name) {
            return Some(ip);
        }
        let mut normalized = [0u8; MAX_NAME_LEN];
        let len = normalize_name(name, &mut normalized)?;
        self.cache_lookup(&normalized[..len], now)
    }

    /// Starts resolving `name` to an IPv4 address. IPv4 literals and cache hits resolve immediately.
    #[allow(clippy::too_many_arguments)]
    pub fn resolve(
        &mut self,
        name: &str,
        server: Option<([u8; 4], [u8; 4])>,
        now: u64,
        is_port_blocked: impl Fn(u16) -> bool,
    ) -> Result<DnsQuery, DnsError> {
        // Handle IPv4 literals immediately even without a configured DNS server.
        if let Some(ip) = parse_ipv4(name) {
            let idx = self.alloc_slot().ok_or(DnsError::TooMany)?;
            let generation = self.next_gen();
            let slot = &mut self.queries[idx];
            slot.generation = generation;
            slot.status = DnsResult::Resolved(ip);
            slot.name_len = 0;
            return Ok(encode_handle(idx, generation));
        }

        let mut normalized = [0u8; MAX_NAME_LEN];
        let len = normalize_name(name, &mut normalized).ok_or(DnsError::InvalidName)?;

        if let Some(ip) = self.cache_lookup(&normalized[..len], now) {
            let idx = self.alloc_slot().ok_or(DnsError::TooMany)?;
            let generation = self.next_gen();
            let slot = &mut self.queries[idx];
            slot.generation = generation;
            slot.status = DnsResult::Resolved(ip);
            slot.name[..len].copy_from_slice(&normalized[..len]);
            slot.name_len = len as u8;
            return Ok(encode_handle(idx, generation));
        }

        let (server_ip, next_hop) = server.ok_or(DnsError::NoServer)?;
        let idx = self.alloc_slot().ok_or(DnsError::TooMany)?;
        let local_port = self
            .alloc_ephemeral_port(is_port_blocked)
            .ok_or(DnsError::TooMany)?;
        let tx_id = self.next_id();
        let generation = self.next_gen();

        let slot = &mut self.queries[idx];
        slot.generation = generation;
        slot.tx_id = tx_id;
        slot.local_port = local_port;
        slot.server_ip = server_ip;
        slot.next_hop = next_hop;
        slot.name[..len].copy_from_slice(&normalized[..len]);
        slot.name_len = len as u8;
        slot.status = DnsResult::Pending;
        slot.next_send = now;
        slot.retry_delay = INITIAL_RETRY;
        slot.deadline = now.saturating_add(QUERY_TIMEOUT);
        slot.attempts = 0;

        Ok(encode_handle(idx, generation))
    }

    /// Inspects the current state of `query` without consuming it.
    pub fn status(&self, query: DnsQuery) -> Option<DnsResult> {
        self.slot(query).map(|slot| slot.status)
    }

    /// Consumes a completed query and frees its slot. Returns `None` if still pending or invalid.
    pub fn take(&mut self, query: DnsQuery) -> Option<Result<[u8; 4], DnsError>> {
        let slot = self.slot_mut(query)?;
        let outcome = match slot.status {
            DnsResult::Pending => return None,
            DnsResult::Resolved(ip) => Ok(ip),
            DnsResult::Failed(err) => Err(err),
        };
        slot.generation = 0;
        Some(outcome)
    }

    /// Cancels a query (pending or completed) and frees its slot.
    pub fn cancel(&mut self, query: DnsQuery) {
        if let Some(slot) = self.slot_mut(query) {
            slot.generation = 0;
        }
    }

    /// Processes an incoming UDP datagram addressed to our IP. Returns `true` if it matched an
    /// active DNS query.
    pub fn receive(
        &mut self,
        src_ip: [u8; 4],
        src_port: u16,
        dst_port: u16,
        payload: &[u8],
        now: u64,
    ) -> bool {
        if src_port != SERVER_PORT {
            return false;
        }
        let mut cache_insert = None;
        let mut matched = false;
        for slot in &mut self.queries {
            if slot.generation == 0
                || slot.status != DnsResult::Pending
                || slot.local_port != dst_port
                || slot.server_ip != src_ip
            {
                continue;
            }
            let name = &slot.name[..usize::from(slot.name_len)];
            let Some(parsed) = parse_response(payload, slot.tx_id, name) else {
                continue;
            };
            matched = true;
            match parsed {
                ParsedResponse::Address { ip, ttl_secs } => {
                    slot.status = DnsResult::Resolved(ip);
                    if ttl_secs > 0 {
                        let mut cached_name = [0u8; MAX_NAME_LEN];
                        cached_name[..name.len()].copy_from_slice(name);
                        cache_insert = Some((cached_name, slot.name_len, ip, ttl_secs));
                    }
                }
                ParsedResponse::NotFound => slot.status = DnsResult::Failed(DnsError::NotFound),
                ParsedResponse::NoRecords => slot.status = DnsResult::Failed(DnsError::NoRecords),
                ParsedResponse::Truncated => slot.status = DnsResult::Failed(DnsError::Truncated),
                ParsedResponse::ServerFailure => {
                    slot.status = DnsResult::Failed(DnsError::ServerFailure)
                }
            }
            break;
        }
        if let Some((name, len, ip, ttl_secs)) = cache_insert {
            self.cache_store(&name[..usize::from(len)], ip, ttl_secs, now);
        }
        matched
    }

    /// Expires timed-out pending DNS queries.
    pub fn advance_time(&mut self, now: u64) {
        for slot in &mut self.queries {
            if slot.generation == 0 || slot.status != DnsResult::Pending {
                continue;
            }
            let retries_done = slot.attempts >= MAX_ATTEMPTS && now >= slot.next_send;
            if retries_done || now >= slot.deadline {
                slot.status = DnsResult::Failed(DnsError::Timeout);
            }
        }
    }

    /// Transmits due DNS queries once their next-hop MAC is resolved via ARP.
    #[allow(clippy::too_many_arguments)]
    pub fn flush(
        &mut self,
        link: &mut impl Link,
        tx_buf: &mut [u8],
        arp: &mut Arp,
        own_mac: [u8; 6],
        own_ip: Option<[u8; 4]>,
        ip_id: &mut u16,
        now: u64,
    ) {
        let Some(our_ip) = own_ip else {
            return;
        };
        for slot in &mut self.queries {
            if slot.generation == 0
                || slot.status != DnsResult::Pending
                || slot.attempts >= MAX_ATTEMPTS
                || now < slot.next_send
            {
                continue;
            }
            let Some(dst_mac) = arp.resolve(slot.next_hop, Some(our_ip), now) else {
                continue;
            };
            let mut dns_payload = [0u8; MAX_UDP_LEN];
            let name = &slot.name[..usize::from(slot.name_len)];
            let Some(dns_len) = encode_query(&mut dns_payload, slot.tx_id, name) else {
                slot.status = DnsResult::Failed(DnsError::InvalidName);
                continue;
            };
            let udp_len = udp::HEADER_LEN + dns_len;
            let Some(ip_payload) = ipv4::write_frame(
                tx_buf,
                dst_mac,
                own_mac,
                our_ip,
                slot.server_ip,
                ipv4::PROTO_UDP,
                *ip_id,
                udp_len,
            ) else {
                continue;
            };
            if udp::write(
                ip_payload,
                our_ip,
                slot.server_ip,
                slot.local_port,
                SERVER_PORT,
                &dns_payload[..dns_len],
            )
            .is_none()
            {
                continue;
            }
            let frame_len = ethernet::HEADER_LEN + ipv4::HEADER_LEN + udp_len;
            if !link.send(&tx_buf[..frame_len]) {
                return;
            }
            *ip_id = ip_id.wrapping_add(1);
            slot.attempts += 1;
            slot.next_send = now.saturating_add(slot.retry_delay);
            slot.retry_delay = slot.retry_delay.saturating_mul(2).min(MAX_RETRY);
        }
    }

    /// Earliest future timestamp at which `poll` must be called again for DNS retries or timeouts.
    pub fn next_timer(&self, now: u64) -> Option<u64> {
        self.queries
            .iter()
            .filter(|slot| slot.generation != 0 && slot.status == DnsResult::Pending)
            .filter_map(|slot| match (slot.next_send > now, slot.deadline > now) {
                (true, true) => Some(slot.next_send.min(slot.deadline)),
                (true, false) => Some(slot.next_send),
                (false, true) => Some(slot.deadline),
                (false, false) => None,
            })
            .min()
    }

    fn alloc_slot(&self) -> Option<usize> {
        self.queries.iter().position(|slot| slot.generation == 0)
    }

    fn next_gen(&mut self) -> usize {
        let generation = self.next_generation;
        self.next_generation = self.next_generation.wrapping_add(1).max(1);
        generation
    }

    fn next_random(&mut self) -> u64 {
        self.rng = self.rng.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.rng;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn next_id(&mut self) -> u16 {
        let id = self.next_random() as u16;
        if id == 0 { 1 } else { id }
    }

    fn alloc_ephemeral_port(&mut self, is_port_blocked: impl Fn(u16) -> bool) -> Option<u16> {
        let start = (self.next_random() as u16) % EPHEMERAL_COUNT;
        for offset in 0..EPHEMERAL_COUNT {
            let port = EPHEMERAL_START + ((start + offset) % EPHEMERAL_COUNT);
            if !is_port_blocked(port) && !self.is_port_in_use(port) {
                return Some(port);
            }
        }
        None
    }

    fn slot(&self, handle: DnsQuery) -> Option<&QuerySlot> {
        let (idx, generation) = decode_handle(handle)?;
        let slot = &self.queries[idx];
        (slot.generation == generation).then_some(slot)
    }

    fn slot_mut(&mut self, handle: DnsQuery) -> Option<&mut QuerySlot> {
        let (idx, generation) = decode_handle(handle)?;
        let slot = &mut self.queries[idx];
        (slot.generation == generation).then_some(slot)
    }

    fn cache_lookup(&self, normalized_name: &[u8], now: u64) -> Option<[u8; 4]> {
        self.cache.iter().find_map(|entry| {
            (entry.valid
                && now < entry.expires_at
                && usize::from(entry.name_len) == normalized_name.len()
                && &entry.name[..normalized_name.len()] == normalized_name)
                .then_some(entry.ip)
        })
    }

    fn cache_store(&mut self, normalized_name: &[u8], ip: [u8; 4], ttl_secs: u32, now: u64) {
        let ttl_us = u64::from(ttl_secs.min(MAX_CACHE_TTL_SECS)).saturating_mul(1_000_000);
        let expires_at = now.saturating_add(ttl_us);
        // Update existing entry for the same name first.
        let target = self
            .cache
            .iter()
            .position(|e| {
                e.valid
                    && usize::from(e.name_len) == normalized_name.len()
                    && &e.name[..normalized_name.len()] == normalized_name
            })
            .or_else(|| self.cache.iter().position(|e| !e.valid))
            .or_else(|| self.cache.iter().position(|e| now >= e.expires_at))
            .or_else(|| {
                self.cache
                    .iter()
                    .enumerate()
                    .min_by_key(|(_, e)| e.expires_at)
                    .map(|(i, _)| i)
            });
        if let Some(i) = target {
            let entry = &mut self.cache[i];
            entry.valid = true;
            entry.name[..normalized_name.len()].copy_from_slice(normalized_name);
            entry.name_len = normalized_name.len() as u8;
            entry.ip = ip;
            entry.expires_at = expires_at;
        }
    }
}

fn encode_handle(idx: usize, generation: usize) -> DnsQuery {
    DnsQuery((generation << 8) | idx)
}

fn decode_handle(handle: DnsQuery) -> Option<(usize, usize)> {
    let idx = handle.0 & 0xff;
    let generation = handle.0 >> 8;
    (idx < MAX_QUERIES && generation != 0).then_some((idx, generation))
}
