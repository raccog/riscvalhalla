//! Puts a salt and the hash of the login password into the shell. `make kernel PASSWORD_FILE=...`
//! says where the password is. It says nothing of what is in the file, whatever is wrong with it.
//!
//! The programs that `run` can start go in too. `SHELL_PROGRAMS` can name others, with colons between.

use std::io::Read;

use password::{Kept, LONGEST, SHORTEST};

#[path = "../program/link.rs"]
mod link;

fn main() {
    link::main();
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=PASSWORD_FILE");
    let file = std::env::var("PASSWORD_FILE").unwrap_or_default();
    let kept = (!file.is_empty()).then(|| {
        println!("cargo:rerun-if-changed={file}");
        keep(&file).unwrap_or_else(|problem| {
            eprintln!("PASSWORD_FILE={file}: {problem}");
            std::process::exit(1)
        })
    });
    if kept.is_none() {
        println!(
            "cargo:warning=the shell asks for no password; `make kernel PASSWORD_FILE=<file>` \
             has it ask for the one in that file, see \"The login password\" in AGENTS.md"
        );
    }
    let out = std::env::var("OUT_DIR").unwrap();
    let source = match kept {
        Some(Kept { salt, hash }) => {
            format!("Some(password::Kept {{ salt: {salt:?}, hash: {hash:?} }})")
        }
        None => "None".into(),
    };
    std::fs::write(format!("{out}/kept.rs"), source).unwrap();
    std::fs::write(format!("{out}/programs.rs"), programs()).unwrap();
    std::fs::write(format!("{out}/versions.txt"), versions()).unwrap();
}

/// Of the kernel and its programs, from where Cargo has them. `version!` puts the same into each file.
fn versions() -> String {
    println!("cargo:rerun-if-env-changed=SSH_KEYS");
    let has_ssh = std::env::var("SSH_KEYS").is_ok_and(|keys| !keys.is_empty());
    let programs = [
        "init", "console", "ethernet", "network", "shell", "entropy", "card", "files",
    ];
    let ssh = has_ssh.then_some("ssh-server");
    let directories = programs.into_iter().chain(ssh).map(|name| (name, name));
    let lines = [("kernel", ".")].into_iter().chain(directories);
    let lines = lines.map(|(name, directory)| {
        let file = format!("../{directory}/Cargo.toml");
        println!("cargo:rerun-if-changed={file}");
        let text = std::fs::read_to_string(&file).unwrap();
        let version = text
            .lines()
            .find_map(|line| line.strip_prefix("version = "));
        let version = version.unwrap_or_else(|| panic!("no version in {file}"));
        format!("{name} {}\n", version.trim_matches('"'))
    });
    lines.collect()
}

/// Their names and files.
fn programs() -> String {
    println!("cargo:rerun-if-env-changed=SHELL_PROGRAMS");
    let [here, target] = ["CARGO_MANIFEST_DIR", "TARGET"].map(|name| std::env::var(name).unwrap());
    let default =
        ["hello", "primes"].map(|name| format!("{here}/../target/{target}/release/{name}"));
    let files = std::env::var("SHELL_PROGRAMS").unwrap_or(default.join(":"));
    let entries = files.split(':').map(|file| {
        println!("cargo:rerun-if-changed={file}");
        let path = std::path::Path::new(file);
        assert!(path.exists(), "no {file}; use `make kernel`");
        let name = path.file_name().unwrap().to_str().unwrap();
        format!("({name:?}, include_bytes!({file:?})), ")
    });
    format!("&[{}]", entries.collect::<String>())
}

fn keep(file: &str) -> Result<Kept, String> {
    let text = std::fs::read_to_string(file).map_err(|error| error.to_string())?;
    let password = text.strip_suffix('\n').unwrap_or(&text);
    let password = password.strip_suffix('\r').unwrap_or(password);
    if password.chars().any(char::is_control) {
        return Err("it has to be one line, without control characters".into());
    }
    if password.chars().count() < SHORTEST || password.len() > LONGEST {
        return Err(format!(
            "a password has at least {SHORTEST} characters, and at most {LONGEST} bytes"
        ));
    }
    let mut salt = [0; 16];
    let random =
        std::fs::File::open("/dev/urandom").and_then(|mut file| file.read_exact(&mut salt));
    random.map_err(|error| format!("no salt: {error}"))?;
    Ok(Kept::new(password.as_bytes(), salt))
}
