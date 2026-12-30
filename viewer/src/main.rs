use std::path::PathBuf;
use std::process::ExitCode;

use eframe::egui;
use viewer::app::App;
use viewer::program::{Place, Source};
use viewer::sim::Config;

const USAGE: &str = "\
Usage: viewer [OPTIONS] [elf]
       viewer [OPTIONS] --linux <opensbi> <kernel> [initrd]

Shows the pipeline of the SystemVerilog core while it runs a program.

Options:
  --harts <N>      Cores, up to 3 (default: 1)
  --latency <N>    Cycles that memory takes to answer (default: 16)
  --no-caches      Run the core without its caches
  --zimt           Enable memory tagging (ELF from reset, without skips)
  --check          Compare every instruction with the simulator (slower)
  --from <place>   Let the simulator run up to a function or address, which is hundreds of
                   times as fast, and begin there
  --after <text>   The same, until the program has written this to the console. For Linux
                   that is the shell's prompt, if --from does not say otherwise
  --linux          Boot Linux: OpenSBI's fw_jump.bin, the kernel's Image and an initramfs
  --symbols <elf>  Where the functions of Linux are: vmlinux (repeatable)";

const PROMPT: &str = "/ # ";

struct Args {
    config: Config,
    source: Option<Source>,
    place: Option<Place>,
}

fn parse_args() -> Result<Args, String> {
    let mut config = Config::default();
    let (mut files, mut symbols) = (Vec::<PathBuf>::new(), Vec::new());
    let (mut linux, mut place) = (false, None);
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        let mut value = || args.next().ok_or(format!("{arg} requires a value"));
        let number = |raw: String| {
            raw.parse::<u64>()
                .map_err(|_| format!("invalid number: {raw}"))
        };
        match arg.as_str() {
            "--harts" => config.harts = number(value()?)? as usize,
            "--latency" => config.latency = number(value()?)?,
            "--no-caches" => config.caches = false,
            "--zimt" => config.zimt = true,
            "--check" => config.check = true,
            "--from" => place = Some(Place::Code(value()?)),
            "--after" => place = Some(Place::Text(value()?)),
            "--linux" => linux = true,
            "--symbols" => symbols.push(value()?.into()),
            "-h" | "--help" => return Err(USAGE.into()),
            other if other.starts_with('-') => return Err(format!("unknown option: {other}")),
            _ => files.push(arg.into()),
        }
    }
    if !(1..=3).contains(&config.harts) {
        return Err("--harts takes 1 to 3".into());
    }
    if config.zimt && (linux || place.is_some()) {
        return Err("--zimt requires an ELF from reset, without --from or --after".into());
    }
    if !linux && !symbols.is_empty() {
        return Err("--symbols is for --linux".into());
    }
    let mut files = files.into_iter();
    let source = match (linux, files.len()) {
        (true, 2..=3) => Some(Source::Linux {
            opensbi: files.next().unwrap(),
            kernel: files.next().unwrap(),
            initrd: files.next(),
            symbols,
        }),
        (true, _) => return Err("--linux takes OpenSBI, a kernel and maybe an initramfs".into()),
        (false, 0..=1) => files.next().map(Source::Elf),
        (false, _) => return Err("only one ELF can be run".into()),
    };
    if linux && place.is_none() {
        place = Some(Place::Text(PROMPT.into()));
    }
    Ok(Args {
        config,
        source,
        place,
    })
}

fn main() -> ExitCode {
    let args = match parse_args() {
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
    let mut app = App::new(args.config, None, None);
    let state = std::env::var_os("XDG_STATE_HOME")
        .filter(|dir| !dir.is_empty())
        .map(std::path::PathBuf::from)
        .or_else(|| std::env::home_dir().map(|home| home.join(".local/state")));
    if let Some(dir) = state {
        app.breakpoint_file(dir.join("riscvalhalla/breakpoints.json"));
    }
    if let Some(source) = args.source {
        app.open(source, args.place);
    }
    match eframe::run_native("Riscvalhalla", options, Box::new(|_| Ok(Box::new(app)))) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("cannot open a window: {error}");
            ExitCode::FAILURE
        }
    }
}
