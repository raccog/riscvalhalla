fn main() {
    println!("cargo:rerun-if-changed=kernel.ld");
    println!("cargo:rustc-link-arg-bins=-Tkernel.ld");

    // The programs go into the kernel's image. `make kernel` builds them first.
    let variable = |name: &str| std::env::var(name);
    let [here, target] = ["CARGO_MANIFEST_DIR", "TARGET"].map(|name| variable(name).unwrap());
    for (name, default) in [("FIRST_ELF", "init"), ("SECOND_ELF", "console")] {
        println!("cargo:rerun-if-env-changed={name}");
        let default = format!("{here}/target/{target}/release/{default}");
        let file = variable(name).unwrap_or(default);
        println!("cargo:rerun-if-changed={file}");
        assert!(
            std::path::Path::new(&file).exists(),
            "no {file}; use `make kernel`"
        );
        println!("cargo:rustc-env={name}={file}");
    }
}
