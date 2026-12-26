#![cfg(feature = "host")]

use std::fs;
use std::process::Command;

#[test]
fn each_command_reopens_the_image() {
    let dir = std::env::temp_dir().join(format!("rvh-image-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let run = |args: &[&str], success: bool| {
        let output = Command::new(env!("CARGO_BIN_EXE_fs-image"))
            .current_dir(&dir)
            .arg(args[0])
            .arg("disk.img")
            .args(&args[1..])
            .output()
            .unwrap();
        assert_eq!(output.status.success(), success, "{args:?} {output:?}");
        output.stdout
    };

    let data: Vec<_> = (0..70001).map(|i| (i * 97) as u8).collect();
    fs::write(dir.join("input"), &data).unwrap();
    run(&["create", "1"], true);
    assert_eq!(fs::metadata(dir.join("disk.img")).unwrap().len(), 1 << 20);
    let empty = run(&["check"], true);
    run(&["mkdir", "/bin"], true);
    run(&["put", "input", "/bin/program"], true);
    run(&["create", "2"], false);
    run(&["get", "/bin/program", "disk.img"], false);
    assert_eq!(run(&["ls", "/bin"], true), b"   70001  program\n");
    run(&["mv", "/bin/program", "/other"], true);
    run(&["get", "/other", "output"], true);
    assert!(fs::read(dir.join("output")).unwrap() == data);
    run(&["truncate", "/other", "16"], true);
    assert_eq!(run(&["cat", "/other"], true), &data[..16]);
    run(&["rm", "/other"], true);
    run(&["rm", "/bin"], true);
    assert_eq!(run(&["check"], true), empty);
    fs::remove_dir_all(&dir).unwrap();
}
