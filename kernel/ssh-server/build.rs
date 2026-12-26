//! Puts the public keys of those who may log in into the server. `make kernel SSH_KEYS=...` says in
//! which files they are.

use std::fmt::Write;

#[path = "../program/link.rs"]
mod link;
#[allow(dead_code)]
#[path = "../ssh/src/public_key.rs"]
mod public_key;

fn main() {
    link::main();
    // The names of all functions would be 1.7 MB, for which the kernel's image has no room.
    println!("cargo:rustc-link-arg-bins=--strip-all");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=../ssh/src/public_key.rs");
    println!("cargo:rerun-if-env-changed=SSH_KEYS");
    let files = std::env::var("SSH_KEYS").unwrap_or_default();
    let mut keys = String::new();
    for file in files.split_ascii_whitespace() {
        println!("cargo:rerun-if-changed={file}");
        for key in read(file).unwrap_or_else(|problem| {
            eprintln!("SSH_KEYS: {file}: {problem}");
            std::process::exit(1)
        }) {
            write!(keys, "{key:?}, ").unwrap();
        }
    }
    let out = std::env::var("OUT_DIR").unwrap();
    std::fs::write(format!("{out}/keys.rs"), format!("&[{keys}]")).unwrap();
}

fn read(file: &str) -> Result<Vec<public_key::PublicKey>, String> {
    let text = std::fs::read_to_string(file).map_err(|error| error.to_string())?;
    if text.contains("PRIVATE KEY") {
        return Err("this is the private key; the public one is in the file with .pub".into());
    }
    let lines = text.lines().map(str::trim);
    let keys: Result<Vec<_>, _> = lines
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(public_key::parse_line)
        .collect();
    match keys? {
        keys if keys.is_empty() => Err("there is no key".into()),
        keys => Ok(keys),
    }
}
