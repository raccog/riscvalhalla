use std::env;
use std::path::PathBuf;
use std::process::ExitCode;

use riscvalhalla::commit::Recorder;
use riscvalhalla::decode::Instr;
use riscvalhalla::isa::IsaSubset;
use riscvalhalla::lockstep::Lockstep;
use riscvalhalla::platform::{TOHOST_PASS, add_dram, setup_arch_platform};
use riscvalhalla::regs::{NUM_REGS, REG_NAMES};
use riscvalhalla::{Access, Elf, SingleHart};

const DEFAULT_MAX_STEPS: u64 = 50_000;
const DEFAULT_ARCH_MAX_STEPS: u64 = 500_000;

const USAGE: &str = "\
Usage: simulate [--isa rva22|rtl] [--no-zimt] [--trace] [--commits] [--lockstep spike|self] [--max-steps N] <elf>

Options:
  --isa <name>            Trap on what this ISA lacks (default: rva22)
  --no-zimt               Disable memory tagging for U-mode (needed for --lockstep spike)
  --zimt                  Enable memory tagging for U-mode (the default)
  --trace                 Print each step
  --commits               Print each step in the format of Spike's --log-commits
  --lockstep <reference>  Repeat each step on a reference and stop at the first
                          difference (spike needs a build with --features spike)
  --max-steps <N>         Give up after N steps";

struct Args {
    elf: PathBuf,
    isa: Option<IsaSubset>,
    zimt: bool,
    commits: bool,
    lockstep: Option<String>,
    trace: bool,
    max_steps: Option<u64>,
}

fn parse_args() -> Result<Args, String> {
    let mut isa = None;
    let mut zimt = true;
    let mut trace = false;
    let mut commits = false;
    let mut lockstep = None;
    let mut max_steps = None;
    let mut elf = None;

    let mut iter = env::args().skip(1);
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--isa" => {
                let raw = iter
                    .next()
                    .ok_or_else(|| "--isa requires a name".to_string())?;
                isa = IsaSubset::from_name(&raw)?;
            }
            "--no-zimt" => zimt = false,
            "--zimt" => zimt = true,
            "--trace" => trace = true,
            "--commits" => commits = true,
            "--lockstep" => {
                lockstep = Some(
                    iter.next()
                        .ok_or_else(|| "--lockstep requires spike or self".to_string())?,
                );
            }
            "--max-steps" => {
                let raw = iter
                    .next()
                    .ok_or_else(|| "--max-steps requires a number".to_string())?;
                max_steps = Some(
                    raw.parse::<u64>()
                        .map_err(|_| format!("invalid --max-steps value: {raw}"))?,
                );
            }
            "-h" | "--help" => {
                return Err(USAGE.to_string());
            }
            other if other.starts_with('-') => {
                return Err(format!("unknown option: {other}"));
            }
            path => {
                if elf.is_some() {
                    return Err("expected a single ELF path".to_string());
                }
                elf = Some(PathBuf::from(path));
            }
        }
    }

    let elf = elf.ok_or_else(|| USAGE.to_string())?;
    Ok(Args {
        elf,
        isa,
        zimt,
        commits,
        lockstep,
        trace,
        max_steps,
    })
}

fn print_trace_line(hart: &SingleHart, step: u64, pc: u64, raw: u32, before: &[u64; NUM_REGS]) {
    let mut effect = String::new();
    for i in 1..NUM_REGS {
        let after = hart.regs.get(i);
        if after != before[i] {
            effect.push_str(&format!("{}={after:#x} ", REG_NAMES[i]));
        }
    }

    let instr = Instr(raw);
    if !hart.trapped
        && let Some(st) = instr.store_info()
    {
        let (addr, _) = hart.data_address(before[st.base].wrapping_add(st.offset as u64));
        let mut val = before[st.src];
        if st.len < 8 {
            val &= (1u64 << (8 * st.len)) - 1;
        }
        effect.push_str(&format!("mem[{addr:#x}]={val:#x} "));
    }

    if let Some(trap) = hart.last_trap {
        effect.push_str(&format!("-> trap: {trap} pc={:#x}", hart.pc));
    } else if hart.pc != pc.wrapping_add(instr.byte_len()) {
        effect.push_str(&format!("-> pc={:#x}", hart.pc));
    }

    if instr.is_compressed() {
        println!(
            "{step:>6}  {pc:016x}  {:04x}      {}",
            instr.raw_c(),
            effect.trim_end()
        );
    } else {
        println!("{step:>6}  {pc:016x}  {raw:08x}  {}", effect.trim_end());
    }
}

fn main() -> ExitCode {
    let args = match parse_args() {
        Ok(a) => a,
        Err(msg) => {
            eprintln!("{msg}");
            return ExitCode::FAILURE;
        }
    };

    let elf = match Elf::load(&args.elf) {
        Ok(e) => e,
        Err(err) => {
            eprintln!("ERROR: {err}");
            return ExitCode::FAILURE;
        }
    };

    let Some(tohost_section) = elf.section(".tohost") else {
        eprintln!("ERROR: ELF has no .tohost section");
        return ExitCode::FAILURE;
    };
    let tohost_addr = tohost_section.header.addr;
    let is_arch_test = elf.section(".text.rvmodel").is_some();

    let mut hart = SingleHart::new();
    if let Some(isa) = args.isa {
        hart.csrs.narrow(isa);
    }
    if args.zimt {
        hart.csrs.enable_zimt();
    } else {
        hart.csrs.disable_zimt();
    }
    if let Err(err) = hart.load_elf(&elf) {
        eprintln!("ERROR: {err}");
        return ExitCode::FAILURE;
    }
    if is_arch_test {
        setup_arch_platform(&mut hart);
    } else {
        add_dram(&mut hart);
    }

    let max_steps = args.max_steps.unwrap_or(if is_arch_test {
        DEFAULT_ARCH_MAX_STEPS
    } else {
        DEFAULT_MAX_STEPS
    });

    let mut lockstep = match Lockstep::from_option(args.lockstep.as_deref(), &hart) {
        Ok(lockstep) => lockstep,
        Err(err) => {
            eprintln!("ERROR: {err}");
            return ExitCode::FAILURE;
        }
    };
    let mut recorder = args.commits.then(|| Recorder::new(&hart));

    if args.trace {
        println!("  step  pc                instr     effect");
    }

    for step in 1..=max_steps {
        let pc = hart.pc;
        let raw = if args.trace {
            hart.fetch_instr(pc).unwrap_or(0)
        } else {
            0
        };
        let before = if args.trace {
            hart.regs.snapshot()
        } else {
            [0; NUM_REGS]
        };

        if let Some(lockstep) = &mut lockstep {
            match lockstep.step(&mut hart) {
                Ok(Some(commit)) if args.commits => println!("{commit}"),
                Ok(_) => {}
                Err(divergence) => {
                    eprint!("{divergence}");
                    return ExitCode::FAILURE;
                }
            }
        } else if let Some(recorder) = &mut recorder {
            if let Some(commit) = recorder.step(&mut hart) {
                println!("{commit}");
            }
        } else {
            hart.step();
        }

        if args.trace {
            print_trace_line(&hart, step, pc, raw, &before);
        }

        if let Ok(tohost) = hart.bus.read(tohost_addr, 8, Access::Load)
            && tohost != 0
        {
            if tohost == TOHOST_PASS {
                println!("PASS {} ({step} steps)", args.elf.display());
                return ExitCode::SUCCESS;
            }
            eprintln!(
                "FAIL {} (tohost={tohost:#x}, test={}, {step} steps)",
                args.elf.display(),
                tohost >> 1
            );
            if let Some(uart) = hart.bus.uart() {
                let uart_out = uart.tx_string();
                if !uart_out.is_empty() {
                    eprint!("{uart_out}");
                }
            }
            return ExitCode::FAILURE;
        }
    }

    eprintln!(
        "TIMEOUT {} after {max_steps} steps (pc={:#x})",
        args.elf.display(),
        hart.pc
    );
    ExitCode::FAILURE
}
