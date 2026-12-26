use std::collections::HashMap;

fn main() {
    println!("cargo:rerun-if-changed=kernel.ld");
    println!("cargo:rustc-link-arg-bins=-Tkernel.ld");

    // The programs go into the kernel's image. `make kernel` builds them first, and
    // `KERNEL_PROGRAMS` can name others, with colons between them. Repeated paths share one
    // embedded copy of the ELF bytes.
    let variable = |name: &str| std::env::var(name);
    let [here, target, out] =
        ["CARGO_MANIFEST_DIR", "TARGET", "OUT_DIR"].map(|name| variable(name).unwrap());
    println!("cargo:rerun-if-env-changed=KERNEL_PROGRAMS");
    println!("cargo:rerun-if-env-changed=SSH_KEYS");
    let ssh_server = (!variable("SSH_KEYS").unwrap_or_default().is_empty()).then_some("ssh-server");
    let default = [
        "init", "console", "ethernet", "network", "shell", "shell", "entropy",
    ]
    .into_iter()
    .chain(ssh_server)
    .map(|name| format!("{here}/target/{target}/release/{name}"))
    .collect::<Vec<_>>();
    let files = variable("KERNEL_PROGRAMS").unwrap_or(default.join(":"));

    let mut statics = String::new();
    let mut seen: HashMap<String, String> = HashMap::new();
    let mut names = Vec::new();
    for (i, file) in files.split(':').enumerate() {
        if let Some(existing) = seen.get(file) {
            names.push(existing.clone());
            continue;
        }
        println!("cargo:rerun-if-changed={file}");
        assert!(
            std::path::Path::new(file).exists(),
            "no {file}; use `make kernel`"
        );
        let (name, reference) = if i == 0 {
            statics.push_str(&format!(
                "#[unsafe(no_mangle)]\nstatic INIT: [u8; include_bytes!({file:?}).len()] = *include_bytes!({file:?});\n"
            ));
            ("INIT".into(), "&INIT".into())
        } else {
            let name = format!("PROGRAM_{i}");
            statics.push_str(&format!(
                "static {name}: &[u8] = include_bytes!({file:?});\n"
            ));
            (name.clone(), name)
        };
        let _ = name;
        seen.insert(file.into(), reference.clone());
        names.push(reference);
    }

    let (_, others) = names.split_first().unwrap();
    let source = format!(
        "{statics}static OTHERS: &[&[u8]] = &[{}];\n",
        others.join(", ")
    );
    std::fs::write(format!("{out}/programs.rs"), source).unwrap();
}
