# riscvalhalla

An RV64 RISC-V simulator in C++20 and a matching SystemVerilog RTL hart,
SoC and FPGA build for the Digilent Nexys A7-100T. Both boot OpenSBI and
Linux, and both can be checked instruction-for-instruction against Spike in
lockstep.

## What is implemented

- **C++ simulator (`src/`)** — every mandatory extension of RVA23U64 and
  RVA23S64: RV64IMAFDC (Zca, Zcb, Zcd, Zcmop), B (Zba, Zbb, Zbs), Zfa,
  Zfhmin, V (VLEN 128, ELEN 64) with Zvbb/Zvkb, Zvfhmin and Zvkt, Zicond,
  Zic64b, Zicbom, Zicbop, Zicboz, Zimop, Zawrs, Zihintntl, Zihintpause,
  Zicsr, Zifencei, Zicntr, Zihpm, Zkt, M/S/U modes with 16-entry PMP, Sv39
  (16-bit ASIDs, Svade, Svpbmt, Svnapot, Svinval), Sstc, Sscofpmf,
  Smstateen/Ssstateen, Ssnpm/Supm, and H (+ Sha). Includes a QEMU-`virt`
  platform (CLINT, PLIC, 16550A UART, VirtIO-MMIO block & network devices,
  test finisher) and a GDB stub.
- **SystemVerilog RTL (`rtl/`)** — a seven-stage in-order pipeline
  (`rtl/core.sv`) with our own multicycle FPU, VPU, ITLB/DTLB and hardware
  page-table walker, implementing the full RVA23U64/S64 + H + V ISA.
  Wrapped in `rtl/soc.sv` (CLINT, PLIC, 16550A UART, SiFive-compatible SPI
  master for microSD, LiteEth-compatible RMII Ethernet MAC, test finisher),
  `rtl/mem/system.sv` (split 32 KiB 2-way I/D caches with 512 B LUTRAM L0
  filter caches and 4 KiB boot ROM) and `rtl/fpga/nexys_a7.sv` (LiteDRAM
  DDR2-300, USB-UART, microSD slot and LAN8720A 100BASE-TX Ethernet at
  48 MHz).

## Prerequisites

- **Simulator and Linux boot**: a C++20 compiler (`clang++` or `g++`) and
  `dtc` (`brew install dtc` / `apt install device-tree-compiler`).
- **ISA tests and bare-metal builds**: `riscv64-elf-gcc` and
  `riscv64-elf-binutils`.
- **RTL simulation**: `verilator`, `lz4` and `zlib` (for FST waveforms).
- **Lockstep co-simulation** (optional): Spike (`riscv-isa-sim`), installed
  under `~/riscv/spike` (or `SPIKE=/path/to/spike`).
- **FPGA bitstream and board loader** (optional): Vivado (WebPACK covers
  the Artix-7 A100T), `openFPGALoader` (or Vivado's hardware manager), and
  Python 3 with `pyserial` (`pip install pyserial`).
- **Generating `riscv-arch-test`** (optional): `riscv-arch-test` generates
  its tests rather than shipping them, so building that suite also needs:

    riscv64-unknown-elf-gcc   # GCC 15 or newer
    sail_riscv_sim            # 0.13.1 or newer, the reference model
    uv (or mise)              # runs the generator
    ruby + bundler            # runs the UDB gem the generator leans on

## Setup

Initialize the `riscv-tests` and `riscv-arch-test` submodules:

    git submodule update --init --recursive

## Building and testing the simulator

    make tests

`make tests` builds the simulator and runs the C++ unit tests, the Verilator
harness self-test (when Verilator is installed), the directed H tests
(`tests/h/`), `riscv-hyp-tests` (when cloned at `HYP_DIR`), and both ISA
suites through `obj_dir/simulate`:

  - **riscv-tests** — the Berkeley suite, taken as it comes.
  - **riscv-arch-test** — generated against `config/riscvalhalla-rv64gc`,
    which describes the full RVA23U64/RVA23S64 hart to the generator. The
    tests probe for exactly what that config claims, so keep it in step with
    `src/rv64gc.cpp`.

Of the 3136 tests in the two ISA suites, 3096 pass; the 40 known failures
are 36 `riscv-tests` for optional extensions the hart does not claim (Zbc,
Zbkb, Zbkx, full Zfh) and 4 `Sm` arch tests whose golden signatures come
from sail 0.13.1 (which lacks H). Because of those 40 failures,
`./obj_dir/simulate` runs last and exits non-zero.

Run individual tests or suites, or pass simulator options through `SIM_ARGS`
(make claims anything starting with a dash):

    make sim SIM_ARGS=--trace riscv-tests/isa/rv64ui-p-add
    make hyp-tests
    make saildiff riscv-arch-test/work/riscvalhalla-rv64gc/elfs/rv64i/Zca/Zca-c.andi-00.elf
    ./obj_dir/simulate -v                              # a line per test, not just failures
    ./obj_dir/simulate --trace <elf>                   # one line per retired instruction
    ./obj_dir/simulate --max-steps N <elf>             # widen the timeout budget
    ./obj_dir/simulate --ram 256 <elf>                 # more RAM than a riscv-test's 4 MiB

## Booting firmware

`obj_dir/machine` runs firmware, and optionally a kernel, on a single-hart
platform laid out like QEMU's `virt` board, with the UART on your terminal:

    make boot                                          # OpenSBI alone, to its banner
    make boot KERNEL=boot/Image
    make rootfs && make boot KERNEL=boot/Image DISK=boot/rootfs.ext2 NET=user

`make boot` builds and runs `obj_dir/release/machine` (`-O3 -flto`). For
another fifth or so of speed, `make pgo` builds `obj_dir/pgo/machine` with
profile-guided optimization trained on a Linux boot (it needs `boot/Image`
and `boot/fw_jump.bin`); run it with `make boot MACHINE=obj_dir/pgo/machine`.

`make boot` compiles `dts/riscvalhalla.dts` and boots `boot/fw_jump.bin`,
OpenSBI's generic firmware (gitignored; unpack a release from
github.com/riscv-software-src/opensbi there). Ctrl-A x quits; Ctrl-C goes
to the guest. `./obj_dir/machine --help` lists the options; pass them
through `MACHINE_ARGS`.

## Booting Linux

`linux/build.sh` builds a kernel with `CONFIG_RISCV_ISA_V` enabled and a tiny
shell as `/init` (plus `/vtest` and `/vbench` in the initramfs) and copies it
to `boot/Image`, with its ELF beside it as `boot/vmlinux` for a debugger.
`make kvm-image` (`KVM_IMAGE=1 linux/build.sh`) builds `boot/Image-kvm`, a KVM
host kernel whose initramfs packs a minimal VMM (`/vmm`) and a nested Linux
guest kernel (`kvm` at the prompt) to exercise the H extension.
`linux/build-rootfs.sh` (`make rootfs`) creates a 32 MiB `lp64d` ext2 root
filesystem image (`boot/rootfs.ext2`) with dynamic `lp64d` glibc, BusyBox
(`ash`, `vi`, `top`, `awk`, `tar`, coreutils), and native TinyCC (`tcc`/`cc`
for compiling C directly on the guest) that works on both the simulator's
VirtIO block device (`DISK=boot/rootfs.ext2`) and the RTL/FPGA microSD slot
(`SD=boot/rootfs.ext2`, or written raw to a microSD card for the Nexys A7):

    linux/build.sh                 # DEBUG_INFO=1 adds DWARF to vmlinux
    make kvm-image                 # builds boot/Image-kvm (KVM host + nested guest)
    make rootfs                    # builds boot/rootfs.ext2 (BusyBox + glibc + TinyCC)
    make boot KERNEL=boot/Image DISK=boot/rootfs.ext2 NET=user

Networking (`NET=user` or `NET=tap:IFACE` on Linux) is shared between the
simulator's VirtIO-MMIO network device and Verilator's behavioral RMII PHY:
`user` provides an unprivileged virtual gateway at `10.0.2.2` (DHCP assigning
`10.0.2.15/24`, ARP, ICMP echo, and an HTTP/1.0 server on port 80).

On Linux `linux/build.sh` needs a riscv64 cross compiler (the script's header
lists the packages). On macOS it runs itself in Docker (OrbStack or Docker
Desktop): it builds an Ubuntu image with the tools once, and keeps the kernel
tree in a Docker volume, `riscvalhalla-linux`, since a kernel tree cannot live
on a case-insensitive filesystem. `/init` is built with no C library; without
a rootfs attached it drops to its built-in shell (`help` lists commands: `fpu`
exercises user-space FP context switching, `run /vtest` and `run /vbench` test
and time RVV under Linux, `dhcp`/`ping`/`httpget` exercise Ethernet, `kvm`
boots the nested guest on `Image-kvm`, and `poweroff` stops the machine). With
a rootfs image attached it mounts and switches root to `/sbin/init`
automatically.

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

## Lockstep co-simulation against Spike

`make cosim` builds `obj_dir/cosim/simulate` and `obj_dir/cosim/machine`,
the usual front ends with `--cosim`, which runs Spike beside the hart and
compares every step: pc, privilege (and H's V bit), all x, f and v registers,
the trap CSRs and any CSR either side wrote, and every store. It stops at the
first difference with a report: the instruction, what differs, both sides'
commit-log lines and the dozen steps before it.

It needs Spike (`riscv-isa-sim`) installed, by default in `~/riscv/spike`
(`SPIKE=` to point elsewhere):

    git clone https://github.com/riscv-software-src/riscv-isa-sim
    cd riscv-isa-sim && git submodule update --init
    mkdir build && cd build
    ../configure --prefix=$HOME/riscv/spike --with-boost=$(brew --prefix boost)
    make -j && make install

Then:

    make cosim-tests                                  # both suites, tests/h and hyp-tests
    make cosim-hyp-tests                              # riscv-hyp-tests alone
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
format with `--commit-log FILE`, which diffs against `spike --log-commits`
or against the RTL testbench. The release and PGO builds leave recording
out, for speed, and refuse the option.

## RTL core and simulation

`rtl/core.sv` is the SystemVerilog hart, wrapped in `rtl/soc.sv` with RTL
implementations of the CLINT, PLIC, 16550A UART, SiFive-compatible SPI master
(`rtl/spi.sv`), LiteEth-compatible RMII 100BASE-TX Ethernet MAC (`rtl/eth.sv`)
and test finisher, and driven by the Verilator testbench in `rtl/tb/tb.cpp`
(see [rtl/DESIGN.md](rtl/DESIGN.md) for the pipeline, VPU, H-extension,
timing, cache and FPGA design choices). When Spike is installed under `SPIKE`,
the testbench automatically links against it and checks every retired
instruction in lockstep via the core's RVFI port; without Spike, it judges
tests by `tohost` alone.

    make lint                                         # verilator --lint-only -Wall over rtl/
    make rtl                                          # build obj_dir/rtl/core/sim
    make rtl-tests                                    # riscv-tests (-p and -v), H, directed, audit and random tests
    make rtl-arch-tests                               # the whole riscv-arch-test suite on the RTL in parallel
    make rtl-sim riscv-tests/isa/rv64ui-p-add         # run one ELF on the RTL
    make rtl-fpu-test                                 # 1M random cases on rtl/fpu.sv vs softfloat
    make rtl-selftest                                 # verify the Verilator/cosim harness itself
    make rtl-boot KERNEL=boot/Image [SD=boot/rootfs.ext2] [NET=user]        # boot OpenSBI + Linux on the RTL core
    make rtl-system-tests                                                   # RTL_TESTS through the board cache and boot ROM
    make rtl-system-boot KERNEL=boot/Image [SD=boot/rootfs.ext2] [NET=user] # boot OpenSBI + Linux through the system model
    make rtl-fpga-parts-test                                                # self-checking DRAM bridge, UART PHY, SPI and RMII Ethernet testbench

Testbench options pass through `RTL_SIM_ARGS` or `RTL_BOOT_ARGS`:

    make rtl-sim RTL_SIM_ARGS="--wave obj_dir/rtl/add.fst" riscv-tests/isa/rv64ui-p-add
    make rtl-sim RTL_SIM_ARGS="--mem-latency 5 --mem-stall 60" riscv-tests/isa/rv64ui-p-add
    make rtl-boot KERNEL=boot/Image RTL_BOOT_ARGS="--profile --progress 1000000"

`make rtl-boot` and `make rtl-system-boot` use `dts/riscvalhalla-rtl.dts`,
which claims the full RVA23 + H + V ISA and maps the RTL SoC's SPI microSD
slot and LiteEth RMII Ethernet MAC in place of the simulator's VirtIO devices.

## FPGA build (Nexys A7-100T)

`rtl/fpga/nexys_a7.sv` targets the Digilent Nexys A7-100T
(`xc7a100tcsg324-1`): the SoC over split 32 KiB 2-way set-associative I/D
caches with 512 B LUTRAM L0 filter caches (`rtl/mem/cache.sv`) and a 4 KiB
boot ROM (`rtl/fpga/bootrom.S`) running at 48 MHz, bridged across asynchronous
FIFOs to a vendored LiteDRAM DDR2-300 controller (128 MiB at 75 MHz), plus the
board's USB-UART, SPI microSD slot, and SMSC LAN8720A 100BASE-TX RMII Ethernet
PHY (50 MHz MAC clock and +45° `eth_refclk` from the MMCM).

Stage the sources, constraints, boot ROM, LiteDRAM BIOS and board device
tree (`dts/nexys-a7.dts`), then build the bitstream in Vivado:

    make fpga-nexys
    cd obj_dir/fpga/nexys_a7
    vivado -mode batch -source build.tcl

Check `timing.rpt` ("All user specified timing constraints are met"), then
program `nexys_a7.bit` with `program.tcl`, Vivado's hardware manager, or
`openFPGALoader`:

    vivado -mode batch -nojournal -nolog -source program.tcl
    # or: openFPGALoader -b nexys_a7_100 obj_dir/fpga/nexys_a7/nexys_a7.bit

Once LiteDRAM finishes calibrating (LED 0 lights), load OpenSBI, Linux (or
`boot/Image-kvm` for KVM) and the device tree over the USB-UART at 3 Mbaud and
drop into a 115200-baud console (Ctrl-] exits):

    tools/fpga-load.py /dev/ttyUSB1 \
        --fw boot/fw_jump.bin --kernel boot/Image --dtb obj_dir/nexys-a7.dtb

(On macOS the second FTDI port is `/dev/cu.usbserial-XXXXXXXX1`.)

Run bare-metal hypervisor tests and `riscv-hyp-tests` directly on the board
(reprogramming `nexys_a7.bit` between tests to reset):

    make board-tests BOARD_PORT=/dev/ttyUSB1

For fast Artix-7 timing checks without Vivado, `rtl/fpga/place.sh`
synthesizes the core with Yosys/slang and runs openXC7's `nextpnr` placer
in Docker to report an fmax estimate.

## Benchmarks

`bench/` contains bare-metal CoreMark, Dhrystone, and vector-vs-scalar kernels
(`bench/vec/vbench.c`) on a minimal runtime (`bench/rt`) shared between
Verilator and the Nexys A7:

    make bench                              # CoreMark and Dhrystone on ideal bus and system model
    make bench-board PORT=/dev/ttyUSB1      # valid 10 s+ runs on the Nexys A7
    make vbench                             # RVV vs. scalar kernels on ideal bus and system model
    make vbench-board PORT=/dev/ttyUSB1     # RVV vs. scalar bare metal on the Nexys A7

On the Nexys A7 at 48 MHz (GCC 16 `-O2 -march=rv64gc`), the core scores
**1.90 CoreMark/MHz** (91.1 CoreMark) and **0.759 DMIPS/MHz** (36.4 DMIPS).
Because `rtl/vpu.sv` executes one element at a time to fit the Artix-7 A100T
alongside LiteDRAM and the caches, `vbench` retires 30–100× fewer instructions
than scalar code while trading off raw cycle throughput (see
[rtl/DESIGN.md](rtl/DESIGN.md)).
