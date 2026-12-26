//! A client that says what it is told to, right or wrong, in packets that are encrypted as they should
//! be. So this gets past the checksum, as any stranger can who follows the protocol that far.

use chacha20::ChaCha20;
use chacha20::cipher::{KeyIvInit, StreamCipher, StreamCipherSeek};
use password::Sha256;
use poly1305::Poly1305;
use poly1305::universal_hash::KeyInit;
use sunset::ed25519_dalek::{Signer, SigningKey};
use x25519_dalek::{X25519_BASEPOINT_BYTES, x25519};

use super::{Random, give};
use crate::Session;
use crate::public_key::{PublicKey, to_binary};

const VERSION: &[u8] = b"SSH-2.0-rough";
const CIPHER: &[u8] = b"chacha20-poly1305@openssh.com";

pub fn string(bytes: &[u8]) -> Vec<u8> {
    [&(bytes.len() as u32).to_be_bytes(), bytes].concat()
}

/// A number as the protocol has it, without zeros before it but for one where it would be negative.
fn number(bytes: &[u8]) -> Vec<u8> {
    let zeros = bytes.iter().take_while(|&&byte| byte == 0).count();
    let mut digits = bytes[zeros..].to_vec();
    if digits.first().is_some_and(|&byte| byte >= 0x80) {
        digits.insert(0, 0);
    }
    string(&digits)
}

/// The length before it, and the padding after.
fn frame(payload: &[u8], counted: usize) -> Vec<u8> {
    let padding = 4 + 7 - (payload.len() + 1 + 4 + counted - 1) % 8;
    let length = (1 + payload.len() + padding) as u32;
    [
        &length.to_be_bytes()[..],
        &[padding as u8][..],
        payload,
        &vec![0; padding],
    ]
    .concat()
}

fn hello() -> Vec<u8> {
    let lists = [
        b"curve25519-sha256",
        &b"ssh-ed25519"[..],
        CIPHER,
        CIPHER,
        b"hmac-sha2-256",
        b"hmac-sha2-256",
        b"none",
        b"none",
        b"",
        b"",
    ];
    let mut payload = vec![20];
    payload.extend([7; 16]);
    payload.extend(lists.iter().flat_map(|list| string(list)));
    payload.extend([0; 5]);
    payload
}

/// All up to the encryption, with this as the secret of the key exchange, whose public part comes too.
pub fn beginning(secret: &[u8; 32]) -> (Vec<u8>, [u8; 32]) {
    let public = x25519(*secret, X25519_BASEPOINT_BYTES);
    let sent = [
        VERSION,
        b"\r\n",
        &frame(&hello(), 4),
        &frame(&[&[30], &string(&public)[..]].concat(), 4),
        &frame(&[21], 4),
    ];
    (sent.concat(), public)
}

pub struct Rough {
    /// For the content, and for the length.
    keys: [[u8; 32]; 2],
    sequence: u32,
    pub session_id: [u8; 32],
}

impl Rough {
    /// The host key is not checked.
    pub fn connect(session: &mut Session) -> Self {
        let secret = [3; 32];
        let (sent, public) = beginning(&secret);
        let said = give(session, &sent).unwrap();
        let line = said.iter().position(|&byte| byte == b'\n').unwrap();
        let version = said[..line].trim_ascii_end();
        let mut rest = &said[line + 1..];
        let mut packet = || {
            let length = u32::from_be_bytes(rest[..4].try_into().unwrap()) as usize;
            let payload = &rest[5..4 + length - usize::from(rest[4])];
            rest = &rest[4 + length..];
            payload
        };
        let their_hello = packet();
        let mut answer = packet();
        assert_eq!((their_hello[0], answer[0]), (20, 31));
        answer = &answer[1..];
        let mut part = || {
            let end = 4 + u32::from_be_bytes(answer[..4].try_into().unwrap()) as usize;
            let part = &answer[4..end];
            answer = &answer[end..];
            part
        };
        let (host_key, their_public) = (part(), part());

        let shared = number(&x25519(secret, their_public.try_into().unwrap()));
        let mut hash = Sha256::new();
        for part in [
            VERSION,
            version,
            &hello(),
            their_hello,
            host_key,
            &public,
            their_public,
        ] {
            hash.add(&string(part));
        }
        hash.add(&shared);
        let session_id = hash.finish();
        let key = |last: &[&[u8]]| {
            let mut hash = Sha256::new();
            hash.add(&shared);
            hash.add(&session_id);
            last.iter().for_each(|part| hash.add(part));
            hash.finish()
        };
        let first = key(&[b"C", &session_id]);
        let mut rough = Self {
            keys: [first, key(&[&first])],
            sequence: 3,
            session_id,
        };
        let request = rough.packet(&[&[5], &string(b"ssh-userauth")[..]].concat());
        give(session, &request).unwrap();
        rough
    }

    pub fn packet(&mut self, payload: &[u8]) -> Vec<u8> {
        let mut nonce = [0; 12];
        nonce[8..].copy_from_slice(&self.sequence.to_be_bytes());
        self.sequence += 1;
        let [content, length] = self
            .keys
            .map(|key| ChaCha20::new(&key.into(), &nonce.into()));
        let (mut content, mut length) = (content, length);
        let mut bytes = frame(payload, 0);
        length.apply_keystream(&mut bytes[..4]);
        let mut once = [0; 32];
        content.apply_keystream(&mut once);
        content.seek(64);
        content.apply_keystream(&mut bytes[4..]);
        let tag = Poly1305::new(&once.into()).compute_unpadded(&bytes);
        bytes.extend_from_slice(tag.as_slice());
        bytes
    }

    fn login(&self, key: &PublicKey, signed: bool) -> Vec<u8> {
        let mut payload = vec![50];
        for part in [&b"me"[..], b"ssh-connection", b"publickey"] {
            payload.extend(string(part));
        }
        payload.push(signed.into());
        payload.extend(string(b"ssh-ed25519"));
        payload.extend(string(&to_binary(key)));
        payload
    }

    fn signed_login(&self, key: &SigningKey, damage: u8) -> Vec<u8> {
        let mut payload = self.login(&key.verifying_key().to_bytes(), true);
        let message = [string(&self.session_id), payload.clone()].concat();
        let mut signature = key.sign(&message).to_bytes();
        signature[40] ^= damage;
        let named = [string(b"ssh-ed25519"), string(&signature)].concat();
        payload.extend(string(&named));
        payload
    }

    /// The signature is wrong if `damage` is not 0.
    pub fn log_in(&mut self, key: &SigningKey, damage: u8) -> Vec<u8> {
        let payload = self.signed_login(key, damage);
        self.packet(&payload)
    }

    pub fn ask_about(&mut self, key: &PublicKey) -> Vec<u8> {
        let payload = self.login(key, false);
        self.packet(&payload)
    }

    fn opening() -> Vec<u8> {
        let numbers = [0, 1 << 20, 32768_u32].map(u32::to_be_bytes).concat();
        [&[90], &string(b"session")[..], &numbers].concat()
    }

    fn request(name: &[u8], rest: &[u8]) -> Vec<u8> {
        [&[98, 0, 0, 0, 0], &string(name)[..], &[1], rest].concat()
    }

    pub fn open_shell(&mut self) -> Vec<u8> {
        let opening = self.packet(&Self::opening());
        [opening, self.packet(&Self::request(b"shell", b""))].concat()
    }

    /// One of all kinds that a client may send, or a server.
    pub fn any_payload(&self, random: &mut Random) -> Vec<u8> {
        let me = SigningKey::from_bytes(&[2; 32]);
        let zero = [0; 4];
        match random.below(16) {
            0 => hello(),
            1 => [&[30], &string(&random.bytes(32))[..]].concat(),
            2 => vec![21],
            3 => [&[5], &string(b"ssh-connection")[..]].concat(),
            4 => self.signed_login(&me, 0),
            5 => self.login(&me.verifying_key().to_bytes(), false),
            6 => {
                let mut payload = vec![50];
                for part in [&b"me"[..], b"ssh-connection", b"password"] {
                    payload.extend(string(part));
                }
                [payload, vec![0], string(b"letmein")].concat()
            }
            7 => Self::opening(),
            8 => {
                let sizes = [80, 24, 0, 0_u32].map(u32::to_be_bytes).concat();
                let rest = [string(b"xterm"), sizes, string(&[53, 0, 0, 0, 1, 0])].concat();
                Self::request(b"pty-req", &rest)
            }
            9 => Self::request(b"exec", &string(b"caps")),
            10 => [&[94], &zero[..], &string(b"help\r")].concat(),
            11 => [&[93], &zero[..], &random.bytes(4)].concat(),
            12 => [&[96 + random.below(2) as u8], &zero[..]].concat(),
            13 => [&[80], &string(b"keepalive@openssh.com")[..], &[1]].concat(),
            14 => [&[1], &[0, 0, 0, 11][..], &string(b"bye"), &string(b"")].concat(),
            _ => vec![random.next() as u8],
        }
    }
}
