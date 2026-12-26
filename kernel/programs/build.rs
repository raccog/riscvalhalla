#[path = "../program/link.rs"]
mod link;

fn main() {
    link::main();
    // The shell's image has all of the file.
    println!("cargo:rustc-link-arg-bins=--strip-all");
}
