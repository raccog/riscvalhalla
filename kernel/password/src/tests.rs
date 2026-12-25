//! Published results, and those of Python's hashlib for lengths around those of a block.

use std::format;
use std::string::String;
use std::vec::Vec;

use super::*;

fn hex(hash: Hash) -> String {
    hash.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[test]
fn hashes() {
    // FIPS 180-4's examples.
    for (text, expected) in [
        (
            "",
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
        ),
        (
            "abc",
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
        ),
        (
            "abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq",
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1",
        ),
    ] {
        assert_eq!(hex(sha256(&[text.as_bytes()])), expected);
    }
    // Of 0, 1, 2 and so on, all lengths up to 200, one after the other.
    let bytes: Vec<u8> = (0..200).collect();
    let all = (0..=200).map(|length| sha256(&[&bytes[..length]]));
    let all: Vec<u8> = all.flatten().collect();
    let expected = "64ef7c229fce2408b5336b6a542fea0e078c3a87d2da85cb3fc52e2008b65021";
    assert_eq!(hex(sha256(&[&all])), expected);
    // In parts.
    for at in 0..=200 {
        let (start, end) = bytes.split_at(at);
        assert_eq!(sha256(&[start, end]), sha256(&[&bytes]));
    }
}

/// RFC 4231, cases 1, 2 and 6.
#[test]
fn authenticates() {
    let long = "Test Using Larger Than Block-Size Key - Hash Key First";
    for (key, text, expected) in [
        (
            &[0x0b; 20][..],
            "Hi There",
            "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7",
        ),
        (
            b"Jefe",
            "what do ya want for nothing?",
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843",
        ),
        (
            &[0xaa; 131],
            long,
            "60e431591ee0b67f0d8a26aacbf5b77f8e0bc6213728c5140546040f0ee37f54",
        ),
    ] {
        assert_eq!(hex(Hmac::new(key).of(&[text.as_bytes()])), expected);
    }
}

/// RFC 7914, of which these are the first halves, and the usual ones of RFC 6070 with SHA-256.
#[test]
fn stretches() {
    for (password, salt, rounds, expected) in [
        (
            "passwd",
            "salt",
            1,
            "55ac046e56e3089fec1691c22544b605f94185216dde0465e68b9d57c20dacbc",
        ),
        (
            "Password",
            "NaCl",
            80000,
            "4ddcd8f60b98be21830cee5ef22701f9641a4418d04c0414aeff08876b34ab56",
        ),
        (
            "password",
            "salt",
            1,
            "120fb6cffcf8b32c43e7225256c4f837a86548c92ccc35480805987cb70be17b",
        ),
        (
            "password",
            "salt",
            4096,
            "c5e478d59288c841aa530db6845c4c8d962893a001ce4e11a4963873aa98134a",
        ),
    ] {
        let hash = pbkdf2(password.as_bytes(), salt.as_bytes(), rounds);
        assert_eq!(hex(hash), expected);
    }
}

#[test]
fn knows_the_password() {
    let kept = Kept::new(b"one that is long enough", *b"sixteen bytes of");
    assert!(kept.is(b"one that is long enough"));
    for wrong in ["", "one that is long enough ", "one that is long enougH"] {
        assert!(!kept.is(wrong.as_bytes()));
    }
    // Any bit of the hash counts.
    for bit in 0..256 {
        let mut other = kept;
        other.hash[bit / 8] ^= 1 << (bit % 8);
        assert!(!other.is(b"one that is long enough"));
    }
}
