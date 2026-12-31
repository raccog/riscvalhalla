use std::collections::HashMap;

fn main() {
    println!("cargo:rerun-if-changed=kernel.ld");
    println!("cargo:rustc-link-arg-bins=-Tkernel.ld");

    // The programs go into the kernel's image. `make kernel` builds them first, and
    // `KERNEL_PROGRAMS` can name others, with colons between them. Repeated paths share one
    // embedded copy of the ELF bytes. `none` leaves out one whose place the first program knows.
    let variable = |name: &str| std::env::var(name);
    let [here, target, out] =
        ["CARGO_MANIFEST_DIR", "TARGET", "OUT_DIR"].map(|name| variable(name).unwrap());
    println!("cargo:rerun-if-env-changed=KERNEL_PROGRAMS");
    println!("cargo:rerun-if-env-changed=SSH_KEYS");
    let ssh_server = match variable("SSH_KEYS").unwrap_or_default().is_empty() {
        true => "none",
        false => "ssh-server",
    };
    let default = [
        "init", "console", "ethernet", "network", "shell", "shell", "entropy", ssh_server, "card",
        "files",
    ]
    .map(|name| format!("{here}/target/{target}/release/{name}"));
    let files = variable("KERNEL_PROGRAMS").unwrap_or(default.join(":"));

    let mut statics = String::new();
    let mut seen: HashMap<String, String> = HashMap::new();
    let mut entries: Vec<(String, String)> = Vec::new();
    for (i, path) in files.split(':').enumerate() {
        let file = path;
        if file.ends_with("/none") {
            entries.push((String::new(), "&[]".into()));
            continue;
        }
        let program_name = std::path::Path::new(file)
            .file_stem()
            .unwrap()
            .to_str()
            .unwrap()
            .to_string();
        assert!(
            (1..=32).contains(&program_name.len())
                && program_name.bytes().all(|byte| byte.is_ascii_graphic()),
            "bad program name {program_name:?}"
        );
        if let Some(existing) = seen.get(file) {
            entries.push((program_name, existing.clone()));
            continue;
        }
        println!("cargo:rerun-if-changed={file}");
        assert!(
            std::path::Path::new(file).exists(),
            "no {file}; use `make kernel`"
        );
        let bytes = without_symbols(std::fs::read(file).unwrap());
        let file = &format!("{out}/program{i}.elf");
        std::fs::write(file, bytes).unwrap();
        let reference = if i == 0 {
            statics.push_str(&format!(
                "#[unsafe(no_mangle)]\nstatic INIT: [u8; include_bytes!({file:?}).len()] = *include_bytes!({file:?});\n"
            ));
            "&INIT".into()
        } else {
            let name = format!("PROGRAM_{i}");
            statics.push_str(&format!(
                "static {name}: &[u8] = include_bytes!({file:?});\n"
            ));
            name
        };
        seen.insert(path.into(), reference.clone());
        entries.push((program_name, reference));
    }

    let ((init_name, _), others) = entries.split_first().unwrap();
    let others: Vec<String> = others
        .iter()
        .map(|(name, reference)| format!("({name:?}, {reference})"))
        .collect();
    let source = format!(
        "{statics}const INIT_NAME: &str = {init_name:?};\nstatic OTHERS: &[(&str, &[u8])] = &[{}];\n",
        others.join(", ")
    );
    std::fs::write(format!("{out}/programs.rs"), source).unwrap();
}

/// The ELF file up to the end of its last segment. Behind that are the symbols, which are most of
/// it. The kernel needs none of them, and its image has little room.
fn without_symbols(mut file: Vec<u8>) -> Vec<u8> {
    let number = |at: usize, size: usize| {
        let bytes = file[at..at + size].iter().rev();
        bytes.fold(0, |number, &byte| number << 8 | usize::from(byte))
    };
    // e_phoff, e_phentsize and e_phnum, then p_offset and p_filesz.
    let (first, size, count) = (number(0x20, 8), number(0x36, 2), number(0x38, 2));
    let headers = (0..count).map(|i| first + i * size);
    let end = headers
        .map(|at| number(at + 8, 8) + number(at + 32, 8))
        .max();
    file.truncate(end.unwrap().max(first + count * size));
    // e_shoff, e_shnum and e_shstrndx: there are no sections any more.
    file[0x28..0x30].fill(0);
    file[0x3c..0x40].fill(0);
    file
}
