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

Initialize `riscv-tests`, `riscv-arch-test`, and `xv6-riscv`:

    git submodule update --init --recursive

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
