# riscvalhalla

An RV64 interpreting RISC-V simulator written in Rust. It targets the RVA22 profile.

## Prerequisites

    rustc / cargo             # Rust 2024 edition
    riscv64-elf-gcc riscv64-elf-binutils verilator yosys

riscv-arch-test generates its tests rather than shipping them, so building that
suite needs a little more:

    riscv64-unknown-elf-gcc   # GCC 15 or newer
    sail_riscv_sim            # 0.13.1 or newer, the reference model
    uv (or mise)              # runs the generator
    ruby + bundler            # runs the UDB gem the generator leans on

## Setup

Initialize `riscv-tests`, `riscv-arch-test`, `opensbi`, `linux`, and `busybox`:

    git submodule update --init --recursive --recommend-shallow

## Building & Testing

Build the ISA test suites and run all unit and ISA tests:

    make tests

Once the test ELFs are built (`make riscv-tests` and `make riscv-arch-test`),
you can run tests directly with Cargo:

    cargo test                                     # unit tests + both ISA suites
    cargo test --test riscv_tests -- rv64ui_p      # filter by suite or test name
    cargo test --test arch_tests                   # riscv-arch-test suite only
    cargo test --lib                               # unit tests, no ELFs needed

`build.rs` discovers the built ELFs and generates one `#[test]` per binary for
both suites:

  - **riscv-tests** — the Berkeley suite (`tests/riscv_tests.rs`).
  - **riscv-arch-test** — generated against `config/riscvalhalla-rv64gc`
    (`tests/arch_tests.rs`). The tests probe for exactly what that config
    claims, so keep it in step with what `src/hart.rs` and `src/csr.rs`
    execute: claiming an extension the hart does not have fails every test in
    the preamble, and dropping one that it does have leaves it untested.

### Checking against Spike

    make lockstep riscv-tests/isa/rv64ui-p-add   # one ELF
    make lockstep-tests                          # both ISA suites

These repeat every step on [Spike](https://github.com/riscv-software-src/riscv-isa-sim)
and stop at the first difference in PC, registers, CSRs, stores or traps. Spike
has to be installed under `~/riscv/spike` (override with `SPIKE`):

    ../configure --prefix=$HOME/riscv/spike && make install   # in riscv-isa-sim/build

## The SystemVerilog core

`rtl/` is a core with M, S and U modes and Sv39: RV64GC and the rest
of what RVA22 requires, with some smaller extensions beyond it. It runs in
[Verilator](https://www.veripool.org/verilator/), with the simulator repeating
every instruction and stopping at the first difference:

    make rtl riscv-tests/isa/rv64ui-p-add                      # one ELF
    make rtl RTL_ARGS="--vcd add.vcd" riscv-tests/isa/rv64ui-p-add
    make rtl-tests                                             # riscv-tests and random programs
    make rtl-tests-spike                                       # the same, against Spike
    make viewer ELF=riscv-tests/isa/rv64ui-p-add               # step through it on two cores in a window
    make viewer-linux                                          # the same with Linux, from its prompt on

Open **Source** below the pipeline to follow all cores side by side. Click a core
in its pane to see its pipeline and registers. **Center** returns to the current
line after scrolling. The highlight follows commit, as **Run to** does. Each pane
names the stage it shows when commit is empty.

The viewer reads DWARF line numbers from the ELF (or Linux's `--symbols` files)
and opens the source files on disk. Build with `-g` and keep those files available.
Use `make -B riscv-tests` once to rebuild older test binaries with line numbers.
Where a line or file is missing, the pane shows recent instructions instead.

Click an executable line in **Source** to set a breakpoint for all cores. A red
dot marks the line in every pane. **Run** pauses when a core reaches the line
in Commit and selects that core. Click the line again to remove the breakpoint,
or use **Breakpoints** to remove one or clear them all. In the instruction view,
click an instruction to break at its address. Breakpoints survive **Restart**.

Right-click an integer or floating-point register or a value in **Memory** and
choose **Find last change**. The viewer goes back to the cycle the value changed,
selects the core that changed it and highlights the instruction in **Source**.
Use **Previous change** to follow the value further back. A memory search follows
the selected physical bytes across all cores, even if the mapping changes.
The search stops at the start of the current RTL run. If it finds nothing or
you press Escape to cancel, you return to the cycle where you started.

Choose **Trace value** from the same menu to see how the value was computed.
Expand an instruction to follow its register inputs and the physical bytes it
read. The tree includes writes of the same value and can show several stores
from different cores for a single load. Click a writer to visit that cycle in
**Source**, then use **Back to cycle** to return. **Close trace** leaves you at
the cycle on screen. Tracing stops at device reads and the start of this RTL
run. Large trees stop at 16 levels of inputs or 160 nodes.

The simulator can be cut down to what the core has, with images and tests to
match. Without `ISA`, everything is built for the full simulator:

    make linux ISA=rtl                     # OpenSBI, Linux and BusyBox
    make riscv-arch-test ISA=rtl           # then `cargo test` and `make rtl-tests` run these too
    cargo run --bin simulate -- --isa rtl riscv-tests/isa/rv64ui-p-add

## The microkernel

`kernel/` is the start of a microkernel in Rust that runs on the core without firmware
below it. So far it has four programs, which can do only what they have capabilities for, and send
each other messages. The first starts the others: the drivers of the serial line and of the Ethernet
controller, and a shell, where `help` lists the commands. It needs Rust's bare-metal RISC-V target:

    rustup target add riscv64imac-unknown-none-elf
    make kernel                            # target/kernel.elf
    make kernel PASSWORD_FILE=<file>       # with a login, see "The login password" in AGENTS.md
    make kernel SSH_KEYS=<file>.pub        # with an SSH server, see "SSH" in AGENTS.md
    make kernel STACK=echo                 # sends back test frames, without the IP stack
    make ip-tests                          # test that stack on this machine
    make kernel-tests                      # boot it on two cores, in the simulator and in Verilator
    make run-kernel                        # build it and run it in this terminal; Ctrl-A x quits
    make run-kernel RUN_ARGS=--rtl         # the same on the RTL core, much slower
    make kernel-net-tests                  # its Ethernet driver, on the simulated board
    make kernel-ssh-tests                  # its SSH server there, with OpenSSH
    make viewer-kernel                     # build it and step through it

`make run ELF=<elf>` runs any other program that way, on two harts unless `HARTS` says otherwise.

## Measuring simulator speed

    make bench                 # run all benchmarks
    make bench-cpu             # Berkeley quicksort and matrix multiplication

Each benchmark reports host wall time and millions of retired guest
instructions per second (MIPS) using an optimized simulator. Build time
is excluded.

`bench-cpu` builds the self-checking RV64GC programs from
`riscv-tests/benchmarks` with `riscv64-unknown-elf-gcc` (override
`BENCH_CC` to use another RISC-V GCC with C library headers). Quicksort
sorts 2,048 integers. The matrix benchmark multiplies double-precision
matrices and checks the result against a reference calculation. Each
time covers guest entry through successful exit, including verification.
The reported run is the median of 21 runs after one warmup.

### Profiling

    make profile               # profile the CPU benchmarks
    make profile-cpu           # profile Berkeley qsort and mm (or PROFILE_BENCH=qsort|mm)

Profiling builds the benchmark binary with the `profiling` Cargo profile
(release optimizations plus debug info and frame pointers), loops the workload
for at least `PROFILE_SECS` seconds (default `5`; set `0` for a single run),
prints the top functions by self time, and writes the full demangled report
under `target/profile/`.

On macOS it defaults to the built-in `sample` tool (no Xcode or `sudo`
required); on Linux it defaults to `perf`. Override the backend with
`PROFILER=sample|perf|samply|xctrace`.

## Running Single ELFs & Debugging

Run a single ELF directly (with optional instruction tracing):

    cargo run --bin simulate -- --trace riscv-tests/isa/rv64ui-p-add
    make sim SIM_ARGS=--trace riscv-tests/isa/rv64ui-p-add

Compare against the Sail reference model:

    make sail riscv-tests/isa/rv64ui-p-add
    make saildiff riscv-arch-test/work/riscvalhalla-rv64gc/elfs/rv64i/I/I-add-00.elf

## User-mode pointer masking

With Ssnpm and Supm, supervisor software can use `senvcfg.PMM` (bits 33–32)
to select how many high bits U-mode data pointers can use for tags. Write
`00` to disable masking (the reset value), `10` for 7 bits, or `11` for 16.
Writing `01` preserves the previous setting.

Bare mode clears the tag bits. Sv39 sign-extends the remaining address
before checking that it is canonical. Data faults report the transformed
address. `MPRV` selects the effective privilege and `MXR` disables masking
even in Bare mode. Instruction fetches always use the full address.

## Memory tagging

`--zimt` (for `simulate`, `run` and `linux`) adds the draft
[Zimt](https://github.com/riscv/riscv-memory-tagging) extension, v0.51: each 16 bytes of
memory have a 4-bit tag, and a U-mode load or store traps if the top four bits of its
pointer differ. The draft can still change, so it is off by default. "Memory tagging" in
[AGENTS.md](AGENTS.md) has the CSRs and bits.

## Performance monitoring

There are two HPM counters, `hpmcounter3` and `hpmcounter4`, as in the RTL core. The
others read as zero. Both support Sscofpmf. In the low 56 bits of
`mhpmevent3` and `mhpmevent4`, select `1` for cycles (one per hart
step, including stalls and traps) or `2` for retired instructions. Selector
`0` disables counting. Unsupported selectors read back as `0`.

Set `MINH`, `SINH`, or `UINH` to exclude a privilege mode. A counter that
wraps with `OF` clear sets `OF` and requests interrupt 13. Counting continues.
Clear `mip.LCOFIP` (or delegated `sip.LCOFIP`) to acknowledge the interrupt.
Read `scountovf` to identify the counters, reload them, and clear their
`OF` bits to rearm.

## Booting OpenSBI and Linux

Build OpenSBI (`opensbi/`), the Linux kernel (`linux/`), and the BusyBox initramfs (`busybox/`) into `target/linux/` and boot them (`Ctrl-A x` or `poweroff` exits):

    make linux-images
    make linux
    cargo run --release --bin linux -- target/linux/fw_jump.bin target/linux/Image target/linux/initramfs.cpio.gz

On Linux hosts with `riscv64-linux-gnu-gcc` installed, `scripts/build-linux.sh` cross-compiles natively; on macOS (or with `LINUX_BUILD_BACKEND=docker`), it builds inside the Docker image defined in `config/linux/Dockerfile`. Individual images can be built with `make opensbi`, `make linux-kernel`, and `make linux-initramfs` (set `FORCE=1` to rebuild when outputs are already up to date).

Pass `--help` for options (`--disk`, `--persist`, `--dtb`, `--cmdline`, `--dram-mb`, `--input`, `--until`, `--max-steps`, `--no-reboot`, `--trace`), or pass them through `LINUX_ARGS` (e.g. `make linux LINUX_ARGS='--input "uname -a\npoweroff\n"'`).

## License

Copyright 2026 Ryan Cohen. Licensed under the [Apache License, Version 2.0](LICENSE).
Some files come from other projects and keep their licenses; [THIRD-PARTY.md](THIRD-PARTY.md)
lists them.
