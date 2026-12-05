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

## Debugging with gdb

`--gdb PORT` makes the machine wait, stopped at the firmware's first
instruction, for a debugger on `localhost:PORT`:

    ./obj_dir/release/machine --gdb 1234 --dtb obj_dir/riscvalhalla.dtb \
        --kernel boot/Image boot/fw_jump.bin

and in another terminal (any riscv64 gdb: `brew install riscv64-elf-gdb`,
or `gdb-multiarch`):

    riscv64-elf-gdb boot/vmlinux -ex 'target remote :1234' -ex 'break start_kernel'

Registers (x, f, the pc, every CSR the hart has, and `$priv` for the
privilege mode) read and write; memory goes through the page tables the
current mode uses, so kernel and user addresses work once the MMU is on.
`break`, `stepi`, `continue`, `watch`/`rwatch`/`awatch` and Ctrl-C all work.
Breakpoints are kept by the simulator, not written into guest memory, so
they work on read-only pages and leave the guest's own `ebreak`s alone. The
UART stays on the machine's terminal. `detach` (or quitting gdb) lets the
guest run on; `kill` ends the machine. LLDB works too:
`lldb -o 'gdb-remote 1234'`.

## Booting Linux

`linux/build.sh` builds a kernel with a tiny shell as `/init` and copies it
to `boot/Image`, with its ELF beside it as `boot/vmlinux` for a debugger:

    linux/build.sh                 # DEBUG_INFO=1 adds DWARF to vmlinux
    make boot KERNEL=boot/Image

On Linux it needs a riscv64 cross compiler (the script's header lists the
packages). On macOS it runs itself in Docker (OrbStack or Docker Desktop):
it builds an Ubuntu image with the tools once, and keeps the kernel tree in
a Docker volume, `riscvalhalla-linux`, since a kernel tree cannot live on
a case-insensitive filesystem. `/init` is built with no C library. Type
`help` at the prompt, and `poweroff` to stop the machine.

The kernel is 6.18 LTS with `linux/patches` applied, which add memory
tagging for user programs (Zimt, the draft RISC-V extension) with Arm
MTE's interface: `prctl(PR_SET_TAGGED_ADDR_CTRL)` with `PR_MTE_TCF_SYNC`,
`PROT_MTE` memory, and SIGSEGV (`SEGV_MTESERR`) on a tag mismatch. To boot
with it, build the firmware once and run the tagged boot, then type `mtag`
at the prompt:

    linux/build-opensbi.sh         # boot/fw_jump-zimt.bin
    make boot-zimt KERNEL=boot/Image

The kernel can tag its own memory too, for hardware tag-based KASAN, on a
firmware build that turns on S-mode tagging. KASAN's KUnit tests run at
boot and print their results before the prompt:

    KASAN=1 linux/build.sh         # boot/Image-kasan
    KASAN=1 linux/build-opensbi.sh # boot/fw_jump-kasan.bin
    make boot-kasan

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

## Lockstep co-simulation against Spike

`make cosim` builds `obj_dir/cosim/simulate` and `obj_dir/cosim/machine`,
the usual front ends with `--cosim`, which runs Spike beside the hart and
compares every step: pc, privilege, all x and f registers, the trap CSRs
and any CSR either side wrote, and every store. It stops at the first
difference with a report: the instruction, what differs, both sides'
commit-log lines and the dozen steps before it.

It needs Spike (riscv-isa-sim) installed, by default in `~/riscv/spike`
(`SPIKE=` to point elsewhere):

    git clone https://github.com/riscv-software-src/riscv-isa-sim
    cd riscv-isa-sim && git submodule update --init
    mkdir build && cd build
    ../configure --prefix=$HOME/riscv/spike --with-boost=$(brew --prefix boost)
    make -j && make install

Then:

    make cosim-tests                                  # both suites, every step checked
    ./obj_dir/cosim/simulate --cosim riscv-tests/isa/rv64ui-p-add
    ./obj_dir/cosim/machine --cosim -v --dtb obj_dir/riscvalhalla.dtb \
        --kernel boot/Image boot/fw_jump.bin          # Linux, checked throughout

A test whose run differs from Spike shows as `DIVERGED`, whatever it went
on to report; `machine` exits with status 3. `-v` also lists how Spike
differs from the hart at reset. `--cosim-log FILE` keeps Spike's own commit
log, and `--cosim-isa` overrides the extensions Spike is given. The check
runs at about 0.4 MIPS, so a Linux boot to the shell takes a minute or so.

Spike has no devices here: what the hart's devices did is handed to it.
Its interrupt lines and `time` are set from the hart's before each step,
a device read returns what the hart read, and a device write must match
the hart's. A read of a cycle or hpm counter takes the hart's value, since
Spike never sees idle steps or counts events.

The debug and cosim builds (`obj_dir/machine`, `obj_dir/simulate` and
`obj_dir/cosim/*`) can also write a commit log in Spike's `--log-commits`
format with `--commit-log FILE`, which diffs
against `spike --log-commits` or against an RTL testbench that writes the
same format. The release and PGO builds leave the recording out, for
speed, and refuse the option.
