fn main() {
    println!("cargo:rerun-if-changed=kernel.ld");
    println!("cargo:rustc-link-arg-bins=-Tkernel.ld");

    // The programs go into the kernel's image. `make kernel` builds them first, and
    // `KERNEL_PROGRAMS` can name others, with colons between them.
    let variable = |name: &str| std::env::var(name);
    let [here, target, out] =
        ["CARGO_MANIFEST_DIR", "TARGET", "OUT_DIR"].map(|name| variable(name).unwrap());
    println!("cargo:rerun-if-env-changed=KERNEL_PROGRAMS");
    let default = ["init", "console", "network", "shell"]
        .map(|name| format!("{here}/target/{target}/release/{name}"));
    let files = variable("KERNEL_PROGRAMS").unwrap_or(default.join(":"));
    let programs: Vec<String> = (files.split(':'))
        .map(|file| {
            println!("cargo:rerun-if-changed={file}");
            assert!(
                std::path::Path::new(file).exists(),
                "no {file}; use `make kernel`"
            );
            format!("include_bytes!({file:?})")
        })
        .collect();
    let (first, others) = programs.split_first().unwrap();
    let source = format!(
        "#[unsafe(no_mangle)]\nstatic INIT: [u8; {first}.len()] = *{first};\n\
         static OTHERS: &[&[u8]] = &[{}];\n",
        others.join(", ")
    );
    std::fs::write(format!("{out}/programs.rs"), source).unwrap();
}
