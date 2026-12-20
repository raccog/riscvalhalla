use std::env;
use std::path::PathBuf;
use std::process::ExitCode;

use riscvalhalla::decode::Instr;
use riscvalhalla::regs::{NUM_REGS, REG_NAMES};
use riscvalhalla::{Access, Elf, Hart};

const DEFAULT_MAX_STEPS: u64 = 50_000;
const DEFAULT_ARCH_MAX_STEPS: u64 = 200_000;
const TOHOST_PASS: u64 = 1;

const DRAM_BASE: u64 = 0x8000_0000;
const DRAM_SIZE: u64 = 0x0020_0000;
const UART_BASE: u64 = 0x1000_0000;
const UART_SIZE: u64 = 0x1000;
const UART_THR: u64 = UART_BASE;
const UART_LSR: u64 = UART_BASE + 5;
const UART_LSR_THRE: u64 = 0x20;
const CLINT_BASE: u64 = 0x0200_0000;
const CLINT_SIZE: u64 = 0x1_0000;

struct Args {
    elf: PathBuf,
    trace: bool,
    max_steps: Option<u64>,
}

fn parse_args() -> Result<Args, String> {
    let mut trace = false;
    let mut max_steps = None;
    let mut elf = None;

    let mut iter = env::args().skip(1);
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--trace" => trace = true,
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
                return Err("Usage: simulate [--trace] [--max-steps N] <elf>".to_string());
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

    let elf = elf.ok_or_else(|| "Usage: simulate [--trace] [--max-steps N] <elf>".to_string())?;
    Ok(Args {
        elf,
        trace,
        max_steps,
    })
}

fn add_dram(hart: &mut Hart) {
    let end = hart
        .memory
        .regions
        .values()
        .map(|r| r.base + r.size)
        .fold(DRAM_BASE, u64::max);
    if end < DRAM_BASE + DRAM_SIZE {
        hart.memory.add_region(end, DRAM_BASE + DRAM_SIZE - end);
    }
}

fn setup_arch_platform(hart: &mut Hart) {
    let loaded: Vec<(u64, u64)> = hart
        .memory
        .regions
        .values()
        .map(|r| (r.base, r.size))
        .collect();
    for pair in loaded.windows(2) {
        let end = pair[0].0 + pair[0].1;
        if pair[1].0 > end {
            hart.memory.add_region(end, pair[1].0 - end);
        }
    }

    hart.memory.add_region(UART_BASE, UART_SIZE);
    let _ = hart.memory.write(UART_LSR, 1, UART_LSR_THRE, Access::Store);
    hart.memory.add_region(CLINT_BASE, CLINT_SIZE);
}

fn print_trace_line(hart: &Hart, step: u64, pc: u64, raw: u32, before: &[u64; NUM_REGS]) {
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
        let addr = before[st.base].wrapping_add(st.offset as u64);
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

    let mut hart = Hart::new();
    if let Err(err) = hart.load_elf(&elf) {
        eprintln!("ERROR: {err}");
        return ExitCode::FAILURE;
    }
    if is_arch_test {
        setup_arch_platform(&mut hart);
    } else {
        add_dram(&mut hart);
    }

    let max_steps = args
        .max_steps
        .unwrap_or(if is_arch_test { DEFAULT_ARCH_MAX_STEPS } else { DEFAULT_MAX_STEPS });

    if args.trace {
        println!("  step  pc                instr     effect");
    }

    let mut uart_out = String::new();
    for step in 1..=max_steps {
        let pc = hart.pc;
        let raw = hart.fetch_instr(pc).unwrap_or(0);
        let before = hart.regs.snapshot();

        hart.step();

        if args.trace {
            print_trace_line(&hart, step, pc, raw, &before);
        }

        if is_arch_test
            && !hart.trapped
            && let Some(st) = Instr(raw).store_info()
        {
            let addr = before[st.base].wrapping_add(st.offset as u64);
            if addr == UART_THR {
                uart_out.push((before[st.src] & 0xff) as u8 as char);
            }
        }

        if let Ok(tohost) = hart.memory.read(tohost_addr, 8, Access::Load)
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
            if !uart_out.is_empty() {
                eprint!("{uart_out}");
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
