//! Boots OpenSBI and Linux on the console. This is `run`, but for what it loads.

use std::env;
use std::path::PathBuf;
use std::process::ExitCode;

use riscvalhalla::console::{self, OPTIONS_HELP, Options, read_file};
use riscvalhalla::platform::{LINUX_DEFAULT_CMDLINE, LinuxLoadConfig, load_linux};

const USAGE: &str = "\
Usage: linux [OPTIONS] <opensbi> <kernel> [initrd]

Options:
  --opensbi, --bios <path>  OpenSBI firmware (fw_jump.bin or fw_jump.elf)
  --kernel <path>           Linux kernel Image (loaded at DRAM_BASE + 2 MiB)
  --initrd <path>           Optional initramfs archive (cpio / cpio.gz)
  --dtb <path>              Optional custom DTB (auto-generated if omitted)
  --cmdline <text>          Kernel bootargs (default: \"console=ttyS0 earlycon=sbi\")
";

fn usage() -> String {
    format!("{USAGE}{OPTIONS_HELP}")
}

struct Args {
    opensbi: PathBuf,
    kernel: PathBuf,
    initrd: Option<PathBuf>,
    dtb: Option<PathBuf>,
    cmdline: String,
    options: Options,
}

fn parse_args() -> Result<Args, String> {
    let (mut opensbi, mut kernel, mut initrd, mut dtb) = (None, None, None, None);
    let mut cmdline = LINUX_DEFAULT_CMDLINE.to_string();
    let mut options = Options::default();

    let mut iter = env::args().skip(1);
    while let Some(arg) = iter.next() {
        if options.parse(&arg, &mut iter)? {
            continue;
        }
        let mut value = || iter.next().ok_or_else(|| format!("{arg} requires a value"));
        match arg.as_str() {
            "--opensbi" | "--bios" => opensbi = Some(value()?.into()),
            "--kernel" => kernel = Some(value()?.into()),
            "--initrd" => initrd = Some(value()?.into()),
            "--dtb" => dtb = Some(value()?.into()),
            "--cmdline" => cmdline = value()?,
            "-h" | "--help" => return Err(usage()),
            other if other.starts_with('-') => return Err(format!("unknown option: {other}")),
            path => {
                let free = [&mut opensbi, &mut kernel, &mut initrd]
                    .into_iter()
                    .find(|file| file.is_none());
                let Some(file) = free else {
                    return Err(format!("unexpected argument: {path}\n\n{}", usage()));
                };
                *file = Some(PathBuf::from(path));
            }
        }
    }
    Ok(Args {
        opensbi: opensbi.ok_or_else(usage)?,
        kernel: kernel.ok_or_else(usage)?,
        initrd,
        dtb,
        cmdline,
        options,
    })
}

fn boot() -> Result<ExitCode, String> {
    let args = parse_args()?;
    let options = &args.options;
    let read = |path: &Option<PathBuf>, label| {
        let path = path.as_deref();
        path.map(|path| read_file(path, label)).transpose()
    };
    let opensbi = read_file(&args.opensbi, "OpenSBI firmware")?;
    let kernel = read_file(&args.kernel, "Linux kernel image")?;
    let initrd = read(&args.initrd, "initrd")?;
    let dtb = read(&args.dtb, "DTB")?;
    console::run(options, |disk| {
        let (hart, _dtb_addr) = load_linux(LinuxLoadConfig {
            opensbi: &opensbi,
            kernel: &kernel,
            initrd: initrd.as_deref(),
            dtb: dtb.as_deref(),
            disk,
            cmdline: &args.cmdline,
            dram_size: options.dram_size,
            isa: options.isa,
            harts: options.harts,
        })?;
        Ok(hart)
    })
}

fn main() -> ExitCode {
    boot().unwrap_or_else(|message| {
        eprintln!("{message}");
        ExitCode::FAILURE
    })
}
