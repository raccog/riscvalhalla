# AGENTS.md

This file provides guidance to AI coding agents when working with code in this
repository. It is the single source of truth for agent instructions;
`CLAUDE.md` only points here, so put changes in this file.

## Commands

```
make tests                 # build ISA suites and run cargo test
make bench                 # run the CPU benchmarks
make bench-cpu             # Berkeley qsort and mm (BENCH_CC needs C library headers)
make profile               # profile the CPU benchmarks into target/profile/
make profile-cpu           # profile qsort and mm (PROFILE_BENCH=qsort|mm, PROFILE_SECS, PROFILER)
make riscv-tests           # build the Berkeley suite only
make riscv-arch-test       # generate + build the arch-test suite only
make riscv-arch-test ISA=rtl  # the same for what the RTL core has, which runs them too
make opensbi               # build target/linux/fw_jump.bin from opensbi/
make linux-kernel          # build target/linux/Image from linux/
make linux-initramfs       # build target/linux/initramfs.cpio.gz from busybox/
make linux-images          # build OpenSBI, Linux kernel, and BusyBox initramfs
make linux                 # build images and boot OpenSBI + Linux in the simulator
make linux ISA=rtl         # same, with the images and the simulator cut to what the RTL core has
make linux-rtl             # boot those images on the SystemVerilog core (a few minutes)
make run ELF=<elf>         # run a program with its serial line on this terminal, on two harts
make run-kernel            # the microkernel that way, with a simulated network, built first; RUN_ARGS=--rtl for the RTL core
make card-image            # an SD card for the microkernel's files, target/card.img; then make run-kernel CARD=target/card.img
make card-tests            # the board's own test of its SD card, tests/soc/sdcard.c, in the simulator
make lockstep <elf>        # run an ELF with each step checked against Spike
make lockstep-tests        # both ISA suites with each step checked against Spike
make rtl <elf>             # run an ELF on the SystemVerilog core, checked against the simulator
make rtl-tests             # riscv-tests, the ISA=rtl arch tests (if built), random programs and cache coherence
make rtl-tests-spike       # the same, checked against Spike
make rtl-lint              # Verilator's lint, which must stay clean
make rtl-formal            # prove that the caches of two cores are coherent (OSS CAD Suite; 15 minutes)
make rtl-fpu-test          # the FPU alone against SoftFloat (FPU_ARGS='<cases> <seed>')
make rtl-ethernet-test     # the Ethernet controller alone, with random traffic
make soc-tests             # the core with its devices and boot ROM, simulated from the serial line in
make debug-tests           # the debug module and debug mode, over the simulated JTAG port
make gdb-tests             # the same with GDB and OpenOCD
make fpga                  # build the Nexys A7-100T bitstream (needs Vivado; about 10 minutes)
make fpga-program          # load it into the board
make fpga-run              # run a program on the board (PROGRAM=<elf>, PORT=/dev/ttyUSB1)
make fpga-tests            # device and memory checks and riscv-tests on the board
make board-linux           # boot the ISA=rtl images on the board, and be its console
make board-bench           # CoreMark and Dhrystone on the board
make board-speed           # latency and speed of its memory
make soc-bench             # the same, much shorter, in simulation
make netboot ELF=<elf>     # serve a program to a board that boots over the network
make netboot-linux         # serve the images of board-linux to it
make fpga-reset            # what CPU_RESET does, over the USB cable (needs OpenOCD)
make soc-net-tests         # network boot in simulation, with a network that loses things
make viewer ELF=<elf>      # a window on the pipelines of two cores, to step through
make viewer-linux          # Linux in it, from the shell's prompt on
make viewer-kernel         # the microkernel in it, built first
make viewer-tests          # what it shows, against the core
make kernel                # build the microkernel into target/kernel.elf
make std-program PROGRAM=notes   # build a program with Rust's standard library, for the microkernel's `run`
make ip-tests              # test the IP stack in kernel/ip on this machine
make fs-tests              # block devices, filesystem and image tool on this machine
make fs-image              # build target/fs-image for the host
make kernel-tests          # boot it on two harts of the simulator, and of the RTL core
make kernel-proofs         # prove parts of the capability code with Kani
make kernel-verus          # prove copies, `revoke`, rights and memory for any number of slots, with Verus
make kernel-entropy-tests  # the random numbers, with ring oscillators that fail in simulation
make kernel-ssh-tests      # its SSH server, in the Rust simulator with OpenSSH (needs QEMU; ~2 min)
make kernel-ssh-rtl-tests  # the same, on the Verilated RTL board (needs QEMU; minutes)
make soc-cycles            # a simulated board that says where the core's cycles go
make fpga HARTS=1          # with one core, not two; the other targets with cores take HARTS too
make clean                 # cargo clean
make lint                  # cargo clippy --all-targets
```

Once the ISA test ELFs are built, invoke Cargo directly to run subsets:

```
cargo test                                         # unit tests + both ISA suites
cargo test --lib                                   # unit tests only
cargo test --test riscv_tests -- rv64ui_p::add     # one riscv-tests case
cargo test --test arch_tests -- rv64i::I           # one arch-test group
```

Run a single ELF with the CLI simulator — via Cargo or `make sim` (make claims
anything starting with a dash, so options go through `SIM_ARGS`):

```
cargo run --bin simulate -- --trace riscv-tests/isa/rv64ui-p-add
cargo run --bin simulate -- --max-steps N <elf>
make sim SIM_ARGS=--trace riscv-tests/isa/rv64ui-p-add
```

Boot OpenSBI and Linux with the `linux` binary target (or `make linux`):

```
make linux-images
make linux
cargo run --release --bin linux -- target/linux/fw_jump.bin target/linux/Image target/linux/initramfs.cpio.gz
```

Any other program that uses the serial line runs with `run` (or `make run`), which `linux` is
a shorthand for: they differ in what they load and share the rest, options included. Ctrl-A x
quits.

```
cargo run --release --bin run -- --isa rtl --harts 2 target/kernel.elf
```

When a failing test does not say enough to localize itself, diff our PC stream
against sail's on the same ELF:

```
make saildiff riscv-arch-test/work/riscvalhalla-rv64gc/elfs/rv64i/I/I-add-00.elf
```

It prints the first place the two part company and the surrounding lines of our
own trace, and leaves both traces in `target/saildiff`. Two caveats: it
compares PCs only; and a divergence is not by itself a
bug, since sail runs from `sail.json`, a separate description of the hart that
can legitimately disagree with the DUT yaml.

To compare more than PCs, run the ELF in lockstep with Spike; see "Lockstep" below:

```
make lockstep riscv-tests/isa/rv64ui-p-add
make lockstep-tests
target/lockstep/release/linux --lockstep spike <the usual arguments>
```

`simulate --commits` prints each step in the format of Spike's
`--log-commits`, and needs no Spike.

Toolchain: the Makefile drives `riscv64-elf-*` (`RISCV_PREFIX`), while
`config/riscvalhalla-rv64gc/test_config.yaml` hardcodes `riscv64-unknown-elf-gcc`
and `sail_riscv_sim`. Those live in `~/riscv/bin` and
`~/riscv/sail/sail-riscv-Mac-arm64/bin` and are pinned into `env.PATH` in the
gitignored `.claude/settings.local.json`; a `compiler_exe executable not found`
error is a PATH gap, not a missing toolchain.

Submodules must be initialized first: `git submodule update --init --recursive`.

## Architecture

An RV64 interpreting simulator in Rust (2024 edition, zero external crate
dependencies), and a smaller SystemVerilog core, checked against it; see "RTL"
below.

- `src/hart.rs` — the hart (`Hart`). `Hart::step(&mut bus)` is the single entry point:
  it takes a pending interrupt if there is one, otherwise calls `execute()`
  (which dispatches to the instruction families in `src/hart/`, returning `Result<u64, Trap>` with
  the next PC) and turns any `Err(trap)` into `trap_entry(trap)`. Faults
  propagate via `?` all the way down — a memory access returns `Err(Trap)`,
  `Csrs::read`/`write` return `Err(Trap)` on privilege or implemented checks —
  so an instruction that faults never reaches its writeback.
- Every memory access an instruction makes goes through `Hart::load`,
  `Hart::store`, or `Hart::fetch_instr`; nothing in `execute()` touches
  `bus` directly, leaving a single place for address translation, cross-page
  splitting, and post-MMIO interrupt/time synchronization (`Hart::sync_bus_state`).
  Each carries an `Access` (`Fetch`/`Load`/`Store`) down to `Bus` so a miss
  names the right cause, and the AMOs read with `Access::Store` since an AMO
  reports a store/AMO fault for both halves of its read-modify-write.
  `Hart::data_address` applies Ssnpm/Supm pointer masking (`senvcfg.PMM`) to
  effective U-mode data accesses when MXR is clear. `Hart::translate_access`
  keeps the transformed address for faults and bypasses paging in effective
  M-mode or Bare mode. For Sv39 it checks canonicality and consults the
  software TLB (`src/tlb.rs`). On a miss or permission/D-bit mismatch it
  walks three levels, enforcing
  `Svpbmt` (`menvcfg.PBMTE` + leaf `PBMT` bits 62:61) and `Svnapot` (leaf bit
  63 for 64 KiB regions cached as individual 4 KiB translations). A fault
  reading a PTE keeps the cause the walk raised and reports the virtual
  address that started the walk.
- `src/tlb.rs` — set-associative Sv39 software TLB with separate tables for
  4 KiB, 2 MiB, and 1 GiB pages, ASID/global tagging, dynamic `pte_permits`
  checking against current privilege and `mstatus.{SUM,MXR}`, and
  `sfence.vma`/`sinval.vma` invalidation.
- `src/tagging.rs`, `tests/zimt.rs` — memory tagging for U-mode; see "Memory tagging"
  below.
- `src/decode.rs` and `src/decode/encodings.rs` — `Instr` bitfield accessors, sign-extension helpers
  (`sext`, `sext32`), and all opcode/funct3/funct5/funct6/funct7/funct12
  constants. Add new encoding constants here rather than writing bare bit
  patterns in `execute()`.
- `src/csr.rs` — `Csrs` holds a flat `[u64; 4096]`, a separate `hw_mip` mask
  for hardware-driven interrupt lines (`MSIP`/`MTIP`/`SEIP`/`MEIP`, OR'd on
  reads without latching into software-writable `mip.SEIP` on `CSRRS`/`CSRRC`),
  plus a `BTreeMap<u16, CsrEntry>` describing each implemented CSR: reset
  value, write mask, read mask, optional `alias` (so shadow CSRs like
  `sstatus`→`mstatus` and `cycle`→`mcycle` share storage), optional `shift`
  for sub-register aliases, and optional `legalize` hook for WARL fields no
  mask can express. A legalizer receives `(old, raw_written)`, so returning
  `old` drops an illegal write whole (used by `satp` to reject unimplemented
  modes). Implementing a CSR means adding a `csrs.implement(...)` line in
  `Csrs::new()` in `src/csr/setup.rs`.
- `src/regs.rs` — `Registers` (where `set(0, _)` is a no-op so x0 stays
  hardwired to zero) and `FloatRegisters`.
- `src/bus.rs` — `Device` MMIO trait, `Ram`, and `Bus` (a `BTreeMap` of
  mapped devices populated from an ELF's `PT_LOAD` segments plus attached
  peripherals). Any access outside a mapped device (or an instruction fetch
  from non-executable MMIO) returns an access fault matching the `Access` it
  was given. `Bus::poll_irqs` feeds device IRQ lines into the PLIC and samples
  hardware `mip` bits and CLINT `mtime`.
- `src/clint.rs` — SiFive-compatible CLINT (`msip`, `mtimecmp`, `mtime`),
  ticking `mtime` once per step and driving `MSIP`/`MTIP` in `mip` plus the
  `time` CSR.
- `src/uart.rs` — NS16550A-compatible 16550 UART with RX FIFO, TX buffer,
  DLAB divisor latch, loopback, and RDA/THRE interrupt generation.
- `src/plic.rs` — RISC-V PLIC with 64 sources, M-mode (context 0 → `MEIP`)
  and S-mode (context 1 → `SEIP`) targets, priority/threshold arbitration,
  and gateway claim/complete state machine.
- `src/entropy.rs` — ring-oscillator entropy sampler (`0x100a_0000`, matching `rtl/soc/entropy.sv`
  and `rtl/tb/ring_model.h`) and read-only 32-byte board secret (`0x100b_0000`), attached by `run`
  when `--net`, `--seed`, `--ring`, or `--secret` is passed.
- `src/ethernet.rs` — OpenCores Ethernet MAC (`0x1009_0000`, PLIC IRQ 7, matching `rtl/soc/ethernet.sv`)
  connected to Unix datagram sockets `<name>.{board,host}` for `tools/simnet.py` and `tests/soc/ssh_test.py`.
- `src/virtio.rs` — minimal VirtIO 1.1+ MMIO block device (`virtio-blk`)
  with a single virtqueue, DMA reads/writes against guest RAM, capacity config
  space, and interrupt status/ack.
- `src/syscon.rs` — SiFive Test / Finisher syscon device (`sifive,test1`) at
  `0x0010_0000` for OpenSBI SRST poweroff and reboot.
- `src/fdt.rs` — zero-dependency Flattened Device Tree (FDT v17) serializer
  generating the QEMU-virt-compatible DTB for OpenSBI and Linux.
- `src/trap.rs` — `Exception`, `Interrupt`, and `Trap` types plus display
  formatting for trace output.
- `src/elf.rs` — a self-contained ELF64 reader (no external crates), parsing
  headers, segments, sections, and entry point.
- `src/platform.rs` — shared platform helpers (`add_dram`, `setup_arch_platform`,
  `setup_linux_platform`, `load_program`, `load_linux`) and
  memory-map constants (DRAM at `0x8000_0000`, Syscon at `0x0010_0000`, CLINT
  at `0x0200_0000`, PLIC at `0x0C00_0000`, 16550 UART at `0x1000_0000` on PLIC
  IRQ 10, VirtIO-blk at `0x1000_1000` on PLIC IRQ 1, HTIF `TOHOST_PASS`) shared
  by `simulate`, `run`, `linux`, and the test harnesses.
- `src/commit.rs`, `src/lockstep.rs`, `src/spike.rs`, `src/spike_shim.cpp`,
  `tests/lockstep.rs` — lockstep comparison; see "Lockstep" below.
- `src/bin/simulate.rs` — standalone CLI runner
  (`simulate [--no-zimt] [--trace] [--commits] [--lockstep spike|self] [--max-steps N] <elf>`)
  for both suites. Detects an arch test by the `.text.rvmodel` section, uses
  `platform::setup_arch_platform` or `platform::add_dram`, reads console output
  from the bus `Uart16550`, and checks the HTIF `.tohost` word.
- `src/console.rs` — what `run` and `linux` share: their options (`Options`), and `run`, which
  steps the simulator's harts or the RTL cores with the UART on the terminal (`Ctrl-A x`) or
  on scripted `--input`/`--until`, and does the syscon's poweroff and reboot.
- `src/bin/run.rs` — CLI runner (`run [OPTIONS] <elf>`) for a program with nothing below it.
  Every hart starts at its entry point in M-mode, with its number in a0 and 0 in a1, as after
  a network boot of the board. The devices are Linux's.
- `src/bin/linux.rs` — CLI runner (`linux [OPTIONS] <opensbi> <kernel> [initrd]`)
  that boots OpenSBI (`fw_jump.bin`/`.elf`) and a Linux `Image` (at
  `DRAM_BASE + 2 MiB`) with 256 MiB default DRAM, auto-generated (or custom
  `--dtb`) FDT, optional `--initrd` and VirtIO-blk `--disk`.
- `src/spi.rs` — the board's SPI controller with an SD card in its slot, `--card FILE` for `run`. It
  panics on what the protocol does not allow. Without a card the slot is empty.
- `tests/disk.rs` — the virtio disk from a guest's side: `tests/support/disk.S` is a
  driver that copies half of the disk to the other, inverted, with an interrupt for
  each request. After a change to it, run `make tests/support/disk.bin`.
- `build.rs`, `tests/riscv_tests.rs`, `tests/arch_tests.rs` — `build.rs` scans
  `riscv-tests/isa` and `riscv-arch-test/work/riscvalhalla-rv64gc/elfs` and
  generates one `#[test]` function per ELF so Cargo runs and filters every test
  case individually. Unimplemented `riscv-tests` suites (and individual
  unimplemented feature tests like `rv64mi-p-pmpaddr`) are emitted with
  `#[ignore]` via `ENABLED_RISCV_TEST_SUITES` / `IGNORED_RISCV_TESTS` in
  `build.rs` so default `cargo test` stays green while still allowing on-demand
  runs with `--ignored`.
  `tests/support/elf_discovery.rs` holds the scan. Both suites also have an
  `every_built_elf_has_a_test` test, which fails if the ELFs on disk are not the
  ones tests were generated for; `touch build.rs` fixes that.

## Memory tagging

The simulator, RTL core (`RtlOptions::default`), `soc.sv` (`ZIMT = 1`), `viewer`, `simulate`,
`run`, `linux`, and `rtl` all enable the draft Zimt extension v0.51 by default, with 4-bit tags
kept in a table in virtual memory (Svatag). Only U-mode's loads and stores are checked, and
precisely. There is no 7-bit mode, and no tagging for S-mode or M-mode. The RTL core has it
where its input `zimt` is 1.

Pass `--no-zimt` (or call `Csrs::disable_zimt` / set `zimt: false`) to turn it off, which is
needed for Zimop arch tests (ADDTAG changes what `MOP.RR.1` does even while tagging is off) and
for `--lockstep spike` (neither Spike nor Sail has Zimt). `tests/zimt.rs` covers the rules of
the draft.

The draft has no numbers for the CSRs or the bit in PTEs. Here `svittu` is `0x5c0`,
`senvmtagexclude0` and `1` are `0x5c1` and `0x5c2`, and MTAG is bit 58 of a leaf. Expect
to change them. The head of `src/tagging.rs` has what else the draft leaves open.

To use it, S-mode points `svittu` at the table, sets `senvcfg.MT_MODE` (bits 35:34) to `10`
and `senvcfg.PMM` to `10` or `11`, without which there are no checks, and sets MTAG on the pages
to check. On a page of code, MTAG instead exempts the accesses that its instructions make.
A wrong tag is a software-check exception (cause 18) with 4 in `stval`.

In the core, `zimt` is a constant: `soc.sv` has a parameter `ZIMT` for it, 1 by default, and
the test bench has `RtlOptions::zimt`, also `true` by default (tests for arch-test/Zimop and
Spike set `zimt: false`).

- The memory stage does the checks, in a state machine (`TAG_PAGES` and on) that an
  instruction goes through before its access is made as ever. Each page of the access is
  translated, for its MTAG and to keep out of the table. Then the address of its tags is
  translated and the doubleword with them read from the data cache, or two. This waits until
  commit is empty.
- With data and tags in the cache, a load or store that is checked takes 4 cycles longer, and
  one that is not takes 1 longer while tagging is on. While it is off nothing does.
- The TLBs keep MTAG and whether the page is I/O. Fetch passes MTAG along with each doubleword
  of code, as the TLB may have lost the page by the time that the instruction makes its access.
- SETTAG only finds its addresses there. Commit reads and writes each doubleword of tags as it
  does for an AMO, with the bus held in between, so two harts can set two tags in one byte.
- GENTAG and the simulator draw from the same shift register, so lockstep compares its tags.
- `random_tagging_programs` in `tests/rtl.rs` runs random programs with a table of tags on
  one core and two, and fails if one of the things it is for never came up. MTAG changes
  only in those for one core: with two, the bench cannot tell which of two PTEs a core went by
  if they differ in that alone.
  `RTL_HARTS=2` leaves out the runs on one core. SETTAG has
  `harts_set_tags_in_one_byte` and `walks_wait_for_settag`.
- `tests/soc/tags.c` uses tags on two cores, with and without paging. `make soc-smp-tests` and
  `make fpga-tests` run it.
- `rtl::handover` transfers `svittu`, `senvmtagexclude0`, `senvcfg.MT_MODE`, `mstatus.MTAG_I`,
  and `medeleg` bit 18 alongside the other CSRs when memory tagging is enabled.

## Lockstep

Every step of a hart is repeated by a reference, and the first difference stops
the run with a report: what differed, the step, and the twelve before it.

- `Commit` (`src/commit.rs`) describes one step: PC, instruction, mode, trap,
  the x and f registers and CSRs written, and the stores. It also carries what the
  reference cannot know: the interrupt lines and time the step sampled, what
  devices answered, and what they wrote to RAM. An interrupt is a commit of its
  own with no instruction. WFI makes one commit, when it retires.
- `Recorder` steps a `Hart` and fills a `Commit`. The hooks for it in
  `Hart` and `Bus` do nothing unless a recorder is stepping the hart.
- `Checker` (`src/lockstep/check.rs`) compares commits with a `Reference`. It never
  sees the hart under test, only its commits, and keeps its own copy of the
  registers and CSRs from them. `Lockstep` joins a `Recorder` and a `Checker`.
- There are two references. `SpikeReference` (`src/spike.rs`) checks this
  simulator. `HartReference` is this simulator, for checking RTL;
  `--lockstep self` runs the simulator against it, which tests only the
  lockstep code.

To check an RTL core, fill a `Commit` at each retirement and pass it to
`Checker::check`. Writes that leave a value unchanged may be listed or not.
Until the core reports CSR writes, call `Checker::ignore_csr_writes`; the cause
and value of a trap are still compared. For a core that lacks extensions,
narrow the reference to the ones it has: `Csrs::narrow` for a `Hart`,
`SpikeReference::with_isa` for Spike.

Spike is behind the `spike` Cargo feature. It needs a C++ compiler and
riscv-isa-sim installed under `SPIKE` (default `~/riscv/spike`): run its
`configure --prefix=$HOME/riscv/spike`, then `make install`. Cargo's other
builds do not need it. `tests/lockstep.rs` runs the same generated test list as
the other two suites.

When the hart gains an extension, add it to `ISA` in `src/spike.rs`, or Spike
will trap on it. Where Spike and the hart may both be right, `tolerated` names
the CSR bits that may differ and `may_differ` the instructions. Add an entry only
for a difference the spec allows, and say why.

Lockstep runs at about 4% of normal speed: under a minute for the ISA suites,
but about three for a Linux boot. To check a boot, run it normally, and use lockstep
to find where a failure starts.

## RTL

`rtl/` holds a pipelined, in-order core with M, S and U modes and Sv39 (Svade, 16-bit
ASIDs), for RVA22. It has no PMP, like the simulator, and its two triggers are only
for a debugger. Misaligned loads and stores work; misaligned atomics trap.

- `core.sv` — the pipeline (decode, execute, memory, commit, write), the data bus and
  the retirement port. Its header says what each stage may do and gives the
  rules of the buses. An instruction samples the interrupt lines once, as it
  enters the memory stage, and is interrupted or not on that basis.
- `frontend.sv` — fetch: a queue of doublewords, cut into instructions. `btb.sv` is
  the branch predictor: 512 branches and jumps, and 2048 counters looked up by address
  and history. Beside it is a stack of eight return addresses. Fetch keeps the history and
  the stack, and each instruction takes along what they were, so that execute can put them
  right after a wrong prediction. Predictions may be wrong in any way; execute checks
  every instruction against its own. The branches and the counters are in block RAM, which
  is read with the address that fetch will have in the next cycle.
- `tlb.sv` — a 16-entry fully associative TLB for all page sizes, used once for
  fetches and once for data. Its entries have no ASID: a write to `satp` empties both, and a
  fence empties the one for fetches, and the one for data too unless it names an address. `ptw.sv` is the walker they share, on the data bus. It
  first looks in `l2tlb.sv`, which has 512 pages of 4 KiB in block RAM and answers in three
  cycles. An SFENCE.VMA for more than one address empties that in 512 cycles, without holding
  anything up. `tests/support/tlb.S` tries every kind of fence on it.
- `multiplier.sv` takes the same time for any operands. `divider.sv` takes two to six
  cycles, and 8 for every 8 bits that the quotient may have.
- `alu.sv`, `bitmanip.sv` — B and Zicond. What `alu.sv` does can be used in the next
  cycle; the results of `bitmanip.sv` are used a cycle later, as they come too late.
- `fpu_misc.sv` — the parts of Zfa and Zfhmin that need shifts, in four cycles of
  execute, or 35 for FCVTMOD.W.D, which shifts a bit at a time.
- `fpu.sv` — F and D, spread over the stages from execute to write, one operation per
  cycle. Only `fpu_divider.sv`, for division and square root, holds execute up: 28
  cycles for a double and 14 for a single. Rounded results are made in the
  write stage and go into a register, from which the registers, `fflags` and
  `mstatus.FS` are written, and an instruction that needs one waits in decode until
  it is there. `fregfile.sv` has the registers.
- `csr.sv` — CSRs, trap entry and return, interrupt choice. `decoder.sv` turns
  every reserved encoding into `UNIT_ILLEGAL`; `rvc_expander.sv` rewrites
  compressed instructions first.
- `memory_system.sv` — the caches of any number of cores: `icache.sv`, `dcache.sv`,
  `coherent_bus.sv`, which joins them, and `l2cache.sv` behind that; see "Caches" below.
- `block_ram.sv` — a block RAM for whatever is not plain words. Vivado made 150,000
  flip-flops of an array of structs that was meant to be one.
- `tb/` — the Verilator top level, for one to three cores, which reads the CSRs and
  cache states by hierarchical reference, and its C interface. `src/rtl/` drives
  that with this crate's `Bus` for memory and devices, and `src/rtl.rs` makes a
  `Commit` of each retirement.
- `src/isa.rs` — `IsaSubset`, read from the core's `misa`. `Hart::execute` and
  `Csrs::narrow` use it to make the simulator lack what the core lacks.

The core is behind the `rtl` Cargo feature, for which `build.rs` runs Verilator
(override with `VERILATOR`). `tests/rtl.rs` runs each ISA test with the caches and
without, each with memory that answers at once and that stalls at random, and
then `random_programs`. Those come from
`tests/support/random_program.rs`: random code in all modes, whose trap handler
switches address spaces, damages PTEs and raises interrupts. After a change to
the core, run more of them:

```
RTL_SEEDS=0..1000 cargo test --release --features rtl --test rtl random
```

A failure names the seed; `RTL_SEEDS=7..8` repeats it alone. If you add a feature,
teach the generator about it, then break the feature on purpose and see that a
test fails.

Runs of thousands of programs meet two differences that are not bugs. About once in
500 there is a `device:` mismatch, described next. As often with caches, and more
rarely without, a program runs an instruction that it has overwritten, and that
instruction loads the doubleword it is in: the reference is given the old code to
run, and so loads it. The hart's value is then the right one.

The core and the simulator differ, and the tests avoid it, when a misaligned
access to a device crosses a doubleword: the core makes two accesses. With Spike
the tests also avoid stores that fault on their second page, which there have
already written the first.

`make linux-rtl` boots the ISA=rtl images on the core: `linux --rtl`, with the
devices, console and options of the simulator's boot. The core starts at
`reset_pc`, in a boot ROM made by `rtl::add_boot_rom` that gives OpenSBI the hart
ID and device tree in a0 and a1. The boot takes a few minutes and has no
reference. If one fails, add `--lockstep self`, which stops at the first wrong
step but is slower.

### Formal checks

`rtl/formal/run.sh [check...]` checks one core with
[riscv-formal](https://github.com/YosysHQ/riscv-formal): that no program, no memory timing and
no interrupt makes an instruction of RV64I, C, Zba, Zbb or Zbs go wrong within 15 cycles of
reset. It needs Docker and the OSS CAD Suite. All 125 checks take about an hour; `insn_cpop_ch0`
alone takes half of one. It covers no more than its files say:

- `formal_core.sv` reports each instruction the way riscv-formal wants it, by looking into the
  core. What is assumed is at its end: no paging, no pointer masking, no errors on the data bus.
- `core.ys` cuts off the branch predictor's tables, the FPU, the multiplier and the divider.
  They give any value at any time, so their own results are not checked. `bitmanip.sv` is cut
  off too, but for the checks of its instructions.
- riscv-formal has no model of Zcb, Zicond or the compressed floating-point loads and stores.
- `pc_bwd`, `causal` and `unique` say little of a core that finishes in order.

A failure may be a state that the core cannot be in. Look at `trace.vcd` in the check's folder
before believing it. After a change here, break the core on purpose and see that a check fails.

### Caches

Each core has an instruction cache and a write-back data cache, of 16 KiB in four
ways of 4 KiB, with 64-byte lines. A way's data is one block RAM. Bits 11:0 of an
address are not translated, so both can be looked up before the TLB has answered.
2 GiB from `0x8000_0000` are cached (`CACHEABLE`), and all else goes to a port for
devices, one access for each of the core's.

- `coherent_bus.sv` carries out one transaction at a time, for the requesters in
  turn. The data caches keep MESI states and snoop it. Its header has the steps,
  and its ports the rules for memory and devices.
- A data cache makes an access in the cycle it answers it, with the line in a state
  that allows it, and the core has one access under way at a time, none speculative
  but the walker's reads. So the memory order is sequentially consistent, and
  FENCE has nothing to do.
- An AMO is a read and then a write from the commit stage. The cache holds snoops
  off in between, so nothing of this core's may come there that could need the bus:
  a page-table walk did, and could deadlock.
- The core compares an SC's address and size with the LR's, and the cache knows
  whether another hart has written to the line since, even if the line has left
  the cache. It decides in the cycle of the write. A failed SC asks for the line
  only to read, or it could make another hart's fail for ever.
- A line that has just come is used once before it can be snooped away.
- The instruction cache is not coherent. FENCE.I empties it, and its refills get
  modified lines from any data cache. `RtlCore::stale_code` shows the reference the
  old code when the core runs some.
- `dmem_req_ready` and the RAMs' addresses must not depend on the TLB, which is
  the core's slowest path.
- A line comes from the word that was missed on, and round to the one before it. That
  word is answered as it comes, and hits are answered while the rest does. Lines that are
  written back go in the order in which their successors come, so as to stay ahead.
- All caches replace by tree-PLRU. A counter for all sets, as there was before, threw
  lines out of 8 KiB that a loop was reading.
- `l2cache.sv` is one cache of 256 KiB for all cores, between the bus and memory. To the
  bus it is memory, and has no part in coherence. It reads the next line ahead, up to the
  end of the 4 KiB, for as long as that is used. Two reads and a write can be under way.

DMA is not coherent: nothing snoops for a device that writes to memory. The
testbench refuses a virtio disk unless the caches are off (`--no-caches`). AMOs and
reservations are not atomic between harts on devices.

The simulations with three cores have an L2 of 16 sets (`build.rs`), so that lines leave
it often.

`src/rtl/machine.rs` keeps RAM as programs see it apart from what the caches have
written back, and compares every answer of every cache with the last store by any
hart. `tests/coherence.rs` has three harts do that to each other: random traffic
in place of the cores, and programs on real ones. After a change, run more:

```
COHERENCE_SEEDS=0..4000 cargo test --release --features rtl --test coherence
```

Then break what you changed on purpose, and see that a test fails.

`make rtl-formal` proves the same for two cores, whatever they do and for as long as they
run. `formal/caches/caches_check.sv` has the rules and what the cores may do, and
`check.py` runs the model checker. It needs the OSS CAD Suite: set `OSS_CAD_SUITE` to its folder.

- The RTL is read as it is. All data memories, tags and states keep only the entry that is
  watched (`mem_abstract.v`), and the rest reads as anything, so the model is small though
  the caches have their full size. `l2_model.sv` takes the place of the L2 and memory: it
  keeps the rules at the bus's ports, and may be as slow as it likes.
- The proof is by induction over one cycle, so it needs `lemma` in `caches_check.sv`: what
  holds in the caches between accesses. After a change to the caches a lemma can fail
  though no rule does. Then it is the lemma that has to change. Try a new one with
  `FORMAL_ARGS=--simulate` first, which takes a minute and prints the seed and cycle.
- `FORMAL_ARGS='--set 0'` is one of its 64 runs, in 10 seconds, and enough while you work.
  `FORMAL_ARGS=--bugs` breaks the caches in 11 ways, and sees that each is noticed.
- It does not prove that every access is answered some day, nor anything about
  `l2cache.sv`, the core, or three cores.

### Several cores

`HARTS` is a parameter of `soc.sv`, `memory_system.sv`, `clint.sv`, `plic.sv` and
`tb_top.sv`, and 1 by default there; the Makefile's is 2. Hart `h` has `msip` at `4*h`, `mtimecmp` at
`0x4000 + 8*h`, and PLIC contexts `2*h` (M) and `2*h + 1` (S), in the RTL and in
`Clint::with_harts` and `Plic::with_harts`. There is one `mtime`. A `Hart` of the simulator
is one hart, and `Harts` has several take turns; `Bus::hart_lines` is for the RTL's others.

- `run --rtl --harts 2`, the same with `linux`, and `rtl --harts 2` run two cores, up to 3
  (`RTL_HARTS` in `build.rs`). They need the caches, and Spike cannot be their reference.
  Without `--rtl`, `run` and `linux` have the simulator's harts take turns.
- `make linux-rtl` boots `Image-smp`, which `SMP=1` makes
  `scripts/build-linux.sh` build with `config/linux/smp.config`. The firmware and
  initramfs are those of one hart: OpenSBI finds the harts in the device tree, where
  `LinuxDtbConfig::harts` puts them, and has HSM, IPIs and remote fences.
- `tests/soc/smp.c` is a program for two harts. `make soc-smp-tests` runs it on
  `soc.sv` with two cores, then all of `soc-tests`; `two_harts` in `tests/rtl.rs` runs
  it in lockstep, from `tests/support/smp.bin`. After a change to the source, run
  `make tests/support/smp.bin`.
- `random_programs_on_several_harts` has two or three run one random program, over the
  same code, data and page tables. After a change to the core or caches, run more with
  `RTL_SEEDS`. It meets the two differences above, 8 times in 3,500.

In lockstep every core has a reference `SingleHart` with RAM of its own. An access takes
effect in the cycle in which it is answered, and in that cycle `RtlCore::share_stores`
makes it in the other references and clears their reservations; the instruction then
retires and is checked against its own. What is checked is as with one hart: the pc,
registers, CSRs, traps and stores, so a load must return what the last store by any
hart left there, and an SC must fail if another hart has written to the line. After a
store the doubleword at the physical address the core used is compared too.

This much is taken from the RTL:

- interrupt lines, `mtime`, and what devices return, as with one hart;
- the order of accesses to memory, which `Machine` checks for the caches: each answer
  has to be the last value stored;
- that an SC failed. One may fail for no reason;
- when each half of a load across two doublewords was made, if another hart wrote to
  the first in between. The parts of an AMO get no such allowance;
- which of several PTEs a translation used. If the page tables as they are do not give
  the core's page or fault, any PTE will do that its walker has read since the hart's
  last SFENCE.VMA (`Machine::walked`, `translate_as_hart`). An SFENCE.VMA for one address
  ends that for its leaf PTEs, but not where it names another ASID than the current;
- old code until FENCE.I, as with one hart.

### Speed

The Linux boot takes, in cycles per instruction, not counting those asleep in
WFI, and with memory that answers after so many cycles (`--latency`; a line then
comes in 8 more). This was before the L2; "Linux on the board" has figures with it:

| memory | caches | none |
| --- | --- | --- |
| 1 cycle | 1.51 | 1.21 |
| 16 cycles, a guess at DDR2 at 62.5 MHz | 1.94 | 6.59 |

A load's result can be used three instructions later without waiting, a
mispredicted branch costs three cycles, and a CSR instruction about four. No path
should start at a trap condition worked out in the same cycle and stop the whole
pipeline: that is why SYSTEM instructions spend two cycles in commit and a trap is
entered in the cycle after it is found.

A hit in the data cache starts the whole pipeline again in the same cycle, and that
was long the slowest path. So the cache looks an access up through a read port of its
own, with no snoop in the way; a TLB asks each entry whether it permits the access
before it picks one; and `c_done` and `m_go` take the cache's answer last, with all else
worked out beside it. Keep it so when you change them.

Two more that were in the way: decode knows the numbers of an instruction's registers
late, so it works out for all 32 which have to be waited for and looks the answer up; and
the FPU makes the rounded sum both ways while it finds out which it needs.

Do not write functions that index module-level arrays. Vivado has built wrong
hardware from one.

### The board

`rtl/soc/` puts devices and DRAM around the core and its caches, at the simulator's
addresses, and `rtl/fpga/` puts that on a Nexys A7-100T with its 128 MiB of DDR2.

- `soc.sv` — the cores, `memory_system`, `dram_bridge.sv` and `peripherals.sv`: the
  boot ROM (`0x1000`), CLINT, PLIC, UART, SPI, Ethernet, the sampler of the ring oscillators and power control
  behind an address decoder. Anything else is an access fault. The header of `peripherals.sv` gives the port that every
  device has.
- `dram_bridge.sv` — takes lines from the caches' memory port to LiteDRAM's native
  port, across to its clock through three `afifo.sv`. Its header says what the native
  port does not check; `rtl/tb/litedram_model.h` does.
- `clint.sv`, `plic.sv`, `uart.sv` — as in `src/`, except that the PLIC has 16
  sources, and the UART takes time to send, has FIFOs of 16 bytes and faults on
  accesses wider than a byte. `uart_phy.sv` is the serial line.
- `spi.sv` — an SPI controller for the microSD slot, at `0x10050000`, PLIC source 6. It has
  the registers of SiFive's, so Linux drives it with `spi-sifive` and `mmc_spi`. The
  simulator has no such device. The CPU moves each byte, so there is no DMA to be
  incoherent.
- `ethernet.sv` — a 100 Mbit/s full-duplex Ethernet controller at `0x10090000`, PLIC source
  7; see "Ethernet" below.
- `entropy.sv` — samples eight ring oscillators for random numbers, at `0x100a0000`, without an
  interrupt; see "Random numbers" below.
- Power control, in `peripherals.sv`, takes the codes of `src/syscon.rs` at `0x100000`. A
  reset does all that CPU_RESET does. For `poweroff` the board is held in reset until
  CPU_RESET is pressed.
- `fpga/nexys_a7.sv` — clock (48 MHz), LiteDRAM, reset and LEDs. `mtime` runs at 12
  MHz. A device tree for the board has to say so; the simulator's says 10 MHz.
- `fpga/litedram/` — the DDR2 controller, generated by `gen.sh` from
  `nexys_a7.yml`, with its own 75 MHz clock and a small CPU that calibrates the DDR2
  after each reset. Do not edit the Verilog.
- `fpga/bootrom.S` — loads programs over the UART at 3 Mbaud, runs them, and
  reports how they end, or the trap that ended them. Its header has the protocol.
  Harts other than 0 wait there for an IPI, and run each program too. `start.S` sends
  them to `other_main`, or back if there is none.
- `fpga/sdboot.c` — the part of the ROM that looks for a card after a reset; see "Booting
  from an SD card". `fpga/netboot.c` is the part that asks the network if there is none; see
  "Booting over the network". `fpga/boot.h` is what they share. The ROM has 4 KiB, of which
  only a few bytes are free: `romhex.py` stops the build if it gets too long.
- `tools/board.py` — the other end of that, for the board (`--port`, which needs
  pyserial) or the simulation (`--sim`). It patches riscv-tests to hand `tohost` to
  the boot ROM. Between programs the board needs no reset unless one hangs; then
  press CPU_RESET or run `make fpga-program`.
- `tests/soc/` — programs in C: `devices.c` checks the devices and address map,
  `sdcard.c` the SPI controller and a card (`make soc-sd-tests`, part of `soc-tests`),
  `ethernet.c` the Ethernet controller through the PHY's loopback, which needs no cable,
  `memory.c` checks the DRAM and measures it, `speed.c` measures all levels of memory
  (`make board-speed`), and `hello.c` prints. Add a check to
  `devices.c` with any change to a device.
- `tb/soc_sim.cpp` — the simulated board. `litedram_model.h` stands in for the
  controller and the DDR2, with rough timing, so the simulation says nothing about
  calibration or the pins.
- `tb/ethernet_phy.h` — the simulated board's Ethernet PHY, which is as strict.
- `tb/ring_model.h` — the simulated ring oscillators, for `Vsoc --seed N --ring RING=PATTERN[@MS]`,
  where a ring repeats a pattern of bits, from a time on if one is given.
- `tb/sd_card.h` — the simulated card, for `Vsoc --sd FILE`. It ends the simulation on what
  the specification forbids, such as a clock that is too fast.

No reference checks these runs, unlike `make rtl-tests`; when a program fails here,
try it there first. The simulation starts afresh for every program, but the board runs
them one after another, so what the core keeps from one (its TLBs, say) can break the
next unless `setup` in the boot ROM clears it.

The sizes here were measured before the core became about 4,300 LUTs smaller, so take that
off the total: the design used 27,251 of 63,400 LUTs, of which LiteDRAM has 3,881, the
caches and their bus 2,667 and Ethernet 978, and 102 of 135 block RAMs, 68 of them for the
L2. For the slack of the cores look at `clk_mmcm` in `timing.rpt`: the figure for the whole
design can be LiteDRAM's, at 75 MHz.

To see which module LUTs belong to, synthesize with `-flatten_hierarchy none`. In the usual
build Vivado moves logic from one module to another.

`make board-speed` measures memory, here in cycles for a load that depends on the one
before, and in MB/s for whole lines in order:

| | L1 | up to 256 KiB | 4 MiB | read | write | copy |
| --- | --- | --- | --- | --- | --- | --- |
| one core | 3 | 13 | 27 | 146 | 121 | 60 |
| one of two, the other idle | 3 | 14 | 28 | 146 | 101 | 57 |
| one of two, the other copying | 3 | 29 to 42 | 48 | 104 | 73 | 43 |
| one core, before the L2 | 3 | 20 to 31 | 31 | 89 | 73 | 37 |

`make fpga`, `fpga-program` and `fpga-tests` are for a design with two cores, kept in
`target/fpga-2`; `HARTS=1` gives them one with one core, in `target/fpga`. With two it uses 40,377 LUTs, about 14,400 for each core, and 114
block RAMs, and meets 48 MHz with 0.3 ns of slack. `fpga-tests` runs `smp.c` and `tags.c` too. A riscv-test never
lets go of a hart other than 0, so `board.py` sends those back to the ROM before the test
starts.

### Debugging

GDB can stop the cores, look at them and step them, on the board over the USB cable that
programs it, and in simulation. It needs OpenOCD 0.12 or later and a GDB that knows RISC-V,
which Arch's `gdb` does. OpenOCD and Vivado's `hw_server`, which can outlive Vivado, cannot
have the cable at the same time.

```
openocd -f tools/openocd/nexys_a7.cfg    # the board; -c "set HARTS 1" before -f for one core
gdb -ex 'target extended-remote :3333' kernel.elf

tools/board.py --sim "target/soc/sim2/Vsoc --jtag 9824" console    # or this, and sim.cfg
```

The cores are GDB's threads, and stop together. `break` writes an EBREAK, so code in ROM, or
that is not mapped yet, needs `hbreak`. There are two hardware breakpoints or watchpoints
for each core. A watchpoint stops before the access, only when that starts at exactly its
address.

- `rtl/soc/debug_transport.sv` — from JTAG to the debug module's registers. The JTAG state
  machine is the FPGA's own, which lends the design two instructions (BSCANE2);
  `rtl/tb/jtag.h` stands in for it in simulation, on a TCP port, with the same numbers.
- `rtl/soc/debug_module.sv` — version 1.0 of the RISC-V debug specification. Its header has
  how it makes a halted core run short programs, which is all the access to registers and
  memory that there is. So memory cannot be read while the cores run.
- `core.sv` — debug mode is entered in place of an instruction as it gets to the memory stage,
  as interrupts are, and by an EBREAK if `dcsr` says so. While there are watchpoints, each load
  and store takes a cycle more, to be compared with them before it is made.
- `csr.sv` — `dcsr`, `dpc` and the triggers, which exist in debug mode only. In M-mode they
  are illegal instructions, so the simulator needs none of this and lockstep is as before.

An EBREAK is for the debugger only while GDB is connected, which `core.cfg` sees to: `detach`
or `quit` hands it back to the program and lets the cores run on. If GDB is killed instead, the
cores stay as they were, until a reset.

What a debugger does in debug mode does not count in `mcycle` or `minstret`, but `mtime` runs
on. Interrupts wait during a single step. A reset from the debugger (`monitor reset halt`) is
what CPU_RESET does, but for the debug module.

`tests/debug/dmi_test.py` tests all that by itself, `tests/debug/gdb_test.py` that OpenOCD
and GDB agree. Add to the first with any change to these. The second also runs on the board,
named `board` in place of the simulator.

### Benchmarks

`bench/` has CoreMark (EEMBC's sources with our `core_portme.*` and `ee_printf.c`),
Dhrystone (riscv-tests' version) and a small runtime for them. `make board-bench` runs
them on hart 0 through `tools/bench.py`, long enough for a valid CoreMark, and
`make soc-bench` runs short ones in simulation. With GCC 16.2 at -O2:

| at 48 MHz | CoreMark/MHz | CoreMark | DMIPS/MHz | DMIPS |
| --- | --- | --- | --- | --- |
| this core | 2.41 | 115.8 | 1.166 | 56.0 |
| the core on branch `aigen` | 1.90 | 91.1 | 0.759 | 36.4 |

The code that is timed is the same for both, instruction for instruction: the other core
had F, D and more, but these programs were built for RV64GC and use none of it. Do not
build them with `-ffreestanding`, which costs Dhrystone GCC's string builtins.

### Where the cycles go

`make soc-cycles` builds `target/soc/cycles/Vsoc`, the simulated board of one core with
`tb/cycles.sv` bound into it. That charges each cycle in which commit finishes nothing to
one cause, and `tb/cycles.cpp` adds them up. It takes the place of `target/soc/sim/Vsoc`:

```
CYCLES_OUT=cycles.txt tools/bench.py --sim target/soc/cycles/Vsoc target/bench/rtl/coremark-10.elf
CYCLES_TRACE=trace ...    # every instruction too, at 32 bytes each
make target/pipeline_model && target/pipeline_model trace
```

A program that reads `cycle` or `mcycle` begins a new table, so the benchmarks' timed part
and each `cpi COMMAND` in Linux have their own. `tools/pipeline_model.cpp` works out from a
trace how long other pipelines would take. For this core it is within 1.1% of the
simulation, which in turn is within 2% of the board for the Linux programs below. When you
change the pipeline, change the model's first configuration to match and compare again.

Of all cycles, in percent, with the RV64GC images of December 2026:

| | cycles per instruction | finishing one | wrong predictions | load results | walks for data | instruction misses | load misses | store misses |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| CoreMark | 1.25 | 80 | 3 | 13 | 0 | 0 | 0 | 0 |
| Dhrystone | 1.09 | 92 | 3 | 3 | 0 | 0 | 0 | 0 |
| Linux boot | 1.33 | 76 | 5 | 4 | 0 | 4 | 3 | 5 |
| `gzip` | 1.68 | 60 | 4 | 13 | 6 | 0 | 15 | 2 |
| `gunzip` | 1.22 | 82 | 2 | 11 | 0 | 1 | 1 | 2 |
| `sort` | 1.24 | 81 | 4 | 9 | 1 | 1 | 3 | 1 |
| 30 times fork and exec | 1.59 | 63 | 4 | 7 | 0 | 7 | 6 | 8 |

Dhrystone also spends 3% in the divider, and CoreMark 4% waiting for products.

### The viewer

`viewer/` is a desktop app (egui) that runs the RTL core and shows each stage in each cycle:
the instruction, why it waits or why there is none, its operands and where they are forwarded
from, the registers and CSRs with what has changed, a diagram of the last instructions, what
caused the last traps, memory, what the caches, TLBs and branch predictor hold, and how a line
moves between the cores' caches. It steps by cycle or by instruction, forwards and back, and
runs to a function or address, or to the next trap. It is a workspace of its own, so that this crate has no dependencies. `--harts 2`
shows either of two cores, and `--check` runs in lockstep.

- `rtl/tb/probe.sv` is bound into the core by the Cargo feature `probe`, beside `cycles.sv`,
  whose reasons it uses. It calls C functions (`probe.cpp`) with what is in the pipeline
  before each clock edge, as only then the stalls can be explained. The core and the other
  simulations have nothing of it.
- `rtl/tb/contents.sv` is bound into `tb_top.sv` in the same way. It tells what the caches,
  TLBs and branch predictors hold, and counts hits and misses. That is too much for every
  cycle, so it does it only when `probe_show` rises, which the viewer has it do once for each
  frame. It is what the last cycle left, while the probe has the pipeline during it.
  `src/rtl/contents.rs` has it in Rust. The sizes in both are those of the RTL.
- `rtl/tb/lines.sv`, bound in the same way, tells of each transaction of the interconnect for a
  line, what every data cache does about it, and which access it is for. It speaks only when a
  line changes hands or state, so not of hits that change nothing. `src/rtl/lines.rs` makes
  a `Happening` of the cycles that belong together, and forgets the later ones on the way back.
  It keeps 400,000, then drops those of the older half of the time.
- `src/rtl/probe.rs` has what `probe.sv` tells as `Probe`, and `Timeline`, which follows each
  instruction through the stages. It is an error if a stage does not get what the one before
  it sent.
- `tests/probe.rs` runs random programs and compares both with what the core retires, and the
  contents with the testbench's own view of the caches, with where accesses were translated
  to, and with the jumps. What happened to the lines has to add up to what the caches hold, and
  be for the instruction that retires next. After a change to the pipeline, the caches, the
  interconnect, the TLBs or the predictor, change `probe.sv`, `contents.sv` and `lines.sv`, and
  run it.
- Registers and CSRs are as the instruction in the write stage leaves them.
- "Source" (`viewer/src/source.rs`) follows each core's commit stage, then write, then the
  oldest instruction still on its way. In an empty pipeline it keeps the last one that
  finished. It looks up the PC in the ELF's DWARF line tables, or those of the symbol files
  for Linux. Where there is no source it uses the instructions of the core's `Timeline`.
  `make viewer-tests` builds `tests/debug/target.S` with line numbers to check both cores.
- Source breakpoints (`viewer/src/source/breakpoints.rs`) use the file and line across
  all cores, or the PC in the instruction view. Run, Run to and Run to trap check for
  new instructions in commit on every cycle, even at slow speeds. Steps, simulator
  skips and replay ignore breakpoints. Restart resolves the lines in the reloaded ELF.
- "Memory" shows what is at an address, function, variable or register, of which it follows
  the value, and `satp` stands for its page table. It is RAM as programs see it
  (`Machine::system`), so also what is only in a cache yet, and as the last cycle leaves it: a
  store is made in commit, before its instruction is in the write stage. Devices are not read.
- What has changed in memory comes from `Machine::mark_ram`, which has pages copied before they
  are written. Where another `Sim` takes the place of the one from before, on some ways back,
  that one's memory is kept until the next step.
- `viewer/src/paging.rs` goes through the page table by the rules of `ptw.sv`, and says what is
  wrong if that fails. Its test compares it with the simulator. If the walker changes, change
  it too. It also finds what a TLB still has from before the page table was changed.
- "Run to" stops when the instruction there reaches commit, not decode: what is in the stages
  before may yet be dropped, and only then has everything older finished, so that the
  registers are as it finds them.
- "Run to trap" stops when a trap of the kinds chosen beside it is in the write stage, so the
  CSRs have what it has put there. "Traps" has the last 64 of the core, and says why each
  came (`viewer/src/traps.rs`). That is worked out when it is taken, from the registers as it
  found them, as the page table soon changes. It follows the rules of `riscv_pkg.sv` (which
  accesses a page permits), `csr.sv` and `decoder.sv` (what is illegal). If these change,
  change it too. For Linux it takes the names of system calls from `sys_call_table`.
- The program in `viewer/tests/programs/mod.rs` traps in every way that one can make a program do, and
  `explains_what_traps` in `viewer/tests/ui.rs` checks what is said of each.
- A click on a CSR opens "CSR", which says what each of its bits means now
  (`viewer/src/csrs.rs`). It describes the fields that `rtl/csr.sv` has, so a new field or CSR
  belongs there too: `describes_the_bits_that_csrs_have` compares them with the bits that a
  program can change in the simulator. For `mip` it adds what the devices ask for, which the
  list of CSRs leaves out.
- "Line between cores" (`viewer/src/lines.rs`) follows one line: a lane for each core with its
  MESI state, time going down, and for each change who wanted it and why the others did what
  they did. It stays with the physical line, also if it was chosen by a register. Without one it
  lists the lines that went between the cores the most, which also finds false sharing. The
  words follow the rules of `dcache.sv` and `coherent_bus.sv`: if those change, change them too.
  A row is one transaction, whose changes are some cycles apart: hover for each, and "Next
  change" stops at each. The names of a line are those of what the cores wanted in it, not of
  what starts it. Caches have physical addresses, and Linux's symbols are virtual ones:
  `viewer/src/names.rs` goes from one to the other, also for the variables of which each core
  has its own. What Linux allocates has no name.
- "Performance" has the cycles per instruction of each core over time, and what the cycles of
  the core shown went to (`viewer/src/costs.rs`), by the reasons of `rtl/tb/cycles.sv`, which
  charges each cycle to one thing. A new reason needs a place in `GROUPS`. What is recorded are
  sums at regular cycles, so on the way back the later ones are just dropped. The graphs are
  `egui_plot`'s, whose version goes with egui's: update both together.
- To go back, `src/rtl/history.rs` puts back a state from before, and the core runs from there.
  States are 1000 cycles apart, and further apart the longer ago they are. Each has the whole
  Verilated model (`--savable`), the CLINT, PLIC and UART, and what has been overwritten in RAM
  since. So a core that has gone back must do the same again: whatever else its state comes to
  depend on has to be saved too. `tests/probe.rs` compares every cycle. With `--check` it
  starts again instead, as the references cannot go back.
- "Find last change" (`viewer/src/sim/watch.rs`) searches the current RTL run back to its
  start. For a register, `HartView` records when a change reaches write, one cycle after
  retirement. For memory, the overwritten doublewords in the history tell which intervals
  can have stores to the selected physical bytes, from any core. Replay checks each change
  within an interval, even if a later instruction puts the old value back. "Source" shows
  the writer in write for registers and in commit for memory.
- "Trace value" (`viewer/src/sim/trace.rs`) follows writers even when they write the same
  value. `Traced::sources` comes from the operands at issue. At commit the probe sees the
  register values the instruction used, including results forwarded to it. `HartView` keeps
  the retirement cycle of each visible register's writer. A load's physical bytes and the
  cycle each access was answered come from `Machine::made`. Replay looks up the last store
  to each byte as of that cycle, across all cores. Only one window of instructions is kept
  during the search. The tree stays open while visiting its writers.
- What was typed at the console comes again in the same cycle, until something else is typed.
- `viewer/src/disasm.rs` names the instructions, from the expanded form. If the core gains
  some, add them to its table; `make viewer-tests` compares it with objdump.
- `viewer/tests/ui.rs` drives the window without a screen, and `pictures` there draws it to
  PNG files.

It loads ELF files at `0x80000000` with 128 MiB of RAM and the devices of the `linux` binary,
and starts at the entry point, with nothing in a0 and a1.

"Skip to" has the simulator run the program on to a function or address, which is hundreds of
times as fast, and the RTL core goes on from there. So a command typed at Linux's prompt and
"Skip to" `vfs_mkdir` show what the kernel does with it. "Skip from start" does the same from
the program's start, `--from <place>` when the viewer opens, and `--after <text>` waits for
something on the console. `make viewer-linux` boots Linux in this way, to the shell's prompt in
5 s, or with `VIEWER_ARGS='--from start_kernel'` to a function of the kernel or OpenSBI.

- `src/rtl/handover.rs` hands over: the RAM and devices stay as they are, and a ROM just below
  RAM has code that loads each core's registers and CSRs, as reset cannot. The caches, TLBs and
  predictors are empty then. If the core gains a CSR or another register file, add it there.
  In M-mode with interrupts off the program has to be in the first MiB of RAM, and
  `mstatus.MPRV` clear in any case; the simulator goes on for a few steps if it is not.
- It hands back too: the harts get a copy of the RAM and devices, the registers that the cores'
  commits say, and the CSRs from `tb_top.sv`. The cores must not be halfway through an
  instruction's accesses, so the viewer lets them go on for a few cycles if they are. A device
  that is not `Device::copy` cannot be handed back.
- While the simulator goes on, the program before the skip waits, and stays if the skip is
  cancelled or does not get there. Afterwards it is kept, for "Back" to undo the skip where the
  RTL core began. That goes for the last four skips, as each keeps two copies of the memory
  that the program uses.
- In `src/harts.rs`, `SingleHart` owns one hart and its bus. `Harts` owns a single bus for
  all its harts. Each hart borrows the bus for a step. Turns last up to 500 steps, and
  switching clears the incoming hart’s reservation. Only handover transfers the bus to RTL.
- `tests/handover.rs` hands random programs over at random places and back, compares all
  registers, and goes on in lockstep. A program that measures time sees that the cores take
  about 500 ticks to load their registers.
- The ROM stays where it is, so a program that goes astray just below RAM finds it there, where
  the board has nothing. Runs of thousands of random programs meet this too: the simulator
  clears a block of it with CBO.ZERO, which the core does only in cached memory.
- The kernel's addresses before it turns on its page tables are not those of `vmlinux`, so
  neither names nor "Run to" work there.
- With `VIEWER_LINUX=<directory of the images>`, `linux_takes_commands` in `viewer/tests/ui.rs`
  boots it on two cores, types commands, and skips to what the kernel does with them;
  with `VIEWER_CHECK=1` in lockstep.

### Linux on the board

```
make fpga-program          # or CPU_RESET, to stop what is running
make board-linux
make board-linux BOARD_ARGS='--times --input cpi --until asleep'
make fpga-program HARTS=1 && make board-linux HARTS=1   # with one core
```

`tools/board.py boot` loads the images through the boot ROM (18 s, which is the serial
line's speed), starts them, and is the console until Ctrl-]. `--input` types a line at
each shell prompt, `--until` ends the run, and `--times` stamps the lines. The
console stays at the ROM's 3 Mbaud, so another terminal program has to be set to that.

The kernel is the simulator's, from `make linux-images ISA=rtl`. `config/linux/board/`
has the rest:

- `nexys-a7.dts` — the device tree. A change to a device, a clock or the core's
  extensions has to be made here as well as in `src/fdt.rs`. The Makefile fills in
  where the initramfs is, and how many harts there are.
- `shim.S` — goes where OpenSBI expects the kernel, and the kernel 2 MiB further on. It
  zeroes the cycle and instruction counters before OpenSBI, and lets U mode read them.
  All harts run it, but of two only the one Linux boots on, its CPU 0, gets the latter.
- `cpi.c` — `cpi` at the shell prints the counts since the boot began, and
  `cpi COMMAND` those of a command, which it keeps on CPU 0.

`reboot` resets the board, which goes back to the boot ROM. After `poweroff` it needs
CPU_RESET or `make fpga-program`.

### Booting from an SD card

```
make sd-image              # target/linux/rtl/board/sdcard-2.img; HARTS=1 for one core
make board-console         # the terminal, for a board that boots by itself
make soc-linux             # the same boot in simulation, a few minutes
```

Write the image to the whole card. `tools/sdimage.py` makes it, of the files that `make
board-linux` sends: a partition of type 0x7f with no file system, which the ROM reads, and
one of 1 GiB for Linux, `/dev/mmcblk0p2`, which nothing formats. The image must be for as
many harts as the design has.

The ROM reads at 24 MHz with one data line, at 1.9 MB/s in simulation, so the images take
about 3 s. It adds up each file and starts nothing if a sum is wrong. A byte from the host
stops it, so `tools/board.py` can still load programs if it comes in those seconds; once
Linux is up, type `reboot` or press CPU_RESET first.

Linux reads the card at only 0.2 MB/s, as the CPU moves every byte and checks its CRC. The
prompt comes 3.0 s after OpenSBI starts with two cores, in simulation.

Booting from a card has only run in simulation. Not checked: the pins and the real cards'
timing. `reboot` works on the board.

The prompt comes 2.0 s after OpenSBI starts. Cycles per instruction, in all modes and
without those asleep, on the board at 48 MHz, and what they were before the L2:

| | now | before |
| --- | --- | --- |
| boot, to the first command | 1.40 | 1.75 |
| `md5sum` | 1.14 | 1.21 |
| `gunzip` | 1.27 | 1.40 |
| `sort` of BusyBox's binary | 1.39 | 1.52 |
| 300 times fork, exec and exit | 1.87 | 2.67 |
| `gzip` | 1.89 | 3.09 |

With two cores the prompt comes after 2.3 s. Two `gzip`s at once take 16.3 s, and one
14.1 s; before the L2 it was 28.4 s and 23.0 s.

All of these are with the soft-float RV64IMAC images there were before the core had F and
D. The RV64GC ones hold a larger BusyBox, 1.8 MB instead of 1.1, which is also the file
that `gzip` compresses: with two cores that takes 22.8 s, and the prompt comes after 3.7 s
in images that hold some test programs too. The old images take as long as before.

With those RV64GC images and one core, before and after the core got its return stack and
history for branches, second-level TLB and divider that stops early:

| cycles per instruction | before | after |
| --- | --- | --- |
| boot, to the first command | 1.37 | 1.32 |
| `gzip` of BusyBox (21.3 s, then 19.1 s) | 1.86 | 1.67 |
| `gunzip` | 1.27 | 1.23 |
| `sort` | 1.33 | 1.24 |
| `awk`, a loop over an array | 1.36 | 1.23 |
| `ls -lR` | 1.84 | 1.67 |
| `md5sum` | 1.20 | 1.17 |
| `sha256sum` | 1.06 | 1.05 |
| 30 times fork and exec | 1.64 | 1.59 |

### Booting over the network

```
make fpga-program                 # once after the power has come on
make netboot ELF=kernel.elf       # on a computer in the same network; runs until Ctrl-C
make board-console                # the terminal
make fpga-reset                   # or CPU_RESET, to boot again, with the kernel as it is now
                                  # (it cannot have the cable while Vivado's hw_server runs)
make netboot-linux                # Linux, with the files of `make board-linux`
```

After a reset, if no SD card has something to boot, the ROM gets an address by DHCP and asks
the network for a program about once a second until someone answers. The program starts in M
mode on every hart at once, with `mhartid` in a0 and 0 in a1, at the ELF file's entry point;
nothing of OpenSBI or Linux is assumed. It is told nothing of the network, and the Ethernet
controller is off. `.bss` is zeroed. A byte from the serial line stops all this, so
`board-linux`, `fpga-run` and `fpga-tests` work as before, but only while no program runs: end
`make netboot` before them, or the board may boot what that has first.

- `rtl/fpga/netboot.c` is the board's end. Its header has the protocol, UDP on port 21078:
  the board asks for each KiB of an image and asks again if it does not come, eight at a time.
- `tools/netboot.py` is the other end. It needs no root, and nothing on the DHCP server, as
  the board finds it by asking everyone on the local network. It reads the files again for each
  boot. A program may not reach into the last 16 KiB of RAM, `.bss` included, where the ROM has
  its code and stack while it loads.
- The image is that of an SD card's boot partition (`boot_image` in `tools/sdimage.py`), with a
  sum for each file. If one is wrong, the ROM starts over.
- On the board the images of Linux, 7.8 MB, take 0.7 s, against 18 s over the serial line. The
  program starts 3 to 6 s after a reset, most of which is the link coming up.
- There is no authentication: whoever answers first decides what the board runs. That is for a
  network whose users you trust.
- `tests/soc/netboot_test.py` (`make soc-net-tests`) is a network for the simulation, with a
  DHCP server, that checks every frame from the board, and loses, repeats and swaps some.
  QEMU's network (`tools/simnet.py`) cannot do this boot: it answers a broadcast from
  127.0.0.1, where the board then finds nobody.

### Ethernet

`rtl/soc/ethernet.sv` has the registers of the OpenCores MAC, which Linux drives with
`ethoc`. Frames stay in 32 KiB of packet memory of its own, from which the CPU copies them:
DMA would not be coherent. Its header says what else differs from the real one. `rmii.sv` is
the part on the PHY's 50 MHz clock.

- It is 100 Mbit/s and full duplex only, which is what the PHY agrees on with any switch of
  this century. The MAC does not learn of anything else, and nothing would then get through.
- `make rtl-ethernet-test` sends random frames both ways through the controller alone,
  checked against what `rtl/tb/ethernet_tb.cpp` works out by itself. After a change, run
  more, `ETHERNET_ARGS='1000 1'`, then break the change on purpose and see that it fails.
- The PHY gets a clock 16.5 ns after ours. `nexys_a7.sv` says why, and `nexys_a7.xdc` has the
  timing of the pins, which Vivado checks.
- The MAC address is in `config/linux/board/nexys-a7.dts`, the same for every board.

Linux brings `eth0` up as it boots (`config/linux/rcS`), asks for an address by DHCP in the
background and says on the console what it got.

The board's images, unlike the simulator's, have an SSH server and client, Dropbear. Root may
log in with a key from `SSH_KEYS`, by default this user's `~/.ssh/id_*.pub`, and nobody has a
password. The host key is made once, in `target/linux/rtl/board/`, so these images hold a
secret. There is no SFTP, so `scp` from OpenSSH needs `-O`:

```
ssh root@ADDRESS
scp -O FILE root@ADDRESS:/tmp/
```

On the board TCP carries 2.0 to 2.2 MB/s in and 1.8 MB/s out, with one core or two, which is
as fast as the CPU gets through it. `scp` does 0.45 MB/s, and logging in takes 2.5 s. Under load
`rx_dropped` grows by about 1 frame in 100: all the driver's buffers were full, and TCP sends
those again. `rx_crc_errors` stayed 0 through all of it, and should.

`make soc-linux NET=1` boots the simulated board with a network from `tools/simnet.py`:

```
make soc-linux NET=1 NET_ARGS='--www DIR' BOARD_ARGS="--input 'wget http://10.0.2.2:8000/FILE'"
```

### What the core has: the `rtl` profile

`IsaSubset::RTL` has everything that RVA22U64 and RVA22S64 require. V and H are not
planned, for the core or the simulator. Memory tagging is not part of it. Beyond RVA22 it has Zicond, Zimop, Zcmop, Zcb,
Zfa, Zawrs, Zihintntl, Svnapot, Sstc, Sscofpmf with two hpmcounters, Ssnpm and Supm. The
full hart has the same extensions and counters, but also `tselect`, `tdata1` and `tdata2`
(with no trigger behind them), waits in WRS.NTO, and can delegate two more exceptions. Neither has PMP, Smstateen, Ssstateen or
Svadu. The simulator takes the profile as
`--isa rtl` (`simulate`, `run` and `linux`), and the Makefile as `ISA=rtl`.
The default everywhere is the full hart, `rva22`. The profile has its own:

- Linux images, in `target/linux/rtl/`. `config/linux/rtl.config` turns kernel
  options off. The device tree lists only what the narrowed hart has.
- Arch tests, from `config/riscvalhalla-rtl/`; `config/riscvalhalla-rv64gc/` is the
  full hart's. `tests/arch_tests.rs` runs
  them on the narrowed simulator, and `tests/rtl.rs` on the core. The ordinary
  arch tests cannot run there, as they are built for what the full hart has.
- An ISA string for lockstep: `RTL` in `src/spike.rs`.

When the core gains something, update all of those, `src/isa.rs`,
`Csrs::narrow`, `ARCH_TEST_GROUPS` for `ISA=rtl` in the `Makefile`,
`ENABLED_RISCV_TEST_SUITES` in `build.rs`, and `config/linux/board/nexys-a7.dts`.

How the core does the small extensions:

- The caches are coherent, so CBO.CLEAN, FLUSH and INVAL only check that they may run.
  CBO.ZERO is eight writes, and faults outside of cached memory.
- WRS.NTO and WRS.STO do not wait.
- `hpmcounter3` and `4` count, cycles (event 1) or retired instructions (2). The others
  are zero, with no bits in `mcounteren`.
- A leaf PTE with N set fills the TLB for one 4 KiB page. PBMT is checked and otherwise
  ignored, since what is cached goes by the physical address.
- Whether the time has reached `stimecmp` is an interrupt line like the others. The
  reference is told what the core saw, and `Core::check_timer` that it was right.
- The Zkt instructions take a time that depends only on the opcode and the registers they
  wait for. `tests/support/zkt.S` measures that, so add new ones there.
- Of the profile's rules that add no instructions, these follow from the design: Ziccif,
  Ziccrse, Ziccamoa, Zicclsm, Za64rs (a reservation is 8 bytes, lost with its line),
  Zic64b, and Ssccptr (the walker reads through the data cache). The arch tests check
  Svbare, Svade, Sstvala, Sstvecd, Sscounterenw and Ssu64xl.

### Random numbers

`rtl/fpga/rings.sv` has eight ring oscillators, of which `rtl/soc/entropy.sv` takes a sample every
8,192 clocks (171 us). Its header has the registers. The oscillators are an input of `soc.sv`, as a
simulation has none: there `ring_model.h` makes them up from a seed, so what comes out says nothing
of how random the real ones are.

- On the board (2026-12-25, two cores at 48 MHz, room temperature, one board) NIST's `ea_non_iid`
  gives 0.74 to 0.88 bits per sample, from a million samples of each ring at 8,192 clocks, with the
  cores idle and busy. That is more than the 0.5 bits that the tests' limits stand for. For scale, it
  gives 0.83 for NIST's own file of true random bits. All eight rings and their constraints get
  through Vivado: 40,377 LUTs in all, and 0.308 ns of slack.
- Taken as bytes, a bit from each ring, the same samples have 6.49 bits per byte or more, and NIST's
  `ea_restart` passes on 1,000 restarts of the rings with 1,000 bytes each, cores idle.
- **How much of that is thermal noise is not known.** The rings lose step within some 2 us, at least
  ten times faster than thermal noise explains, and partly together, as from noise on the supply.
  That hides the thermal part, so NIST's number holds only for who cannot know that noise. The
  device cannot show a ring's period either: samples are whole clocks apart, so only its distance
  from a multiple of 48 MHz shows. By Vivado's delays it is between 0.8 and 2.6 ns.
- `tests/soc/rings.c` sends raw samples from the board. Serve it with `tools/netboot.py
  target/soc/rings.elf`, wait for "ready", and `tools/measure-rings SELECT INTERVAL SAMPLES BUSY
  FILE` writes a byte per sample. A single ring's file goes into `ea_non_iid -i -a FILE 1` as it is;
  with SELECT 8, split it into a file for each bit first.
- `kernel/entropy/` is the server, and `kernel/random/` its tests and hashing, which run on the
  host too. It answers the request `abi::entropy::RANDOM` with 32 bytes, or with none if fewer than
  four rings are good. A ring that fails stays out until the next start. The first answer waits
  for 1,024 samples of each ring, 175 ms.
- The tests are those of NIST SP 800-90B, 4.4: 81 equal samples in a row, or 824 of 1,024 equal
  to the first. A third is ours, for patterns of up to 8 samples, which pass the other two. The
  limits are for 0.5 bits per sample and a false alarm in 2^40.
- The network server asks for a random number before it starts, for the numbers that TCP starts from.
  It says "there are no random numbers" and takes the time if it gets none, as in the simulator,
  which has no such device. `kernel/ip` makes the numbers as RFC 6528 has it: SHA-256 of a secret
  and of both ends' addresses and ports, plus a clock. The first 8 of the 32 random bytes are for
  DHCP's and IP's IDs, which others can see, and only the rest is that secret.
- `make kernel-entropy-tests` boots that in ten simulations at once, with rings that are good, stuck,
  repeat or fail later, for a minute and a half. After a change to the tests of the samples, break
  one on purpose and see that this fails.

## The microkernel

`kernel/` is a microkernel in Rust, for the RTL core first. All of the system is to be this
project's code, so there is no OpenSBI below it: it starts in M-mode at `0x80000000`, on every
core at once, and goes on in S-mode with paging. Two cores run up to ten programs in user mode. The first starts the others, and then only waits. The second
drives the UART, and prints and reads for the others. The third drives the Ethernet controller, or
simulates one. The fourth is the network server, which has the IP stack. The fifth is a login shell on
the serial line, and the sixth the same over SSH, or on TCP port 23. The seventh is the entropy
server, which has random numbers; see "Random numbers" above. The eighth is the SSH server, if the
kernel is built with keys that may log in; see "SSH" below. The ninth drives the SD card, and the
tenth is the file server; see "Files" below. The design, with the steps still to come, is in a document
of its own:
https://claude.ai/artifact/VM3Yhm6iBdCkUdQWg5nKbg

```
rustup target add riscv64imac-unknown-none-elf   # once
make viewer-kernel                               # build it and step through it
```

- It is a workspace of its own, as `viewer/` is, since `kernel/.cargo/config.toml` has it built
  for another target. That one has no F and D, so the compiler uses no floating-point registers
  in the kernel.
- `entry.S` counts on nothing in the registers, as the viewer and the board differ in what they
  leave there, and on nothing in RAM. Core 1 waits there until core 0 interrupts it, and a third
  is parked.
- `machine.rs` is all that there is in M-mode. It delegates every trap but the interrupt from
  another core, which it passes on, and ECALLs from S-mode, which are a mistake.
- `trap.S` and `trap.rs` have the handlers of both modes. What they do not expect they report,
  with the registers, and stop that core. In the viewer, "Run to trap" gets there too.
- The kernel runs with interrupts off. `wait` looks for them itself, and only a program is
  interrupted, so any trap from the kernel is a mistake. `sscratch` is 0 while it runs. When no
  program can run, a core waits for the next interrupt in `next` of `user.rs`. "no program can go
  on" comes only if no core runs one, no interrupt is bound and no timer is set, so not while there
  is a driver.
- A program can run on either core, and nothing says on which. The kernel has one lock, in `cores.rs`,
  which a core has from soon after a trap until just before the program goes on. So the rest of the
  kernel is written as for one core, and what programs do without the kernel runs at the same time.
  - All threads that can run are in one queue. Who receives a call runs on the caller's core. All
    interrupts of devices go to core 0. A thread that one wakes takes a core that sleeps, or else
    pushes aside the program on the core that took the interrupt.
  - What ends a thread, or takes a page from an address space, returns once no other core uses it any
    more: `stop` in `cores.rs` interrupts that core, and waits until it has saved the program's
    registers and left its address space. Each core has notes of what it has to forget before it next
    runs a program. In a new place where the kernel changes page tables, use `paging::forget`.
  - A core that has the lock for long keeps the other from its interrupts. So whatever works in pieces
    asks `trap::is_waited_for` after each, which also says whether the other core wants the lock.
  - Mistakes with stale translations show only in the simulator, as the RTL empties its whole TLB at each
    SFENCE.VMA, and those with stale code only on the RTL. `cores.rs` in `tester/` is run on both.
  - Two programs that compute do 1.9 times the work of one, and a call and its answer takes 2,912
    cycles, where it was 2,882 with one core (RTL, 2026-12-26). Counters that are used by both cores in
    the path of a call need cache lines of their own.
- `println!` is for what the kernel itself reports, and writes to the UART behind the back of its
  driver, `console/`. So that can come in the middle of a program's line. Use it only with the
  kernel's lock, and `report!` once there are programs. That has the other core leave its program
  first, or the driver would write between the kernel's letters.
- `paging.rs` has the kernel in every address space, at its physical addresses, and programs from
  4 GiB on. `memory.rs` has the only two functions that may count on that. The kernel takes pages for
  itself only at boot, and frees none.
- All RAM that is left then goes to the first program, as an `Untyped` in the slot `UNTYPED`.
  `Untyped.Retype` makes one object of the next pages of it: `retype` in `program/`, and `build.rs`
  in `tester/` is a whole example, which builds a program and starts it.
  - An object is destroyed when its last capability is deleted, but its pages can only be used again
    once nothing descends from that `Untyped` any more. Then the next object starts from its beginning.
    So give each program an `Untyped` of its own. To revoke that ends the program wherever it is, and
    all of its memory is back.
  - A program whose table has a capability to itself, as all have, does not go away by itself if its
    maker only deletes its own capabilities. Revoke.
  - An address space brings the pages for its tables: 2 and one for each table below the root.
    `Frame.Map` returns `NoMemory` when there is none left. A program that the kernel loads has 12.
  - The maker finds out that its program has ended, or crashed, when it calls it by an endpoint that
    only that one can receive from, and gets `Gone`.
  - Pages are cleared before they are used again, some 40 us each on the board, by the one who asks.
    An interrupt gets in after each.
  - `capability/src/memory.rs` has this. What an object refers to has to be let go in `destroy`
    there; `memory/tests.rs` overwrites what was destroyed, and goes on with random operations.
- `init/` is the first program, `console/` the second, which is the UART's driver, `ethernet/` or
  `simulated-ethernet/` the third, `network/` the fourth, and `shell/` the fifth and the sixth, with
  one copy of it in the image, `entropy/` the seventh, and `ssh-server/` the eighth. They are crates of their own, with `program/` for what they share, and the kernel's image has their
  ELF files. `user.rs` loads all and starts the first, which decides what the others may do. The
  viewer does not know the names of their functions.
- Each address space has its own ASID, so a switch only writes `satp`. Turns last 10 ms. The timer
  is for the end of a turn, if another thread is ready, and for the timers of notifications.
- A driver is a program with a `Frame`, the pages of a device, an `Irq`, a source of the PLIC, and a
  `Notification`, which gets signals from the interrupt and its own timer. `plic.rs` completes a
  source before it disables it: the PLIC ignores what completes a source that is not enabled, and
  that would then never interrupt again.
- `ethernet/` is the Ethernet driver. It moves frames between the controller and 64 KiB of RAM that it
  shares with the network server, and knows nothing of what is in them. `frames/` is what is in that
  memory: a queue of 32 frames to the server and one of 10 to the driver. Neither side trusts what the
  other writes there. `make kernel-tests` tests it on the host.
- The two tell each other of something new by `Notification.Signal`, operation 0x70. If the one that
  signals is urgent, the other becomes so too, in the same limit, so what an interrupt began is not
  left behind a busy program. The other's requests, for the MAC address, to start, and for the counters,
  are the messages of `abi::ethernet`.
- What the server has no room for stays in the controller, so frames are lost, and that is counted, only
  there.
- If the driver ends, the network server ends too, when it next asks it for something, such as for
  `net`. If the driver has ended at the start, `init/` does not start the server, and says that there is
  no network.
- `simulated-ethernet/` takes the driver's place where there is no controller, with the same memory,
  requests and signals, so the network server cannot tell. Behind it is `simulated-network/`, a
  network with one other computer, 10.0.2.2. That gives the board 10.0.2.15 by DHCP, answers ARP and
  sends one ping. Nobody can connect from outside. `make kernel-simulated` builds
  `target/kernel-simulated.elf` with it, which `make run-kernel` and `make viewer-kernel` use.
- `target/kernel.elf` has the real driver. The simulator and the viewer have no Ethernet, so there the
  kernel says at the start that program `ethernet` was stopped, by a store access fault at the controller's
  first register, and the rest goes on.
  The same goes for program `entropy` and the ring oscillators, which `kernel-simulated.elf` lacks too.
- `stand_in.rs` in `network/` can take the place of the IP stack: a `Stack` that sends back frames of the
  EtherType 0x88b5, with the addresses swapped. `make kernel STACK=echo` builds the kernel with it.
  `tools/board-frames` and most of `make kernel-net-tests` need that.
- `ip/` is the IP stack: do not add protocols to it unasked. It has the trait `Link`, by which a
  stack gets and sends frames, and `Stack`, with ARP, IPv4 without fragments (including subnet/gateway
  next-hop routing), answers to pings, a DHCP client (learning subnet mask, router and DNS server),
  TCP (both passive `listen`/`accept` and active outbound `connect`), non-blocking UDP sockets, and a
  DNS client with caching and CNAME following. It allocates nothing and never waits: `poll` handles all
  that has come, and says when it has to be called again. TCP listens on up to 4 ports and has 8
  connections at once, each with 3 KiB to receive and 5,840 bytes to send, which is four full packets.
  At most 4 of them are for one port of a program, and 6 for all of these (inbound or outbound), so
  whoever visits or connects from a program, 2 are left for SSH. A connection that was closed here has a
  minute to send the rest. The stack takes some 100 KiB, more than a program's stack has, so
  `Stack::new_in` fills a `static` in place.
  `IP_ADDRESS=10.1.2.77` at build time sets a fixed address, without DHCP. `make ip-tests` runs its
  tests on the host, with the network in `fake.rs`. The network server uses it unless `STACK=echo`
  is given.
- For connections the network server takes the requests of `abi::console`. The label of the
  capability is the TCP port. It closes a connection from which nothing has come for 10 minutes.
  With the label `OPENER`, which the shells have, it tells the status, and opens ports for programs.
  See "Network access for programs".
- The driver and the network server must not print while the controller is on. They would wait for the console server,
  which other programs can keep from running for longer than the 17 buffers last, some 2 ms. The driver
  counts instead, and the server passes that on for the request `network::COUNTERS`. The controller does not say how many
  frames it had no buffer for, only that there were some.
- Beside a program that never waits, 38 of 100 frames of 1,514 bytes without a pause are lost, and
  51 of 100 of 60 bytes (simulated board, 2026-12-25), as drivers get half of the core. It was 22 and
  24 while the driver and the server were one program. With
  nothing else running, bursts of 14 lose none.
- `make kernel-net-tests` boots four kernels over the network in the simulation of the whole
  design, and checks what comes back: `kernel-echo.elf`, `kernel-network.elf`, with a busy program, and
  a server and a driver that fault, `kernel-net-login.elf`, which has the IP stack, and where one
  visitor logs in over TCP and 13 others hang up, and `kernel-loopback.elf`, whose driver sends 400
  frames through the PHY's loopback. That needs no network, so it is also the one for the board: `make
  netboot ELF=target/kernel-loopback.elf`, where it passed before the driver was a program of its own
  (2026-12-25).
- `tools/board-frames` sends frames of that EtherType to the board over the real network, and says
  which come back. The board has to be running `target/kernel.elf` from `make kernel
  STACK=echo`: `sudo tools/board-frames enp6s0 02:72:76:68:61:37 60 1514x100`, with the interface of
  this computer and the board's address. All 101 came back (2026-12-25). Bursts beside a busy
  program have not been tried on the board.
- `shell/` reads and prints only by the `ENDPOINT` that it is given, so the same program serves the
  serial line and the network, one visitor at a time each. It ends only when its server has gone or
  has no connections, not when visitors hang up. Its requests are those of `abi::console`, with one to wait for a
  visitor and one to end the session. That also forgets what was typed ahead. It has no heap, and
  a line longer than 256 bytes is cut, so nothing that is typed can end it.
- A `Frame` can be mapped anywhere in `abi::PROGRAMS`, to be read, written or run, but never to be
  written and run at once. The programs that the kernel loads use `abi::DEVICES` for that, which is
  far from their images.
- `tagging.rs` has memory tagging (see above), if the core has it, which it finds out at boot. A
  program asks for it by its ELF file: what is in the section `.tagged` gets a segment with the
  flag `TAGGED_SEGMENT` of `abi/`, and only its pages are checked. Or it maps a frame with
  `TAGGED` beside the rights. The tags are all 0 then, also where something else was mapped before.
  They are at the same addresses in every address space, the last 8 GiB below 256 GiB. `switch` turns the checks on for a program that has any of these, wherever its
  tagged memory is, and off for others. It sees that in a root entry that is for nothing else (`has_tags`). A
  wrong tag ends the program, as other faults do. `tags.rs` in `program/` has the instructions.
- The pages of the tags come out of the address space's own pages for tables, never out of the kernel's.
  Whoever makes an address space for tagged memory adds `pages_for_tags`, as the shell does for `run`.
  Those that the kernel loads have enough for 2 MiB. Tags belong to an address space, not to a frame.
- With the first frame that is tagged, the checks begin on every core that runs the program.
- For a program without tags, all this adds 21 cycles to a call and its answer, of 2,342 with
  warm caches (2026-12-25).
- `heap/` has the allocator for programs, apart from the hardware so that `make kernel-tests` can
  test it on the host, and `memory.rs` in `program/` makes it a `#[global_allocator]` for `Box`,
  `Vec` and so on. A program gives it a static in `.tagged`, as `heap.rs` in `tester/` does, or memory that
  it maps itself, as the file server does.
  - Each piece gets a random tag. The header before each piece and all free memory have tag 0,
    which no piece has. So whoever runs past the end of a piece, or uses a freed one before its
    memory is given out again, always gets to a wrong tag.
  - It gives out the smallest free block that is large enough. With the first one that is, the file
    server had no 4 KiB in one piece any more after 3,361 files (`storage/tests/heap.rs`).
  - Not noticed: up to 15 bytes past the end, to the next multiple of 16; a jump from one piece
    into another that happens to have the same tag; and an old pointer once the memory is in use
    again, if the tag is the same by chance, 1 in 15. The last cannot be for a piece at the same
    place as the one freed there last, unless that became part of the free block before it.
  - It takes the first free block that is large enough, so many small free ones make it slow.
  - To allocate and free a piece takes about 410 cycles on the RTL without tagging. With it, that
    is 670 to 790 for up to 1 KiB, and 1,080 for 4 KiB (2026-12-25, warm caches, one free block).
- `clock.rs` in `capability/` decides who runs. A thread that an interrupt wakes is urgent until it
  waits again, and runs before all others, though all urgent ones together for at most 1 ms in each
  2 ms while a program is ready. Whoever it interrupts goes on first afterwards. Timers make nothing
  urgent.
- Each thread keeps its own rest of a turn, also while it waits for an answer, and gets a new 10 ms
  only at the back of the queue. A server runs in its caller's turn unless it is urgent. So a client
  goes on before the others when its driver has answered, however often the device interrupts, and
  still never has more than a turn. With a program that never waits beside it, printing 1,792 bytes
  takes 11.8 ms on the simulated board, and 12,288 bytes take 104 ms (2026-12-25). It was 290 ms for
  the 1,792 when the client went to the back.
- Of 200 bytes typed at full speed, 143 to 150 came back, whether or not another program is busy
  (simulated board, 2026-12-25). The driver needs some 80 us for each time around, and the UART
  holds what comes in 53 us. `board.py` leaves pauses, so what a person types or pastes is far from
  that. To measure this, begin the bytes early in the busy program's turn: when it has run alone for
  longer than a turn, the driver would get in at once even if it were not urgent. And do not do it
  with the testers' short turns: they shorten the drivers' limit too, to 0.1 ms in 0.2, and half as
  many bytes come back.
- An endpoint counts the capabilities that allow to receive from it, and a program that ends loses
  its own. Once there is none, nobody can ever receive there again, as only an existing one can be
  copied. Then those who wait there, and all later calls, get `Gone`. While another program has one
  they wait, as it may take over. So `only_call` in `program/` has the first program give up its own
  once a server has one, or the end of the server would go unnoticed. It cannot take the server's
  back after that.
- A message or an answer can bring one capability (`abi::slots`, and `call_with` and the like in
  `program/`). It is a copy that descends from the sender's, so the sender can revoke it. Only
  `inspect` tells the receiver whether one came, and it has to look anyway, as the sender chose
  what it is. The kernel copies when it delivers the message, from what is in the slot then.
  - A server that accepts one has to empty the slot before it receives again. One that expects none
    names no slot, so that its table cannot be filled.
  - Do not map pages that came from a client that you do not trust. It can revoke them at any time,
    and the next access then ends the server. Give the client pages of the server's instead.
- `abi/` has what the kernel and programs agree on: the registers and numbers of system calls,
  rights, errors, and where the first program finds its capabilities. `syscall.rs` makes the
  calls. Each names a capability, and is checked in the order that the design says.
- `capability/` has the tables, the list by which a capability's copies are revoked, and in
  `thread.rs` the threads, their queues, the messages between them, and in `thread/signal.rs` the
  signals. It has nothing of the hardware but the trait `Hardware`, so its tests run on the host,
  with random operations and a PLIC of their own. Slots are only to be emptied by `Scheduler`,
  which wakes who waits by them, and takes back pages and interrupts.
- Nothing tells the kernel how fast `time` runs. It is built for the board's 12 MHz, or for
  what `KERNEL_TIME_HZ` says.
- The UART's speed is what the boot ROM made it.
- `tests/kernel.rs` boots it with junk in RAM. It expects the exact output and traps, so change
  it when they change. It also puts instructions that trap in place of the kernel's and the
  program's, checks what is said of them, and goes through the page tables.
- `make kernel-tests` also builds kernels that have `tester/` as the first and the third program,
  with the console server as the second, one for each of `KERNEL_SCENARIOS`. They check messages,
  signals, device pages, input, tags, the allocator, mapping memory with tags, also above 32 GiB, capabilities in messages and programs that build
  others by themselves,
  and also run on the board: `make netboot ELF=target/kernel-signals.elf`. Their turns are
  shorter, for the RTL's sake.
  `KERNEL_PROGRAMS` names the programs of a kernel. `counts_the_cycles_of_a_call` says how long a
  call takes, there and back: 2,888 cycles with warm caches (2026-12-26). Capabilities in messages were 104 of
  that, and objects that can be destroyed 143. A new field in `Object` or `Thread` can cost more than
  it looks: a capability has to stay a few whole words, or each copy calls `memcpy`, which was 270
  instructions, and all objects begin at the start of a page, so their first lines compete for the
  same places in the cache.
- To run it on the simulated board, make an SD card of it, as `soc-sd-tests` does for `hello.elf`.
  Over the serial line it takes minutes to load. `make board-console` is the terminal to type in.

### Proofs

`make kernel-proofs` checks `capability/` with the model checker Kani: `cargo install --locked
kani-verifier && cargo kani setup`, once. The proofs are in the three files `proofs.rs` there. Each begins
with any state in which some rule holds, does one operation with any arguments, and shows that it did
what it should and that the rule still holds. So they are of any number of operations, but of few slots.

- Of the slots (`src/proofs.rs`): to create, copy, label, move, delete and revoke change what they should
  and nothing else, no copy has more rights than its source, and `is_last` is right. This is of any 3
  slots, and of 4 whose lists are in the order of their numbers, which is all of them as long as
  nothing depends on where a slot is. The objects are endpoints, notifications, frames and memory.
- Of memory (`src/memory/proofs.rs`): `retype` gives out pages of an `Untyped` of any size once, and only
  cleared. That is of all kinds but threads.
- Of who waits (`src/thread/proofs.rs`): with 3 slots to one endpoint and 2 threads, whoever waits by a slot
  that is deleted or moved from gets `Gone`, as does each caller once nobody can receive, and all others wait
  on. A `revoke` does the same for each slot, but a proof of a whole one with threads takes too long.
- Not proved: what `destroy` and `clean_up` do for threads, tables and address spaces, messages, turns,
  two cores at once, `syscall.rs`, paging, and that the compiler and the core are right.
- `revoke` deletes the deepest first, so that a parent never goes before its children. It once deleted from the
  front, and after a stop what was left seemed to descend from what was then copied from the same slot.
  Each deleted slot takes 260 cycles, 370 before all that (two-core RTL, warm caches, 2026-12-29). It does not ask
  whether to stop on the way down to the deepest.
- `make kernel-verus VERUS=<directory>` checks two files with [Verus](https://github.com/verus-lang/verus),
  for any number of slots. Its release has to be of the date of the kernel's `vstd` (0.2026.12.27), and says which
  Rust toolchain it needs.
  - `src/tree.rs`, the list that the slots are in. A copy descends from its source, and nothing from it.
    After a deletion or a `revoke`, also one that stopped, who descends from whom is the same among all that are
    left. A `revoke` deletes only what descends from its slot or what `emptied` may delete, and if it says that it
    has finished, nothing descends from the slot any more.
  - `src/objects.rs`, what is in them. What descends from a capability other than `Untyped` is to the same object,
    with no right that it has not. Two capabilities have no memory in common, but if they are to the same object or
    one is `Untyped` and the other descends from it. `keeps_apart` says both in short.
- That takes as given, and Verus does not check: that what the kernel creates as it starts has no memory in common;
  that `Scheduler::make` puts an object into the pages that it is told; and what `Revoke::deletes` and the trait
  `Emptied` say of ending a thread, which deletes what that thread owed or could receive from, but never the slot
  that is revoked, and puts nothing into any. So a table that is destroyed is in a list by `Table::next`, not
  by a slot. The callers in `lib.rs` and `memory.rs` have `Tracked::assume_new()` where they rely on this.
- Only Kani has `is_last`, that pages are cleared, and who waits, for few slots.
- After a change to a proof, break the code on purpose and see that it fails.

### Block devices and filesystem

`make fs-tests` and `make fs-image` select the host target explicitly, as `kernel/`
defaults to bare-metal RISC-V. The libraries build for that target too, with
`cd kernel && cargo build --release -p block -p fs --lib`. Both are `no_std` and
`fs` needs an allocator. "Files" below has the driver and the server that use them.

- `block/` has `BlockDevice`, addressed in 512-byte sectors, a borrowed `MemoryDisk`
  and a bounded `Partition`. The `host` feature adds `FileDisk`, which locks a regular
  file and flushes with `sync_all`. A volume on an SD card would use a `Partition`
  over its data sectors. Formatting a whole card would overwrite the partition table.
- `fs/src/lib.rs` has `FileSystem<D>`. `format` discards the old directory and
  `mount` checks an existing volume. Paths start at `/`, with UTF-8 components of
  1 to 56 bytes, no NUL, `.` or `..`. The root has no record. Each other inode stores
  its name and parent, so a rename across directories needs one inode change. One that takes
  the place of a file needs two, which are in one log entry, so it happens at once too.
  Directories are at most 32 levels deep, `MAX_DEPTH`, and `mount` refuses a volume with
  deeper ones, as every place in it is checked up to the root. A program could otherwise
  make 4,095 levels, and the file server then needed over a billion instructions to
  start.
- `fs/src/disk.rs` encodes RVHFS001 in little endian. A volume has 3 to 262,144
  whole 4 KiB blocks. Block 0 holds the header, log descriptor and two redo copies in its
  first four sectors. Volumes from when there was one copy are still good. Next comes one block of 32 inodes for every 512 blocks of
  volume size, rounded up. The rest holds data and indirect blocks. Twelve direct
  pointers and one block of 1,024 pointers allow 4 MiB plus 48 KiB per file.
- Mount rebuilds block ownership in RAM, checks names and ancestry, and rejects
  duplicate or out-of-range blocks. Checksums cover metadata, leaving file contents
  unchecked. Each edit needs free space for the changed blocks until commit.
  The device must honor flushes and atomic sector writes. A committed log entry is
  replayed at mount, including by `fs-image check`. After `NeedsRemount`, take
  back the device with `into_device` and mount again.
- `fs/tests/files.rs` interrupts an edit at each write and flush and remounts,
  and compares random edits with a byte vector. `fs/tests/image.rs` runs the tool
  as separate processes. The example in README.md uses a standalone volume.

### SSH

```
make kernel SSH_KEYS=~/.ssh/id_ed25519.pub    # who may log in; more files in quotes
ssh <address>                                 # as any user
```

- `ssh/` has a visitor's session, with nothing of the hardware, and `ssh-server/` is the program: the
  connection, the clock, the random numbers and the host key. The protocol and its cryptography are the
  crate `sunset`'s, of exactly the commit in `ssh/Cargo.toml`, from between the versions 0.6.0 and the
  next. In 0.6.0 a server cannot send an exit status, so `ssh` ended with status 255. The commit after
  this one, 1c16551, breaks the window of a channel once much has been typed, which
  `much_goes_through_unchanged` shows. **Read what a newer one changes before you take it:** the server
  counts on what this one leaves to it. That has no limit on time or attempts, says nothing of a wrong
  signature, and does not end a channel by itself.
- Only keys of the type ssh-ed25519 can log in, no passwords. There is one session at a time, with a
  prompt or one command (see "Sending programs"), and nothing else: no `sftp`, `scp` or forwarding. A visitor has 30 seconds to log in and six
  attempts, and the next one waits for as long. A kernel with `SSH_KEYS` has no shell on port 23, and
  the one over SSH asks for no password.
- The server never waits for the network server. The requests `ACCEPT_NOW`, `READ_NOW` and `PRINT_NOW`
  of `abi::console` say at once what is possible, and after a "not now" there is a signal when to ask
  again. To the shell it is a server like the console server.
- A packet takes over 2 ms to encrypt and send, however little is in it. So what the shell prints within
  10 ms of the last packet waits for the next, and the first after a pause goes at once. `PRINT_PART`
  tells the network server that more follows, or it would send a segment for every 32 bytes.
- The host key is made from the board's secret, 32 bytes at `0x100b0000` that are part of the
  bitstream, so it stays the same with every kernel. Only the first program gets that page, and hands
  it to the SSH server, which gives it up once it has the key. Without a secret the host key is a new
  one at each boot. The server says on the serial line which it is, and its fingerprint:
  compare that at the first login.
- `make fpga SECRET_FILE=~/.riscvalhalla-board-secret` puts the secret into the bitstream. The Makefile
  says how to make that file. **`nexys_a7.bit`, `routed.dcp` and `secret.hex` in `target/fpga*/` have
  the secret in them, so never share or commit them.** Whoever controls machine mode or the debug port
  can read it too, and so can root in Linux on that board.
- Random numbers come only from the entropy server, by the crate `getrandom`'s custom backend. There
  is nothing to fall back to: without them SSH does not start, and says so, and if they fail later the
  connection is closed. Both the Rust simulator (`run --net NAME [--seed N] [--ring ...] [--secret FILE]`)
  and `Vsoc` implement the Ethernet, entropy, and secret devices.
- The kernel's image has to end within 2 MiB (`kernel.ld`), so `kernel/build.rs` leaves the symbols of all
  programs out of it, which are most of their files.
- `make kernel-tests` tests `ssh/` on the host, also with a client of its own that sends damaged packets
  with the right encryption. `SSH_TEST_COUNT=200000` before `cargo test -p ssh` makes many more of those.
  `make kernel-ssh-tests` runs all seventeen OpenSSH integration cases in the Rust simulator,
  and `make kernel-ssh-rtl-tests` runs the same suite on the Verilated RTL SoC (`Vsoc`).
- `cargo run -p ssh --example server -- PORT KEY.pub`, in `kernel/` with the host's `--target`, is the
  same session on this machine, to try other clients with.

### The login password

The fifth program is a login shell, on the serial line. With a password, a network and no `SSH_KEYS` there
is one on TCP port 23 too: `nc <address> 23`. That sends the password unencrypted, and `nc`
shows it as it is typed, so use it only on a network that you trust. `make kernel PASSWORD_FILE=<file>` has it
ask for the password in that file, which is one line of at least 16 characters, outside of the
repository. `(umask 077; openssl rand -hex 16 > ~/.riscvalhalla-password)` makes one. Only a random salt and
a hash get into the image. Anyone can get the image by network boot and try passwords on it, so
use a random one, and nowhere else. Without PASSWORD_FILE the shell asks for none. The tests have
their own in `tests/support/shell-password.txt`, and `target/kernel-login.elf` asks for that.

- `password/` has the hash, PBKDF2 with HMAC-SHA-256 and 1,000 rounds. The shell's `build.rs` uses
  the same code. It is tested with published results on the host.
- The salt is a new one whenever the shell is built anew. Neither it nor the hash is ever in git,
  as `target/` and `kernel/target/` are ignored.
- After a wrong password the shell waits a second, and after three it ends the session.

### Programs that the shell starts

`run` lists them, and `run primes 1000` starts one, which has the terminal until it ends, Ctrl-C comes
or the visitor goes. They are in `kernel/programs/`: `hello` prints its arguments, `primes` counts, and
`trial` is only in the kernels for tests.

- To have one in the kernel, put it into `programs/`, and its name into `programs()` in `shell/build.rs`. Its ELF file
  becomes a part of the shell's image, so all have to fit into the 2 MiB of the kernel.
- `_start` gets the address of what was typed behind the name: `program::started::line`. It ends with
  `end(0)`. Any other number is shown, and one that ends otherwise "crashed". The kernel says why on
  the serial line only.
- It prints and reads by the shell, with the requests of `abi::console`, and has a timer in
  `TIMER_NOTIFICATION`. With an SD card it also has a directory of its own, in `started::FILES`, and
  with `run --port` a TCP port in `started::PORT`. For threads and more memory there are 8 MiB in
  `MEMORY`, its address space and, in `RANDOM`, the entropy server. `started::name` is the name that it
  was started by. It has nothing else. Programs of this kind are built without floating point. It can
  have tagged memory, in the section `.tagged`, and so the allocator.
- `loader/` checks the ELF file, and is tested on the host with damaged ones. `shell/src/run.rs` makes
  the program out of the shell's own memory, 16 MiB that `init` gives each shell, and revokes that at
  the end. So nothing is used up, and the kernel knows nothing of `run`.
- `shell/src/inbox.rs` is where the shell waits for everything at once. Two threads of a few
  instructions, without a stack, bring what is typed and the end of the program. When a session is over
  the shell waits until the first has come back, so nothing typed gets into the next one. So **a server
  for the shell has to answer a waiting `READ` with 0 at `CLOSE`**, and has to take a `READ` and another
  request at once.
- What is typed at the prompt for a program is not shown, and Enter is a line feed for it. The input of `ssh
  <address> COMMAND` comes as it is, so with `ssh -t` Enter stays a carriage return.
- What is typed while a program does not read is kept, up to 256 bytes, and goes to the prompt if the
  program never asks. Ctrl-C drops what came before it.
- A program that prints to a visitor whose computer takes nothing any more waits, and the shell with it,
  also for Ctrl-C, until the connection ends.

### Files

```sh
make card-image CARD=card.img                  # 256 MiB for files; BOOT=target/kernel.elf also starts the board from it
make run-kernel CARD=card.img                  # the simulator reads and writes that file
ssh <address> put /notes < notes.txt           # any file; ls, cat, rm, mkdir and mv are the other commands
```

The second partition of the card, of type `0x7e`, is a volume of `fs/`. An empty boot partition leaves the
board to start over the network, as without a card. Nothing on the board ever makes a volume, so a card
without one is left as it is. **To write the image to a card erases that card.** Without a card, or without a
volume, both programs end at the start, calls to them end with `Gone`, and all else works as before.

- `sd/` is the driver without the kernel, tested against the simulator's card (`src/spi.rs`), which stops at
  any breach of the protocol. `card/` is the program around it. It tries three times, checks every CRC, and
  no wait is without an end. It polls and sleeps, and has no interrupt. Only SDHC and SDXC cards work.
- `storage/` is the server without the kernel, and `files/` the program. A directory or an open file is a
  label of the server's endpoint. No label is ever used again, so a capability to something closed
  stays closed. Names go down from the directory only, so a program cannot name anything outside of its own.
- `program/src/files.rs` is how programs use it. A new file is seen by nobody until `commit`, and then in place of the old
  one at once. So at a power cut there is the old one or the new one. What is open cannot be removed or replaced.
- `run` gives a program `/data/<its name>`, through which 8 things can be open at once, and closes all of them at the end, however
  it ended. Two shells that run the same program share that directory.
- After an error the server sets up the card again at the next request, so a card can be pulled out and
  put back. What was open is closed then. A shell whose name was only half sent when another's request met
  the error gets the error too, instead of having the rest taken for the name.
- Limits: 4 MiB and 48 KiB for a file, 56 bytes for a name, 32 directories in each other, 32 things open in all, one request at a time,
  no quotas.
- `tests/kernel.rs` has the tests of all of it in the simulator, among them a power cut at each write, and
  `stores` in `tests/soc/ssh_test.py` turns a simulated board off and on.

### Network access for programs

```sh
make send PROGRAM=web BOARD=<address>          # the web server is not in the kernel's image, so it can change at any time
ssh <address> mkdir data/web                   # after `mkdir data`; or `run web` once, which makes both
ssh <address> put /data/web/index.html < index.html
run --port 80 web                              # on the serial line, as it keeps the shell busy until Ctrl-C
```

`run --port N NAME` opens a TCP port, gives the program a capability to it (`started::PORT`), and
closes it at the end, however the program ended. `run --net NAME` (composable with `--port N`)
opens a client-network capability (`started::CLIENT`) for outbound TCP (`CONNECT`/`CONNECTED`),
UDP sockets (`UDP_BIND`/`UDP_SEND_PART`/`UDP_SEND`/`UDP_RECV`/`READ`), and DNS resolution
(`DNS_NAME`/`DNS_RESOLVE`/`DNS_POLL`), and closes all outbound connections, UDP sockets, and DNS
queries opened through it when the program ends. Without `--port` or `--net` a program has no
network. There is no encryption, and everybody in the network can read what is
in `/data/web`. It is tested in simulation only: not yet on the board, and not with a real card
(2026-12-29).

- `network/src/ports.rs` is the server's part, and `abi::network` has the requests. A port or a
  connection is a label of the server's endpoint, as a file is one of the file server's, and is used
  once. What was closed stays closed for whoever still has a capability to it.
- **None of these requests waits.** After `NOT_NOW` the server signals the port's notification once
  it is worth asking again. A program brings that notification with `TELL`. So nothing that a
  program does holds up the server.
- `program/src/network.rs` is how programs use it. A program for one visitor at a time needs only
  `Port::accept`, `Connection::read`, `write` and `close`. For several at once there are those with
  `now` in the name, and `programs/src/bin/web.rs` is the example.
- Writing with `more` is much faster, as the server then waits for the next request before it sends
  a packet. The last write has to be without it.
- `close` still sends what was written. `abort`, and closing the port, resets the connection, so
  that a visitor does not take a part of a file for all of it.
- The web server answers one request for each connection, and serves four visitors at once. It cuts
  off who has not asked after 10 s, or takes nothing for 30 s. It opens its directory again to read
  only, and deletes the other capability.
- `kernel-visitors.elf`, for `make kernel-tests`, has three simulated visitors behind the simulated
  controller (`simulated-network/src/visitors.rs`), who check what they get. `serves` in
  `tests/soc/ssh_test.py` has `curl`, silent visitors, lost connections, and SSH beside all that,
  and `standard_client` tests `run --net fetch` (HTTP/1.1, redirects, chunked responses, SD card
  saves), `ntp` (SNTPv4 UDP), and DHCP-learned DNS (`10.0.2.3`) over QEMU's slirp network.
  `STARTS=1000` has the first of these start the server 1000 times.

### Programs with the standard library

```sh
make std-program PROGRAM=notes                 # builds kernel/std/programs/src/bin/notes.rs, into target/std/bin/
make send PROGRAM=notes BOARD=<address>        # the same, and sends it
```

These are ordinary Rust programs, with `main`, `println!`, threads, files, visitors from the network, outbound TCP/UDP/DNS, crates
from crates.io, and `f64`. `notes` is the example, `visits` is a web server with threads for `run --port 80 visits`,
`fetch` is an HTTP/1.1 client for `run --net fetch http://host/path [out]`, `ntp` is an SNTPv4 clock client for
`run --net ntp [server[:port]]`, `crates` uses `serde_json` and `rayon`, and `checks` is for the tests.

- It needs Rust 1.100.1 with `rust-src`, and the script says how to get it if another one is there.
  `scripts/std-program.sh` copies the library's sources to `target/std/library`, adds `std/std.patch` and builds
  them with the program. It begins anew if the patch, `runtime/`, `program/`, `heap/` or `abi/` has changed.
- `std/std.patch` has little more than which function of `runtime/` is for what. To change it, edit the files in
  `target/std/library`, and make a diff to a clean copy of the sources **before** the next `make std-program`, which would
  throw them away after a change of the patch or of `runtime/`. For a newer Rust, try the patch on its sources, mend it, and
  change `VERSION` in the script.
- `runtime/` has what the kernel has no idea of: a futex, threads that are used again, the heap that grows, and
  files with the errors that `std` wants. The kernel has nothing for any of it.
- **Threads:** 8 with the first, and the next `spawn` is an error. A stack has 64 KiB, or up to 1 MiB with `Builder`. A
  thread of the kernel that is done waits for the next `spawn`, since the shell takes the end of any for a crash.
- **Memory:** 8 MiB for the heap, stacks and page tables. With tagging, use after `drop` and writes past the end of an allocation end the
  program.
- **Files:** `/` is the program's own directory, and nothing leads out of it. A new file is seen by nobody until it
  is dropped or `sync_all`, and not at all if the program crashes or panics before. So use `sync_all` to see errors: a drop
  hides them. `fs::write` and `fs::copy` do that by themselves. A file is open to read, or to write from its start, or to append, and anything else is `Unsupported`.
  `rename` takes the place of a file at once.
- **Network:** `TcpListener::bind` works for `0.0.0.0` and the port of `run --port`, or port 0, which is that one.
  Another port, or no `--port`, is `PermissionDenied`, and another address `AddrNotAvailable`. With `run --net`,
  `TcpStream::connect` (and `connect_timeout`), `UdpSocket` (IPv4 `0.0.0.0` bind, `send_to`/`recv_from`/`peek_from`,
  `connect`/`send`/`recv`/`peek`, timeouts, nonblocking, broadcast gating), and `ToSocketAddrs` DNS resolution work;
  without `--net`, they return `PermissionDenied`. The first network call starts one shared thread in `runtime/src/net.rs`
  which waits for the network server's signal and wakes the others, so 6 are left for the program. There are up to 4
  visitors on a port and 6 program TCP connections in all. The server cannot close one direction only, so
  `shutdown(Write)` ends reading too. `local_addr` has the port, but 0.0.0.0 for the address.
- **Ends:** a panic in any thread prints where, and ends the program with 101. `process::exit` works everywhere.
  A fault or `abort` in any thread is "it crashed".
- There are no processes, no clock that knows the date (`SystemTime` begins at 1970 with the kernel), no `Backtrace`
  and no environment but what the program sets.
- `getrandom` has the entropy server through a function in `runtime/`, by the `--cfg` in `std/programs/.cargo/`. Where there is no
  generator, as in the fast simulator, it gives an error, and `HashMap` has keys from the time.

### Versions

`version` in the shell lists the kernel and its own programs, and `run` without a name has those of the
programs that it can start, also of those that were sent.

- The number of the kernel, `init`, the servers, the drivers and the shell is `version` in their
  `Cargo.toml`. The programs in `kernel/programs/` are one package, so each has its own in its file, such as
  `program::version!("0.1.0")`. **Raise it in the change that changes what the program does:** the last
  number for a correction, the middle one for something new. Those in `kernel/std/programs/` have it too.
- `version!` puts it into the program's ELF file, as a note, which `riscv64-unknown-elf-readelf -n` finds.
  `loader/` reads it there for `run`. A program without one is only shown without it.
- The list of `version` is made when the shell is built, in its `build.rs`. `make kernel` builds the rest
  with it, and `tests/kernel.rs` compares it with the files. It has `ethernet` also in `kernel-simulated.elf`,
  where `simulated-ethernet` is in its place.

### Sending programs

```sh
make send PROGRAM=primes2 BOARD=<address>      # builds kernel/programs/src/bin/primes2.rs, and sends it
ssh <address> put primes2 < primes2.elf        # the same with a file that is there already
ssh <address> run primes2 1000                 # or at the prompt; ssh -t for Ctrl-C
ssh <address> drop primes2
```

This needs no new kernel. With an SD card they are files in `/programs`, for both shells, and still there
after a restart. Without one, `shell/src/sent.rs` keeps up to 7 programs of up to 512 KiB in the memory of the
SSH shell, 4 MiB that `run` leaves of its 16, until the kernel starts again. The serial shell has none of those. Nothing in the
kernel's image has to know their names, and they can do what other programs of `run` can.

- `ssh board COMMAND` works with all commands of the shell. Its status is 0, or what a program ended with, at
  most 254, or 1 if anything else went wrong. Lines end with `\r\n` there too.
- `put` writes to a place that is free, and only when all has come and `loader/` accepts it does it take the
  name. So a connection that breaks, or a damaged file, never harms the program that had the name before.
- The end of the input is not the end of the visit: a `READ` is then answered with `INPUT_OVER`, once, and the
  next one waits until the visitor has gone, which is a 0. At `INPUT_OVER` a program goes on, and its own reads
  get 0 bytes. At a 0 it is stopped. Servers without commands never say `INPUT_OVER`.
- What is sent to a program that does not read is kept up to 256 bytes, as at the prompt, and the rest is
  lost: the shell has to go on reading to notice Ctrl-C and that the visitor has gone.
- While somebody is at the prompt, `ssh board put` waits.
- `sendable` is only for the tests, which replace 2 KiB in its file, `sendable.bytes`, and it shows what came.

## Keeping the arch-test config in step

`riscv-arch-test` generates its tests against the DUT description in
`config/riscvalhalla-rv64gc/`, and the tests probe for exactly what that config
claims. Claiming an extension the hart lacks fails every test in the preamble;
dropping one it has leaves it untested. When `src/hart.rs` / `src/csr.rs` gains
or loses an extension that you want covered by `riscv-arch-test`, update both
in the same change:

1. `implemented_extensions` (and any relevant `params`) in
   `config/riscvalhalla-rv64gc/riscvalhalla-rv64gc.yaml` (and `sail.json` /
   `MISA_VAL` in `src/csr/bits.rs` when applicable)
2. `ARCH_TEST_GROUPS` in the `Makefile`
3. `ENABLED_RISCV_TEST_SUITES` (or `IGNORED_RISCV_TESTS`) in `build.rs` if
   `riscv-tests` has ELFs for the extension
4. `ISA` in `src/spike.rs`, for lockstep

`build.rs` automatically discovers every generated `.elf` under
`riscv-arch-test/work/riscvalhalla-rv64gc/elfs/{rv64i,priv}/`, so
`tests/arch_tests.rs` needs no manual group list.

Currently implemented in the hart: RV64I, M/Zmmul, A
(Zalrsc + Zaamo + Za64rs), Zawrs, F, D, Zfa, Zfhmin, B (Zba + Zbb + Zbs),
C (Zca + Zcb + Zcd + Zcmop), Zicond, Zimop, Zicsr, Zicntr, Zihpm, Zifencei,
Zihintntl, Zihintpause, Zic64b, Zicbom, Zicbop, Zicboz, Zkt, and M/S/U modes with Sv39, Svbare, Svade,
Svinval, Svnapot, Svpbmt, Sscofpmf, Sscounterenw,
Ssnpm, Supm, and Sstc.
`misa` is read-only and currently advertises `I M A F D B C S U` plus
`MXL=64`.

Zkt is claimed on guest-visible time only. Every `Hart::step(&mut bus)`
advances `mcycle` and `time` by one tick whatever the operands hold, and the
HPM events count only cycles and retired instructions, so a guest cannot see
operand values in any counter. The host time an instruction takes is not
constant and is not covered by the claim. No arch test checks it;
the `zkt_data_independent_cycle_latency` unit test does. A change that
charges a variable cost per instruction (a cache or multiplier timing model,
or `time` driven by the host clock) must keep the listed instructions constant
or drop the claim, and the RTL will have to meet them in hardware.

## Style

Aim for fewer than 500 lines per implementation file. Keep tests in separate files,
such as a sibling `tests.rs` for a Rust module. Test files may be longer.

Comments carry the reasoning, not the mechanics: they say which spec rule
forces a piece of code, or why a case that looks wrong is right. Match that —
a comment restating what the line does is noise here.

## Third-party code

The project is under Apache 2.0. When a file is copied or adapted from elsewhere, keep
its notices, check that its license allows that, and list it in `THIRD-PARTY.md`.
