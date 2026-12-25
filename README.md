# riscvalhalla

An RV64 interpreting RISC-V simulator written in Rust.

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

Initialize `riscv-tests`, `riscv-arch-test`, `xv6-riscv`, `opensbi`, `linux`, and `busybox`:

    git submodule update --init --recursive --recommend-shallow

## Building & Testing

Build the ISA test suites and run all unit and ISA tests:

    make tests

Once the test ELFs are built (`make riscv-tests` and `make riscv-arch-test`),
you can run tests directly with Cargo:

    cargo test                                     # unit tests + both ISA suites
    cargo test --test riscv_tests -- rv64ui_p      # filter by suite or test name
    cargo test --test arch_tests                   # riscv-arch-test suite only
    cargo test --lib vector::                      # vector unit tests, no ELFs needed
    cargo test --test arch_tests -- rv64i::V       # vector integer and memory groups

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

`rtl/` is a core with M, S and U modes and Sv39: RV64GC and the smaller extensions of
RVA23, without V and H, which are not planned. That covers what RVA22 requires. It runs in
[Verilator](https://www.veripool.org/verilator/), with the simulator repeating
every instruction and stopping at the first difference:

    make rtl riscv-tests/isa/rv64ui-p-add                      # one ELF
    make rtl RTL_ARGS="--vcd add.vcd" riscv-tests/isa/rv64ui-p-add
    make rtl-tests                                             # riscv-tests and random programs
    make rtl-tests-spike                                       # the same, against Spike
    make viewer ELF=riscv-tests/isa/rv64ui-p-add               # step through its pipeline in a window
    make viewer-linux HARTS=2                                  # the same with Linux, from its prompt on

The simulator can be cut down to what the core has, with images and tests to
match. Without `ISA`, everything is built for the full RVA23 simulator:

    make linux ISA=rtl                     # OpenSBI, Linux and BusyBox
    make riscv-arch-test ISA=rtl           # then `cargo test` and `make rtl-tests` run these too
    cargo run --bin simulate -- --isa rtl riscv-tests/isa/rv64ui-p-add

## Measuring simulator speed

    make bench                 # run all benchmarks
    make bench-cpu             # Berkeley quicksort and matrix multiplication
    make bench-xv6             # boot to the shell and run a Unix pipeline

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

`bench-xv6` times one boot from loading the kernel and disk image to the
first `$ ` prompt. It then separately times `cat README | grep xv6 | wc`
through the next prompt and checks the line, word and byte counts.
The disk runs in memory. Neither measurement requires interactive input.

### Profiling

    make profile               # profile CPU and xv6 benchmarks
    make profile-cpu           # profile Berkeley qsort and mm (or PROFILE_BENCH=qsort|mm)
    make profile-xv6           # profile xv6 boot and pipeline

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

## Hypervisor extension

The hart implements the RISC-V Hypervisor (`H` v1.0) extension alongside M/HS/U
and virtualized VS/VU execution modes (`misa.H` is advertised).

- **Two-stage address translation**: VS-stage supports `Bare` and `Sv39`
  (`vsatp`); G-stage supports `Bare` and `Sv39x4` (`hgatp`, 41-bit guest
  physical addresses, 16 KiB-aligned root table, 14-bit `VMID`), with dedicated
  VS and G-stage TLBs, `Svnapot`, `Svpbmt` (`henvcfg.PBMTE` gated by
  `menvcfg.PBMTE`), and `Svade`/`Svadu`.
- **Instructions**: `HLV.{B,BU,H,HU,W,WU,D}`, `HLVX.{HU,WU}`, `HSV.{B,H,W,D}`,
  `HFENCE.VVMA`, `HFENCE.GVMA`, plus Svinval `HINVAL.VVMA` and `HINVAL.GVMA`.
- **CSRs and traps**: Full M/H/VS CSRs (`mtval2`, `mtinst`, `hstatus`,
  `hedeleg`, `hideleg`, `hie`, `htimedelta`, `hcounteren`, `hgeie`, `henvcfg`,
  `htval`, `hip`, `hvip`, `htinst`, `hgatp`, `hgeip`, `vsstatus`, `vsie`,
  `vstvec`, `vsscratch`, `vsepc`, `vscause`, `vstval`, `vsip`, `vstimecmp`,
  `vsatp`), `GEILEN=0` (`hgeip`/`hgeie`/`hstatus.VGEIN` read-only zero),
  three-level trap and interrupt delegation, `VirtualInstr` vs `IllegalInstr`
  checks, `vstimecmp` + `htimedelta` Sstc timers, `mhpmevent.{VSINH,VUINH}`,
  and `henvcfg.PMM`/`hstatus.HUPMM` pointer masking.

## Vector extension

The hart implements RVV 1.0 with 32 vector registers, VLEN=256 and ELEN=64.
It supports 8-, 16-, 32- and 64-bit integer elements and 32- and 64-bit
floating-point elements. Set `mstatus.VS` before using vector instructions
or CSRs. Vector floating-point instructions also require `mstatus.FS`.

At reset `vl` is zero and `vtype.vill` is set. For supported configurations
the hart selects `min(AVL, VLMAX)` and preserves inactive and tail elements
even under agnostic policies. On a memory fault, `vstart` identifies the
element or segment to retry. Fault-only-first loads shorten `vl` on a
fault after element zero.

## User-mode pointer masking

With Ssnpm and Supm, supervisor software can use `senvcfg.PMM` (bits 33–32)
to select how many high bits U-mode data pointers can use for tags. Write
`00` to disable masking (the reset value), `10` for 7 bits, or `11` for 16.
Writing `01` preserves the previous setting.

Bare mode clears the tag bits. Sv39 sign-extends the remaining address
before checking that it is canonical. Data faults report the transformed
address. `MPRV` selects the effective privilege and `MXR` disables masking
even in Bare mode. Instruction fetches always use the full address.

## Performance monitoring

All 29 RV64 HPM counters support Sscofpmf. In the low 56 bits of
`mhpmevent3` through `mhpmevent31`, select `1` for cycles (one per hart
step, including stalls and traps) or `2` for retired instructions. Selector
`0` disables counting. Unsupported selectors read back as `0`.

Set `MINH`, `SINH`, or `UINH` to exclude a privilege mode. A counter that
wraps with `OF` clear sets `OF` and requests interrupt 13. Counting continues.
Clear `mip.LCOFIP` (or delegated `sip.LCOFIP`) to acknowledge the interrupt.
Read `scountovf` to identify the counters, reload them, and clear their
`OF` bits to rearm.

## Booting xv6-riscv

Build the `xv6-riscv` kernel and filesystem image and boot it (`Ctrl-A x` exits interactive mode):

    make xv6-riscv
    make xv6
    cargo run --release --bin xv6 -- xv6-riscv/kernel/kernel xv6-riscv/fs.img

Pass `--help` for scripted/headless options (`--input`, `--until`, `--max-steps`, `--persist`, `--dram-mb`, `--trace`), or pass them through `XV6_ARGS` (e.g. `make xv6 XV6_ARGS="--until 'init: starting sh'"`).

## Booting OpenSBI and Linux

Build OpenSBI (`opensbi/`), the Linux kernel (`linux/`), and the BusyBox initramfs (`busybox/`) into `target/linux/` and boot them (`Ctrl-A x` or `poweroff` exits):

    make linux-images
    make linux
    cargo run --release --bin linux -- target/linux/fw_jump.bin target/linux/Image target/linux/initramfs.cpio.gz

On Linux hosts with `riscv64-linux-gnu-gcc` installed, `scripts/build-linux.sh` cross-compiles natively; on macOS (or with `LINUX_BUILD_BACKEND=docker`), it builds inside the Docker image defined in `config/linux/Dockerfile`. Individual images can be built with `make opensbi`, `make linux-kernel`, and `make linux-initramfs` (set `FORCE=1` to rebuild when outputs are already up to date).

Pass `--help` for options (`--disk`, `--persist`, `--dtb`, `--cmdline`, `--dram-mb`, `--input`, `--until`, `--max-steps`, `--no-reboot`, `--trace`), or pass them through `LINUX_ARGS` (e.g. `make linux LINUX_ARGS='--input "uname -a\npoweroff\n"'`).

### Running a KVM guest

    make linux-kvm

boots the same kernel with a small KVM VMM (`config/linux/kvm/vmm.c`) in its initramfs. Type `kvm` at the shell to boot the same `Image` and initramfs again as a guest, in VS-mode behind Sv39x4. `poweroff` in the guest (or `Ctrl-]`) returns to the host's shell. `kvm -m <MiB> -a <bootargs> [Image [initrd]]` changes the defaults (64 MiB, `console=ttyS0 earlycon=sbi`). Scripted: `make linux-kvm LINUX_ARGS='--input "kvm; poweroff\nuname -a\npoweroff\n"'`.

## License

Copyright 2026 Ryan Cohen. Licensed under the [Apache License, Version 2.0](LICENSE).
Some files come from other projects and keep their licenses; [THIRD-PARTY.md](THIRD-PARTY.md)
lists them.
