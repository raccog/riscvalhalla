use std::env;
use std::time::{Duration, Instant};

use riscvalhalla::csr::MINSTRET;
use riscvalhalla::platform::{DRAM_BASE, DRAM_SIZE, TOHOST_PASS};
use riscvalhalla::{Access, Elf, SingleHart};

fn report(name: &str, elapsed: Duration, retired: u64) {
    let mips = retired as f64 / elapsed.as_secs_f64() / 1e6;
    println!("{name}: {elapsed:.3?}, {retired} retired instructions, {mips:.2} MIPS");
}

fn run_cpu(name: &str, elf: &Elf) -> (Duration, u64) {
    let mut hart = SingleHart::new();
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
    assert!(
        run_qsort || run_mm,
        "unknown benchmark {:?} (expected cpu, qsort, or mm)",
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
        if min_duration.is_none_or(|d| start.elapsed() >= d) {
            break;
        }
    }
}
