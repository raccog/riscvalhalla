//! Queries UTC wall-clock time via SNTPv4 (RFC 4330): `run --net ntp [server[:port]]`.
//! Defaults to `pool.ntp.org:123`.

use std::env;
use std::io::ErrorKind;
use std::net::{SocketAddr, ToSocketAddrs, UdpSocket};
use std::process::ExitCode;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

program::version!("0.1.0");

const DEFAULT_SERVER: &str = "pool.ntp.org";
const DEFAULT_PORT: u16 = 123;
const NTP_PACKET_LEN: usize = 48;
/// Seconds between 1900-01-01 (NTP epoch) and 1970-01-01 (Unix epoch).
const NTP_UNIX_DELTA: u64 = 2_208_988_800;
const RETRIES: usize = 3;
const TIMEOUT: Duration = Duration::from_secs(2);

fn parse_target(arg: &str) -> Result<(&str, u16), String> {
    match arg.rsplit_once(':') {
        Some((host, port_str)) if !host.is_empty() => {
            let port: u16 = port_str
                .parse()
                .ok()
                .filter(|&p| p != 0)
                .ok_or_else(|| format!("invalid port: {port_str}"))?;
            Ok((host, port))
        }
        _ if !arg.is_empty() => Ok((arg, DEFAULT_PORT)),
        _ => Err("empty server name".into()),
    }
}

/// Converts days since 1970-01-01 (Unix epoch) into Gregorian `(year, month, day)`.
/// Howard Hinnant's `civil_from_days` algorithm (exact for all leap years).
fn civil_from_days(days_since_epoch: i64) -> (i64, u32, u32) {
    let z = days_since_epoch + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64; // [0, 146096]
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365; // [0, 399]
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
    let mp = (5 * doy + 2) / 153; // [0, 11]
    let d = doy - (153 * mp + 2) / 5 + 1; // [1, 31]
    let m = if mp < 10 { mp + 3 } else { mp - 9 }; // [1, 12]
    let year = y + i64::from(m <= 2);
    (year, m as u32, d as u32)
}

fn format_utc(unix_secs: u64, millis: u32) -> String {
    let days = (unix_secs / 86_400) as i64;
    let sod = unix_secs % 86_400;
    let hour = sod / 3600;
    let minute = (sod % 3600) / 60;
    let second = sod % 60;
    let (year, month, day) = civil_from_days(days);
    format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02}.{millis:03} UTC")
}

fn make_originate_cookie() -> [u8; 8] {
    let mut cookie = [0u8; 8];
    if getrandom::fill(&mut cookie).is_err() || cookie == [0u8; 8] {
        // Fallback when running without hardware ring oscillators (e.g. simulator).
        let uptime = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        let secs = (uptime.as_secs() as u32).wrapping_add(0x5256_4831);
        let nanos = uptime.subsec_nanos() | 1;
        cookie[0..4].copy_from_slice(&secs.to_be_bytes());
        cookie[4..8].copy_from_slice(&nanos.to_be_bytes());
    }
    cookie
}

fn query_ntp(server: &str, port: u16) -> Result<(), String> {
    let addr: SocketAddr = (server, port)
        .to_socket_addrs()
        .map_err(|e| format!("cannot resolve {server}: {e}"))?
        .next()
        .ok_or_else(|| format!("no IPv4 address for {server}"))?;

    let sock = UdpSocket::bind("0.0.0.0:0").map_err(|e| format!("cannot open UDP socket: {e}"))?;
    sock.set_read_timeout(Some(TIMEOUT))
        .map_err(|e| format!("set_read_timeout failed: {e}"))?;
    sock.set_write_timeout(Some(TIMEOUT))
        .map_err(|e| format!("set_write_timeout failed: {e}"))?;
    sock.connect(addr)
        .map_err(|e| format!("connect UDP socket failed: {e}"))?;

    let mut req = [0u8; NTP_PACKET_LEN];
    req[0] = 0x23; // LI=0, VN=4, Mode=3 (client)
    let cookie = make_originate_cookie();
    req[40..48].copy_from_slice(&cookie);

    let mut resp = [0u8; 64];
    let mut received = None;
    for _ in 0..RETRIES {
        let sent_at = Instant::now();
        sock.send(&req)
            .map_err(|e| format!("send NTP request failed: {e}"))?;
        match sock.recv(&mut resp) {
            Ok(len) => {
                received = Some((len, sent_at.elapsed()));
                break;
            }
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => continue,
            Err(e) => return Err(format!("receive NTP reply failed: {e}")),
        }
    }

    let Some((len, rtt)) = received else {
        return Err(format!("no reply from {addr} after {RETRIES} attempts"));
    };
    if len < NTP_PACKET_LEN {
        return Err(format!("short NTP reply ({len} bytes)"));
    }

    let li = resp[0] >> 6;
    let vn = (resp[0] >> 3) & 0x7;
    let mode = resp[0] & 0x7;
    let stratum = resp[1];
    if li == 3 {
        return Err("NTP server clock is unsynchronized (LI=3)".into());
    }
    if vn != 3 && vn != 4 {
        return Err(format!("unsupported NTP version {vn}"));
    }
    if mode != 4 && mode != 5 {
        return Err(format!("unexpected NTP mode {mode}"));
    }
    if stratum == 0 || stratum > 15 {
        return Err(format!("unusable NTP stratum {stratum}"));
    }
    let originate = &resp[24..32];
    if originate != [0u8; 8] && originate != cookie {
        return Err("NTP reply originate timestamp mismatch".into());
    }

    let ntp_secs = u32::from_be_bytes([resp[40], resp[41], resp[42], resp[43]]);
    let ntp_frac = u32::from_be_bytes([resp[44], resp[45], resp[46], resp[47]]);
    if ntp_secs == 0 {
        return Err("NTP server returned zero transmit timestamp".into());
    }
    // Support NTP era 0 (>= 1970) and era 1 wraparound after 2036-02-07.
    let unix_secs = if u64::from(ntp_secs) >= NTP_UNIX_DELTA {
        u64::from(ntp_secs) - NTP_UNIX_DELTA
    } else {
        u64::from(ntp_secs) + (1u64 << 32) - NTP_UNIX_DELTA
    };
    let millis = ((u64::from(ntp_frac) * 1000) >> 32) as u32;
    let formatted = format_utc(unix_secs, millis);
    println!(
        "{formatted} (unix {unix_secs}, stratum {stratum}, rtt {} ms, from {addr})",
        rtt.as_millis()
    );
    Ok(())
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().collect();
    if args.len() > 2 || args.get(1).is_some_and(|a| a == "--help" || a == "-h") {
        eprintln!("usage: run --net ntp [server[:port]]");
        return ExitCode::from(2);
    }
    let target = args.get(1).map(String::as_str).unwrap_or(DEFAULT_SERVER);
    let (host, port) = match parse_target(target) {
        Ok(pair) => pair,
        Err(msg) => {
            eprintln!("ntp: {msg}");
            return ExitCode::from(2);
        }
    };
    match query_ntp(host, port) {
        Ok(()) => ExitCode::SUCCESS,
        Err(msg) => {
            eprintln!("ntp: {msg}");
            ExitCode::FAILURE
        }
    }
}
