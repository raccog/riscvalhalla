fn main() {
    println!("cargo:rerun-if-changed=kernel.ld");
    println!("cargo:rustc-link-arg-bins=-Tkernel.ld");

    // The first program goes into the kernel's image. `cargo build --release -p init` makes it,
    // which `make kernel` does first.
    let [here, target] = ["CARGO_MANIFEST_DIR", "TARGET"].map(|name| std::env::var(name).unwrap());
    let init = format!("{here}/target/{target}/release/init");
    println!("cargo:rerun-if-changed={init}");
    assert!(
        std::path::Path::new(&init).exists(),
        "no {init}; use `make kernel`"
    );
    println!("cargo:rustc-env=INIT_ELF={init}");
}
