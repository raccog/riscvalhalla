use std::time::{Duration, Instant};
use std::{env, fs};

use riscvalhalla::csr::MINSTRET;
use riscvalhalla::platform::{DRAM_BASE, DRAM_SIZE, TOHOST_PASS, XV6_DRAM_SIZE, load_xv6};
use riscvalhalla::{Access, Elf, Hart};

fn report(name: &str, elapsed: Duration, retired: u64) {
    let mips = retired as f64 / elapsed.as_secs_f64() / 1e6;
    println!("{name}: {elapsed:.3?}, {retired} retired instructions, {mips:.2} MIPS");
}

fn run_cpu(name: &str, elf: &Elf) -> (Duration, u64) {
    let mut hart = Hart::new();
    hart.load_elf_into_ram(elf, DRAM_BASE, DRAM_SIZE).unwrap();
    let tohost = elf.section(".tohost").unwrap().header.addr;
    let fromhost = tohost + 8;

    let start = Instant::now();
    for _ in 0..10_000_000 {
        hart.step();
        let request = hart.bus.read(tohost, 8, Access::Load).unwrap();
        if request == 0 {
            continue;
        }
        if request & 1 != 0 {
            let elapsed = start.elapsed();
            assert_eq!(
                request,
                TOHOST_PASS,
                "{name} failed with exit code {}",
                request >> 1
            );
            return (elapsed, hart.csrs.regs[MINSTRET as usize]);
        }

        // Berkeley common/syscalls.c blocks on fromhost for each byte of
        // console output. Acknowledge SYS_write without timing host terminal I/O.
        assert_eq!(hart.bus.read(request, 8, Access::Load).unwrap(), 64);
        let len = hart.bus.read(request + 24, 8, Access::Load).unwrap();
        hart.bus.write(request, 8, len, Access::Store).unwrap();
        hart.bus.write(tohost, 8, 0, Access::Store).unwrap();
        hart.bus.write(fromhost, 8, 1, Access::Store).unwrap();
    }
    panic!("{name} timed out at pc={:#x}", hart.pc);
}

fn bench_cpu(name: &str, description: &str) {
    let path = format!("target/bench/{name}.riscv");
    let elf = Elf::load(&path).unwrap_or_else(|err| panic!("{path}: {err} (run make bench-elfs)"));
    run_cpu(name, &elf); // warm up
    let mut samples = std::array::from_fn::<_, 21, _>(|_| run_cpu(name, &elf));
    samples.sort_unstable();
    let (elapsed, retired) = samples[samples.len() / 2];
    report(
        &format!("{description} (median of {})", samples.len()),
        elapsed,
        retired,
    );
}

fn run_to_prompt(hart: &mut Hart, max_steps: u64) {
    // init prints "starting sh" before fork and exec. Only the prompt proves
    // the user shell loaded from the VirtIO disk and is ready for input.
    for _ in 0..max_steps {
        hart.step();
        if hart.bus.uart().unwrap().tx_bytes().ends_with(b"\n$ ") {
            return;
        }
    }
    panic!(
        "xv6 timed out waiting for a shell prompt at pc={:#x}\n{}",
        hart.pc,
        hart.bus.uart().unwrap().tx_string()
    );
}

fn bench_xv6() {
    println!("Booting xv6 to the first shell prompt...");
    let start = Instant::now();
    let elf = Elf::load("target/xv6/kernel/kernel").expect("run make xv6-riscv");
    let disk = fs::read("target/xv6/fs.img").expect("run make xv6-riscv");
    let mut hart = load_xv6(&elf, disk, XV6_DRAM_SIZE).unwrap();
    run_to_prompt(&mut hart, 1_000_000_000);
    let boot_retired = hart.csrs.regs[MINSTRET as usize];
    report("xv6 load to shell", start.elapsed(), boot_retired);

    let uart = hart.bus.uart_mut().unwrap();
    uart.drain_tx();
    let start = Instant::now();
    for byte in b"cat README | grep xv6 | wc\n" {
        uart.push_rx(*byte);
    }
    run_to_prompt(&mut hart, 100_000_000);
    let elapsed = start.elapsed();
    let output = hart.bus.uart().unwrap().tx_string();
    // Reference counts for the README in the pinned xv6 filesystem.
    assert!(
        output.lines().any(|line| line.trim() == "4 45 274"),
        "unexpected wc output: {output}"
    );
    report(
        "xv6 cat | grep | wc",
        elapsed,
        hart.csrs.regs[MINSTRET as usize] - boot_retired,
    );
}

fn main() {
    // cargo test --all-targets also invokes harness-free benchmarks.
    let raw_args: Vec<String> = env::args().skip(1).collect();
    if !raw_args.iter().any(|arg| arg == "--bench") {
        return;
    }

    let mut filter: Option<&str> = None;
    let mut min_duration: Option<Duration> = None;
    let mut args = raw_args.iter().map(String::as_str);
    while let Some(arg) = args.next() {
        match arg {
            "--bench" => {}
            "--min-secs" => {
                let raw = args.next().expect("--min-secs requires a value");
                let secs: f64 = raw.parse().expect("invalid --min-secs value");
                assert!(
                    secs.is_finite() && secs >= 0.0,
                    "invalid --min-secs value: {raw}"
                );
                if secs > 0.0 {
                    min_duration = Some(Duration::from_secs_f64(secs));
                }
            }
            other if other.starts_with('-') => panic!("unknown option: {other}"),
            name => {
                assert!(filter.is_none(), "unexpected argument: {name}");
                filter = Some(name);
            }
        }
    }

    let run_qsort = matches!(filter, None | Some("cpu" | "qsort"));
    let run_mm = matches!(filter, None | Some("cpu" | "mm"));
    let run_xv6 = matches!(filter, None | Some("xv6"));
    assert!(
        run_qsort || run_mm || run_xv6,
        "unknown benchmark {:?} (expected cpu, qsort, mm, or xv6)",
        filter.unwrap_or("")
    );

    let start = Instant::now();
    loop {
        if run_qsort {
            bench_cpu("qsort", "Quicksort");
        }
        if run_mm {
            bench_cpu("mm", "Double-precision matrix multiply");
        }
        if run_xv6 {
            bench_xv6();
        }
        if min_duration.is_none_or(|d| start.elapsed() >= d) {
            break;
        }
    }
}
