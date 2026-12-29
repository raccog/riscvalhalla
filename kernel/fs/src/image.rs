//! A native client of the same filesystem library a server on the board can use.

use std::env;
use std::fs::File;
use std::io::{self, Read, Write};
use std::process::ExitCode;

use block::{FileDisk, SECTOR_SIZE};
use fs::{BLOCK_SIZE, Error, FileSystem, Kind, MAX_BLOCKS, MAX_DEPTH, MAX_FILE_SIZE};

const USAGE: &str = "\
fs-image create IMAGE [MiB]         create a new volume (default 64 MiB)
fs-image check IMAGE                check metadata and report free space
fs-image ls IMAGE [PATH]            list a directory (default /)
fs-image mkdir IMAGE PATH           make a directory
fs-image put IMAGE HOST_FILE PATH   copy into the image, replacing a file
fs-image get IMAGE PATH HOST_FILE   copy out to a new host file
fs-image cat IMAGE PATH             write file contents to stdout
fs-image mv IMAGE FROM TO           move, replacing a file
fs-image truncate IMAGE PATH SIZE   resize in bytes, zero-fill if growing
fs-image rm IMAGE PATH              remove a file or an empty directory

Paths inside the image begin with /. All commands take an exclusive lock.";

fn describe(error: Error) -> String {
    match error {
        Error::Device(e) => return format!("disk error: {e:?}"),
        Error::InvalidSize => "invalid image size or length differs from the header",
        Error::BadFormat => "unrecognized filesystem",
        Error::Corrupt => "damaged filesystem metadata",
        Error::NeedsRemount => "reopen the image after an interrupted commit",
        Error::InvalidPath => "invalid path or directory move",
        Error::NotFound => "no such file or directory",
        Error::AlreadyExists => "destination already exists",
        Error::NotDirectory => "expected a directory",
        Error::IsDirectory => "expected a file",
        Error::NotEmpty => "directory is not empty",
        Error::NoSpace => "not enough free blocks or inodes",
        Error::TooDeep => return format!("directories are at most {MAX_DEPTH} levels deep"),
        Error::Busy => "in use",
        Error::FileTooLarge => return format!("file exceeds {MAX_FILE_SIZE} bytes"),
    }
    .into()
}

fn run(args: &[String]) -> Result<(), String> {
    let args: Vec<_> = args.iter().map(String::as_str).collect();
    let [command, image, rest @ ..] = args.as_slice() else {
        return Err(USAGE.into());
    };
    if *command == "create" {
        let mib = match rest {
            [] => 64,
            [s] => s.parse::<u64>().unwrap_or(0),
            _ => return Err(USAGE.into()),
        };
        let max = (u64::from(MAX_BLOCKS) * BLOCK_SIZE as u64) >> 20;
        if !(1..=max).contains(&mib) {
            return Err(format!("choose an image size from 1 to {max} MiB"));
        }
        let disk = FileDisk::create(image, (mib << 20) / SECTOR_SIZE as u64)
            .map_err(|e| format!("{image}: {e}"))?;
        FileSystem::format(disk).map_err(describe)?;
        return Ok(());
    }
    let disk = FileDisk::open(image).map_err(|e| format!("{image}: {e}"))?;
    let mut fs = FileSystem::mount(disk).map_err(describe)?;
    match (*command, rest) {
        ("check", []) => println!(
            "metadata OK, {} free blocks of {BLOCK_SIZE} bytes",
            fs.free_blocks()
        ),
        ("ls", [] | [_]) => {
            for entry in fs
                .list(rest.first().copied().unwrap_or("/"))
                .map_err(describe)?
            {
                let suffix = if entry.kind == Kind::Directory {
                    "/"
                } else {
                    ""
                };
                println!("{:>8}  {}{suffix}", entry.size, entry.name);
            }
        }
        ("mkdir", [path]) => fs.mkdir(path).map_err(describe)?,
        ("put", [source, path]) => {
            let mut data = Vec::new();
            File::open(source)
                .and_then(|f| f.take(MAX_FILE_SIZE as u64 + 1).read_to_end(&mut data))
                .map_err(|e| format!("{source}: {e}"))?;
            fs.put(path, &data).map_err(describe)?;
        }
        ("cat", [path]) | ("get", [path, _]) => {
            let mut data = vec![0; fs.metadata(path).map_err(describe)?.size];
            fs.read(path, 0, &mut data).map_err(describe)?;
            if let [_, dest] = rest {
                File::create_new(dest)
                    .and_then(|mut f| f.write_all(&data))
                    .map_err(|e| format!("{dest}: {e}"))?;
            } else {
                io::stdout()
                    .lock()
                    .write_all(&data)
                    .map_err(|e| e.to_string())?;
            }
        }
        ("mv", [from, to]) => fs.rename(from, to).map_err(describe)?,
        ("truncate", [path, size]) => {
            let size = size.parse().map_err(|_| "expected a byte count")?;
            fs.truncate(path, size).map_err(describe)?;
        }
        ("rm", [path]) => fs.remove(path).map_err(describe)?,
        _ => return Err(USAGE.into()),
    }
    Ok(())
}

fn main() -> ExitCode {
    let args: Vec<_> = env::args().skip(1).collect();
    if args.is_empty() || args == ["--help"] {
        println!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("fs-image: {message}");
            ExitCode::FAILURE
        }
    }
}
