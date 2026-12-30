//! Fetches a resource over HTTP/1.1 (`run --net fetch http://host[:port]/path [output]`).
//! Without an output filename, writes the response body to stdout; with one, saves it atomically
//! inside `/data/fetch/`.

use std::env;
use std::fs::File;
use std::io::{self, BufRead, BufReader, ErrorKind, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::process::ExitCode;
use std::time::Duration;

program::version!("0.1.0");

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const IO_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_HEADER_BYTES: usize = 16 * 1024;
const MAX_REDIRECTS: usize = 5;

struct Url {
    host: String,
    port: u16,
    path: String,
}

impl Url {
    fn parse(raw: &str) -> Result<Self, String> {
        if raw.starts_with("https://") {
            return Err("HTTPS is not supported yet; use http://".into());
        }
        let rest = raw
            .strip_prefix("http://")
            .ok_or_else(|| "URL must start with http://".to_owned())?;
        let (authority, path) = match rest.find('/') {
            Some(i) => (&rest[..i], &rest[i..]),
            None => (rest, "/"),
        };
        if authority.is_empty() {
            return Err("missing host in URL".into());
        }
        let (host, port) = match authority.rsplit_once(':') {
            Some((h, p)) => {
                let port: u16 = p
                    .parse()
                    .ok()
                    .filter(|&n| n != 0)
                    .ok_or_else(|| format!("invalid port: {p}"))?;
                (h, port)
            }
            None => (authority, 80),
        };
        if host.is_empty() || host.contains(char::is_whitespace) {
            return Err("invalid host in URL".into());
        }
        Ok(Self {
            host: host.to_owned(),
            port,
            path: path.to_owned(),
        })
    }

    fn host_header(&self) -> String {
        if self.port == 80 {
            self.host.clone()
        } else {
            format!("{}:{}", self.host, self.port)
        }
    }

    fn resolve_location(&self, location: &str) -> Result<Self, String> {
        if location.starts_with("http://") || location.starts_with("https://") {
            Self::parse(location)
        } else if location.starts_with('/') {
            Ok(Self {
                host: self.host.clone(),
                port: self.port,
                path: location.to_owned(),
            })
        } else {
            Err(format!("unsupported redirect Location: {location}"))
        }
    }
}

struct ResponseHead {
    status: u16,
    status_line: String,
    content_length: Option<u64>,
    chunked: bool,
    location: Option<String>,
}

fn read_headers(reader: &mut BufReader<TcpStream>) -> io::Result<ResponseHead> {
    let mut status_line = String::new();
    let n = read_line_limited(reader, &mut status_line, MAX_HEADER_BYTES)?;
    if n == 0 {
        return Err(io::Error::new(
            ErrorKind::UnexpectedEof,
            "server closed connection before sending status line",
        ));
    }
    let status_line = status_line.trim_end_matches(['\r', '\n']).to_owned();
    let mut parts = status_line.split_whitespace();
    let version = parts.next().unwrap_or("");
    let code_str = parts.next().unwrap_or("");
    if !version.starts_with("HTTP/1.") {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            format!("unexpected HTTP response: {status_line}"),
        ));
    }
    let status: u16 = code_str.parse().map_err(|_| {
        io::Error::new(
            ErrorKind::InvalidData,
            format!("invalid HTTP status code: {status_line}"),
        )
    })?;

    let mut total = n;
    let mut content_length = None;
    let mut chunked = false;
    let mut location = None;

    loop {
        let mut line = String::new();
        let len = read_line_limited(reader, &mut line, MAX_HEADER_BYTES.saturating_sub(total))?;
        if len == 0 {
            return Err(io::Error::new(
                ErrorKind::UnexpectedEof,
                "connection closed in the middle of HTTP headers",
            ));
        }
        total += len;
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            break;
        }
        if let Some((name, value)) = trimmed.split_once(':') {
            let value = value.trim();
            if name.eq_ignore_ascii_case("content-length") {
                content_length = Some(value.parse::<u64>().map_err(|_| {
                    io::Error::new(ErrorKind::InvalidData, format!("bad Content-Length: {value}"))
                })?);
            } else if name.eq_ignore_ascii_case("transfer-encoding") {
                if value
                    .split(',')
                    .any(|token| token.trim().eq_ignore_ascii_case("chunked"))
                {
                    chunked = true;
                }
            } else if name.eq_ignore_ascii_case("location") {
                location = Some(value.to_owned());
            }
        }
    }

    Ok(ResponseHead {
        status,
        status_line,
        content_length,
        chunked,
        location,
    })
}

fn read_line_limited(
    reader: &mut BufReader<TcpStream>,
    out: &mut String,
    limit: usize,
) -> io::Result<usize> {
    let mut raw = Vec::new();
    loop {
        let buf = reader.fill_buf()?;
        if buf.is_empty() {
            break;
        }
        let take = match buf.iter().position(|&b| b == b'\n') {
            Some(pos) => pos + 1,
            None => buf.len(),
        };
        if raw.len() + take > limit {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "HTTP header line exceeded limit",
            ));
        }
        let done = buf[take - 1] == b'\n';
        raw.extend_from_slice(&buf[..take]);
        reader.consume(take);
        if done {
            break;
        }
    }
    let len = raw.len();
    let text = String::from_utf8(raw)
        .map_err(|_| io::Error::new(ErrorKind::InvalidData, "non-UTF-8 HTTP header"))?;
    out.push_str(&text);
    Ok(len)
}

fn copy_exact(
    reader: &mut impl Read,
    writer: &mut (impl Write + ?Sized),
    mut remaining: u64,
) -> io::Result<u64> {
    let mut buf = [0u8; 4096];
    let mut total = 0u64;
    while remaining > 0 {
        let want = (remaining as usize).min(buf.len());
        let n = reader.read(&mut buf[..want])?;
        if n == 0 {
            return Err(io::Error::new(
                ErrorKind::UnexpectedEof,
                "connection closed before Content-Length bytes arrived",
            ));
        }
        writer.write_all(&buf[..n])?;
        remaining -= n as u64;
        total += n as u64;
    }
    Ok(total)
}

fn copy_chunked(
    reader: &mut BufReader<TcpStream>,
    writer: &mut (impl Write + ?Sized),
) -> io::Result<u64> {
    let mut total = 0u64;
    loop {
        let mut size_line = String::new();
        let n = read_line_limited(reader, &mut size_line, 256)?;
        if n == 0 {
            return Err(io::Error::new(
                ErrorKind::UnexpectedEof,
                "unexpected EOF reading chunk size",
            ));
        }
        let size_str = size_line
            .trim_end_matches(['\r', '\n'])
            .split(';')
            .next()
            .unwrap_or("")
            .trim();
        let chunk_len = u64::from_str_radix(size_str, 16).map_err(|_| {
            io::Error::new(ErrorKind::InvalidData, format!("invalid chunk size: {size_str}"))
        })?;
        if chunk_len == 0 {
            // Drain optional trailing headers until blank line.
            loop {
                let mut trailer = String::new();
                if read_line_limited(reader, &mut trailer, 1024)? == 0 {
                    break;
                }
                if trailer.trim_end_matches(['\r', '\n']).is_empty() {
                    break;
                }
            }
            return Ok(total);
        }
        total += copy_exact(reader, writer, chunk_len)?;
        let mut crlf = [0u8; 2];
        reader.read_exact(&mut crlf)?;
        if &crlf != b"\r\n" {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "missing CRLF after chunk payload",
            ));
        }
    }
}

fn connect_url(url: &Url) -> io::Result<TcpStream> {
    let addrs: Vec<_> = (url.host.as_str(), url.port).to_socket_addrs()?.collect();
    let mut last_err = None;
    for addr in addrs {
        match TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT) {
            Ok(stream) => {
                stream.set_read_timeout(Some(IO_TIMEOUT))?;
                stream.set_write_timeout(Some(IO_TIMEOUT))?;
                return Ok(stream);
            }
            Err(err) => last_err = Some(err),
        }
    }
    Err(last_err.unwrap_or_else(|| {
        io::Error::new(ErrorKind::InvalidInput, "could not resolve any addresses")
    }))
}

fn fetch(initial_url: &str, output: Option<&str>) -> Result<(), String> {
    let mut url = Url::parse(initial_url)?;
    let (mut reader, head) = {
        let mut redirects = 0;
        loop {
            let mut stream = connect_url(&url).map_err(|e| format!("connect failed: {e}"))?;
            let req = format!(
                "GET {} HTTP/1.1\r\nHost: {}\r\nUser-Agent: riscvalhalla-fetch/0.1\r\nConnection: close\r\n\r\n",
                url.path,
                url.host_header()
            );
            stream
                .write_all(req.as_bytes())
                .map_err(|e| format!("send request failed: {e}"))?;
            let mut reader = BufReader::new(stream);
            let head = read_headers(&mut reader).map_err(|e| format!("read headers failed: {e}"))?;
            if matches!(head.status, 301 | 302 | 303 | 307 | 308) {
                let Some(location) = head.location.as_deref() else {
                    return Err(format!("redirect without Location: {}", head.status_line));
                };
                if redirects >= MAX_REDIRECTS {
                    return Err("too many redirects".into());
                }
                redirects += 1;
                url = url.resolve_location(location)?;
                continue;
            }
            break (reader, head);
        }
    };

    if !(200..300).contains(&head.status) {
        return Err(head.status_line);
    }

    let mut write_body = |writer: &mut dyn Write| -> io::Result<u64> {
        if head.chunked {
            copy_chunked(&mut reader, writer)
        } else if let Some(len) = head.content_length {
            copy_exact(&mut reader, writer, len)
        } else {
            io::copy(&mut reader, writer)
        }
    };

    match output {
        Some(path) => {
            let mut file = File::create(path).map_err(|e| format!("cannot create {path}: {e}"))?;
            let bytes = write_body(&mut file).map_err(|e| format!("read body failed: {e}"))?;
            file.sync_all()
                .map_err(|e| format!("cannot save {path}: {e}"))?;
            println!("saved {bytes} bytes to {path}");
        }
        None => {
            let stdout = io::stdout();
            let mut out = stdout.lock();
            write_body(&mut out).map_err(|e| format!("read body failed: {e}"))?;
            out.flush().map_err(|e| format!("stdout flush failed: {e}"))?;
        }
    }
    Ok(())
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().collect();
    if args.len() < 2 || args.len() > 3 || args[1] == "--help" || args[1] == "-h" {
        eprintln!("usage: run --net fetch http://host[:port]/path [output]");
        return ExitCode::from(2);
    }
    let output = args.get(2).map(String::as_str);
    match fetch(&args[1], output) {
        Ok(()) => ExitCode::SUCCESS,
        Err(msg) => {
            eprintln!("fetch: {msg}");
            ExitCode::FAILURE
        }
    }
}
