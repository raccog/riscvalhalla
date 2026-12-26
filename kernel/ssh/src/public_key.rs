//! Public keys as OpenSSH writes them. The server's build.rs has this file too.

/// Of Ed25519, the only kind that may log in.
pub type PublicKey = [u8; 32];

/// What a key begins with in its binary form: its type and its length, both with a length before them.
const START: &[u8; 19] = b"\0\0\0\x0bssh-ed25519\0\0\0\x20";
const LENGTH: usize = START.len() + 32;

const DIGITS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub fn to_binary(key: &PublicKey) -> [u8; LENGTH] {
    let mut binary = [0; LENGTH];
    binary[..START.len()].copy_from_slice(START);
    binary[START.len()..].copy_from_slice(key);
    binary
}

/// A line of a file such as `id_ed25519.pub`: the type, the key in base 64, and maybe a comment.
pub fn parse_line(line: &str) -> Result<PublicKey, &'static str> {
    let mut words = line.split_ascii_whitespace();
    if words.next() != Some("ssh-ed25519") {
        return Err("only public keys of the type ssh-ed25519 can log in");
    }
    let wrong = "the key is damaged";
    let text = words.next().ok_or(wrong)?.as_bytes();
    let mut binary = [0; LENGTH];
    // A multiple of three bytes, so there is no padding.
    const { assert!(LENGTH.is_multiple_of(3)) };
    if text.len() != LENGTH / 3 * 4 {
        return Err(wrong);
    }
    for (bytes, digits) in binary.chunks_mut(3).zip(text.chunks(4)) {
        let mut bits = 0;
        for digit in digits {
            let value = DIGITS.iter().position(|one| one == digit).ok_or(wrong)?;
            bits = bits << 6 | value as u32;
        }
        bytes.copy_from_slice(&bits.to_be_bytes()[1..]);
    }
    let key = binary.strip_prefix(START).ok_or(wrong)?;
    Ok(key.try_into().unwrap())
}

/// In base 64 without padding, as `ssh` shows the SHA-256 of a key.
pub fn hash_to_text(hash: &[u8; 32]) -> [u8; 43] {
    let mut text = [0; 43];
    for (digits, bytes) in text.chunks_mut(4).zip(hash.chunks(3)) {
        let mut all = [0; 4];
        all[1..=bytes.len()].copy_from_slice(bytes);
        let bits = u32::from_be_bytes(all);
        for (i, digit) in digits.iter_mut().enumerate() {
            *digit = DIGITS[(bits >> (18 - 6 * i)) as usize % 64];
        }
    }
    text
}
