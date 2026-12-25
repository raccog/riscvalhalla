//! The build script of all programs.

pub fn main() {
    let script = concat!(env!("CARGO_MANIFEST_DIR"), "/../program/program.ld");
    println!("cargo:rerun-if-changed={script}");
    println!("cargo:rustc-link-arg-bins=-T{script}");
    // The kernel's image has all of the file.
    println!("cargo:rustc-link-arg-bins=--strip-debug");
}
