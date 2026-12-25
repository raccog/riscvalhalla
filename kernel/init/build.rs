fn main() {
    println!("cargo:rerun-if-changed=init.ld");
    let here = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    println!("cargo:rustc-link-arg-bins=-T{here}/init.ld");
    // The kernel's image has all of the file.
    println!("cargo:rustc-link-arg-bins=--strip-debug");
}
