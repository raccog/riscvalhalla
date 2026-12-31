use std::env;
use std::path::PathBuf;
use std::process::ExitCode;

use riscvalhalla::Elf;
use riscvalhalla::rtl::{RtlOptions, run_elf};

const USAGE: &str = "\
Usage: rtl [OPTIONS] <elf>

Runs an ISA test on the SystemVerilog core, in lockstep with the simulator. With
several cores the first to write tohost ends it.

Options:
  --commits        Print each step in the format of Spike's --log-commits
  --stall <seed>   Make memory answer after a random number of cycles
  --latency <N>    Make memory answer after N cycles
  --harts <N>      Run it on up to 4 cores
  --no-caches      Run the core without its caches
  --no-zimt        Disable memory tagging (needed for Zimop arch tests and --spike)
  --zimt           Enable memory tagging (the default)
  --vcd <file>     Write a waveform
  --spike          Check against Spike instead (needs --features spike)
  --unchecked      Check against nothing
  --max-steps <N>  Give up after N steps";

struct Args {
    elf: PathBuf,
    commits: bool,
    max_steps: u64,
    options: RtlOptions,
}

fn parse_args() -> Result<Args, String> {
    let mut elf = None;
    let mut commits = false;
    let mut max_steps = 1_000_000;
    let mut options = RtlOptions::default();

    let mut iter = env::args().skip(1);
    while let Some(arg) = iter.next() {
        let mut value = || iter.next().ok_or(format!("{arg} requires a value"));
        let number = |raw: String| raw.parse().map_err(|_| format!("invalid number: {raw}"));
        match arg.as_str() {
            "--commits" => commits = true,
            "--unchecked" => options.unchecked = true,
            "--spike" => options.spike = true,
            "--stall" => options.stall_seed = Some(number(value()?)?),
            "--harts" => options.harts = number(value()?)? as usize,
            "--latency" => options.latency = number(value()?)?,
            "--no-caches" => options.no_caches = true,
            "--no-zimt" => options.zimt = false,
            "--zimt" => options.zimt = true,
            "--vcd" => options.vcd = Some(value()?.into()),
            "--max-steps" => max_steps = number(value()?)?,
            "-h" | "--help" => return Err(USAGE.to_string()),
            other if other.starts_with('-') => return Err(format!("unknown option: {other}")),
            _ if elf.is_some() => return Err("only one ELF can be run".to_string()),
            _ => elf = Some(arg.into()),
        }
    }
    Ok(Args {
        elf: elf.ok_or(USAGE)?,
        commits,
        max_steps,
        options,
    })
}

fn main() -> ExitCode {
    let run = || {
        let args = parse_args()?;
        let elf = Elf::load(&args.elf).map_err(|e| e.to_string())?;
        run_elf(&elf, args.max_steps, &args.options, |commit| {
            if args.commits {
                println!("{commit}");
            }
        })
    };
    match run() {
        Ok(run) => {
            println!(
                "PASS ({} steps, {} cycles, CPI {:.2})",
                run.retired,
                run.cycles,
                run.cycles as f64 / run.retired as f64
            );
            ExitCode::SUCCESS
        }
        Err(message) => {
            eprintln!("{message}");
            ExitCode::FAILURE
        }
    }
}
