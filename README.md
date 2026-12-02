# riscvalhalla

## Prerequisites

    riscv64-elf-gcc riscv64-elf-binutils verilator yosys

riscv-arch-test generates its tests rather than shipping them, so building that
suite needs a little more:

    riscv64-unknown-elf-gcc   # GCC 15 or newer
    sail_riscv_sim            # 0.13.1 or newer, the reference model
    uv (or mise)              # runs the generator
    ruby + bundler            # runs the UDB gem the generator leans on

## Setup

Initialize riscv-tests and riscv-arch-test.

    git submodule update --init --recursive

## Building

    make tests     # build and run the ELF loader test

## Booting firmware

`obj_dir/machine` runs firmware, and optionally a kernel, on a single-hart
platform laid out like QEMU's virt board, with the UART on your terminal:

    make clean && make CXXFLAGS=-O2 obj_dir/machine
    make boot KERNEL=path/to/Image

`make boot` compiles `dts/riscvalhalla.dts` and boots `boot/fw_jump.bin`,
OpenSBI's generic firmware (gitignored; unpack a release from
github.com/riscv-software-src/opensbi there). Leave out `KERNEL` to stop at
OpenSBI's banner. Ctrl-A x quits. `./obj_dir/machine --help` lists the
options; pass them through `MACHINE_ARGS`.

Building the device tree needs `dtc` (`brew install dtc`).

## Testing

`make tests` runs both ISA suites through the simulator:

  - **riscv-tests** — the Berkeley suite, taken as it comes.
  - **riscv-arch-test** — RV64I and M only, generated against
    `config/riscvalhalla-rv64gc`, which describes the hart to the generator.
    The tests probe for exactly what that config claims, so keep it in step
    with what `src/rv64gc.cpp` really executes: claiming an extension the hart
    does not have fails every test in the preamble, and dropping one that it
    does have leaves it untested.

Options go through `SIM_ARGS`, since make claims anything starting with a dash
for itself:

    make sim SIM_ARGS=--trace riscv-tests/isa/rv64ui-p-add
