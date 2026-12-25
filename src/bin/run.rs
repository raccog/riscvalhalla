use std::env;
use std::path::PathBuf;
use std::process::ExitCode;

use riscvalhalla::Elf;
use riscvalhalla::console::{self, OPTIONS_HELP, Options};
use riscvalhalla::platform::load_program;

const USAGE: &str = "\
Usage: run [OPTIONS] <elf>

Runs a program with its serial line on this terminal. Every hart starts at the entry point in
machine mode, with its number in a0 and 0 in a1, as on the board. The devices are those that
Linux gets. For ISA tests, which end by writing to tohost, use `simulate` or `rtl`.

Options:
";

fn run() -> Result<ExitCode, String> {
    let usage = || format!("{USAGE}{OPTIONS_HELP}");
    let mut options = Options::default();
    let mut path: Option<PathBuf> = None;
    let mut iter = env::args().skip(1);
    while let Some(arg) = iter.next() {
        if options.parse(&arg, &mut iter)? {
            continue;
        }
        match arg.as_str() {
            "-h" | "--help" => return Err(usage()),
            other if other.starts_with('-') => return Err(format!("unknown option: {other}")),
            _ if path.is_some() => return Err("only one ELF can be run".to_string()),
            _ => path = Some(arg.into()),
        }
    }
    let path = path.ok_or_else(usage)?;
    let elf = Elf::load(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    console::run(&options, |disk| {
        load_program(&elf, options.dram_size, options.isa, options.harts, disk)
    })
}

fn main() -> ExitCode {
    run().unwrap_or_else(|message| {
        eprintln!("{message}");
        ExitCode::FAILURE
    })
}
