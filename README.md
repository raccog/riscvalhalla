# riscvalhalla

A 64-bit RISC-V computer built from scratch: a simulator, a processor that runs on an FPGA, and an
operating system for it.

- **A simulator** in Rust, with no dependencies. It boots Linux and is the reference that the
  processor is checked against.
- **A processor** in SystemVerilog, with two cores and coherent caches. It boots Linux on a
  Digilent Nexys A7-100T board, with Ethernet and GDB over JTAG.
- **A microkernel** in Rust, with capabilities and drivers in user mode. It runs on both cores
  without any firmware below it, and you can log in to its shell over SSH.
- **A viewer**, a desktop app that shows what the processor does in every cycle.

The simulator and the processor both implement the RVA22 profile, which is RV64GC with bit
manipulation, cache management and a few more extensions.

## Try it

The microkernel in the simulator needs only [Rust](https://rustup.rs) and Make:

    git clone https://github.com/raccog/riscvalhalla.git
    cd riscvalhalla
    rustup target add riscv64imac-unknown-none-elf
    make run-kernel

It boots on two simulated cores, with a simulated network, to a shell. `Ctrl-A x` quits.

    > net
    address 10.0.2.15
    4 frames received, 4 sent, 0 damaged, and some lost 0 times
    > run primes 10
    2
    3
    5
    7

## What is where

| Directory | Contents |
| --- | --- |
| `src/` | the simulator, and the code that checks the processor against it |
| `rtl/` | the processor: cores and caches, devices (`soc/`), board (`fpga/`) and test benches (`tb/`) |
| `kernel/` | the microkernel, its drivers, IP stack, file server, entropy server, SSH server, shell, standard library and programs |
| `viewer/` | the viewer |
| `formal/` | formal proofs of cache coherence |
| `tests/` | tests for the simulator, the processor and the microkernel |
| `tools/`, `scripts/` | loading programs onto the board, network boot, building Linux, profiling |
| `config/` | descriptions of the processor for the test generator, and Linux's configuration |
| `bench/`, `benches/` | CoreMark and Dhrystone for the processor, and benchmarks of the simulator |

[AGENTS.md](AGENTS.md) is the detailed manual. It says how each part is designed, how to test a
change to it, and what has been measured.

## Setup for the rest

The tests, Linux and the processor need the submodules, of which Linux is the largest:

    git submodule update --init --recursive --recommend-shallow

What else you need depends on what you build:

| For | You need |
| --- | --- |
| `riscv-tests`, and programs for the board | `riscv64-elf-gcc` and `riscv64-elf-binutils` |
| the processor in simulation, and the viewer | a recent [Verilator](https://www.veripool.org/verilator/) 5 (5.020, which Ubuntu 24.04 has, is too old) and a C++ compiler |
| `riscv-arch-test` | `riscv64-unknown-elf-gcc` 15 or newer, `sail_riscv_sim` 0.13.1 or newer, `uv` or `mise`, and Ruby with Bundler |
| Linux images | `riscv64-linux-gnu-gcc` on Linux, or Docker elsewhere |
| the board | Vivado, Python with pyserial, and `dtc` for Linux |
| debugging with GDB | OpenOCD 0.12 or newer, and a GDB that knows RISC-V |
| SSH tests and simulated networking | `qemu-system-riscv64` (used only for QEMU's user-mode network backend) |

## The simulator

It interprets RV64GC and the rest of RVA22, with M, S and U modes and Sv39 paging. It has the
devices that Linux needs — a CLINT, a PLIC, a 16550 UART and a virtio disk — plus optional board
devices (`--card`, `--net`, `--seed`, `--ring`, `--secret`) for an SPI SD card, OpenCores Ethernet,
ring-oscillator entropy and the board secret so the microkernel's file and SSH servers can run
directly in the simulator.

    cargo run --bin simulate -- --trace <elf>    # one test program, with each instruction
    make run ELF=<elf>                           # any program, with its serial line in this terminal
    make linux                                   # build OpenSBI, Linux and BusyBox, and boot them

`poweroff` or `Ctrl-A x` ends Linux. Options go through `LINUX_ARGS`, such as
`make linux LINUX_ARGS='--input "uname -a\npoweroff\n"'`, and
`cargo run --release --bin linux -- --help` lists them.

`ISA=rtl` cuts the simulator, the Linux images and the arch tests down to exactly what the
processor has. The two differ only in small things, which AGENTS.md lists.

`--zimt` adds memory tagging by the draft [Zimt](https://github.com/riscv/riscv-memory-tagging)
extension: a load or store in user mode traps if its pointer's tag is not that of the memory. It is
off by default, as the draft can still change.

## The processor

Each core is a pipelined, in-order design that finishes at most one instruction per cycle. It has a
branch predictor, two levels of TLB, a pipelined floating-point unit, and 16 KiB each of
instruction and data cache. The data caches are kept coherent with MESI, and all cores share a
256 KiB L2 cache.

The design around the cores has a DDR2 controller, a serial line, an SD card controller,
100 Mbit/s Ethernet, a random number source made of ring oscillators, and a debug module. The DDR2
controller is [LiteDRAM](https://github.com/enjoy-digital/litedram), and all else is written for
this project.

On the Nexys A7-100T, with two cores:

| | |
| --- | --- |
| Clock | 48 MHz |
| CoreMark, on one core | 2.41 per MHz |
| Dhrystone, on one core | 1.17 DMIPS per MHz |
| LUTs | 40,377 of 63,400 |
| Block RAMs | 114 of 135 |

### In simulation

    make rtl riscv-tests/isa/rv64ui-p-add                              # one program
    make rtl RTL_ARGS="--vcd add.vcd" riscv-tests/isa/rv64ui-p-add     # with a waveform
    make linux-rtl                                                     # Linux, in a few minutes

`make rtl` runs the simulator beside the processor, compares the two after every instruction, and
stops at the first difference.

### On the board

    make fpga                      # build the bitstream, about 10 minutes
    make fpga-program              # load it
    make board-linux               # boot Linux over the serial line, and be its console
    make netboot ELF=<elf>         # or serve a program to the board over the network
    make board-console             # the terminal for that

Linux gets an address by DHCP and has an SSH server that lets in this computer's own keys. The
board can also boot from an SD card (`make sd-image`), but that has only been tried in simulation.

All of these are for two cores. `HARTS=1` builds and runs a design with one.

For GDB, start `openocd -f tools/openocd/nexys_a7.cfg` and connect with
`gdb -ex 'target extended-remote :3333' <elf>`. The cores show up as threads.

## The microkernel

The kernel starts in machine mode, with no OpenSBI, and does only what it has to: address spaces,
threads, messages and capabilities. A program can use only what it has a capability for, and that
goes for memory, devices and other programs alike. The drivers, the IP stack, the entropy server,
the file server, the SSH server and the shell are all programs in user mode, and each can run on
either core.

    make kernel SSH_KEYS=~/.ssh/id_ed25519.pub    # target/kernel.elf, with an SSH server for that key
    make netboot ELF=target/kernel.elf            # serve it to the board
    make run-kernel RUN_ARGS=--rtl                # or run it on the simulated processor, slowly

On the board it gets an address by DHCP, and says on the serial line which host key it has. Then
`ssh <address>` opens the shell. SSH takes only Ed25519 keys, and uses the
[sunset](https://github.com/mkj/sunset) crate. It also runs in the Rust simulator when started with
`--net` (used by `make kernel-ssh-tests` with QEMU's user network).

The shell on the serial line asks for a password if the kernel is built with
`PASSWORD_FILE=<file>`. With a password and no `SSH_KEYS`, there is also a shell on TCP port 23.
That one is unencrypted, so use it only on a network that you trust. The same goes for network
boot, which has no authentication.

`make std-program PROGRAM=notes` builds an ordinary Rust program with the standard library, with
threads, files, a TCP port and crates from crates.io, for the shell's `run`. See
[AGENTS.md](AGENTS.md#programs-with-the-standard-library).

The shell's `run` starts built-in programs or programs uploaded over SSH (`run --port 80 NAME`
grants a TCP port). With an SD card (`make card-image`, passed via `make run-kernel CARD=...` or
inserted in the board), the file server persists uploaded programs and files across restarts, and
the shell also has `ls`, `cat`, `rm`, `mkdir` and `mv`:

    make send PROGRAM=notes BOARD=<address>        # build and upload a program
    ssh <address> put NAME < program.elf           # upload a program for `run`
    ssh <address> put /notes < file                # upload a file to the SD card
    ssh <address> drop NAME                        # remove an uploaded program

### Filesystem images on the host

The block devices in `kernel/block` and the filesystem in `kernel/fs` run on the Mac or Linux
host with Rust and Make alone. From the repository root, try a round trip through a new image.

    make fs-tests
    make fs-image
    target/fs-image create target/files.img 64
    target/fs-image mkdir target/files.img /docs
    target/fs-image put target/files.img README.md /docs/readme
    target/fs-image ls target/files.img /docs
    target/fs-image get target/files.img /docs/readme target/readme.copy
    cmp README.md target/readme.copy
    target/fs-image check target/files.img

Each command opens the image afresh. `create` takes a size in MiB and `get` needs a new
destination. Both refuse to overwrite host files. `put` replaces an existing file inside
the image. See `target/fs-image --help` for `cat`, `mv`, `truncate` and `rm`.

The image holds a single RVHFS001 volume. Use the tool to access it. For the microkernel's file
server, `make card-image` builds a partitioned SD card image with a volume in its second partition.
Keep images you want to save outside `target/`, which `make clean` removes.

## The viewer

    make viewer ELF=riscv-tests/isa/rv64ui-p-add
    make viewer-kernel             # the microkernel
    make viewer-linux              # Linux, from its shell prompt on

The viewer runs the SystemVerilog, and steps through it by cycle or by instruction, forwards and
back. It shows:

- the pipeline of each core, with the reason for every stall
- the source files and the line each core is executing
- registers, CSRs, memory and page tables, and why each trap came
- what the caches, TLBs and branch predictor hold, and how a line moves between the cores
- where the cycles went

**Skip to** runs ahead to a function in the simulator, which is hundreds of times as fast, and goes
on in the processor from there. Right-click a register or a value in memory for **Find last
change**, which goes back to the instruction that changed it, or **Trace value**, which shows how
it was computed.

In **Source**, choose a core and open files from the explorer. Each core has its own tabs.
**Live** follows execution. The other tabs keep their place while you step. Use **Expand source**
for more room, and enter text or a line number such as `:120` in a file's search box.

Use **Step into** (F11), **Step over** (F10), or **Step out** (Shift+F11) to follow the selected
core. Right-click a line for **Run to cursor**. A breakpoint on either core can interrupt a step.
The **Debugger** sidebar shows the call stack, including inlined functions. Select a frame to
open its source and inspect its arguments and locals. Expand a pointer or struct to inspect
its contents. Optimized builds can leave some variables unavailable.

Click an executable line to set or remove a breakpoint for all cores. **Breakpoints** lists
the active stops and takes you to their source. The viewer saves lines by full file path in
`$XDG_STATE_HOME/riscvalhalla/breakpoints.json` (by default
`~/.local/state/riscvalhalla/breakpoints.json`). It resolves them again on restart.
Source tracking needs an ELF built with `-g`. Without it, **Live** shows instructions and
the viewer saves address breakpoints separately for each program.

With `make viewer-kernel`, open **OS inspection** to see both cores, the shared run queues,
blocked threads, IPC waiters, capability trees and the physical pages mapped by each address
space. Click a physical address to open Memory or a cycle in the scheduler or allocation
history to go back there. The viewer reads the microkernel's symbols and debug information.
It keeps the last 256 events of each kind per core since the last skip or restart.

To see two memory-tag faults, run the heap test in the viewer and press **Run**.

    make target/kernel-heap.elf
    make viewer ELF=target/kernel-heap.elf VIEWER_ARGS=--zimt

**Memory tags and allocations** shows the pointer and memory tags at each mismatch.
The heap sets tags on allocation and clears them on free. The viewer groups consecutive
SETTAG writes, including any made directly by a program. With `--zimt` the RTL cores run
from reset, since the simulator cannot hand off the tagging state.

## Tests

    cargo test --lib           # the simulator's unit tests, which need nothing else
    make tests                 # those, riscv-tests and riscv-arch-test on the simulator
    make rtl-tests             # the processor: the ISA tests, random programs and cache coherence
    make rtl-formal            # formal proof of dual-core cache coherence (OSS CAD Suite)
    make soc-smp-tests         # two cores with all devices, as on the board
    make fs-tests              # host tests for block devices, SD card and RVHFS001 filesystem
    make kernel-tests          # the microkernel, in the simulator and on the processor
    make kernel-ssh-tests      # OpenSSH integration tests in the Rust simulator
    make kernel-ssh-rtl-tests  # the same SSH suite on the Verilated RTL SoC
    make viewer-tests          # what the viewer shows, against the processor
    make viewer-os-tests       # OS inspection with the microkernel and its tagged heap test
    make fpga-tests            # on the board itself

`cargo test` has one test for each ISA test program, so you can pick some by name, as in
`cargo test --test riscv_tests -- rv64ui_p`.

The simulator itself can be checked step by step against two others:

    make lockstep <elf>        # against Spike, installed in ~/riscv/spike or where SPIKE says
    make lockstep-tests        # the same, for all ISA tests
    make saildiff <elf>        # against the Sail model, by the order of instructions only

`make bench` measures how fast the simulator is, and `make profile` where its time goes.

## License

Copyright 2026 Ryan Cohen. Licensed under the [Apache License, Version 2.0](LICENSE).
Some files come from other projects and keep their licenses; [THIRD-PARTY.md](THIRD-PARTY.md)
lists them.
