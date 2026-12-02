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

    make boot KERNEL=path/to/Image

`make boot` builds and runs `obj_dir/release/machine` (`-O3 -flto`). For
another fifth or so of speed, `make pgo` builds `obj_dir/pgo/machine` with
profile-guided optimization trained on a Linux boot (it needs `boot/Image`
and `boot/fw_jump.bin`); run it with `make boot MACHINE=obj_dir/pgo/machine`.

`make boot` compiles `dts/riscvalhalla.dts` and boots `boot/fw_jump.bin`,
OpenSBI's generic firmware (gitignored; unpack a release from
github.com/riscv-software-src/opensbi there). Leave out `KERNEL` to stop at
OpenSBI's banner. Ctrl-A x quits. `./obj_dir/machine --help` lists the
options; pass them through `MACHINE_ARGS`.

Building the device tree needs `dtc` (`brew install dtc`).

## Booting Linux

`linux/build.sh` builds a kernel with a tiny shell as `/init` and copies it
to `boot/Image`:

    linux/build.sh
    make boot KERNEL=boot/Image

It needs a Linux host with a riscv64 cross compiler (on macOS, an OrbStack
or Docker container with this repository mounted); the script's header
lists the packages. The hart has no FPU, so the kernel is built with
`CONFIG_FPU=n` and `/init` with no C library. Type `help` at the prompt,
and `poweroff` to stop the machine.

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
