//! Does what its argument says, for the tests of the standard library.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::hint::{black_box, spin_loop};
use std::io::{self, BufRead, BufWriter, ErrorKind, Read, Seek, SeekFrom, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs, UdpSocket};
use std::path::Path;
use std::process::ExitCode;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Barrier, Condvar, Mutex, OnceLock, RwLock, mpsc};
use std::time::{Duration, Instant, SystemTime};
use std::{env, process, thread};

program::version!("0.1.0");

fn main() -> ExitCode {
    let arguments: Vec<String> = env::args().collect();
    let arguments: Vec<&str> = arguments.iter().map(String::as_str).collect();
    assert_eq!(arguments[0], "checks");
    // The second says where it is to happen, for some.
    let elsewhere = arguments.get(2) == Some(&"thread");
    let run = |what: fn()| {
        if elsewhere {
            thread::spawn(what).join().unwrap();
        } else {
            what();
        }
    };
    match arguments[1..] {
        ["basics", ..] => basics(&arguments[2..]),
        ["memory"] => memory(),
        ["threads"] => threads(),
        ["many", count] => many(count.parse().unwrap()),
        ["nine"] => nine(),
        ["time"] => time(),
        ["files"] => files(),
        ["no-files"] => no_files(),
        ["no-card"] => no_card(),
        ["random"] => random(),
        ["read"] => read(),
        ["exit", code] => process::exit(code.parse().unwrap()),
        ["code"] => return ExitCode::from(7),
        ["panic", ..] => run(|| panic!("as it was told")),
        ["abort", ..] => run(|| process::abort()),
        // SAFETY: nothing is there, so it traps.
        ["crash", ..] => run(|| unsafe { std::ptr::without_provenance::<u8>(8).read_volatile(); }),
        ["deep", ..] => run(|| _ = deeper(1_000_000)),
        ["freed", ..] => run(freed),
        ["overrun", ..] => run(overrun),
        ["leave", ..] => run(leave_a_file),
        ["huge"] => _ = black_box(vec![1u8; 100 << 20]),
        ["busy"] => busy(),
        ["all"] => take_all(),
        ["net"] => net(),
        ["net-denied"] => net_denied(),
        _ => return ExitCode::from(2),
    }
    println!("all is as it should be");
    ExitCode::SUCCESS
}

fn basics(words: &[&str]) {
    println!("{words:?}");
    let mut map = HashMap::new();
    for word in ["a", "b", "a"] {
        *map.entry(word).or_insert(0) += 1;
    }
    assert_eq!((map["a"], map["b"]), (2, 1));
    assert_eq!(format!("{:.4}", 2f64.sqrt() * 1.5), "2.1213");
    // More than one message at once, and ends of lines in it.
    println!("{}\n{}", "x".repeat(40), "y".repeat(31));
    eprintln!("this goes to the same place");
    assert_eq!(env::var("HOME"), Err(env::VarError::NotPresent));
    // SAFETY: there is one thread.
    unsafe { env::set_var("HOME", "/") };
    assert_eq!(env::var("HOME").as_deref(), Ok("/"));
    assert_eq!(env::current_dir().unwrap(), Path::new("/"));
    assert!(process::Command::new("hello").spawn().is_err());
    assert!(std::net::TcpStream::connect("127.0.0.1:1").is_err());
}

/// More than it begins with, and more than once.
fn memory() {
    for round in 0..3 {
        let lists: Vec<Vec<usize>> = (0..600)
            .map(|i| (0..1000).map(|j| i * j + round).collect())
            .collect();
        for (i, list) in lists.iter().enumerate() {
            assert!((list.iter().enumerate()).all(|(j, &x)| x == i * j + round));
        }
    }
    // What does not fit is an error for who asks for it that way, and takes nothing.
    for size in [9 << 20, 1 << 40, isize::MAX as usize] {
        assert!(Vec::<u8>::new().try_reserve_exact(size).is_err());
    }
    let layout = std::alloc::Layout::from_size_align(100, 1 << 16).unwrap();
    // SAFETY: it has a size, and is freed once.
    unsafe {
        let memory = std::alloc::alloc_zeroed(layout);
        assert!(memory.addr().is_multiple_of(1 << 16));
        assert!((0..100).all(|i| memory.add(i).read() == 0));
        std::alloc::dealloc(memory, layout);
    }
    assert_eq!(vec![0u8; 5 << 20].iter().max(), Some(&0));
}

fn threads() {
    // Several that take turns with a lock, and wait for each other.
    let counter = Mutex::new(0);
    let barrier = Barrier::new(4);
    let leaders = AtomicUsize::new(0);
    thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                for _ in 0..500 {
                    *counter.lock().unwrap() += 1;
                }
                if barrier.wait().is_leader() {
                    leaders.fetch_add(1, Relaxed);
                }
                assert_eq!(*counter.lock().unwrap(), 2000);
            });
        }
    });
    assert_eq!((counter.into_inner().unwrap(), leaders.into_inner()), (2000, 1));

    let (send, receive) = mpsc::channel();
    let handles: Vec<_> = (0..3)
        .map(|i| {
            let send = send.clone();
            thread::spawn(move || (0..100).for_each(|j| send.send(i * 100 + j).unwrap()))
        })
        .collect();
    drop(send);
    let mut all: Vec<_> = receive.iter().collect();
    all.sort();
    assert!(all.into_iter().eq(0..300));
    handles.into_iter().for_each(|handle| handle.join().unwrap());

    let (send, receive) = mpsc::sync_channel(0);
    let other = thread::spawn(move || receive.iter().sum::<u32>());
    (1..=50).for_each(|x| send.send(x).unwrap());
    drop(send);
    assert_eq!(other.join().unwrap(), 1275);

    let pair = Arc::new((Mutex::new(0), Condvar::new()));
    let theirs = pair.clone();
    let other = thread::spawn(move || {
        for i in 0..100 {
            let number = theirs.0.lock().unwrap();
            let mut number = theirs.1.wait_while(number, |n| *n != 2 * i + 1).unwrap();
            *number += 1;
            theirs.1.notify_all();
        }
    });
    for i in 0..100 {
        let number = pair.0.lock().unwrap();
        let mut number = pair.1.wait_while(number, |n| *n != 2 * i).unwrap();
        *number += 1;
        pair.1.notify_all();
    }
    other.join().unwrap();
    assert_eq!(*pair.0.lock().unwrap(), 200);

    let map = RwLock::new(HashMap::new());
    static ONCE: OnceLock<usize> = OnceLock::new();
    thread::scope(|scope| {
        for i in 0..4 {
            let map = &map;
            scope.spawn(move || {
                ONCE.get_or_init(|| i);
                for j in 0..50 {
                    map.write().unwrap().insert(i * 50 + j, j);
                    assert_eq!(map.read().unwrap()[&(i * 50 + j)], j);
                }
            });
        }
    });
    assert_eq!(map.read().unwrap().len(), 200);
    assert!(*ONCE.get().unwrap() < 4);

    // Each thread has its own, also if the kernel's thread is one that did something before, and what
    // it leaves is dropped.
    static DROPPED: AtomicUsize = AtomicUsize::new(0);
    struct Counted(usize);
    impl Drop for Counted {
        fn drop(&mut self) {
            DROPPED.fetch_add(self.0, Relaxed);
        }
    }
    thread_local! {
        static NUMBER: Cell<usize> = const { Cell::new(17) };
        static LIST: RefCell<Vec<Counted>> = const { RefCell::new(Vec::new()) };
    }
    NUMBER.set(1);
    for i in 0..20 {
        let handle = thread::Builder::new().name(format!("number {i}"));
        let handle = handle.spawn(move || {
            assert_eq!(thread::current().name(), Some(&*format!("number {i}")));
            assert_eq!(NUMBER.replace(i), 17);
            LIST.with_borrow_mut(|list| list.push(Counted(i)));
            assert_eq!(LIST.with_borrow(Vec::len), 1);
            thread::current().id()
        });
        let handle = handle.unwrap();
        let id = handle.thread().id();
        assert_eq!(handle.join().unwrap(), id);
    }
    assert_eq!((NUMBER.get(), DROPPED.load(Relaxed)), (1, 190));

    // One that nobody joins makes room for others too.
    let (send, receive) = mpsc::channel();
    for i in 0..30 {
        let send = send.clone();
        drop(thread::spawn(move || send.send(i).unwrap()));
        assert_eq!(receive.recv(), Ok(i));
    }

    // A larger stack, also for a thread of the kernel that has a smaller one.
    let large = || thread::Builder::new().stack_size(1 << 20);
    let join = |builder: thread::Builder| builder.spawn(|| fill::<900_000>()).unwrap().join();
    assert_eq!(join(large()).unwrap(), 900_000);
    assert_eq!(join(large()).unwrap(), 900_000);
    let too_large = thread::Builder::new().stack_size(1 << 30);
    assert_eq!(too_large.spawn(|| {}).unwrap_err().kind(), ErrorKind::OutOfMemory);

    // To wake one before it sleeps counts too.
    let other = thread::spawn(|| {
        thread::park();
        thread::park();
    });
    other.thread().unpark();
    thread::sleep(Duration::from_millis(1));
    while !other.is_finished() {
        other.thread().unpark();
        thread::yield_now();
    }
    other.join().unwrap();
}

#[inline(never)]
fn fill<const SIZE: usize>() -> usize {
    let bytes = black_box([1u8; SIZE]);
    bytes.iter().map(|&byte| usize::from(byte)).sum()
}

fn many(count: usize) {
    let mut sum = 0;
    for i in 0..count {
        sum += thread::spawn(move || Box::new(i)).join().unwrap().wrapping_add(1);
    }
    assert_eq!(sum, count * (count + 1) / 2);
}

/// Together with the first.
fn nine() {
    for _ in 0..2 {
        let wait = Arc::new(Barrier::new(8));
        let handles: Vec<_> = (0..7)
            .map(|_| {
                let wait = wait.clone();
                thread::spawn(move || _ = wait.wait())
            })
            .collect();
        let ninth = thread::Builder::new().spawn(|| {});
        println!("the ninth: {}", ninth.unwrap_err());
        wait.wait();
        handles.into_iter().for_each(|handle| handle.join().unwrap());
    }
}

fn time() {
    let start = Instant::now();
    for time in [0, 1, 1000, 20_000] {
        let time = Duration::from_micros(time);
        let start = Instant::now();
        thread::sleep(time);
        assert!(start.elapsed() >= time);
    }
    let (_send, receive) = mpsc::channel::<()>();
    let limit = Duration::from_millis(5);
    let start_of_wait = Instant::now();
    let error = receive.recv_timeout(limit).unwrap_err();
    assert_eq!(error, mpsc::RecvTimeoutError::Timeout);
    assert!(start_of_wait.elapsed() >= limit);
    let lock = Mutex::new(());
    let waited = Condvar::new().wait_timeout(lock.lock().unwrap(), limit);
    assert!(waited.unwrap().1.timed_out());
    // As it is too far away to be written down in ticks.
    let far = Duration::MAX;
    thread::scope(|scope| {
        let waits = scope.spawn(|| thread::park_timeout(far));
        waits.thread().unpark();
    });
    assert!(start.elapsed() < Duration::from_secs(60));
    // The board has no clock.
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
    assert!(now.unwrap() < Duration::from_secs(100 * 24 * 3600));
}

fn kind<T>(result: io::Result<T>) -> ErrorKind {
    match result {
        Ok(_) => panic!("that is no error"),
        Err(error) => error.kind(),
    }
}

/// Begins with an empty directory, and leaves it so but for one file.
fn files() {
    // Of the test before, if there was one.
    let _ = fs::remove_dir_all("/sub");
    for name in ["a", "b", "log"] {
        let _ = fs::remove_file(name);
    }
    assert_eq!(kind(File::open("a")), ErrorKind::NotFound);
    assert_eq!(kind(fs::metadata("a")), ErrorKind::NotFound);
    assert!(!fs::exists("a").unwrap());
    let text: String = (0..3000).map(|i| format!("{i}\n")).collect();
    fs::write("a", &text).unwrap();
    assert_eq!(fs::read_to_string("/a").unwrap(), text);
    assert_eq!(fs::read_to_string("./a").unwrap(), text);
    let about = fs::metadata("a").unwrap();
    assert!(about.is_file() && about.len() == text.len() as u64);
    assert!(about.modified().is_err());

    // Nothing is seen before the end, but for `sync_all`, and after that it goes on.
    let mut file = BufWriter::new(File::create("a").unwrap());
    write!(file, "new").unwrap();
    file.flush().unwrap();
    assert_eq!(fs::metadata("a").unwrap().len(), text.len() as u64);
    file.get_ref().sync_all().unwrap();
    assert_eq!(fs::read("a").unwrap(), b"new");
    write!(file, " and more").unwrap();
    file.flush().unwrap();
    assert_eq!(fs::read("a").unwrap(), b"new");
    drop(file);
    assert_eq!(fs::read("a").unwrap(), b"new and more");

    for i in 0..3 {
        let mut log = OpenOptions::new().append(true).create(true).open("log").unwrap();
        assert_eq!(log.stream_position().unwrap(), 7 * i);
        writeln!(log, "line {i}").unwrap();
    }
    assert_eq!(fs::read("log").unwrap(), b"line 0\nline 1\nline 2\n");

    let mut file = File::open("log").unwrap();
    let mut part = [0; 4];
    assert_eq!(file.seek(SeekFrom::Start(7)).unwrap(), 7);
    file.read_exact(&mut part).unwrap();
    assert_eq!(&part, b"line");
    assert_eq!(file.seek(SeekFrom::Current(-3)).unwrap(), 8);
    assert_eq!(file.seek(SeekFrom::End(-2)).unwrap(), 19);
    let mut rest = String::new();
    file.read_to_string(&mut rest).unwrap();
    assert_eq!(rest, "2\n");
    assert_eq!(file.seek(SeekFrom::Start(100)).unwrap(), 100);
    assert_eq!(file.read(&mut part).unwrap(), 0);
    assert_eq!(kind(file.seek(SeekFrom::Current(-101))), ErrorKind::InvalidInput);
    assert_eq!(kind(file.write(b"x")), ErrorKind::Unsupported);
    // Nobody can take it away meanwhile.
    assert_eq!(kind(fs::remove_file("log")), ErrorKind::ResourceBusy);
    assert_eq!(kind(fs::rename("a", "log")), ErrorKind::ResourceBusy);
    drop(file);

    // What does not work says so.
    let open = |set: fn(&mut OpenOptions) -> &mut OpenOptions, name| {
        kind(set(&mut OpenOptions::new()).open(name))
    };
    assert_eq!(open(|o| o.read(true).write(true), "a"), ErrorKind::Unsupported);
    assert_eq!(open(|o| o.write(true), "a"), ErrorKind::Unsupported);
    assert_eq!(open(|o| o.write(true), "b"), ErrorKind::NotFound);
    assert_eq!(open(|o| o.append(true), "b"), ErrorKind::NotFound);
    assert_eq!(open(|o| o.write(true).truncate(true), "b"), ErrorKind::NotFound);
    assert_eq!(open(|o| o, "a"), ErrorKind::InvalidInput);
    assert_eq!(open(|o| o.write(true).create_new(true), "a"), ErrorKind::AlreadyExists);
    assert_eq!(kind(File::create_new("a")), ErrorKind::AlreadyExists);
    let mut file = File::create_new("b").unwrap();
    file.write_all(b"12345").unwrap();
    assert_eq!(file.seek(SeekFrom::Current(0)).unwrap(), 5);
    assert_eq!(kind(file.seek(SeekFrom::Start(0))), ErrorKind::Unsupported);
    assert_eq!(kind(file.read(&mut part)), ErrorKind::Unsupported);
    drop(file);

    // Directories.
    fs::create_dir_all("sub/deeper/still").unwrap();
    fs::create_dir_all("/sub/deeper").unwrap();
    assert_eq!(kind(fs::create_dir("sub")), ErrorKind::AlreadyExists);
    assert_eq!(kind(fs::create_dir("none/x")), ErrorKind::NotFound);
    assert_eq!(kind(fs::create_dir("a/x")), ErrorKind::NotADirectory);
    let long = format!("sub/deeper/{}", "n".repeat(56));
    fs::write(&long, "x").unwrap();
    assert_eq!(fs::read(&long).unwrap(), b"x");
    assert_eq!(kind(fs::write(format!("{long}n"), "x")), ErrorKind::InvalidFilename);
    assert_eq!(kind(fs::read("x/".repeat(200))), ErrorKind::InvalidFilename);
    assert_eq!(kind(fs::read("sub")), ErrorKind::IsADirectory);
    assert_eq!(kind(fs::write("sub", "x")), ErrorKind::IsADirectory);
    assert_eq!(kind(fs::read("a/x")), ErrorKind::NotADirectory);
    assert_eq!(kind(fs::read_dir("a")), ErrorKind::NotADirectory);
    assert_eq!(kind(fs::remove_file("sub")), ErrorKind::IsADirectory);
    assert_eq!(kind(fs::remove_dir("a")), ErrorKind::NotADirectory);
    assert_eq!(kind(fs::remove_dir("sub")), ErrorKind::DirectoryNotEmpty);
    let list = |name: &str| {
        let entry = |entry: io::Result<fs::DirEntry>| {
            let entry = entry.unwrap();
            let (path, about) = (entry.path(), entry.metadata().unwrap());
            assert_eq!(fs::metadata(&path).unwrap().len(), about.len());
            (path.to_str().unwrap().to_owned(), about.is_dir())
        };
        let mut entries: Vec<_> = fs::read_dir(name).unwrap().map(entry).collect();
        entries.sort();
        entries
    };
    let expected = [("/a", false), ("/b", false), ("/log", false), ("/sub", true)];
    assert_eq!(list("/"), expected.map(|(name, is)| (name.to_owned(), is)));
    let expected = [(long.clone(), false), ("sub/deeper/still".to_owned(), true)];
    assert_eq!(list("sub/deeper"), expected);
    assert_eq!(fs::canonicalize("./sub//deeper/").unwrap(), Path::new("/sub/deeper"));

    // A new file in the place of an old one.
    fs::rename("a", "b").unwrap();
    assert_eq!(fs::read("b").unwrap(), b"new and more");
    assert_eq!(kind(fs::read("a")), ErrorKind::NotFound);
    fs::rename("b", "b").unwrap();
    fs::rename("b", "sub/b").unwrap();
    assert_eq!(kind(fs::rename("log", "sub")), ErrorKind::IsADirectory);
    assert_eq!(kind(fs::rename("sub/deeper", "log")), ErrorKind::NotADirectory);
    assert_eq!(fs::copy("sub/b", "b").unwrap(), 12);
    assert_eq!(fs::read("b").unwrap(), b"new and more");

    // Nothing leads out.
    for name in ["/../../programs/hello", "..", "../x", "sub/../../x", "a\0b"] {
        assert_eq!(kind(File::open(name)), ErrorKind::InvalidFilename, "{name:?}");
        assert_eq!(kind(File::create(name)), ErrorKind::InvalidFilename, "{name:?}");
        assert_eq!(kind(fs::remove_file(name)), ErrorKind::InvalidFilename, "{name:?}");
        assert_eq!(kind(fs::rename("b", name)), ErrorKind::InvalidFilename, "{name:?}");
    }
    assert_eq!(kind(File::open("/programs/hello")), ErrorKind::NotFound);
    assert_eq!(kind(File::open("")), ErrorKind::NotFound);

    // Threads can do all of this at once, with names of more than one message too.
    thread::scope(|scope| {
        for i in 0..5 {
            scope.spawn(move || {
                let name = format!("sub/{}{i}", "long".repeat(i * 3));
                for round in 0..3 {
                    fs::write(&name, format!("{i} {round}").repeat(20)).unwrap();
                    let read = fs::read_to_string(&name).unwrap();
                    assert_eq!(read, format!("{i} {round}").repeat(20));
                }
                fs::remove_file(&name).unwrap();
            });
        }
    });
    // No slot is lost, neither by success nor by an error.
    for _ in 0..100 {
        assert_eq!(fs::read("b").unwrap().len(), 12);
        assert_eq!(kind(fs::read("none")), ErrorKind::NotFound);
        assert_eq!(fs::read_dir("sub").unwrap().count(), 2);
    }
    let open: Vec<_> = (0..20).map_while(|_| File::open("b").ok()).collect();
    assert!(open.len() >= 7, "{}", open.len());
    assert_eq!(File::open("b").unwrap_err().to_string(), "too many open files");
    drop(open);

    fs::remove_dir_all("sub").unwrap();
    fs::remove_file("b").unwrap();
    assert_eq!(fs::read_dir("/").unwrap().count(), 1);
}

fn no_files() {
    let error = File::open("a").unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Unsupported);
    println!("{error}");
    assert_eq!(kind(fs::write("a", "x")), ErrorKind::Unsupported);
    assert_eq!(kind(fs::read_dir("/")), ErrorKind::Unsupported);
    assert_eq!(kind(fs::exists("a")), ErrorKind::Unsupported);
}

/// The card is pulled out before the line comes.
fn no_card() {
    println!("without the card");
    io::stdin().lines().next().unwrap().unwrap();
    println!("{}", fs::write("a", "x").unwrap_err());
}

fn random() {
    let mut keys = [0; 100];
    match getrandom::fill(&mut keys) {
        Ok(()) => assert!((0..100).any(|i| keys[i] != 0)),
        Err(error) => println!("no random numbers: {error}"),
    }
}

fn read() {
    let mut lines = io::stdin().lock().lines();
    let line = lines.next().unwrap().unwrap();
    println!("got {line:?}");
}

/// With memory tagging that ends the program.
fn freed() {
    let piece = Box::into_raw(Box::new([7usize; 8]));
    // SAFETY: the first line is right, and the second is not.
    let read = unsafe {
        drop(Box::from_raw(piece));
        black_box(piece).cast::<usize>().add(4).read_volatile()
    };
    println!("nobody noticed: {read}");
}

fn overrun() {
    let mut piece = vec![0u8; 48];
    let start = black_box(piece.as_mut_ptr());
    // SAFETY: that is not so, but there is more of the heap.
    unsafe { start.add(48).write_volatile(1) };
    println!("nobody noticed");
}

/// The file that was there stays, whatever ends the program.
fn leave_a_file() {
    fs::write("kept", "old\n").unwrap();
    let mut file = File::create("kept").unwrap();
    file.write_all(&[b'x'; 5000]).unwrap();
    panic!("before the file is complete");
}

/// Until the stack is full.
#[inline(never)]
fn deeper(more: usize) -> usize {
    let here = black_box([more; 64]);
    if more == 0 {
        return 0;
    }
    deeper(more - 1) + here[more % 64]
}

/// Until it is stopped.
fn busy() {
    for _ in 0..7 {
        thread::spawn(|| {
            loop {
                spin_loop()
            }
        });
    }
    println!("all are busy");
    loop {
        spin_loop()
    }
}

/// All memory and all threads that it can get, until it is stopped.
fn take_all() {
    let mut threads = 0;
    let spawn = || {
        let builder = thread::Builder::new().stack_size(1 << 20);
        builder.spawn(|| thread::sleep(Duration::MAX))
    };
    while spawn().is_ok() {
        threads += 1;
    }
    let mut pieces = Vec::with_capacity(1000);
    loop {
        let mut piece = Vec::<u8>::new();
        if piece.try_reserve_exact(16 << 10).is_err() {
            break;
        }
        piece.resize(16 << 10, 1);
        pieces.push(piece);
    }
    println!("{threads} threads, and {} KiB", 16 * pieces.len());
    loop {
        spin_loop()
    }
}

fn net_denied() {
    assert_eq!(kind(TcpStream::connect("10.0.2.2:7")), ErrorKind::PermissionDenied);
    assert_eq!(kind(UdpSocket::bind("0.0.0.0:0")), ErrorKind::PermissionDenied);
    assert_eq!(kind(("gateway.lan", 7).to_socket_addrs()), ErrorKind::PermissionDenied);
}

fn net() {
    // 1. DNS via ToSocketAddrs.
    let addrs: Vec<SocketAddr> = ("gateway.lan", 7).to_socket_addrs().unwrap().collect();
    assert_eq!(addrs, vec!["10.0.2.2:7".parse().unwrap()]);
    assert!(("missing.lan", 7).to_socket_addrs().is_err());

    // 2. Outbound TCP via hostname (DNS + connect), peek, read/write, clone across threads, and RST.
    let mut stream = TcpStream::connect("gateway.lan:7").unwrap();
    assert_eq!(stream.peer_addr().unwrap(), "10.0.2.2:7".parse().unwrap());
    assert!(stream.local_addr().unwrap().port() >= 49152);
    let msg = b"hello std tcp client!";
    stream.write_all(msg).unwrap();
    let mut peeked = [0u8; 5];
    assert_eq!(stream.peek(&mut peeked).unwrap(), 5);
    assert_eq!(&peeked, b"hello");
    let mut got = vec![0u8; msg.len()];
    stream.read_exact(&mut got).unwrap();
    assert_eq!(got, msg);

    let mut cloned = stream.try_clone().unwrap();
    let handle = thread::spawn(move || {
        cloned.write_all(b"from thread").unwrap();
        let mut buf = [0u8; 11];
        cloned.read_exact(&mut buf).unwrap();
        buf
    });
    assert_eq!(&handle.join().unwrap(), b"from thread");
    drop(stream);

    assert_eq!(kind(TcpStream::connect("10.0.2.2:9")), ErrorKind::ConnectionRefused);
    let gw: SocketAddr = "10.0.2.2:7".parse().unwrap();
    assert_eq!(kind(TcpStream::connect_timeout(&gw, Duration::ZERO)), ErrorKind::InvalidInput);
    let mut timed = TcpStream::connect_timeout(&gw, Duration::from_secs(5)).unwrap();
    timed.write_all(b"ok").unwrap();
    let mut two = [0u8; 2];
    timed.read_exact(&mut two).unwrap();
    assert_eq!(&two, b"ok");
    drop(timed);

    // 3. UDP: bind, broadcast gating, >32B send_to/peek_from/recv_from, nonblocking/timeout, connect.
    assert_eq!(kind(UdpSocket::bind("10.0.2.15:0")), ErrorKind::AddrNotAvailable);
    let sock = UdpSocket::bind("0.0.0.0:0").unwrap();
    assert!(sock.local_addr().unwrap().port() >= 49152);
    assert_eq!(kind(sock.send_to(b"bc", "255.255.255.255:9")), ErrorKind::PermissionDenied);

    let ntp_like: Vec<u8> = (0..48u8).map(|i| i.wrapping_mul(13) ^ 0x23).collect();
    assert_eq!(sock.send_to(&ntp_like, gw).unwrap(), 48);
    let mut p = [0u8; 8];
    let (pn, pfrom) = sock.peek_from(&mut p).unwrap();
    assert_eq!((pn, pfrom), (8, gw));
    assert_eq!(&p, &ntp_like[..8]);
    let mut buf = [0u8; 64];
    let (n, from) = sock.recv_from(&mut buf).unwrap();
    assert_eq!((n, from), (48, gw));
    assert_eq!(&buf[..48], &ntp_like[..]);

    sock.set_nonblocking(true).unwrap();
    assert_eq!(kind(sock.recv_from(&mut buf)), ErrorKind::WouldBlock);
    sock.set_nonblocking(false).unwrap();
    sock.set_read_timeout(Some(Duration::from_millis(5))).unwrap();
    assert_eq!(kind(sock.recv_from(&mut buf)), ErrorKind::WouldBlock);
    sock.set_read_timeout(None).unwrap();

    sock.connect("gateway.lan:7").unwrap();
    assert_eq!(sock.peer_addr().unwrap(), gw);
    let sock2 = sock.try_clone().unwrap();
    assert_eq!(sock2.send(b"connected udp!").unwrap(), 14);
    let mut cp = [0u8; 9];
    assert_eq!(sock.peek(&mut cp).unwrap(), 9);
    assert_eq!(&cp, b"connected");
    let cn = sock.recv(&mut buf).unwrap();
    assert_eq!(&buf[..cn], b"connected udp!");
    drop(sock2);
    drop(sock);

    // 4. Verify no slot leaks across repeated client operations.
    for _ in 0..10 {
        let a: Vec<_> = ("gateway.lan", 7).to_socket_addrs().unwrap().collect();
        assert_eq!(a, vec![gw]);
        let s = UdpSocket::bind("0.0.0.0:0").unwrap();
        assert_eq!(s.send_to(b"ping", gw).unwrap(), 4);
        assert_eq!(s.recv_from(&mut buf).unwrap().0, 4);
    }
}
