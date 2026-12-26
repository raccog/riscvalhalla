//! Against the client of `sunset`, and against one of our own that breaks the protocol. How the server
//! gets on with OpenSSH is in tests/soc/ssh_test.py.

mod rough;

use password::Sha256;
use rough::{Rough, string};
use sunset::ed25519_dalek::SigningKey;
use sunset::{ChanData, ChanHandle, CliEvent, CliSessionExit, Client, Event, Runner};

use crate::public_key::{PublicKey, hash_to_text, parse_line, to_binary};
use crate::{
    ATTEMPTS, BUFFER, Ended, HostKey, LONGEST_COMMAND, Session, fingerprint, host_key, host_key_of,
};

/// So that a failure comes again.
struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ z >> 30).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ z >> 27).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ z >> 31
    }

    fn below(&mut self, end: usize) -> usize {
        (self.next() % end as u64) as usize
    }

    fn bytes(&mut self, count: usize) -> Vec<u8> {
        (0..count).map(|_| self.next() as u8).collect()
    }
}

fn user_key(number: u8) -> SigningKey {
    SigningKey::from_bytes(&[number; 32])
}

fn public(key: &SigningKey) -> PublicKey {
    key.verifying_key().to_bytes()
}

/// With a server that lets in key 1.
fn with_session<T>(test: impl FnOnce(&mut Session) -> T) -> T {
    let (mut input, mut output) = ([0; BUFFER], [0; BUFFER]);
    let allowed = [public(&user_key(9)), public(&user_key(1))];
    let host_key = host_key(&[5; 32]);
    test(&mut Session::new(
        &mut input,
        &mut output,
        &host_key,
        &allowed,
    ))
}

/// Gives it all of this, as the server program would, and returns what it says.
fn give(session: &mut Session, mut bytes: &[u8]) -> Result<Vec<u8>, Ended> {
    let mut said = Vec::new();
    loop {
        session.advance()?;
        let count = session.to_send().len();
        said.extend_from_slice(session.to_send());
        session.sent(count);
        let taken = match session.can_receive() {
            true => session.receive(&bytes[..bytes.len().min(32)])?,
            false => 0,
        };
        bytes = &bytes[taken..];
        if taken == 0 && count == 0 {
            return Ok(said);
        }
    }
}

/// `sunset` as a client that tries these keys in turn, and may try passwords.
struct Visitor {
    runner: Runner<'static, Client>,
    keys: Vec<SigningKey>,
    passwords: usize,
    wants: Wants,
    logged_in: bool,
    channel: Option<ChanHandle>,
    status: Option<u32>,
}

#[derive(Clone, Copy)]
enum Wants {
    Shell,
    Command(&'static str),
    Subsystem,
}

impl Visitor {
    fn new(keys: &[u8]) -> Self {
        Self {
            runner: Runner::new_client(vec![0; 20_000].leak(), vec![0; 20_000].leak()),
            keys: keys.iter().rev().map(|&number| user_key(number)).collect(),
            passwords: 0,
            wants: Wants::Shell,
            logged_in: false,
            channel: None,
            status: None,
        }
    }

    fn advance(&mut self) -> sunset::Result<()> {
        loop {
            let mut is_new = false;
            match self.runner.progress()? {
                Event::None => return Ok(()),
                Event::Cli(CliEvent::Hostkey(request)) => request.accept()?,
                Event::Cli(CliEvent::Username(request)) => request.username("anyone")?,
                Event::Cli(CliEvent::Pubkey(request)) => match self.keys.pop() {
                    Some(key) => request.pubkey(HostKey::Ed25519(key))?,
                    None => request.skip()?,
                },
                Event::Cli(CliEvent::Password(request)) => match self.passwords.checked_sub(1) {
                    Some(left) => {
                        self.passwords = left;
                        request.password("letmein")?;
                    }
                    None => request.skip()?,
                },
                Event::Cli(CliEvent::Authenticated) => {
                    self.logged_in = true;
                    is_new = true;
                }
                Event::Cli(CliEvent::SessionOpened(mut opened)) => match self.wants {
                    Wants::Shell => opened.shell()?,
                    Wants::Command(command) => opened.exec(command)?,
                    Wants::Subsystem => opened.subsystem("sftp")?,
                },
                Event::Cli(CliEvent::SessionExit(CliSessionExit::Status(status))) => {
                    self.status = Some(status);
                }
                _ => {}
            }
            if is_new {
                self.channel = Some(self.runner.open_client_session()?);
            }
        }
    }

    /// Until neither has anything to say.
    fn talk_to(&mut self, session: &mut Session) -> Result<(), Ended> {
        loop {
            // One that has no more keys gives up, but the server is not to notice that by more than
            // the silence.
            let _ = self.advance();
            let bytes = self.runner.output_buf().to_vec();
            self.runner.consume_output(bytes.len());
            let said = give(session, &bytes)?;
            let mut rest = &said[..];
            while !rest.is_empty() {
                let taken = self.runner.input(rest).unwrap_or(rest.len());
                rest = &rest[taken..];
                if self.advance().is_err() {
                    break;
                }
            }
            if bytes.is_empty() && said.is_empty() {
                return Ok(());
            }
        }
    }
}

#[test]
fn the_right_key_gets_a_shell() {
    with_session(|session| {
        let mut visitor = Visitor::new(&[1]);
        assert_eq!(visitor.talk_to(session), Ok(()));
        assert!(session.has_shell() && visitor.logged_in);

        let channel = visitor.channel.as_ref().unwrap();
        let mut bytes = [0; 32];
        assert_eq!(session.read(&mut bytes), Ok(None));
        let sent = visitor
            .runner
            .write_channel(channel, ChanData::Normal, b"help\r");
        assert_eq!(sent.unwrap(), 5);
        assert_eq!(session.write(b"> "), Ok(2));
        assert_eq!(visitor.talk_to(session), Ok(()));
        assert_eq!(session.read(&mut bytes), Ok(Some(5)));
        assert_eq!(&bytes[..5], b"help\r");
        let channel = visitor.channel.as_ref().unwrap();
        let count = visitor
            .runner
            .read_channel(channel, ChanData::Normal, &mut bytes);
        assert_eq!(&bytes[..count.unwrap()], b"> ");
    });
}

/// A program has 64 KiB of stack. This has the client's part in it too, and the target needs about as
/// much as the host.
#[test]
fn a_login_fits_into_the_stack() {
    let size = std::env::var("SSH_TEST_STACK").map_or(64, |size| size.parse().unwrap());
    let login = || {
        with_session(|session| {
            assert_eq!(Visitor::new(&[1]).talk_to(session), Ok(()));
            assert!(session.has_shell());
        });
    };
    let thread = std::thread::Builder::new().stack_size(size << 10);
    thread.spawn(login).unwrap().join().unwrap();
}

#[test]
fn exit_has_a_status() {
    with_session(|session| {
        let mut visitor = Visitor::new(&[1]);
        assert_eq!(visitor.talk_to(session), Ok(()));
        assert_eq!(session.exit(3), Ok(true));
        assert_eq!(session.write(b"more"), Err(Ended));
        assert_eq!(visitor.talk_to(session), Ok(()));
        assert_eq!(visitor.status, Some(3));
    });
}

/// More than fits into any window, both ways, and the shell reads 32 bytes at a time.
#[test]
fn much_goes_through_unchanged() {
    with_session(|session| {
        let mut visitor = Visitor::new(&[1]);
        assert_eq!(visitor.talk_to(session), Ok(()));
        let sent = Random(3).bytes(100_000);
        let (mut there, mut back) = (Vec::new(), Vec::new());
        let (mut typed, mut echoed) = (0, 0);
        while back.len() < sent.len() {
            let channel = visitor.channel.as_ref().unwrap();
            let more = &sent[typed..];
            let count = visitor
                .runner
                .write_channel(channel, ChanData::Normal, more);
            typed += count.unwrap();
            assert_eq!(visitor.talk_to(session), Ok(()));
            let mut bytes = [0; 32];
            while let Some(count) = session.read(&mut bytes).unwrap() {
                there.extend_from_slice(&bytes[..count]);
            }
            echoed += session.write(&there[echoed..]).unwrap();
            assert_eq!(visitor.talk_to(session), Ok(()));
            let channel = visitor.channel.as_ref().unwrap();
            let mut bytes = [0; 5000];
            while visitor.runner.read_channel_ready().is_some() {
                let count = visitor
                    .runner
                    .read_channel(channel, ChanData::Normal, &mut bytes);
                back.extend_from_slice(&bytes[..count.unwrap()]);
            }
        }
        assert!(there == sent && back == sent);
    });
}

#[test]
fn others_are_refused() {
    with_session(|session| {
        let mut visitor = Visitor::new(&[2, 3]);
        visitor.passwords = 2;
        assert_eq!(visitor.talk_to(session), Ok(()));
        assert!(!visitor.logged_in && !session.logged_in && !session.has_shell());
        assert!(session.failed >= 2);
    });
}

#[test]
fn the_attempts_are_counted() {
    for (wrong, has_shell) in [(ATTEMPTS - 1, true), (ATTEMPTS, false)] {
        with_session(|session| {
            let mut keys = vec![2; wrong];
            keys.push(1);
            let ended = Visitor::new(&keys).talk_to(session);
            assert_eq!(ended.is_ok(), has_shell);
            assert_eq!(session.has_shell(), has_shell);
        });
    }
}

/// The end of what a visitor sends is not the end of the visit, and what was sent before it comes first.
#[test]
fn a_command_and_its_input() {
    for command in [
        "",
        "put a",
        core::str::from_utf8(&[b'x'; LONGEST_COMMAND]).unwrap(),
    ] {
        with_session(|session| {
            let mut visitor = Visitor::new(&[1]);
            visitor.wants = Wants::Command(command.to_owned().leak());
            assert_eq!(visitor.talk_to(session), Ok(()));
            assert!(session.has_shell());
            assert_eq!(session.command(), Some(command.as_bytes()));

            let channel = visitor.channel.as_ref().unwrap();
            let sent = (visitor.runner).write_channel(channel, ChanData::Normal, b"a\x03\0");
            assert_eq!(sent.unwrap(), 3);
            assert_eq!(visitor.talk_to(session), Ok(()));
            let mut bytes = [0; 32];
            assert_eq!(session.read(&mut bytes), Ok(Some(3)));
            assert_eq!(&bytes[..3], b"a\x03\0");
            assert_eq!(session.read(&mut bytes), Ok(None));
            let channel = visitor.channel.as_ref().unwrap();
            visitor.runner.channel_send_eof(channel).unwrap();
            assert_eq!(visitor.talk_to(session), Ok(()));
            assert_eq!(session.read(&mut bytes), Ok(Some(0)));
            assert!(!session.has_left());
            assert_eq!(session.write(b"done"), Ok(4));
            assert_eq!(visitor.talk_to(session), Ok(()));
            let channel = visitor.channel.as_ref().unwrap();
            let count = (visitor.runner).read_channel(channel, ChanData::Normal, &mut bytes);
            assert_eq!(&bytes[..count.unwrap()], b"done");

            let channel = visitor.channel.take().unwrap();
            visitor.runner.channel_done(channel).unwrap();
            assert_eq!(visitor.talk_to(session), Ok(()));
            assert!(session.has_left());
        });
    }
}

#[test]
fn others_than_a_shell_are_refused() {
    let long = core::str::from_utf8(&[b'x'; LONGEST_COMMAND + 1]).unwrap();
    for wants in [Wants::Command(long.to_owned().leak()), Wants::Subsystem] {
        with_session(|session| {
            let mut visitor = Visitor::new(&[1]);
            visitor.wants = wants;
            let _ = visitor.talk_to(session);
            assert!(visitor.logged_in && !session.has_shell());
        });
    }
}

/// By our own client too, or the tests below would show nothing.
#[test]
fn rough_can_log_in() {
    with_session(|session| {
        let mut rough = Rough::connect(session);
        give(session, &rough.log_in(&user_key(1), 0)).unwrap();
        assert!(session.logged_in);
        give(session, &rough.open_shell()).unwrap();
        assert!(session.has_shell());
    });
}

#[test]
fn the_signature_counts() {
    for damage in [1, 0x80] {
        with_session(|session| {
            let mut rough = Rough::connect(session);
            let _ = give(session, &rough.log_in(&user_key(1), damage));
            let _ = give(session, &rough.open_shell());
            assert!(!session.logged_in && !session.has_shell());
        });
    }
    // The key alone, as when asking whether it would do.
    with_session(|session| {
        let mut rough = Rough::connect(session);
        let _ = give(session, &rough.ask_about(&public(&user_key(1))));
        let _ = give(session, &rough.open_shell());
        assert!(!session.logged_in && !session.has_shell());
    });
    // One made for another connection.
    with_session(|session| {
        let mut rough = Rough::connect(session);
        rough.session_id[0] ^= 1;
        let _ = give(session, &rough.log_in(&user_key(1), 0));
        let _ = give(session, &rough.open_shell());
        assert!(!session.logged_in && !session.has_shell());
    });
}

/// Someone who has not logged in cannot say that they have, nor open anything.
#[test]
fn nothing_goes_before_the_login() {
    with_session(|session| {
        let mut rough = Rough::connect(session);
        // USERAUTH_SUCCESS is for the server to say.
        let _ = give(session, &rough.packet(&[52]));
        let _ = give(session, &rough.open_shell());
        assert!(!session.logged_in && !session.has_shell());
    });
    with_session(|session| {
        let mut rough = Rough::connect(session);
        let _ = give(session, &rough.open_shell());
        assert!(session.channel.is_none() && !session.has_shell());
    });
}

/// How many connections each of the tests below makes. `SSH_TEST_COUNT` makes it more.
fn connections() -> u64 {
    let count = std::env::var("SSH_TEST_COUNT").map(|count| count.parse().unwrap());
    count.unwrap_or(1000)
}

/// In threads, as the cryptography is slow without optimization.
fn for_each_seed(test: impl Fn(&mut Random) + Sync) {
    let threads = std::thread::available_parallelism().map_or(4, |count| count.get() as u64);
    std::thread::scope(|scope| {
        for first in 0..threads {
            let test = &test;
            scope.spawn(move || {
                for seed in (first..connections()).step_by(threads as usize) {
                    test(&mut Random(seed));
                }
            });
        }
    });
}

/// Damages it in up to three places.
fn damage(random: &mut Random, bytes: &mut Vec<u8>) {
    for _ in 0..=random.below(3) {
        let at = random.below(bytes.len() + 1);
        let end = (at + random.below(9)).min(bytes.len());
        match random.below(6) {
            0 => bytes.truncate(at),
            1 => drop(bytes.drain(at..end)),
            2 => {
                let count = random.below(40);
                bytes.splice(at..at, random.bytes(count));
            }
            // Lengths are of four bytes.
            3 if at + 4 <= bytes.len() => {
                let length = [0, 1, 0x7fff_ffff, 0x8000_0000, u32::MAX, 35000][random.below(6)];
                bytes[at..at + 4].copy_from_slice(&length.to_be_bytes());
            }
            _ => bytes[at..end]
                .iter_mut()
                .for_each(|byte| *byte ^= random.next() as u8),
        }
    }
}

#[test]
fn random_bytes_do_no_harm() {
    for_each_seed(|random| {
        with_session(|session| {
            let count = random.below(6000);
            let mut bytes = random.bytes(count);
            if random.below(2) == 0 {
                bytes.splice(0..0, *b"SSH-2.0-x\r\n");
            }
            let _ = give(session, &bytes);
            assert!(!session.logged_in);
        });
    });
}

/// Damaged before there is any encryption.
#[test]
fn damaged_beginnings_do_no_harm() {
    for_each_seed(|random| {
        with_session(|session| {
            let mut bytes = rough::beginning(&random.bytes(32).try_into().unwrap()).0;
            damage(random, &mut bytes);
            let _ = give(session, &bytes);
            assert!(!session.logged_in);
        });
    });
}

/// Packets that are encrypted as they should be and damaged inside, before the login and after it.
#[test]
fn damaged_packets_do_no_harm() {
    for_each_seed(|random| {
        with_session(|session| {
            let mut rough = Rough::connect(session);
            let is_in = random.below(2) == 0;
            if is_in {
                give(session, &rough.log_in(&user_key(1), 0)).unwrap();
                give(session, &rough.open_shell()).unwrap();
                assert!(session.has_shell());
            }
            for _ in 0..8 {
                let mut payload = match random.below(4) {
                    0 => {
                        let count = random.below(300);
                        random.bytes(count)
                    }
                    _ => rough.any_payload(random),
                };
                if random.below(4) != 0 {
                    damage(random, &mut payload);
                }
                let sent = rough.packet(&payload);
                if give(session, &sent).is_err() {
                    break;
                }
                let _ = session.read(&mut [0; 32]);
                let _ = session.write(b"text");
            }
            assert!(is_in || !session.logged_in);
        });
    });
}

#[test]
fn keys_as_openssh_writes_them() {
    // Made with ssh-keygen, which also said the fingerprint.
    let line = include_str!("tests/example.pub");
    let print = include_str!("tests/example.fingerprint").trim_ascii();
    let key = parse_line(line).unwrap();
    let mut hash = Sha256::new();
    hash.add(&to_binary(&key));
    assert_eq!(hash_to_text(&hash.finish()), *print.as_bytes());

    let words: Vec<_> = line.split_whitespace().collect();
    assert_eq!(parse_line(&format!("{} {}", words[0], words[1])), Ok(key));
    for wrong in [
        "".to_string(),
        "ssh-ed25519".to_string(),
        format!("ssh-rsa {}", words[1]),
        format!("ssh-ed25519 {}", &words[1][1..]),
        format!("ssh-ed25519 {}=", &words[1][1..]),
        format!("ssh-ed25519 B{}", &words[1][1..]),
    ] {
        assert!(parse_line(&wrong).is_err(), "{wrong}");
    }
}

#[test]
fn the_host_key_is_that_of_the_secret() {
    let print = |byte| fingerprint(&host_key_of(&[byte; 32]));
    assert_eq!(print(1), print(1));
    assert_ne!(print(1), print(2));
    // Not of the secret itself, which would show in what is signed with it.
    assert_ne!(print(1), fingerprint(&host_key(&[1; 32])));
}

#[test]
fn strings_have_their_length() {
    assert_eq!(string(b"ab"), b"\0\0\0\x02ab");
}
