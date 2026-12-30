//! A small web server, with a thread for each visitor: `run --port 80 visits`. With other arguments it
//! is for the tests of the standard library.

use std::fs;
use std::io::{self, BufRead, BufReader, BufWriter, ErrorKind, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

program::version!("0.1.0");

/// With the first one, the one that waits for news of the network, and one that is free for a moment.
const WORKERS: usize = 4;

fn main() -> io::Result<()> {
    match std::env::args().nth(1).as_deref() {
        None => serve(TcpListener::bind("0.0.0.0:0")?),
        Some("denied") => denied(),
        Some("checks") => checks(),
        Some("once") => once(),
        Some(other) => Err(io::Error::other(format!("there is no {other:?}"))),
    }
}

/// The files of `/`, to several visitors at once.
fn serve(listener: TcpListener) -> io::Result<()> {
    println!("ready at {}", listener.local_addr()?);
    thread::scope(|scope| {
        for _ in 0..WORKERS {
            scope.spawn(|| {
                loop {
                    let result = listener.accept().and_then(|(stream, from)| answer(stream, from));
                    if let Err(error) = result {
                        println!("{error}");
                    }
                }
            });
        }
    });
    Ok(())
}

fn answer(stream: TcpStream, from: SocketAddr) -> io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    stream.set_write_timeout(Some(Duration::from_secs(30)))?;
    let mut lines = BufReader::new(&stream).take(2048).lines();
    let request = lines.next().unwrap_or(Ok(String::new()))?;
    while lines.next().transpose()?.is_some_and(|line| !line.is_empty()) {}
    let mut words = request.split(' ');
    let (method, path) = (words.next().unwrap_or(""), words.next().unwrap_or(""));
    let path = path.split('?').next().unwrap_or("").replace("%69", "i").replace("%2f", "/");
    let path = if path == "/" { "/index.html" } else { &path };
    let (status, body) = match method {
        "GET" | "HEAD" if path.starts_with('/') => match fs::read(path) {
            Ok(body) => ("200 OK", body),
            Err(error) if error.kind() == ErrorKind::InvalidFilename => {
                ("400 Bad Request", b"400 Bad Request\n".to_vec())
            }
            Err(_) => ("404 Not Found", b"404 Not Found\n".to_vec()),
        },
        "POST" => ("405 Method Not Allowed", b"405 Method Not Allowed\n".to_vec()),
        _ => ("400 Bad Request", b"400 Bad Request\n".to_vec()),
    };
    let mut to = BufWriter::with_capacity(4096, &stream);
    write!(to, "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len())?;
    if method != "HEAD" {
        to.write_all(&body)?;
    }
    to.flush()?;
    println!("{} {path} {} {}", from.ip(), &status[..3], body.len());
    Ok(())
}

fn kind<T>(result: io::Result<T>) -> ErrorKind {
    result.err().expect("that is no error").kind()
}

/// Without `--port`.
fn denied() -> io::Result<()> {
    for port in [0, 22, 80] {
        let error = TcpListener::bind(("0.0.0.0", port)).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::PermissionDenied);
        println!("{error}");
    }
    Ok(())
}

/// With `--port 80`, and visitors who ask at once, and then only listen.
fn checks() -> io::Result<()> {
    assert_eq!(kind(TcpListener::bind("0.0.0.0:81")), ErrorKind::PermissionDenied);
    assert_eq!(kind(TcpListener::bind("127.0.0.1:80")), ErrorKind::AddrNotAvailable);
    assert_eq!(kind(TcpListener::bind("[::]:80")), ErrorKind::AddrNotAvailable);
    assert_eq!(kind(TcpStream::connect("10.0.2.2:80")), ErrorKind::PermissionDenied);
    assert_eq!(kind(std::net::UdpSocket::bind("0.0.0.0:80")), ErrorKind::PermissionDenied);
    assert!(TcpListener::bind("localhost:80").is_err());

    let listener = TcpListener::bind("0.0.0.0:80")?;
    assert_eq!(kind(TcpListener::bind("0.0.0.0:80")), ErrorKind::AddrInUse);
    drop(listener);
    let listener = TcpListener::bind("0.0.0.0:0")?;
    assert_eq!(listener.local_addr()?, SocketAddr::from(([0, 0, 0, 0], 80)));

    // Not waiting is an error until somebody comes.
    listener.set_nonblocking(true)?;
    let (mut stream, from) = loop {
        match listener.accept() {
            Err(error) if error.kind() == ErrorKind::WouldBlock => thread::yield_now(),
            result => break result?,
        }
    };
    listener.set_nonblocking(false)?;
    assert_eq!((stream.peer_addr()?, from.ip().to_string()), (from, "10.0.2.2".to_owned()));

    // Looking takes nothing away, and one byte at a time loses none.
    let mut first = [0; 3];
    let count = stream.peek(&mut first)?;
    let mut text = Vec::new();
    while !text.ends_with(b"\r\n\r\n") {
        let mut byte = [0];
        assert_eq!(stream.read(&mut byte)?, 1);
        text.push(byte[0]);
    }
    assert!(count > 0 && text.starts_with(&first[..count]));

    // The visitor says nothing more now, but for the body of a POST.
    let mut more = [0; 100];
    assert_eq!(kind(stream.set_read_timeout(Some(Duration::ZERO))), ErrorKind::InvalidInput);
    let limit = Duration::from_millis(20);
    stream.set_read_timeout(Some(limit))?;
    let time = loop {
        let start = Instant::now();
        match stream.read(&mut more) {
            Ok(count) => assert!((1..=3).contains(&count)),
            Err(error) => {
                assert_eq!(error.kind(), ErrorKind::WouldBlock);
                break start.elapsed();
            }
        }
    };
    assert!(time >= limit);
    stream.set_nonblocking(true)?;
    assert_eq!(kind(stream.read(&mut more)), ErrorKind::WouldBlock);
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(None)?;

    // One thread waits to read while another writes, until a third way ends both.
    let mut other = stream.try_clone()?;
    let (send, receive) = mpsc::channel();
    let reads = thread::spawn(move || {
        send.send(()).unwrap();
        other.read(&mut [0; 10])
    });
    receive.recv().unwrap();
    stream.write_all(b"HTTP/1.1 100 Continue\r\n")?;
    thread::sleep(Duration::from_millis(1));
    stream.shutdown(Shutdown::Both)?;
    assert_eq!(reads.join().unwrap()?, 0);
    assert_eq!(kind(stream.write(b"x")), ErrorKind::BrokenPipe);
    assert_eq!(kind(stream.shutdown(Shutdown::Both)), ErrorKind::NotConnected);

    // No slot is lost, and the listener can be used by several.
    let again = listener.try_clone()?;
    for i in 0..80 {
        let (stream, _) = if i % 2 == 0 { &listener } else { &again }.accept()?;
        assert!((&stream).read(&mut more)? > 0);
    }
    println!("all is as it should be");
    Ok(())
}

/// The program ends right after the last write, and the visitor gets all of it.
fn once() -> io::Result<()> {
    let (stream, from) = TcpListener::bind("0.0.0.0:80")?.accept()?;
    answer(stream, from)
}
