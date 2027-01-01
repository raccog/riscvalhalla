//! Does what its argument says, for the tests of `run`.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::vec::Vec;
use core::fmt::Write;
use core::hint::{black_box, spin_loop};

use abi::files::{Error as FileError, LIMITED, MOST_OPEN, READ_ONLY};
use abi::network::Error as NetworkError;
use abi::{Error, TIME_HZ, TIMER, console, kind, right, slot, slots};
use program::files::{Directory, Problem};
use program::memory::{Allocator, Memory};
use program::network::{self, Client, Port};
use program::started::{
    CALLED_BY_WATCHER, CLIENT, FILES, MEMORY, PORT, RANDOM, TIMER_NOTIFICATION, end, line, name,
};
use program::{
    Server, bind_thread, call, call_with, copy, exit, inspect, print, read, set_timer, time, wait,
};

/// In .data and .bss, the latter longer than a page.
static mut GIVEN: usize = 0x0123_4567_89ab_cdef;
static mut ZEROED: [usize; 1000] = [0; 1000];

/// So that the shell has to load memory with tags.
#[unsafe(link_section = ".tagged")]
static TAGGED: Memory<{ 300 << 10 }> = Memory::new();
#[global_allocator]
// SAFETY: it is in that section, and nothing else uses it.
static ALLOCATOR: Allocator = unsafe { Allocator::new(&TAGGED) };

program::version!("0.5.0");

#[unsafe(no_mangle)]
extern "C" fn _start(argument: usize) -> ! {
    // SAFETY: that is what the shell has put there.
    let line = unsafe { line(argument) };
    let (what, rest) = line.split_at(line.iter().position(|&b| b == b' ').unwrap_or(line.len()));
    // SAFETY: the same.
    assert_eq!(unsafe { name(argument) }, b"trial");
    match what {
        b"check" => check(),
        b"end" => end(rest.len()),
        // SAFETY: nothing is there, so it traps.
        b"crash" => unsafe { core::ptr::read_volatile(8 as *const u8) as usize }.min(1),
        b"exit" => exit(3),
        b"panic" => panic!("as it was told"),
        b"compute" => loop {
            spin_loop();
        },
        b"print" => loop {
            let _ = print(b"on and on\r\n");
        },
        // Until a q.
        b"read" => loop {
            let Ok((bytes, count)) = read() else { exit(4) };
            let _ = writeln!(Server, "got {}", bytes[..count].escape_ascii());
            if bytes[..count].contains(&b'q') {
                break 0;
            }
        },
        b"files" => files(),
        b"hold" => hold(),
        b"visits" => visits(),
        b"client" => client(),
        b"heap" => heap(),
        b"overrun" => overrun(),
        // Replaces a file by one of so many bytes.
        b"write" => write(rest.trim_ascii()),
        // SAFETY: only this thread has that.
        b"deep" => unsafe { deeper(1_000_000) },
        _ => exit(5),
    };
    end(0)
}

const OWN: Directory = Directory(FILES);

fn byte(at: usize) -> u8 {
    (at * 7 + (at >> 8)) as u8
}

/// That it can do in its directory what it should, and nothing elsewhere.
fn files() -> usize {
    let refused = |error| Some(Problem::Refused(error));
    let file = OWN.create(&[b"file"], 20).unwrap();
    for at in (0..5000).step_by(8) {
        let part: [u8; 8] = core::array::from_fn(|i| byte(at + i));
        file.write(&part).unwrap();
    }
    assert_eq!(OWN.open(&[b"file"], 21).err(), refused(FileError::NotFound));
    file.commit().unwrap();
    let (file, size) = OWN.open(&[b"file"], 21).unwrap();
    assert_eq!(size, 5000);
    let mut at = 0;
    loop {
        let mut bytes = [0; 32];
        let count = file.read(at, &mut bytes).unwrap();
        if count == 0 {
            break;
        }
        let right = (at..).map(byte).zip(bytes).take(count).all(|(a, b)| a == b);
        assert!(right, "at {at}");
        at += count;
    }
    assert_eq!(at, size);

    // Closed by another capability to the same, and opened again.
    assert_eq!(copy(22, 21, !0), Ok(0));
    file.close();
    let (again, _) = OWN.open(&[b"file"], 21).unwrap();
    let old = program::files::Reader(22);
    assert_eq!(old.read(0, &mut [0; 1]).err(), refused(FileError::Closed));
    assert_eq!(again.read(1, &mut [0; 1]), Ok(1));
    again.close();

    for name in ["/programs/hello", "../x", "..", "/", "../../programs"] {
        let name = [name.as_bytes()];
        assert_eq!(OWN.open(&name, 23).err(), refused(FileError::BadName));
        assert_eq!(OWN.create(&name, 23).err(), refused(FileError::BadName));
        assert_eq!(OWN.remove(&name).err(), refused(FileError::BadName));
    }
    let name = [b"programs/hello".as_slice()];
    assert_eq!(OWN.open(&name, 23).err(), refused(FileError::NotFound));

    let only_read = OWN.open_directory(&[], READ_ONLY, 24).unwrap();
    assert_eq!(
        only_read.create(&[b"a"], 25).err(),
        refused(FileError::ReadOnly)
    );
    assert_eq!(
        only_read.remove(&[b"file"]).err(),
        refused(FileError::ReadOnly)
    );
    assert_eq!(only_read.next(0).unwrap().unwrap().name(), b"file");
    let more = OWN.open_directory(&[], LIMITED, 26).unwrap();
    for slot in 32..32 + MOST_OPEN - 2 {
        more.open(&[b"file"], slot).unwrap();
    }
    assert_eq!(
        more.open(&[b"file"], 25).err(),
        refused(FileError::TooManyOpen)
    );
    let _ = writeln!(Server, "its files are as they should be");
    0
}

/// With `--port 80`: that a capability is good only for its own port or connection, until that is closed.
/// Somebody has to come twice.
fn visits() -> usize {
    let refused = |error| Err(network::Problem::Refused(error));
    let port = Port::new(PORT, TIMER_NOTIFICATION).unwrap();
    assert_eq!(
        network::listen(PORT, 81, 30),
        refused(NetworkError::WrongKind)
    );
    assert_eq!(inspect(30), Err(Error::BadSlot));
    assert_eq!(
        network::ports(PORT),
        Err(network::Problem::Refused(NetworkError::WrongKind))
    );
    let ask = |slot, request| call(slot, [request, 0, 0, 0, 0]).unwrap()[0];
    const WRONG: usize = NetworkError::WrongKind as usize;
    assert_eq!(ask(PORT, abi::network::READ), WRONG);
    // Without a notification, and with something else.
    assert_eq!(ask(PORT, abi::network::TELL), WRONG);
    let tell = [abi::network::TELL, 0, 0, 0, 0];
    let told = call_with(PORT, tell, slots(slot::ENDPOINT, 0));
    assert_eq!(told.unwrap()[0], WRONG);
    // Nor is it for what the console server and the SSH server are asked.
    for request in [console::ACCEPT, console::READ_NOW, console::CLOSE, 77] {
        assert_eq!(ask(PORT, request), 0, "{request}");
    }

    let first = port.accept(20).unwrap();
    assert_eq!(first.visitor().unwrap().0, [10, 0, 2, 2]);
    assert_eq!(
        network::listen(20, 81, 30),
        refused(NetworkError::WrongKind)
    );
    assert_eq!(ask(20, abi::network::ACCEPT), WRONG);
    assert!(first.read(&mut [0; 32]).unwrap() > 0);
    assert_eq!(copy(21, 20, !0), Ok(0));
    first.abort();
    for _ in 0..4 {
        let next = port.accept(20).unwrap();
        for request in [
            abi::network::READ,
            abi::network::VISITOR,
            abi::network::CLOSE,
        ] {
            assert_eq!(ask(21, request), NetworkError::Closed as usize);
        }
        assert!(next.read(&mut [0; 32]).unwrap() > 0);
        next.abort();
    }
    let _ = writeln!(Server, "its visitors are as they should be");
    0
}

/// With `--net` (and optionally `--port 80`): tests capability isolation, DNS, UDP, and outbound TCP
/// against the simulated gateway (`10.0.2.2`).
fn client() -> usize {
    let refused = |error| Err(network::Problem::Refused(error));
    let client = match Client::new(CLIENT, TIMER_NOTIFICATION) {
        Ok(client) => client,
        Err(problem) => {
            let _ = writeln!(Server, "{problem}");
            end(1)
        }
    };

    // Capability isolation: CLIENT cannot open listeners, accept, or act as a socket/connection.
    assert_eq!(
        network::listen(CLIENT, 81, 30),
        refused(NetworkError::WrongKind)
    );
    assert_eq!(inspect(30), Err(Error::BadSlot));
    assert_eq!(
        network::ports(CLIENT),
        Err(network::Problem::Refused(NetworkError::WrongKind))
    );
    assert_eq!(
        network::open_client(CLIENT, 30),
        refused(NetworkError::WrongKind)
    );
    let ask = |slot, request| call(slot, [request, 0, 0, 0, 0]).unwrap()[0];
    const WRONG: usize = NetworkError::WrongKind as usize;
    for request in [
        abi::network::ACCEPT,
        abi::network::READ,
        abi::network::VISITOR,
        abi::network::CONNECTED,
        abi::network::UDP_RECV,
        abi::network::DNS_POLL,
    ] {
        assert_eq!(ask(CLIENT, request), WRONG, "client {request}");
    }
    assert_eq!(ask(CLIENT, 77), 0);
    // If `--port` was also given, verify PORT cannot make client requests.
    if inspect(PORT).is_ok() {
        for request in [
            abi::network::OPEN_CLIENT,
            abi::network::CONNECT,
            abi::network::UDP_BIND,
            abi::network::DNS_RESOLVE,
        ] {
            assert_eq!(ask(PORT, request), WRONG, "port {request}");
        }
    }

    // 1. DNS: resolve gateway.lan, missing.lan (NXDOMAIN), IPv4 literal, and bad name.
    let gateway = client.resolve(b"gateway.lan", 20).unwrap();
    assert_eq!(gateway, [10, 0, 2, 2]);
    assert_eq!(
        client.resolve(b"missing.lan", 20),
        Err(network::Problem::Refused(NetworkError::NotFound))
    );
    assert_eq!(client.resolve(b"10.0.2.2", 20), Ok([10, 0, 2, 2]));
    assert_eq!(
        client.resolve(b"bad name", 20),
        Err(network::Problem::Refused(NetworkError::BadName))
    );

    // 2. UDP: bind ephemeral port, send >32B datagram (exercises UDP_SEND_PART + UDP_SEND),
    // receive echoed datagram (exercises UDP_RECV + READ), and check closed-handle isolation.
    let (sock, local_udp) = client.udp_bind(0, 21).unwrap();
    assert!(local_udp >= 49152);
    assert_eq!(ask(21, abi::network::ACCEPT), WRONG);
    assert_eq!(ask(21, abi::network::CONNECT), WRONG);
    let mut ntp_like = [0u8; 48];
    for (i, b) in ntp_like.iter_mut().enumerate() {
        *b = (i as u8).wrapping_mul(11) ^ 0x23;
    }
    assert_eq!(sock.send(gateway, 7, &ntp_like), Ok(48));
    let mut recv_buf = [0u8; 64];
    let (from_ip, from_port, len) = sock.recv(&mut recv_buf).unwrap();
    assert_eq!((from_ip, from_port, len), (gateway, 7, 48));
    assert_eq!(&recv_buf[..48], &ntp_like);
    assert_eq!(copy(22, 21, !0), Ok(0));
    sock.close();
    assert_eq!(ask(22, abi::network::UDP_RECV), NetworkError::Closed as usize);
    let _ = program::delete(22);

    // 3. Outbound TCP: connect to gateway:7, echo payload, close gracefully.
    let conn = client.connect(gateway, 7, 23).unwrap();
    assert_eq!(conn.visitor().unwrap(), (gateway, 7));
    let msg = b"hello outbound tcp over ipc!";
    conn.write(msg).unwrap();
    let mut got = [0u8; 32];
    let mut total = 0;
    while total < msg.len() {
        let mut part = [0u8; 32];
        let n = conn.read(&mut part).unwrap();
        assert!(n > 0);
        got[total..total + n].copy_from_slice(&part[..n]);
        total += n;
    }
    assert_eq!(&got[..total], msg);
    conn.close();

    // 4. Outbound TCP to refused port (9) returns Closed on RST.
    assert_eq!(
        client.connect(gateway, 9, 24).err(),
        Some(network::Problem::Refused(NetworkError::Closed))
    );
    assert_eq!(inspect(24), Err(Error::BadSlot));

    let _ = writeln!(Server, "its client network is as it should be");
    0
}

/// Most of its memory, more than once.
fn heap() -> usize {
    for round in 0..3 {
        let lists: Vec<Vec<usize>> = (0..60)
            .map(|i| (0..500).map(|j| i * j + round).collect())
            .collect();
        for (i, list) in lists.iter().enumerate() {
            assert!((list.iter().enumerate()).all(|(j, &x)| x == i * j + round));
        }
    }
    let _ = writeln!(Server, "its memory is as it should be");
    0
}

/// Writes past the end of a piece of memory.
fn overrun() -> usize {
    let mut piece = alloc::vec![0u8; 48];
    let start = black_box(piece.as_mut_ptr());
    // SAFETY: that is not so, but there is more of the heap. With memory tagging it ends the program.
    unsafe { start.add(48).write_volatile(1) };
    let _ = writeln!(Server, "nobody noticed");
    0
}

/// Until it is stopped.
fn hold() -> ! {
    OWN.open(&[b"file"], 20).unwrap();
    let file = OWN.create(&[b"never"], 21).unwrap();
    file.write(&[1; 9000]).unwrap();
    let _ = writeln!(Server, "it has files open");
    loop {
        spin_loop();
    }
}

fn write(size: &[u8]) -> usize {
    let digits = size.iter().map(|digit| usize::from(digit - b'0'));
    let size = digits.fold(0, |size, digit| 10 * size + digit);
    let file = OWN.create(&[b"file"], 20).unwrap();
    for _ in 0..size / 32 {
        file.write(&[size as u8; 32]).unwrap();
    }
    file.commit().unwrap();
    0
}

/// Until the stack is full.
#[inline(never)]
unsafe fn deeper(more: usize) -> usize {
    let mut here = [more; 64];
    core::hint::black_box(&mut here);
    if more == 0 {
        return 0;
    }
    // SAFETY: as before.
    unsafe { deeper(more - 1) + here[more % 64] }
}

/// That it was loaded as it should be, and can do nothing that it should not.
fn check() -> ! {
    // SAFETY: there is one thread.
    unsafe {
        assert_eq!((&raw const GIVEN).read_volatile(), 0x0123_4567_89ab_cdef);
        (&raw mut GIVEN).write_volatile(1);
        let zeroed = &raw mut ZEROED;
        assert!(zeroed.read_volatile().iter().all(|&word| word == 0));
        zeroed.write_volatile([1; 1000]);
    }
    let has = |kind, rights: u8| Ok(usize::from(rights) << 8 | kind);
    for slot in 0..70 {
        let expected = match slot {
            slot::CAP_TABLE => has(kind::CAP_TABLE, right::READ | right::WRITE),
            slot::ADDRESS_SPACE => has(kind::ADDRESS_SPACE, right::MAP),
            slot::THREAD => has(kind::THREAD, right::CONTROL),
            MEMORY => has(kind::UNTYPED, right::RETYPE),
            RANDOM => has(kind::ENDPOINT, right::SEND),
            TIMER_NOTIFICATION => has(kind::NOTIFICATION, right::SIGNAL | right::WAIT),
            slot::ENDPOINT => has(kind::ENDPOINT, right::SEND),
            CALLED_BY_WATCHER => has(kind::ENDPOINT, right::RECEIVE),
            // Only with an SD card.
            FILES if inspect(slot).is_ok() => has(kind::ENDPOINT, right::SEND),
            // Only with `--port`.
            PORT if inspect(slot).is_ok() => has(kind::ENDPOINT, right::SEND),
            // Only with `--net`.
            CLIENT if inspect(slot).is_ok() => has(kind::ENDPOINT, right::SEND),
            _ => Err(Error::BadSlot),
        };
        assert_eq!(inspect(slot), expected, "slot {slot}");
    }
    let ask = |request| call(slot::ENDPOINT, [request, 0, 0, 0, 0]).map(|answer| answer[0]);
    assert_eq!(ask(console::CLOSE), Ok(1));
    // The first is for TCP port 23.
    let shows = ask(console::ACCEPT);
    assert!(matches!(
        shows,
        Ok(console::SHOWS_ITSELF | console::SHOWS_NOTHING)
    ));
    for request in [
        0,
        console::LABEL,
        console::PRINT,
        console::ACCEPT_NOW,
        77,
        !0,
    ] {
        assert_eq!(ask(request), Ok(0), "{request}");
    }
    // It cannot get more out of the shell's inbox than to ask.
    assert_eq!(copy(20, slot::ENDPOINT, !0), Ok(0));
    assert_eq!(inspect(20), has(kind::ENDPOINT, right::SEND));

    assert_eq!(bind_thread(TIMER_NOTIFICATION), Ok(()));
    let later = time() + TIME_HZ / 1000;
    assert_eq!(set_timer(TIMER_NOTIFICATION, later), Ok(()));
    assert_eq!(wait(TIMER_NOTIFICATION), Ok(TIMER));
    assert!(time() >= later);
    let _ = writeln!(Server, "all is as it should be");
    end(0)
}
