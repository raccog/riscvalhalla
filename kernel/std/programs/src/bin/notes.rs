//! Adds numbers on another thread, and keeps the result in a file.

program::version!("0.1.0");

fn main() -> std::io::Result<()> {
    let total: usize = std::thread::spawn(|| (1..=100).sum()).join().unwrap();
    std::fs::write("total.txt", format!("{total}\n"))?;
    println!("{}", std::fs::read_to_string("total.txt")?);
    Ok(())
}
