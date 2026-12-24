use std::path::PathBuf;
use std::process::ExitCode;

use eframe::egui;
use viewer::app::App;
use viewer::sim::Config;

const USAGE: &str = "\
Usage: viewer [OPTIONS] [elf]

Shows the pipeline of the SystemVerilog core while it runs a program.

Options:
  --harts <N>    Cores, up to 3 (default: 1)
  --latency <N>  Cycles that memory takes to answer (default: 16)
  --no-caches    Run the core without its caches
  --check        Compare every instruction with the simulator (slower)";

fn parse_args() -> Result<(Config, Option<PathBuf>), String> {
    let mut config = Config::default();
    let mut elf = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        let mut number = || {
            let raw = args.next().ok_or(format!("{arg} requires a number"))?;
            raw.parse::<u64>()
                .map_err(|_| format!("invalid number: {raw}"))
        };
        match arg.as_str() {
            "--harts" => config.harts = number()? as usize,
            "--latency" => config.latency = number()?,
            "--no-caches" => config.caches = false,
            "--check" => config.check = true,
            "-h" | "--help" => return Err(USAGE.into()),
            other if other.starts_with('-') => return Err(format!("unknown option: {other}")),
            _ if elf.is_some() => return Err("only one ELF can be run".into()),
            _ => elf = Some(arg.into()),
        }
    }
    if !(1..=3).contains(&config.harts) {
        return Err("--harts takes 1 to 3".into());
    }
    Ok((config, elf))
}

fn main() -> ExitCode {
    let (config, elf) = match parse_args() {
        Ok(args) => args,
        Err(message) => {
            eprintln!("{message}");
            return ExitCode::FAILURE;
        }
    };
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_inner_size([1440.0, 860.0]),
        ..Default::default()
    };
    let app = App::new(config, elf.as_deref());
    match eframe::run_native("Riscvalhalla", options, Box::new(|_| Ok(Box::new(app)))) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("cannot open a window: {error}");
            ExitCode::FAILURE
        }
    }
}
