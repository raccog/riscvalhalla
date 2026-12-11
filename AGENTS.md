# AGENTS.md

This file provides guidance to Claude Code (claude.ai/code) when working with
code in this repository. It is the single source of truth for agent
instructions; `CLAUDE.md` only points here, so put changes in this file.

## Commands

```
make tests                 # build everything, run the unit tests, both ISA suites, tests/h
                           # and riscv-hyp-tests (if cloned)
make riscv-tests           # build the Berkeley suite only
make riscv-arch-test       # generate + build the arch-test suite only
make clean                 # rm -rf obj_dir
make lint                  # verilator --lint-only -Wall over rtl/
make rtl                   # obj_dir/rtl/core/sim: the RTL hart under its testbench
make rtl-sim <elf>         # one ELF on the RTL, against Spike when it is installed
make rtl-tests             # RTL_TESTS (riscv-tests and directed tests) on the RTL
make rtl-arch-tests        # the whole arch suite on the RTL, in parallel (all but the 4 known Sm pass)
make rtl-selftest          # the harness's own check, on a stand-in core
make rtl-fpu-test          # rtl/fpu.sv alone, against Spike's softfloat
make rtl-boot [KERNEL=Image] [SD=rootfs.ext2] [NET=user] # boot boot/fw_jump.bin (and Linux) on the RTL core
make rtl-system-tests      # RTL_TESTS on the board's system model (cache, boot ROM)
make rtl-system-boot [KERNEL=Image] [SD=rootfs.ext2] [NET=user] # the same boot through the board's memory system
make rtl-fpga-parts-test   # the DRAM bridge, UART PHY, SPI master and RMII Ethernet MAC, self-checking
make fpga-nexys            # stage the Nexys A7 build for Vivado (obj_dir/fpga/nexys_a7)
make board-tests [BOARD_PORT=/dev/ttyUSB1] # bare-metal H tests and riscv-hyp-tests on the board
tools/fpga-load.py PORT --kernel boot/Image # boot Linux on the board over its UART
make bench                 # CoreMark and Dhrystone on the RTL core (ideal bus) and the system model
make bench-board [PORT=/dev/ttyUSB1] # CoreMark and Dhrystone on the board
make vbench                # vector against scalar kernels (bench/vec) on the RTL core and the system model
make vbench-board [PORT=/dev/ttyUSB1] # the same, bare metal on the board
make obj_dir/machine       # the bootable platform's front end, debug build
make release               # obj_dir/release/machine: -O3 -flto, own objects
make pgo                   # obj_dir/pgo/machine: release + PGO trained on a Linux boot
make dtb                   # dts/riscvalhalla.dts -> obj_dir/riscvalhalla.dtb
make rootfs                # build boot/rootfs.ext2 (32 MiB BusyBox + glibc + TinyCC rootfs)
make kvm-image             # build boot/Image-kvm (KVM host + nested Linux guest)
make boot [KERNEL=Image] [DISK=rootfs.ext2] [NET=user] # boot boot/fw_jump.bin (gitignored) on the release build
linux/build.sh             # build boot/Image + boot/vmlinux (on macOS, in Docker)
make boot KERNEL=boot/Image
make cosim                 # obj_dir/cosim/{simulate,machine}: --cosim checks against Spike
make cosim-tests           # the same, less the unit tests, every step checked against Spike
make hyp-tests             # riscv-hyp-tests alone (cosim-hyp-tests: against Spike)
```

Both `tests` and `cosim-tests` run the full ISA suite last: it exits non-zero
over the 40 known failures (see "Known failures" below), which would stop
make before anything after it.

Flags given on the command line add to the Makefile's own rather than
replacing them (its `CXXFLAGS` line is `override`), so
`CXXFLAGS="-fsanitize=address,undefined"` works as expected. Clean first:
objects built with other flags are not rebuilt. For speed, use `make release`
or `make pgo` instead of flags: they build in their own object directories.
On a 40M-step Linux boot (GCC 11), the debug build's -O2 equivalent runs
about 59 MIPS, release about 90 and PGO about 117. `tools/pgo.sh` handles
GCC and Clang (Apple's included; Clang needs `llvm-profdata`, which `xcrun`
finds on macOS) and needs `boot/Image` and `boot/fw_jump.bin` to train on.
`make boot` runs the release build; `MACHINE=obj_dir/pgo/machine` picks PGO.

Boot firmware, and optionally a kernel, on the platform (QEMU virt layout):

```
./obj_dir/machine --dtb virt.dtb --kernel Image fw_jump.bin
./obj_dir/machine -v --max-steps N ...              # how it ended, steps, MIPS
./obj_dir/machine --gdb 1234 ...                    # wait for gdb on localhost:1234
```

The terminal is in raw mode while it runs, so Ctrl-C goes to the guest;
Ctrl-A x quits. It exits 0 when the guest powers off through the test
finisher, with the guest's code when it reports failure, 124 at
`--max-steps` and 130 on Ctrl-A x. OpenSBI's generic `fw_jump` boots to its
banner and serves SBI calls with `dts/riscvalhalla.dts`.

Run one test, or pass options — make claims anything starting with a dash, so
options go through `SIM_ARGS`:

```
make sim SIM_ARGS=--trace riscv-tests/isa/rv64ui-p-add
./obj_dir/simulate -v                              # a line per test, not just failures
./obj_dir/simulate --trace <elf>                   # one line per retired instruction
./obj_dir/simulate --max-steps N <elf>             # widen the timeout budget
./obj_dir/simulate --ram 256 <elf>                 # more RAM than a riscv-test's 4 MiB
```

`--trace` disassembly comes from the objdump listing the suites leave beside
each ELF (`.dump` for riscv-tests, `.objdump` for arch-test); without one the
column is dropped.

When a failing test does not say enough to localize itself, diff our PC stream
against sail's on the same ELF:

```
make saildiff riscv-arch-test/work/riscvalhalla-rv64gc/elfs/rv64i/Zca/Zca-c.andi-00.elf
```

It prints the first place the two part company and the surrounding lines of our
own trace, and leaves both traces in `obj_dir/saildiff`. Two caveats: it
compares PCs only, because `--trace` prints the whole fetched word for a 16-bit
instruction where sail prints the halfword; and a divergence is not by itself a
bug, since sail runs from `sail.json`, a separate description of the hart that
can legitimately disagree with the DUT yaml.

Toolchain: the Makefile drives `riscv64-elf-*` (`RISCV_PREFIX`), while
`config/riscvalhalla-rv64gc/test_config.yaml` hardcodes `riscv64-unknown-elf-gcc`
and `sail_riscv_sim`. Those live in `~/riscv/bin` and
`~/riscv/sail/sail-riscv-Mac-arm64/bin` (on the Linux machine,
`~/riscv/sail/sail-riscv-Linux-x86_64/bin`, beside Vivado's
`~/Vivado/2026.1/Vivado/bin`) and are pinned into `env.PATH` in the
gitignored `.claude/settings.local.json`; a `compiler_exe executable not found`
error is a PATH gap, not a missing toolchain. riscv-arch-test also needs
mise (or uv) and `mise trust .mise.toml` inside the submodule.

Submodules must be initialized first: `git submodule update --init --recursive`.

## Architecture

An RV64 interpreting simulator in C++20, and a SystemVerilog
implementation of the same hart (see "RTL" below).

- `src/rv64gc.{h,cpp}` — the whole hart. `Hart::step()` is the single entry
  point: it takes a pending interrupt if there is one, otherwise calls
  `execute()` (which decodes and runs one instruction, returning the next PC)
  inside a try/catch that turns a thrown `Exception` into a trap. Faults are
  C++ exceptions all the way down — a memory access throws an access fault,
  `Csrs::read/write` throw illegal-instruction on privilege/implemented checks
  — so an instruction that faults never reaches its writeback.
- Every memory access an instruction makes goes through `Hart::load`,
  `Hart::store` or `Hart::fetchInstr`; nothing in `execute()` touches
  `memory` directly, which is what leaves a single place for address
  translation to sit. Each carries an `Access` (Fetch/Load/Store) down to
  `Memory` so a miss names the right cause, and the AMOs read with
  `Access::Store`, since an AMO reports a store/AMO fault for both halves of
  its read-modify-write. `Hart::translate` does the Sv39 walk: it is the
  identity in M-mode and whenever `satp.MODE` is Bare, and otherwise walks
  three levels, faulting on a reserved PTE. Svnapot's N (bit 63) is reserved
  on a non-leaf PTE and on a leaf above level 0; on a level-0 leaf, PPN[3:0]
  must be 0b1000 (64 KiB, every other value is reserved) and is replaced by
  VPN[3:0]. The TLB caches that as the 4 KiB translation of the page walked,
  so each of the 16 pages fills its own entry (`tests/svnapot.cpp`). Svpbmt's
  PBMT (bits 62:61) is reserved on a non-leaf PTE, on a leaf while
  `menvcfg.PBMTE` is clear, and as the value 3; NC and IO otherwise
  translate exactly as PMA, since one hart with no caches already gives
  what they promise. A fault reading a PTE keeps the
  cause the walk raised but reports the original virtual address, not the PTE
  address. In front of the walk sits a software TLB: direct-mapped, 256
  entries each for fetches and data, caching a leaf's 4 KiB translation and
  its PTE bits. A hit re-checks those bits against the access every time
  (`tlbPermits`), so privilege, SUM, MXR and MPRV are read live; a failed
  check falls back to the walk, which raises the fault, so fault logic lives
  in one place. Only a successful walk fills, so cached entries have A set
  and a store to a clean page still faults. A hit on an NC or IO entry also
  re-reads `menvcfg.PBMTE`, so clearing it needs no fence
  (`tests/svpbmt.cpp`). satp's ASID is 16 bits, all writable (Linux's
  ASID allocator takes them up), and entries are tagged with the whole satp
  they were filled under, so a satp switch flushes nothing: an entry matches
  only under its own satp, or any if it is global (G anywhere on its walk).
  SFENCE.VMA/SINVAL.VMA drop what rs1 and rs2 name (`Hart::fenceTlb`): an
  ASID spares global entries, and an address takes every 4 KiB entry cached
  from the superpage or NAPOT leaf that maps it. An entry is 32 bytes: its
  PMP verdict and leaf level ride in the cached PTE's reserved bits 60:54.
  `fetchInstr` translates once and reads 4 bytes when the instruction cannot
  straddle a page, handing a compressed instruction back as its 16 bits;
  otherwise it takes the halfword path. `tests/tlb.cpp` checks what must and
  must not need a fence, ASIDs included.
- PMP: 16 entries at G = 0 (4-byte grain, NA4 selectable), so `pmpcfg0`,
  `pmpcfg2` and `pmpaddr0-15`; the CSRs of entries 16-63 do not exist, as in
  sail with `pmp.count` 16. Reset clears every A and L, the spec's one rule,
  which leaves S and U no memory until M grants some (riscv-tests, the arch
  tests' boot and OpenSBI all do; hand-written unit tests call
  `tests/pmp_open.h`). `Csrs::write` applies the locks (a locked entry's
  cfg and address, and the address below a locked TOR entry) and
  `legalizePmpcfg` the WARL rules: bits 6:5 read zero and the reserved R=0
  W=1 becomes no permission at all, as sail does (Spike drops W alone, which
  `tolerated()` allows). Each write re-decodes the entries into byte ranges
  (`Csrs::pmpRules`, priority order, OFF and empty TOR left out), and
  `pmpGrants` is the check: the first entry touching any byte decides and
  must cover all of them, and no match allows M alone. `translate` takes
  the access's length and makes every check: M skips it unless an entry is
  locked (`pmpBindsM`); the walk's PTE reads are S-mode loads, refused as the
  access's own access fault; a TLB entry caches `pmpPagePerms`, what PMP
  grants S and U over the whole page (0 when the page is split or ungranted,
  and then each access is checked), and any PMP write drops the TLB. A
  misaligned access is checked as the aligned pieces sail splits it into,
  the failing piece naming the fault, and a store is checked whole before
  any byte is written. A fetch is checked half by half: the fast path checks
  the word, and if PMP refuses its second half alone (2 mod 4, two grains)
  the halfword path decides whether the instruction needed it. AMOs need W
  (W implies R), CBO.ZERO is a store and the other CBOs a load's check
  reported as a store's. An SC is checked as its store (translation, PMP,
  PMAs) before its reservation, so one that would fault faults even when it
  would have failed, as sail does. `tests/pmp.cpp` covers the CSR rules,
  matching, priority, locks, the walk, the TLB's cache and fetch halves;
  the arch groups are `PMPS`, `PMPSm`, `PMPU`, `PMPF`, `PMPZaamo`,
  `PMPZalrsc`, `PMPZca`, `PMPZicbo`, `SvPMP` and `SvPMPZicbo`, whose DUT
  yaml needs `NUM_PMP_ENTRIES`, `PMP_GRANULARITY` (log2 bytes, 2) and the
  rest beside them. The device tree states the count and grain in Spike's
  `riscv,pmpregions`/`riscv,pmpgranularity`, though OpenSBI probes both
  (its banner: `PMP Count : 16`, `Granularity : 2 bits`, `Address Bits:
  54`). On a Linux boot OpenSBI's last entry grants S everything, so pages
  cache a full grant and PMP costs nothing measurable (66-67 MIPS release,
  as before).
- `Memory::findRegion` checks the last region hit before searching, and
  `MemRegion` copies guest values with fixed-size `memcpy`s (a
  variable-length one is a library call); both assume a little-endian host,
  which a `static_assert` enforces.
- `WFI` really waits. With a locally enabled interrupt pending (`mip & mie`,
  whatever the global enables) it completes at once; otherwise it retires and
  sets `Hart::waiting`, and `step()` then ticks the devices and runs nothing
  until one is pending. Below M-mode it traps the way sail is configured to:
  always in U-mode (`wfi_available_to_user_mode` is false) and, under
  `mstatus.TW`, in S-mode whenever it would have to wait -- a time limit of
  zero. `Hart::idle(n)` lets n waiting steps pass at once: `stepCount`,
  `mcycle` and `time` move on as though stepped, and devices that keep time
  read it off `stepCount`.
- Sstc: `stimecmp` is a plain CSR, and nothing ticks it. While
  `menvcfg.STCE` is set, `Csrs::mip()` works STIP out live as
  `time() >= stimecmp` (unsigned), ignoring the stored bit, so writes through
  `mip` cannot move it; with STCE clear, STIP is the M-writable bit it always
  was (an SBI forwarding its timer). Clearing STCE latches the last
  comparison into the stored bit, as sail's per-tick update leaves it. Below
  M, `stimecmp` needs both `mcounteren.TM` and STCE. CY, TM and IR are
  writable in both `mcounteren` and `scounteren` (`*counteren_writable_bits`
  0x7 in `sail.json`; Sscounterenw requires it): Linux's vDSO reads the
  clock with a U-mode `rdtime`, which with `scounteren.TM` stuck at zero is
  SIGILL in every libc program. `Platform::run`'s idle skip
  stops at stimecmp too (`Clint::stepsUntil`). H adds `vstimecmp`, which
  raises VSTIP (against time plus `htimedelta`) only while `henvcfg.STCE`
  is set, and that bit is writable only while `menvcfg.STCE` is. With `sstc` in the device tree, OpenSBI sets
  STCE and TM and Linux programs `stimecmp` itself; the boot runs as fast as
  before. `InterruptsSstc` spends about 660K steps in countdowns that wait
  for timers that rightly never fire, which is what set the arch-test step
  budget. `tests/sstc.cpp` covers the access rules, the STCE hand-over and
  the no-CLINT time source.
- `execute()` is one large nested switch on opcode → funct3 → funct7/funct5.
  Every encoding field is a named `constexpr` in `rv64gc.h`; add new ones there
  rather than writing bare bit patterns.
- `Csrs` is a flat `u64 regs[4096]` plus a table of `CsrEntry` describing each
  implemented CSR: reset value, write mask, read mask, an optional `alias`
  so a shadow CSR (`sstatus`→`mstatus`, `cycle`→`mcycle`) reads and writes the
  machine register through a narrower mask instead of holding its own copy,
  and an optional `legalize` for a WARL field no mask can express. A legalizer
  sees the raw written value and the register it would replace, so returning
  that register drops the write whole — which is how `satp` rejects a MODE it
  does not implement instead of coercing it to one it does.
  Implementing a CSR means adding an `implement({...})` line in `Csrs::Csrs()`.
  `mip.SEIP` is the one bit with two sources: the software-writable bit in
  `regs[MIP]` and the interrupt controller's `seipLine`. `read()` and
  `Csrs::mip()` (what `pendingInterrupt` uses) see their OR, but
  `bitset`/`bitclear` — CSRRS/CSRRC — compute what they write from the
  software bit alone, as the privileged spec requires. Read `mip` through
  `mip()`, not `regs[MIP]`, wherever the line should count. Through `sip`
  only SSIP is writable, and `sie`/`sip` show only the bits `mideleg`
  delegates (`Csrs::readImpl`/`write` mask them by `mideleg`): an
  undelegated one reads zero and ignores writes there. Other WARL fields with a legalizer: `mstatus.MPP` keeps its
  old value when 0b10 is written, and `xtvec.MODE` keeps its old mode for
  2 and 3 (sail's `Xtvec_Ignore`). `tests/legality.cpp` covers these, the
  CSRs that must not exist, and the reserved encodings below.
- `Memory`, `Hart` and `Platform` are neither copyable nor movable: each
  device's `scheduleTick` captures the `Memory` that added it, and the CLINT
  holds `&hart.stepCount` and is `csrs.timeSource`, so a copy would leave its
  devices ticking the original.
- Reserved encodings trap rather than running as a neighbor: SYSTEM's
  funct3=000 group checks rd and rs1 (and SFENCE.W.INVAL/SFENCE.INVAL.IR
  rs2), BSET/BINV check funct3 (Zbkx's XPERM4/8 share BSET's funct7), and
  C.LWSP/C.LDSP with rd = x0, C.ADDIW with rd = x0 and C.ADDI16SP with a
  zero immediate are illegal. MISC-MEM decodes FENCE (with PAUSE and the
  NTL hints) and FENCE.I as no-ops -- one hart, no caches -- and the CBO.*
  at funct3 010 (rd must be x0), and traps on every other funct3 and on
  the reserved CBO immediates. `Hart::store`
  translates both pages of a page-crossing store before writing either, and
  LR takes its reservation only once the load has succeeded.
- `src/softfp.{h,cpp}` — IEEE 754 arithmetic in integers for F and D,
  with no host FPU and no library: the host's own float cannot match
  RISC-V on tininess (detected after rounding here, where AArch64 detects
  it before), canonical NaNs, or the fixed results of an invalid
  float-to-integer conversion. Every operation computes an exact (or
  sticky-jammed) significand in 128 bits -- enough for binary64's widest
  intermediate, the 106-bit product -- and rounds it once in `roundPack`.
  The arithmetic is templated on the format; the public API takes an
  `Fmt` (S or D) and raw encodings in a u64. `Hart::executeFp` holds the
  decoding for both formats, selected by the `fmt` field: the mstatus.FS
  gate (also applied to fflags/frm/fcsr accesses in `Csrs`, and to the Zcd
  forms in the compressed decoder), rounding-mode resolution, NaN-boxing
  of singles (`readFp`/`writeFp`), and FS going Dirty on an f-register
  write or a change to fflags (sail's `Fflags_Dirty_Precise`).
  `tests/fpu.cpp` covers what rv64uf and rv64ud do not: RMM, tininess in
  both formats, invalid conversions, S<->D conversion, FS, boxing and Zcd.
  `Fmt::H` (binary16) exists for Zfhmin and only `convert` takes it; the
  other entry points' dispatch knows S and D alone, so passing H to them
  is a bug, not a feature waiting to be decoded.
- `Registers::operator[]` returns a throwaway slot for x0, so writes to it can
  be unconditional at the call site.
- `Memory` is a `std::map` of `MemRegion`s, populated from the ELF's PT_LOAD
  segments, plus a list of `Device`s mapped with `addDevice`. RAM is searched
  first; an access that misses it goes to the device whose window holds it, at
  an offset from that window's base. A device can refuse an access by
  returning false, and a fetch never reaches a device at all, since I/O
  regions are not executable. Anything outside every region and window is an
  access fault, of whichever kind the `Access` it was handed names.
  Devices are ticked on a schedule, not every step. `Hart::stepCount` counts
  steps begun (idle ones included, never reset); `tick` drives the device's
  mip bits and returns how many steps until it next needs a tick, or
  `Device::NEVER`. `Memory::tickDevices` runs at the top of `Hart::step`,
  before `mip` is sampled, and ticks only the devices that are due -- on the
  step they asked for, after any access to their registers (`Memory` marks
  them due), and after `requestTick()`, which a device calls when something
  other than its registers changes it (the PLIC, when a line moves). On a
  step with nothing due it is one comparison. Hart reset makes them all due,
  since it clears the mip bits they drive. A device that keeps time computes
  it from `stepCount` rather than counting ticks.
- `src/clint.{h,cpp}` — the SiFive-layout CLINT (`msip` at 0x0, `mtimecmp` at
  0x4000, `mtime` at 0xbff8, one hart) as a `Device`. `mtime()` is computed
  from the hart's `stepCount`, one tick every `stepsPerTick()` steps,
  advancing at the top of a step; `setMtime` and `setStepsPerTick` rebase so
  elapsed time stays put. Its tick drives `mip.MTIP` from `mtime >= mtimecmp`
  and `mip.MSIP` from `msip`, then asks for its next tick on the step MTIP
  will rise (`stepsUntilTimer`), so it is ticked only then and after register
  accesses. It is also the `Csrs::timeSource` the `time` CSR reads, so `time`
  is exact on every step without a tick. Write `mtimecmp` through the
  registers, or call `requestTick()` after setting it directly.
  `tests/clint.cpp` pins down its behavior, including the parts no enabled
  suite reaches.
- `src/uart.{h,cpp}` — a 16550A (`ns16550a`, reg-shift 0, byte registers) as
  a `Device`. It transmits instantly, so THR and the transmitter always read
  empty and each byte goes straight to `onTransmit`. Input arrives through
  `receive()` or an `rxSource` that each tick polls, every `rxPollSteps` steps,
  and only while the receiver has room, so host input queues rather than
  overrunning; `readStdinByte()` is a non-blocking stdin source (raw terminal
  mode is the caller's job). It models the 16-byte FIFO, LSR.DR/OE, the
  divisor latch, loopback, and IIR's priority order, with the THRE interrupt
  as an event that reading IIR acknowledges. A wider-than-byte access to a
  register is an access fault. `interruptPending()` is its IRQ line, and
  `onInterruptChange` hears each edge of it, recomputed after every access
  and every received byte. `tests/uart.cpp` covers it.
- `src/plic.{h,cpp}` — the SiFive-layout PLIC (`riscv,plic0`) as a `Device`:
  31 sources, 3-bit priorities, and two contexts, 0 for M-mode driving
  `mip.MEIP` and 1 for S-mode driving `Csrs::seipLine`. Devices drive their
  source with `setLevel` on each edge rather than being polled, and the
  context outputs are re-evaluated only by the events that can change them,
  each of which requests a tick to copy them into the hart. Sources are level-triggered and
  pending follows the line (as in QEMU), except that a claimed source pends
  nothing until it is completed; a completion for a source the context does
  not enable is ignored. Registers are aligned 32-bit words, anything else
  faults. `tests/plic.cpp` covers it, the SEIP rules, and an S-mode external
  interrupt.
- `src/elf.{h,cpp}` — a self-contained ELF64 reader (no libelf), enough to get
  segments, sections, and the entry point.
- `src/virtio_blk.{h,cpp}` — a VirtIO-MMIO v2 block device (`0x10001000`,
  PLIC source 1) attached via `Platform::attachDisk` (`machine --disk FILE`,
  `--disk-ro`, `make boot DISK=boot/rootfs.ext2`). Reports `DeviceID = 0`
  when unattached so Linux's `virtio-mmio` driver skips it cleanly; when
  attached, serves synchronous scatter-gather `IN`, `OUT`, `FLUSH` and
  `GET_ID` requests directly against the host image file. `tests/virtio_blk.cpp`
  covers feature negotiation, read/write/read-only enforcement and interrupts.
- `src/net_backend.{h,cpp}` — pluggable Ethernet frame backend shared by
  `VirtioNet` and Verilator's `EthRmiiPhy`: `"user"` provides an unprivileged
  built-in virtual gateway at `10.0.2.2` (DHCP assigning `10.0.2.15/24`, ARP,
  ICMP echo, and an HTTP/1.0 server on port 80), and `"tap:IFACE"` opens a
  Linux `/dev/net/tun` TAP device (`IFF_TAP | IFF_NO_PI`).
- `src/virtio_net.{h,cpp}` — a VirtIO-MMIO v2 network device (`0x10002000`,
  PLIC source 2) attached via `machine --net SPEC` (`make boot NET=user`).
  Reports `DeviceID = 0` when unattached so Linux skips it cleanly.
  `tests/virtio_net.cpp` covers feature negotiation, RX/TX rings, and ARP.
- `src/platform.{h,cpp}` — `Platform`, a bootable machine: RAM at
  `0x80000000`, the test finisher (`sifive,test0`) at `0x100000`, the CLINT
  at `0x2000000`, the PLIC at `0xc000000`, the UART at `0x10000000` on
  PLIC source 10, VirtIO-MMIO block storage at `0x10001000` on PLIC source 1,
  and VirtIO-MMIO networking at `0x10002000` on PLIC source 2, matching QEMU's virt board so
  its device trees and OpenSBI's generic build work unchanged. Its loaders
  copy images into the one RAM region (not through `Memory::loadElf`, whose
  per-segment regions would be dropped for sharing RAM's base) and refuse
  anything that falls outside RAM or overlaps an earlier image: firmware as
  an ELF by physical address or raw at the start of RAM, a raw kernel `Image`
  2 MiB in (a vmlinux is refused), a DTB at the top of RAM rounded down to
  2 MiB. `boot` enters M-mode with a0 = hart ID, a1 = DTB. `run` stops on a
  finisher write, a step limit, or a `poll` callback returning false; `poll`
  runs every 64K steps, for host work such as reading the keyboard. While the
  hart waits in WFI, `run` skips to the step before the CLINT's next timer
  interrupt (`Clint::stepsUntilTimer`), if that interrupt is enabled, but
  never past the next poll or the step limit, and reports each skip to
  `onIdle`. Skipped steps are steps: the guest's clock keeps counting.
  `tests/platform.cpp` boots hand-encoded programs, so it needs no toolchain,
  among them an interrupt-driven UART echo through the PLIC.
- `dts/riscvalhalla.dts` — the platform's device tree: the hart (Sv39, the
  ISA as both a `riscv,isa` string and a `riscv,isa-extensions` list), 128 MiB
  of RAM to match `--ram`'s default, the CLINT, the PLIC, the UART (source 10)
  and the finisher with the `syscon-poweroff`/`syscon-reboot` nodes OpenSBI
  resets through.
  `timebase-frequency` is 10 MHz; `--steps-per-tick` decides how that maps to
  wall-clock time. OpenSBI copies the tree to `0x82200000` for the kernel,
  adding `reserved-memory` for its own region, so a kernel Image (with any
  built-in initramfs) must end below that.
- `linux/` — what boots Linux. `riscvalhalla.config` is applied on top of
  `allnoconfig`: RV64IMAFDC, Sv39, `CONFIG_FPU=y`, no SMP, tickless idle
  (`CONFIG_NO_HZ_IDLE`, so an idle kernel sits in one long WFI instead of
  waking 250 times a second), the PLIC, the 8250
  console with an SBI earlycon, and a built-in uncompressed initramfs, which
  keeps the Image near 3 MB (it must end below `0x82200000`). `init.c` is
  that initramfs's `/init`: a small shell built against the kernel's own
  header-only libc (`tools/include/nolibc`) with `-nostdlib`, for
  rv64imafdc but the lp64 ABI, which nolibc never notices since nothing it
  passes is floating point. Its `fpu` command checks user-space FP: sqrt and
  a directed rounding, then two processes holding different f-register
  values and frm modes across a couple of hundred `sched_yield`s each, which
  fails if the kernel does not keep FP state per process. `build.sh` does all of it
  out of tree (`O=`), from a kernel tree you give it (`KERNEL_SRC`) or one it
  fetches from kernel.org, and copies the Image to `boot/Image` and the ELF
  to `boot/vmlinux` (`DEBUG_INFO=1` adds `CONFIG_DEBUG_KERNEL` and DWARF 5,
  which change the Image little). It needs a Linux host with a riscv64
  cross compiler. On macOS it re-runs itself with `docker run` in an
  Ubuntu 26.04 image it builds (`riscvalhalla-linux-build`), with the
  checkout at `/repo` and the work directory in the `riscvalhalla-linux`
  volume: macOS's case-insensitive filesystem cannot hold a kernel tree, so
  only the two outputs land in the checkout, and source paths in vmlinux's
  DWARF are `/work/linux-<version>/...`. It was tested with Ubuntu's linux-source-6.8.0 (6.8.0-151) and Ubuntu
  24.04's riscv64-linux-gnu-gcc 13.3. Linux reaches the shell in
  20-40M steps, and `poweroff` ends the run with status 0. `linux/build-rootfs.sh`
  (`make rootfs`) builds a 32 MiB `lp64d` ext2 root filesystem at
  `boot/rootfs.ext2` (using `mke2fs -d`, no root required) with dynamic
  `lp64d` glibc (`/lib`), BusyBox 1.36.1 (`ash` on `ttyS0` with job control,
  `vi`, `top`, `awk`, `tar`, etc.), and native TinyCC (`tcc`/`cc` + C headers
  + `libtcc1.a`/`runmain.o`, supporting both on-target compilation and
  `tcc -run`), falling back to a minimal static glibc shell when offline
  without cached sources (`BUSYBOX=0 TCC=0` forces the minimal build).
  `init.c` also includes `lsblk`/`mount`/`umount`/`switch` and
  automatically mounts and switches root to `/dev/vda[1]` or `/dev/mmcblk0[p1]`
  when attached (polling briefly for `mmc_spi`'s async card scan).
- `tools/machine.cpp` — the command-line front end over `Platform`. Its
  `onIdle` sleeps for each skip's length in guest time (steps /
  `--steps-per-tick` at `--timebase`, 10 MHz by default), so an idle guest's
  clock keeps wall-clock pace and the host sits idle too; `--no-idle-sleep`
  skips idle time as fast as it can, and the guest's clock races ahead. `-v`
  reports skipped steps and time asleep, and MIPS over the steps that ran. It reads
  the keyboard itself, at each poll, and feeds the UART from a queue, so
  Ctrl-A x works even when the guest has stopped reading. Output is buffered
  and flushed at each poll.
- `src/gdbstub.{h,cpp}` — the GDB Remote Serial Protocol stub behind
  `machine --gdb PORT` (localhost only; the machine waits for the
  connection, stopped at the entry point). Target XML describes the hart
  with gdb's own RISC-V register numbers: x0-x31, the pc (32), f0-f31
  (33-64), every implemented CSR at 65 + its address, and `priv` at 4161.
  CSRs go through `Csrs::debugRead/debugWrite`, which act as M and reach
  the FP CSRs with FS Off without changing FS. Memory goes through
  `Hart::debugTranslate`, a walk of the current mode's Sv39 table with no
  permission checks, faults or TLB fills, and reaches RAM only: a device
  read can have side effects. Breakpoints (Z0 and Z1 alike) are a set of
  PCs checked by `Platform::beforeStep`, never EBREAKs in memory; set,
  that hook makes `run()` take a second copy of its loop, so a run without
  a debugger pays nothing (40M-step Linux boot measured the same, 68
  MIPS). Watchpoints (Z2-Z4) are `Hart::watchpoints`, checked in `load`,
  `store` and CBO.ZERO behind one `empty()` test; a match throws
  `WatchpointHit` before the access, leaving the instruction unexecuted,
  which is the timing RISC-V gdb assumes (nonsteppable watchpoints).
  Resuming suppresses the watchpoint on the instruction it last stopped,
  and skips a breakpoint on the first instruction, so a client that does
  not step over them itself still makes progress. While debugging,
  `Hart::wakeAlone` gives a WFI's wake-up a step of its own, so a
  breakpoint on the instruction after it is seen before it runs. Ctrl-C
  (0x03) is read at each poll, every 16K steps. Detach, or a dropped
  connection, clears breakpoints and watchpoints and lets the machine run
  on as normal; `--max-steps` counts only from then. No riscv gdb is
  installed here: it was tried with Apple's lldb (`gdb-remote`), which
  drove breakpoints at kernel addresses, a watchpoint, Ctrl-C and FP/CSR
  registers through a Linux boot. `tests/gdbstub.cpp` speaks the protocol
  over a socket pair to hand-encoded guests.
- `tests/simulate.cpp` — the testbench that runs both suites. It detects an
  arch test by the `.text.rvmodel` section, and for those adds the platform the
  generated tests assume (RAM backing the linker-script holes, a `Uart16550`
  at `0x10000000`, a `Clint` at `0x02000000`) and collects what the UART
  transmits to recover the test's own failure text. Both suites report
  through the HTIF `tohost` word. The retiring store stream is still
  snooped, but only to follow the two halves of a `tohost` write. The
  arch platform also has sail's Simple Interrupt Generator at
  `0xC000000` (`sail.json`'s `simple_interrupt_generator`), which the model
  header's `RVMODEL_SET/CLR_{MEXT,SEXT,SSW}_INT` write as sail's own
  RVA23 config does: MEI and SEI are levels (SEI on `Csrs::seipLine`), SSI
  and MSI land on mip once, so the CLINT's msip still owns MSIP. Its CLINT
  ticks mtime every 2 steps, `sail.json`'s `instructions_per_tick`, so a
  timer armed "soon" fires where sail's did; the `Interrupts*` groups
  depend on it. A riscv-test's budget is 200000 steps, which
  `rv64uziccid-v-ziccid` needs (about 89000: under env/v every 8 KiB
  stride it takes to force I$ evictions is a fresh page fault).

## Lockstep co-simulation

`src/commit.{h,cpp}` define the `Commit`, one RVFI-shaped record per step
(an instruction retired, or an exception or interrupt taken instead), and
`CommitBuilder`, which makes one around `Hart::step`: it snapshots the x, f
and stored CSR values before and diffs them after, and while it is between
`begin()` and `end()` the hart appends its data accesses (`Hart::memLog`,
from `load`/`store`) and every device access (`Memory::ioLog`, recorded out
of line). `Hart::lastMip` keeps mip as the step's interrupt selection saw
it. A commit also carries the device-driven mip lines (`irq`: MEIP, MSIP,
MTIP, the PLIC's SEIP line, LCOFIP) and `time`. A step that only waited in
WFI makes no commit. `writeCommitLog` prints Spike's `--log-commits` format
(traps on a line of their own), which is what `--commit-log` writes. The
RTL testbench (`rtl/tb/tb.cpp`) fills the same `Commit` from the core's
RVFI port and implements `ArchState` over its debug ports, and so reuses
both the log and the checker unchanged.

`src/cosim.{h,cpp}` is the checker, `Cosim::step(commit, state)`, over
`src/spikeref.{h,cpp}`, which wraps one Spike `processor_t` behind an
interface with no Spike or project types: Spike's `encoding.h` macros and
`mmu.h` constants collide with `rv64gc.h`'s names, so the two never share
a translation unit. SpikeRef is its own `simif_t`: RAM is page-sparse and
copied from the hart's regions at the start, and everything else is a
device window whose loads are answered, and stores checked, from the
commit's device accesses (an address with none behind it faults on both).
Before each step Spike gets the commit's `irq` bits (backdoor into mip;
Spike keeps software SEIP in mvip and ORs them, as the hart does) and its
time (`time->sync`, which also works out Sstc's STIP). Spike's commit log
(to /dev/null unless `--cosim-log`) is how it reports what a step wrote.
After the step: pc, privilege and H's V bit, every x, f and v register, `KEY_CSRS` plus any
CSR either side wrote, and the stores in order. Counters (mcycle and the
hpm counters; Spike never sees idle steps and counts no events) are not
compared, and a CSR read of one, or of mvendorid/marchid/mimpid, copies the
hart's rd into Spike.

`machine` hooks the builder in through `Platform::beforeStep` and
`afterStep` (either one takes `run()`'s hooked loop, which is also why
`--gdb` refuses `--cosim`/`--commit-log`); `simulate` calls it in its own
loop, and mirrors its HTIF tohost acknowledgement, a write behind the
hart's back, into Spike with `Cosim::writeMemory`.

The hart's recording hooks (`memLog`, `ioLog`, `lastMip`) exist only where
`RVH_COMMIT_LOG` is defined: the debug build (`RECORD_FLAGS` in the
Makefile) and the cosim build have it, the release and PGO builds do not,
and there `COMMIT_RECORDING` is false and every hook compiles away; their
`machine` refuses `--commit-log`. Compiled in, the hooks cost a 40M-step
release boot about 2% (65-66 MIPS against 66-67) even with nothing
recording. Write any new hook as `if (COMMIT_RECORDING && ...)`.

The build is optional and separate: `make cosim` compiles the library and
front ends again with `-DRVH_COSIM` into `obj_dir/cosim/` and links
`$(SPIKE)/lib/libriscv` (default `~/riscv/spike`, Spike built from
riscv-isa-sim master on 2026-12-04). Nothing else depends on Spike.

Where Spike and the hart may legitimately differ, the checker says so in
code, each with its reason, rather than stopping:

- `Cosim::start` aligns Spike to the hart at reset (pc, registers, every
  CSR both have, since reset values are the implementation's) and removes
  from Spike's CSR map every CSR the hart lacks (PMP entries 16-63,
  tinfo, tdata3, the contexts, dcsr/dpc/dscratch, mseccfg), so Spike traps
  on them as the hart does. OpenSBI probes several.
- `tolerated()` lists WARL bits the two choose differently (stateen bits
  Spike keeps writable, medeleg bits 0 and 18, reserved xtvec modes, misa
  being writable in Spike, tdata2 as plain storage on the hart, FS going
  Dirty in Spike on any FP instruction that could set fflags, and
  mhpmevent's selector, 32 bits on the hart and in sail, 56 in Spike). A difference
  only there is not reported, and Spike is given the hart's bits before the
  next step.
- `resyncable()` names instructions whose outcome may differ: WRS.NTO and
  WFI under mstatus.TW (the hart completes them as sail does, Spike traps),
  SC to an address other than its LR's (Spike's reservation set is the
  64-byte block under Za64rs, the hart's the LR's bytes), and
  vfredusum/vfwredusum, where Spike canonicalizes a NaN vs1[0] when no
  element is active and sail passes it through. Also any CSR instruction
  naming misa: the hart's is read-only (`MUTABLE_MISA_*` false), Spike's
  writable, and riscv-hyp-tests clears H in it. A misaligned AMO, LR or
  SC: the hart raises address-misaligned before translating, as
  `sail.json` and the DUT yaml say; Spike, with Zicclsm, translates and
  raises an access fault (the spec allows either). And a write to
  `mcountinhibit` setting IR, whose own retirement Spike counts in
  `minstret` and the hart, like sail, does not. After one, Spike is set to
  the hart's state (misa first, and only the CSRs that differ: Spike aborts
  on an fcsr write while FS is Off), memory the SC touched included.
- Spike's vl and vtype take no CSR write, so `start` and a resync set them
  through its `set_vl`, as a vsetvl would (`SpikeRef::setVlVtype`).
- Spike is given Sv39 only (`set_max_vaddr_bits(39)`) with its 16 ASID
  bits and (`IMPL_MMU_VMID`) the hart's 14 VMID bits, and 16 PMP regions at
  4-byte granularity, matching the hart.
- CSRs are read and written on both sides as M-mode sees them: in V = 1
  Spike's `sstatus` and the rest reach `vsstatus` and the other VS
  stand-ins, so `SpikeRef` clears V around each access (`MView`), as the
  hart's `debugRead`/`debugWrite` do. Spike
  resets PMP entry 0 to grant everything, which the hart does not; `start`
  hands Spike the hart's (cleared) values.

Run on everything here on 2026-12-04: all 933 tests run in lockstep with no
divergence (the 39 non-passing tests fail the same way under Spike's
checking), and a Linux boot to the shell, `fpu` and `poweroff` matched
throughout. Bugs it found then: `Csrs::debugRead` raised FS for every CSR,
so gdb (and the checker) read mstatus/sstatus as FS Dirty without SD. Again
with PMP and 16-bit ASIDs: all 1026 tests, and a boot through `fpu` and
`poweroff` with OpenSBI's PMP regions and Linux's ASID allocator in use,
with no divergence. With V: all 2948 tests (the 1922 vector ones
included), and a boot to the shell, with no divergence, and again with
Zvbb/Zvkb (3045 tests) and Zvfhmin (3047); Spike checks a few overlaps sail does
not and the reverse (a mask destination over a source, v0 as a masked
source), but no test reaches them. With H: all 3047, and `tests/h`'s
directed guest program (595 steps in VS and VU), with no divergence --
neither suite ever sets V, so that program is what checks a guest. A
boot to the shell (45M steps) has no divergence either, nor does
riscv-hyp-tests (less hfence_test, see the H section).

When a mismatch report names a CSR or instruction that is a deliberate
choice (sail's), add it to `tolerated()` or `resyncable()` with the reason;
otherwise it is a bug in one of the two, and usually the hart's.

## Keeping the arch-test config in step

`riscv-arch-test` generates its tests against the DUT description in
`config/riscvalhalla-rv64gc/`, and the tests probe for exactly what that config
claims. Claiming an extension the hart lacks fails every test in the preamble;
dropping one it has leaves it untested. So when `src/rv64gc.cpp` gains or loses
an extension, update all six in the same change:

1. `implemented_extensions` (and any relevant `params`) in
   `config/riscvalhalla-rv64gc/riscvalhalla-rv64gc.yaml`
2. `ARCH_TEST_EXTENSIONS` in the `Makefile`
3. `ARCH_UNPRIV_GROUPS` / `ARCH_PRIV_GROUPS` in `tests/simulate.cpp` — these
   name arch-test *directories*, not extensions, which is why `Sv` and
   `ExceptionsSv` sit beside names like `Zba`. An extension's `Exceptions*`
   tests (`ExceptionsZc` for Zca, `ExceptionsF`, `ExceptionsSv`) only run if
   their name is in both this list and `ARCH_TEST_EXTENSIONS`; claiming the
   extension alone leaves its traps untested, which is how C.EBREAK went
   unimplemented
4. The extension's `"supported"` flag in `config/riscvalhalla-rv64gc/sail.json`
   -- this is what sail is told when it generates the golden signatures, so
   leaving it `false` makes sail treat the extension's encodings as reserved
   and trap on them, which shows up as a "Trap count mismatch" (missing
   traps) against a DUT that correctly does *not* trap
5. Both ISA descriptions in `dts/riscvalhalla.dts`: the `riscv,isa` string
   (in canonical order: Zi, Zm, Za, Zc, Zb, Zk, then S) and the
   `riscv,isa-extensions` list. These are what OpenSBI and Linux go by, so an
   extension missing there goes unused and one claimed wrongly gets used
6. `COSIM_DEFAULT_ISA` in `src/cosim.h`, the extensions Spike is given for
   the lockstep check; one missing there makes Spike trap on its encodings

Zicbom's CBO.CLEAN, CBO.FLUSH and CBO.INVAL change nothing, there being
no cache, but they still gate and fault as the spec says. Below M they
need `menvcfg`'s enable (CBCFE, or CBIE not 0b00), and in U-mode
`senvcfg`'s too, and in VS/VU `henvcfg`'s (and in VU `senvcfg`'s), which
withheld there is a virtual instruction; the real privilege decides, not
MPRV's (`Hart::requireCbo`).
CBIE's reserved 0b10 is written as 0b00 (sail's `xenvcfg_cbie`
ClearPermissions), and since flush and invalidate are the same nothing
here, only 0b00 matters. `Hart::cacheBlockManage` then checks the 64-byte
block around rs1 the way sail does: translated with the load check (W
implies R in Sv39, so "a load or a store could go there" is a load's
check, MXR included; A must be set, D is never read), then the whole block
must be RAM or inside one device window (`Memory::mapped`, which does
not touch the device). Every fault becomes the store-flavored cause and
names rs1, not the block's base. The arch groups are `Zicbom`, the three
`ExceptionsZicbo*` and `SvZicbo` (sv39 tests only apply); the DUT yaml
also needs `FORCE_UPGRADE_CBO_INVAL_TO_FLUSH`, false to match sail.
`tests/zicbom.cpp` covers the gates, MPRV, the page and PMA checks, and
fault reporting.

Zicboz's CBO.ZERO is gated the same way by CBZE and is a store of 64 zero
bytes to the block around rs1 (`Hart::cacheBlockZero`): one translation
with the store check (W and D needed, faults already a store's), then the
block must be RAM (`Memory::inRam`, which lets it span abutting regions,
as a test's ELF segments and the RAM around them do). `sail.json` gives
only main memory `supports_cbo_zero`, so a device window is a store access fault and the
device is never written. Faults name rs1. riscv-tests'
`rv64mzicbo-p-zero` runs it too. `tests/zicboz.cpp` covers the gate, that
exactly the block changes, that a fault changes nothing, and the page and
PMA checks.

Zic64b asserts that the block all three name is 64 bytes, naturally
aligned. The hart has one block size, `CACHE_BLOCK_SIZE` in `rv64gc.h`, so
what can go wrong is the places outside the code disagreeing with it:
`tests/zic64b.cpp` reads the DUT yaml, `sail.json` and the device tree and
fails if any of them says otherwise, besides checking every offset into a
block. Its arch group is `Zic64bZicboz`.

Zicbop needs no decoding of its own: its prefetches are ORIs to x0, which
already do nothing, and the spec forbids a prefetch from faulting, so it
must never be routed through `load`/`translate`. `tests/tlb.cpp` checks that
for unmapped, forbidden and non-canonical addresses. The 64-byte block size
it implies is stated in four places that must agree: `CACHE_BLOCK_SIZE` in
`rv64gc.h` and in the DUT yaml, `cache_block_size_exp` in `sail.json`, and
the `riscv,cbo*-block-size` properties in the device tree.

Zihpm and Sscofpmf: all 29 `mhpmcounterN` are writable 64-bit counters,
and `mhpmeventN` selects what each counts -- 1 cycles, 2 instructions
retired (`HPM_EVENT_*`), the SBI PMU's own numbers, which is why the device
tree's `riscv,pmu` node needs no `riscv,event-to-mhpmevent` -- and holds
any other value in its 32-bit selector, counting nothing, as sail does. Sail
counts no event at all, so the arch tests (`Zihpm`, `Sscounterenw`) only
reach counters left at event 0, where the two agree. Every bit of
`mcounteren`, `scounteren` and `mcountinhibit` (but TM's) is writable.
Sscofpmf adds OF and MINH/SINH/UINH to the event (and H VSINH/VUINH,
which `Csrs::inhibitBit` reads from the step's `Csrs::mode()`), `scountovf` (the OF bits, masked by `mcounteren` below M), and
LCOFI, interrupt 13: writable in `mip` and, once delegated, `sip`, and
below STI in priority. A wrap sets OF and raises LCOFIP only if OF was
clear. The xINH bits filter on the mode the step ran in, so an ECALL from U
counts as U's. `Csrs` keeps a mask of the counters that count each event,
recomputed on a write to an event or `mcountinhibit`, so a step with none
programmed pays one test; a counter written by an instruction skips that
step's increment, as `minstret` does. `Platform::run`'s WFI skip stops at a
cycle counter's overflow when LCOFIE is set. riscv-arch-test has no
Sscofpmf tests yet; `tests/sscofpmf.cpp` covers it. Linux's config has no
`RISCV_PMU_SBI`, so only OpenSBI uses the counters (its banner shows
`MHPM Info : 29` and `MIDELEG 0x2222`).

Smstateen and Ssstateen: `mstateen0` holds SE0 and ENVCFG and nothing
else -- every other gate is for state the hart lacks (Zcmt's `jvt`, the
AIA, Sdtrig's `scontext`, Ssqosid, Ssctr; FCSR matters only under Zfinx) or
custom state, read-only zero as `sail.json`'s `C_readonly_zero` says.
`sstateen0` therefore holds nothing either, and neither do `sstateen1-3`;
but `mstateen1-3` and `hstateen1-3` hold SE (bit 63), which Smstateen
forbids being read-only zero once H is implemented, so that M and HS can
choose whether S and VS reach `sstateen1-3` (all zero) at all. Below M,
`Csrs::checkGates` refuses `sstateenN` without mstateenN.SE and
`senvcfg` without mstateen0.ENVCFG; both reset clear, so S-mode reaches
`senvcfg` only once M opts in (OpenSBI does, finding `mstateen0` by
probing it, and lists `smstateen` in its banner). The gate is on the CSR
alone: the CBO checks still read `senvcfg`'s bits. H's `hstateen0-3` hold
what `mstateen0-3` allow (SE0 and ENVCFG in 0, SE in 1-3); `henvcfg` needs
mstateen0.ENVCFG, and from a guest `sstateenN` and `senvcfg` also need
hstateen's bit, whose absence there is a virtual instruction. The DUT yaml needs
`MSTATEEN_ENVCFG_TYPE: rw`. `tests/stateen.cpp` covers the masks and gates.

Ssnpm (and with it Supm, which on a hart with S asks for nothing more):
`senvcfg.PMM` (bits 33:32) masks the upper 7 (0b10) or 16 (0b11) bits of
every U-mode data address; 0b01 is reserved and a write of it keeps the
old field, as sail's legalizer does. `Hart::maskAddress` applies it at the
top of `load`, `store` and both CBO paths, and the AMO case masks rs1 up
front so LR/SC's reservation and an AMO's misaligned tval see the masked
address. It is idempotent, which is what makes masking twice harmless. The
privilege is the access's (MPRV with MPP=U is masked), MXR turns it off,
fetches and page-table reads never see it, and every fault names the
masked address. Under Sv39 the kept bits are sign-extended, so a tagged
upper-half pointer is canonical once masked and PMLEN 16 still leaves bits
47:39 to the canonical check; under Bare they are zero-extended. Neither
Smnpm (`menvcfg.PMM`, masking S) nor Smmpm (`mseccfg.PMM`, M) is
implemented -- RVA23 needs only U's -- so `menvcfg.PMM` is read-only zero
and both stay unsupported in `sail.json`. riscv-arch-test has no
pointer-masking tests (the S group's CSR walk only checks PMM never reads
0b01); `tests/ssnpm.cpp` covers it. Linux 6.8 predates its use
(`PR_SET_TAGGED_ADDR_CTRL` arrived in 6.13), so the boot never sets PMM.

Zcb leans on three other extensions -- C.MUL is MUL (M or Zmmul), C.SEXT.B,
C.SEXT.H and C.ZEXT.H are Zbb's, and C.ZEXT.W is Zba's ADD.UW -- which is why
its arch tests come in four groups (`Zcb`, `ZcbM`, `ZcbZba`, `ZcbZbb`). All
three are implemented, so the compressed decoder gates none of them; dropping
one would mean adding that gate. `tests/zcb.cpp` covers the reserved
encodings beside Zcb's and the offset-bit order of C.LBU/C.SB.

Zawrs is the NOP flavor (`ZAWRS_NTO_IS_NOP`, sail's `is_nop`): both WRS
instructions retire at once, so `WRS.NTO` never reaches the `mstatus.TW` trap,
which only fires on a stall that outlasts its time limit. Making them stall
means flipping both config flags and adding that trap back.

Zfa is implemented for S and D only: Zfh is absent, so its .H forms stay
illegal, and FMVH.X.D and FMVP.D.X exist only on RV32. Its arch tests come in
two groups, `ZfaF` and `ZfaD` (the latter has .S tests too, run with D
present); it has no `Exceptions*` group of its own, but `SmF` probes FLI
under each mstatus.FS state once Zfa is claimed. FCVTMOD.W.D's rm field is
part of its encoding (RTZ only), so DYN there is illegal rather than
resolved. `tests/zfa.cpp` covers the FLI table and each instruction's flags.

Zfhmin is the half-precision moves, FLH/FSH and the conversions to and from S
and D, nothing else: `executeZfhmin` takes OP-FP with fmt = H and throws on
every other funct5, and the fused ops reject fmt = H. A half is NaN-boxed in
48 ones, and one that is not reads as 0x7e00. FCVT.H.D rounds once, straight
from the double -- going through a single would double-round. The Zfa .H
forms stay illegal: FLI.H needs Zfh or Zvfh and the rest need Zfh. Its arch
tests are `Zfhmin` and `ZfhminD`; it has no `Exceptions*` group of its own,
but `ExceptionsF` and `ZicsrF` add half-precision cases once it is claimed.
Full Zfh is absent, so riscv-tests' rv64uzfh fails except `ldst` and
`recoding`. `tests/zfhmin.cpp` covers rounding, tininess, boxing and the
reserved .H encodings.

V (with Zve32x/f, Zve64x/f/d and Zvl32b/64b/128b) is `src/vector.cpp`:
VLEN 128, ELEN 64, the 32 registers one contiguous `Hart::vregs` so that a
group is a run of bytes. Where the spec leaves a choice the hart takes
sail's (`sail.json`'s V block, mirrored in the DUT yaml's V params): tail
and inactive elements are always left undisturbed whatever vta/vma say, a
reserved vtype sets vill (vl 0, rd 0) instead of trapping, vset with
rd = rs1 = x0 sets vill if SEW/LMUL would change, AVL between VLMAX and
2*VLMAX gives VLMAX, a nonzero vstart makes every arithmetic instruction
illegal (and vmv.x.s/vmv.s.x, and the ones the spec says must start at 0),
a vstart at or past VLMAX is illegal everywhere, and a masked instruction
whose data source is v0 is illegal (v0 would be read at two EEWs).
`mstatus.VS` gates the instructions and the vector CSRs like FS; any vector
instruction that completes, and any element of a load/store that starts,
marks it Dirty, since each writes vstart. Loads and stores run element by
element with vstart at the element in progress, so a fault resumes there;
fault-only-first traps only on element 0 and otherwise cuts vl, keeping
the fields of the faulting segment already loaded, as sail does.
Arithmetic reads its sources from a copy of the register file, so legal
overlaps never feed an element its own result. `vmaskBit`/`velt` address
elements in a group. Floating point (`executeVectorFp`) runs on
`src/softfp` at SEW 32 and 64 (no Zvfh, so SEW 16 reaches only the
conversions between 16-bit integers and singles, and Zvfhmin's
vfwcvt.f.f.v/vfncvt.f.f.w between halves and singles; vfncvt.rod at SEW 16
is Zvfh's and stays illegal); every one of them needs
FS on and a valid frm, even moves and sign injections, as in sail, and FS
goes Dirty only when fflags changes. vfredusum sums in element order like
vfredosum. vfncvt.rod rounds toward zero and ORs a 1 into an inexact
result. vfrec7/vfrsqrt7 are the spec's tables. The arch groups are
`Vls8`-`Vls64` (memory), `Vx8`-`Vx64` (integer, mask, permute, reduction,
fixed point), `SmV` (VS, vset, vcsr) and `SmVF` (VS with FS);
riscv-arch-test generates no vector FP arithmetic tests yet, so that part
was checked against Spike with randomized programs (100 of 400
instructions each, special values, every frm, masks, LMUL 1/2, 1 and 2,
the widening and narrowing forms) under cosim. riscv-tests has no vector
tests. `linux/riscvalhalla.config` turns on `RISCV_ISA_V`, and the
initramfs's `/vtest` (`linux/vtest.c`) checks V under Linux against scalar
code (see "The board").

Zvbb (and so Zvkb, which it contains) is in `executeVectorInt` too:
vandn, vror/vrol (vror.vi takes funct6's low bit as the immediate's sixth),
vwsll (widening, uimm5), and vbrev8/vrev8/vbrev/vclz/vctz/vcpop.v in the
VXUNARY0 slot beside vzext/vsext, all with the arithmetic checks
(vstart 0, alignment, v0 under a mask), as sail has them. Their arch
groups are `Zvbb8`-`Zvbb64` and `Zvkb8`-`Zvkb64`. Unlike the rest, those
tests are not generated by `make elfs`: they come from riscv-arch-test's
standalone vector generator, `uv run
generators/testgen/scripts/vector-testgen-unpriv.py --extensions
Zvbb8,...,Zvkb64` (run in `riscv-arch-test`), before the ELF build. The
same goes for the `Zvfhmin` group (`--extensions Zvfhmin`), whose two tests
were backed by 100 randomized half-precision conversion programs that
matched Spike under cosim.

H, the hypervisor extension, follows Spike (sail 0.13.1 has none).
`Csrs::virt` is the V bit beside the nominal `privilege`: S with V is
VS-mode, U with V is VU-mode, and `Csrs::mode()` puts the two together
for the counters. CSR access is `Csrs::checkAccess`: a CSR whose privilege
the mode lacks is illegal, except that from VS/VU one HS-mode could reach
(after HS's own gates, `checkGates`) is a virtual instruction; then the
per-CSR gates, made as a guest (hcounteren, hstateen, vsstatus.FS/VS,
henvcfg.STCE, VTVM for `satp`); then, in V, the supervisor CSRs are
redirected to their VS stand-ins (`Csrs::virtualAlias`). `vsip`/`vsie`
are the VS bits of `mip`/`mie` shifted down one and masked by `hideleg`;
`hvip.VSSIP` is `mip.VSSIP`, and `mip` reads with `hvip` ORed in.
`mideleg` holds the VS and SGEI bits read-only one; `hideleg` takes the VS
bits only and `hedeleg` what Spike allows (not the ECALLs from HS/VS/M or
H's own causes). GEILEN is 0: `hgeie`, `hgeip` and VGEIN read zero.

`Hart::trapEntry` routes a trap from VS/VU to VS when `medeleg & hedeleg`
(or `hideleg`, for an interrupt) has it -- VS's interrupts arrive one
below their H number, as SSI/STI/SEI -- else to HS by `medeleg`/`mideleg`,
else to M. HS learns SPV, SPVP (only from a guest) and GVA, M learns MPV
and GVA; `htval`/`htinst` and `mtval2`/`mtinst` take the exception's
`tval2`/`tinst` (zero but for a guest-page fault). GVA says the tval is a
guest virtual address: a guest's fetch fault or EBREAK, or a fault on a
guest data access (`Hart::dataAccessVirt`: V, MPRV with MPV, or a
hypervisor load/store). SRET in V returns by `vsstatus`/`vsepc` (VTSR
makes it virtual); from HS it returns to `hstatus.SPV`'s V; MRET to MPV's.
`pendingInterrupt` takes M-level, then HS-level (which a guest cannot
mask), then VS-level ones (only in V, under `vsstatus.SIE`), each in the
order MEI MSI MTI SEI SSI STI SGEI VSEI VSSI VSTI LCOFI. WFI in VU (TW
clear) and in VS under VTW when it would wait, SFENCE.VMA in VU or under
VTVM, and the HFENCEs, HINVALs and HLV/HSV anywhere in V are virtual
instructions.

A guest's address (`Hart::translate` hands V = 1 accesses to
`translateGuest`) goes through `vsatp`'s Sv39 VS-stage and `hgatp`'s
Sv39x4 G-stage (`Hart::gstage`): each VS-stage PTE read is G-translated as
an implicit load, and a G-stage fault there writes `htinst` 0x3000; the
G-stage leaf must be a user page with A (and for a store D) set, guest
physical addresses past 41 bits fault, and SUM comes from `vsstatus`, MXR
from either status (the G-stage only `mstatus`'s). Guest-page faults are
codes 20, 21 and 23, with the guest physical address >> 2 as tval2. Guest
TLB entries are tagged with `GUEST_TAG` and an index into a small table of
(vsatp, hgatp) pairs instead of satp, never carry G, and keep the G-stage
leaf's flags and PBMT in the cached PTE's PPN bits (`TLB_GSTAGE_SHIFT`),
so a hit rechecks both stages live; HS's SFENCE.VMA leaves them alone, and
a guest's SFENCE.VMA and the HFENCEs drop them all. HLV/HLVX/HSV
(`Hart::hypervisorAccess`, at funct3 100 beside the MOPs) set
`forcedVirt`, so the access is a guest's at `hstatus.SPVP`; HLVX reads
with X in place of R, PMP's too, and never uses the TLB. Pointer masking
follows `henvcfg.PMM` in VS, `senvcfg.PMM` in VU and `hstatus.HUPMM` for
a hypervisor access from U. A fault re-raised at another address keeps
tval2/tinst (`Exception::at`).

`tests/hypervisor.cpp` covers CSR access and aliasing, trap routing and
what it records, the returns, guest instructions, counters, the three
interrupt levels, both translation stages, guest TLB tagging and fences,
pointer masking and the hypervisor loads and stores. `tests/h/` holds
bare-metal programs (assembled by the Makefile into `obj_dir/h/`, built
like a riscv-test with `riscv-tests/env/p/link.ld`) that `make tests` runs
on the hart and `make cosim-tests` against Spike; `hypervisor.S` runs a
guest through all of the above.

riscv-hyp-tests (github.com/josecm/riscv-hyp-tests, cloned into
`~/riscv/src/riscv-hyp-tests` with Ryan's OK; `HYP_DIR` points elsewhere)
runs too, from `make tests` and `make cosim-tests` whenever it is there, and
on its own as `make hyp-tests` / `make cosim-hyp-tests`. The Makefile builds
it from its sources with the Spike platform's HTIF stubs, at LOG_DETAIL so a
failing check is named, with Homebrew's `riscv64-elf-gcc` and libgcc plus
newlib's headers from `~/riscv` (`HYP_LIBC_INCLUDE`): neither toolchain has
both, and the suite's own Makefile works with neither. It prints through
proxy-kernel `write` syscalls, which `simulate` serves (`proxySyscall`), and
wants the 256 MiB its platform.h names (`--ram 256`). It always exits 0, so
`tests/hyp/check.sh` judges its output: every FAILED check has to be in
`tests/hyp/expected-failures`, which gives the reason for each of the 8.
None is a bug, and Spike given the hart's ISA string fails the same ones,
except the three WFI-under-TW/VTW checks (the resyncable difference above).
The rest are expectations the suite got wrong or made implementation-specific:
- a stale guest TLB entry surviving an HS SFENCE.VMA;
- `time` being absent;
- LCOFIP being read-only;
- GVA = 0 for an HLVX fault.
Its other 110 checks pass. Under cosim it runs with `tests/hyp/cosim_register.c`
in place of its test_register.c, which leaves out hfence_test: that test
reads through entries it made stale on purpose, and the hart keeps them where
Spike walks again. The rest runs lockstep with no divergence.

riscv-arch-test has no H tests, so the DUT
yaml claims H and the Sha set (with H's params; UDB will not take GEILEN
0, so it says 1) and nothing else changes there. Spike, not sail, is the
reference for H's choices: `tinst` is zero but for that implicit read, a
`vsatp` write with a reserved MODE keeps the old MODE (by `satp` from VS
the whole write is dropped), and an invalid `hgatp` MODE keeps the old
MODE too. Release MIPS on the Linux boot went from about 66 to about 64.

Zkt and Zvkt are claims, not instructions: each promises that a listed set
of instructions (scalar ones for Zkt; vector ones, Zvbb/Zvkb's among
them, in the vector crypto spec's Zvkt list) takes time independent of
its data. A one-step-
per-instruction interpreter meets that by construction, so the claim is
only the yaml, `sail.json`, the dts and (for Zvkt) `COSIM_DEFAULT_ISA`;
neither has an arch-test group, so the Makefile and `tests/simulate.cpp`
have nothing to add. Re-check both if timing is ever modelled, and in the
RTL, where a multiplier or divider with an early out would break them.

Currently implemented: RV64I, M/Zmmul, A (Zalrsc + Zaamo), F, D, Zfa, Zfhmin, V, Zvbb (so Zvkb), Zvfhmin, Zvkt, B (Zba + Zbb +
Zbs), Zca, Zcb, Zcd, Zcmop, Zawrs, Zicsr, Zicntr, Zifencei, Zicond, Zic64b, Zicbom, Zicbop, Zicboz, Zimop,
Zihintntl, Zihintpause, Zihpm, and M/S/U mode with PMP (16 entries), Sv39 (16-bit ASIDs), Svbare, Svade, Svinval, Svpbmt, Smstateen, Sscofpmf, Ssnpm (so Supm), Ssstateen and Sstc, and H with the
rest of Sha (Shcounterenw, Shgatpa, Shtvala, Shvsatpa, Shvstvala,
Shvstvecd), plus the named features RVA23 lists (Ziccif, Ziccrse,
Ziccamoa, Zicclsm, Za64rs, Ssccptr, Sstvecd, Sstvala, Sscounterenw,
Ssu64xl, Ss1p13), which the hart has as a matter of course and which the
DUT yaml, `sail.json`, the dts and `COSIM_DEFAULT_ISA` all name. That is
every mandatory entry of RVA23U64 and RVA23S64 (audited against the
profile on 2026-12-04, tag `rva23-v1.0`); none of the profile's options
is claimed. `misa` is read-only and reads back `A B C D F H I M S U V`
plus MXL=64. `misa.C` is set on the strength of Zca
and Zcd, which together are the whole of C on RV64 with D: C also implies Zcf,
but Zcf exists only on RV32. So IALIGN is 16 -- a jump target with bit 1 set
is legal, and only an odd one traps.

A CSR exists only if its extension is claimed and implemented: one held as
plain storage for an absent extension swallows the illegal-instruction trap
sail takes and software probes for (OpenSBI decides what a hart has partly by
which CSRs trap). `stimecmp` before Sstc, the `*stateen` before Smstateen, and the `*iselect`/
`*ireg`, Smrnmi, `seed`, `mseccfg`, `srmcfg`, Ssctr, `mtinst`/
`mtval2` (before H) and (before PMP was enforced) the PMP CSRs were all once held that
way, and are gone. The deliberate exception:

- `tselect`, `tdata1` and `tdata2` exist (Sdtrig is not claimed):
  riscv-tests' `rv64mi-p-breakpoint` reads `tselect` and fails if it traps.
  `tdata1` reads zero (no trigger), so OpenSBI lists `sdtrig` in its banner
  but finds no triggers to offer.

## Known failures

`make tests` passes 3096 of 3136. The 40 that fail:

- 36 riscv-tests for extensions the hart lacks and RVA23 makes optional:
  `rv64uzbc` (Zbc), `rv64uzbkb` (Zbkb), `rv64uzbkx` (Zbkx) and `rv64uzfh`
  (Zfh, all but `ldst` and `recoding`), each in -p- and -v- forms.
- 4 arch tests in `Sm` (`Sm_mcsr_access-00`, `Sm_mcsr_walk-00..02`), whose
  expected values come from sail 0.13.1, which has no H. H makes mideleg's
  VS bits read-only one (and SGEI's, as Spike does; with GEILEN 0 it can
  never pend), and mie/mip bit 2 (VSSIE/VSSIP) writable, so mideleg reads
  0x3666 where sail says 0x2222, and the walks' first such bit differs.
  The rest of the `Sm` group passes. They will pass once sail has H.
  Under `make cosim-tests`, `Sm_mcsr_walk-00` stops earlier, as a
  divergence: it writes mstatus.MPP = 0b10, which the hart (as sail) ignores
  and Spike makes U. Tolerating that hid real differences (it broke
  `rv64si-p-dirty`'s check), so it is left reported.

riscv-hyp-tests' 8 expected failures are in `tests/hyp/expected-failures`.

## RTL

`rtl/core.sv` is the hart in SystemVerilog, simulated with Verilator. It
is RV64I, M, A, F, D, C (with Zcb, Zcd and Zcmop), B (Zba, Zbb, Zbs),
Zicond, Zfa, Zfhmin, Zimop, Zawrs, Zicbom, Zicboz, Zicbop, Zihintpause,
Zihintntl, Zicsr, Zifencei, Zicntr and Zihpm with M, S and U modes, Sv39
(with Svade, Svpbmt, Svnapot and Svinval), Sstc, Sscofpmf, Smstateen and
Ssstateen, Ssnpm, PMP, interrupts, H (the hypervisor extension, with
the Sha set) and V (VLEN 128, with Zvfhmin, Zvbb, Zvkb and Zvkt) on a
seven-stage in-order pipeline:
IF (request the next aligned word, through a translation and PMP answer
held for the page), IA (align
16- and 32-bit instructions out of a four-word fetch queue), ID (decode,
read the registers, guess JALs and backward branches taken, and returns
from a return-address stack), EX (ALU,
branches, addresses, and the multiplier/divider and FPU, which hold the
stage), A1 (a plain load's or store's DTLB lookup; a load from RAM whose
address needs no DTLB compare goes to the bus from here), A2 (its PMP
check; any other such load goes to the bus from here) and MEM, the commit stage
(interrupts, every exception, CSRs, the access of anything A1 and A2 did
not settle, atomics). CPI over `RTL_TESTS` is about 1.6 on the fast bus,
and about 1.6 for the Linux boot (it was 2.5 for both on the
five-stage pipeline that first made 50 MHz, 1.6 and 2 before the core was
cut up for clock speed, below, and 10 on the multicycle core before
that). `--profile` on the testbench prints where the cycles went, by the
kind of instruction (`make rtl-sim RTL_SIM_ARGS=--profile x.elf`, or
`RTL_BOOT_ARGS=--profile` for a boot).
Its parts: `rtl/core_pkg.sv` (encodings and the `decoded_t` record),
`rtl/decode.sv` (which also decides legality), `rtl/rvc_expand.sv` (each
16-bit encoding to its 32-bit equivalent), `rtl/alu.sv` (RV64I, Zba,
Zbb, Zbs and Zicond, all in one cycle), `rtl/muldiv.sv`, `rtl/fpu.sv`,
`rtl/regfile.sv`, `rtl/fregfile.sv` (the f registers), `rtl/vpu.sv` (the
vector unit, below) with `rtl/vregfile.sv`, `rtl/tlb.sv` and `rtl/csr.sv`
(the M and S trap CSRs, delegation, satp, misa, fcsr, V's CSRs, the ID
CSRs, mie/mip, menvcfg and senvcfg, stimecmp, the xstateenN, the trigger
stubs, H's CSRs and VS-mode's, the privilege and V, and which CSR
accesses are illegal or virtual),
which holds `rtl/counters.sv` (mcycle, minstret, mhpmcounter3-31 and their
events, mcounteren, scounteren, mcountinhibit, scountovf, and the user
counters, and hcounteren) and
`rtl/pmp.sv`. The page-table walker is in `rtl/core.sv`. OpenSBI and
Linux boot on it (`make rtl-boot`, below). With V it has all of RVA23.

V is `rtl/vpu.sv`, run from MEM (state `M_VEC`) when the vector
instruction is the oldest in the pipeline, one element at a time, in
order. Everything it decides, legality included, it decides there from
the CSRs as they stand, so decode only marks OP-V and the vector loads and
stores as `K_VEC` (with the scalar registers they read and write), nothing
younger ever depends on vector state, and a vset needs no flush. Element
order is also what makes overlaps right: everywhere the spec lets a
destination overlap a source (a widening destination over its source's
top, a narrowing one over its source's bottom, a mask result over
anything), no element reads what an earlier one wrote, so serial order
gives what reading every source first would. Its semantics are
`src/vector.cpp`'s, which are sail's where the spec leaves a choice (tail
and inactive elements undisturbed, a nonzero vstart makes arithmetic
illegal, a masked instruction reading v0 as a source is illegal, sources
of two EEWs may not overlap). The unit borrows EX's multiplier/divider
and FPU for an element at a time (EX starts nothing while a vector
instruction is in MEM, and the unit waits for what EX already started),
and hands each element's access to MEM's own XL, CHK, REQ, WAIT sequence,
so translation, PMP, page crossing and faults are a scalar access's: a
fault traps with vstart at the element, or, for fault-only-first past
element 0, ends the instruction with vl cut. The unit's `mcut` (a fault
here cuts vl) is its configuration's, so it outlives the instruction until
the next vector one starts; `v_cut` therefore counts only while MEM holds a
vector step. Before it did (through 4a2c7d9), a scalar step that ended in
CHK or with a walk fault straight after a vle8ff -- a failing SC, a page
fault -- went to VEC and waited forever: under Linux on the board, an
interrupt between a vle8ff and the next vector instruction hung the core at
the exit path's `sc.d zero, a2, (sp)`. Spike-lockstep sims never showed it,
because the testbench moves time only between steps;
`tests/rtl/vff-scalar.S` puts the scalar steps straight after the vle8ff.
The registers are
`rtl/vregfile.sv`: 64 doublewords of LUT RAM with three read ports (vs2's
side, vs1's, vd's), written a masked doubleword at a time, with v0 also in
flops for the mask. Its stores are reported on `rvfi_vst_*`, ahead of the
step's RVFI record (see `rtl/core.sv`'s contract), an element at a time or
a burst's doubleword at a time; the testbench splits a unit-stride store's
report into elements of the encoding's width, which is how Spike logs
them. `dbg_v_*` reads the registers.

Two fast paths sit beside the element-serial one. Neither changes what
an instruction does; each takes over the instructions it can do exactly
and leaves the rest serial.

- Bursts (`V_BURST`): unit-stride loads and stores of one field
  (vle/vse, fault-only-first, masked loads but not masked stores, whole
  registers, vlm/vsm) move a doubleword of the register group per access,
  bytes [vstart, end) of each, offered to MEM one a cycle. MEM takes each
  into a stage of its own (VB2), PMP checks it there, and one on the page
  the burst last translated goes on to VB3 and the bus, with no NEW, XL or
  CHK: about a doubleword a cycle on a hit. Anything else in VB2 (a new
  page, a PMP refusal) waits for VB3 and the bus to drain and goes the slow
  way, which translates its page for the doublewords after it. A
  doubleword that crosses a page, faults in any way, is not in RAM or errs
  goes back to the vector unit (`mretry`), which runs its elements one at
  a time, so the faulting element, vstart and fault-only-first's cut are
  exactly the serial path's; then the burst goes on. A masked load reads
  inactive elements' bytes too, which is harmless because a burst only
  reads RAM. Speculative loads from A1/A2 wait while a vector step is in
  MEM. `tests/rtl/vburst.S` covers the shapes that leave the fast path.
- The word path (`V_SW`, `rtl/vsimd.sv`): add, subtract, reverse
  subtract, min/max, the logicals, merge and vmv.v, the integer compares
  into a mask, the saturating adds and subtracts, the mask logicals,
  vcpop/vfirst, and the multiplies below e64 (vmul, vmulh*, vmacc, vnmsac,
  vmadd, vnmsub, and the widening vwmul*/vwmacc*) run a doubleword of
  elements a cycle through a fixed four-stage pipeline. Adds and compares
  are SWAR (one 64-bit carry chain, lanes kept apart at their top bits);
  multiplies use eight 17x17 DSP products (eight e8 lanes, four e16, or two
  e32 from four 16-bit partial products each). Results are written in the
  order the doublewords were read, and element order's overlap argument
  holds a doubleword at a time. Everything else (FP, reductions, slides,
  gathers, shifts, fixed-point rounding, widening adds, e64 multiplies)
  stays element-serial.

How the pipeline keeps lockstep, which is what to preserve when changing it:

- MEM holds the oldest instruction not yet retired, and only MEM does
  what cannot be undone: a store, any device access (device reads have
  effects, and each goes into the step's `Commit`), a CSR write. A1 or
  A2 may read RAM (at or above 0x8000_0000) ahead of it, speculatively,
  which has no effects: a plain load, sent before PMP's answer in A2
  (which decides only whether MEM uses the response) and never past an
  older store in A2, or in MEM and not yet on the bus. A1 sends it when
  its physical address needs no DTLB compare: without translation, or on
  the page of the last access A1 found in the DTLB that a load may use
  (`lp_*`, forgotten at every flush, and carried into A2 as the address
  PMP checks); otherwise A2 sends it. MEM retires it as its
  response comes, or takes the slow path (NEW) if PMP refused; a flush
  orphans it, and its response is dropped. A load is sent only when nothing
  else is outstanding on the data bus (or the one outstanding is answered
  in that cycle), A2 has no load of its own to send, and neither MEM nor
  the walker wants the bus, and those wait for its answer, so the one
  response outstanding always has one owner (A1's, A2's or MEM's, as the
  load moves on).
- A store that A1 and A2 settled (one piece, translated, PMP passed) to
  RAM below the core's `ram_top` input is posted: it retires as the bus
  takes it, and its response is dropped. So nothing below `ram_top` may
  fail on the bus; the testbench gives the RAM no holes (it fills the
  gaps between an ELF's segments) and drives `ram_top` at its end, the
  system model at the end of its 2^AW bytes. Since the system model's
  cache writes memory after taking the store, the testbench judges a
  tohost write once both the RVFI record and the bus have it.
- Steps retire in MEM in order, at most one per edge, writing the
  register files, CSRs and the RVFI registers at that edge; back-to-back
  retirements are fine, since the testbench reads the debug ports after
  every edge.
- A trap, and every instruction that changes what younger ones were
  fetched or decided under (a CSR write, MRET, SRET, FENCE.I, SFENCE.VMA,
  WFI), flushes everything behind it and refetches from its pc_wdata. So
  anything IF, ID, EX, A1 or A2 decides from CSR state (pointer masking,
  frm for the FPU, translation and PMP) is always decided on the state the
  instruction will retire under, and CSRs are read and written in MEM
  alone, where everything older has retired. A CSR instruction that
  cannot change any of that does not flush (`csr_quiet`): one that only
  reads, a write to the scratch, epc, cause and tval registers or fflags,
  and a write to mie, sie, mip, sip, or to mstatus or sstatus that changes
  no bit but SIE, MIE, SPIE and MPIE (the kernel's interrupt masking).
  Those only reach the interrupt decision, which the next step makes in
  MEM on the state as it then stands. Keep anything that a stage before
  MEM reads, or that is registered a cycle late (below), off that list. FENCE.I's flush is what makes code
  stores visible to the fetch; there is no other self-modifying-code
  check, so code written without FENCE.I may run stale (the spec allows
  it, but Spike would not, and lockstep would report it).
- Interrupts are decided in MEM, in an instruction's first cycle there,
  before it does anything; one that is due is taken in its place, with
  its pc as epc. The testbench moves the lines and time only at a
  retirement (or while `sleeping`), so they hold still from that decision
  to the instruction's retirement however long its access takes, and
  Sstc's STIP (from `mtime`) agrees with the time the commit hands Spike.
- Fetches run ahead speculatively, which is safe because a fetch only
  ever reads RAM (the testbench answers anything else with err). Page
  walks are not: a wrong-path walk could read a device as a PTE. So a data
  walk runs from MEM, and a fetch that misses the ITLB waits to walk until
  nothing older is left (ID, EX and MEM empty, nothing the aligner could
  deliver, no fetch in flight).
- EX gets results from A1, A2 and MEM by forwarding, the youngest first,
  only from the result each received from EX, and ID reads the register
  file with the retiring value bypassed in. A result MEM itself produces (a load's, an
  atomic's, a CSR read) is not forwarded: EX waits until it is in the
  register file. The exception is a load whose response came while it was
  in A1 or A2: it enters MEM with its value, extended (or NaN-boxed),
  registered in its result (`m_ld_fwd`), so a load-use stall is two cycles
  on the fast bus rather than three. muldiv and fpu take `kill`, so a
  flush abandons their operation.
- A CSR instruction takes two cycles in MEM: the first reads (and is the
  one interrupts are decided in), the second writes and retires. Since
  every CSR instruction that could change them flushes, values the core
  derives from CSRs alone can lag a cycle without any instruction seeing
  it: PMP's region masks,
  the data privilege (MPRV applied) and Sstc's compare against stimecmp
  are registered so (the compare also depends on mtime, which is not a
  CSR: see Sstc below).
  The one place a lag would show, the refetch right behind the CSR
  instruction, waits a cycle (`f_settle`).

Choices in the core worth knowing:

- S-mode follows Spike's choices where the spec leaves one: medeleg holds
  bits 1-10, 12, 13, 15 and 19-23 (not 0, which cannot happen with C, nor 11;
  10 and 20-23 are H's), hedeleg bits 0-8, 12, 13, 15, 18 and 19;
  mideleg SSI, STI, SEI and LCOFI; mstatus.MPP's reserved 2 becomes U; a satp write with a MODE other than
  Bare or Sv39 changes nothing. ASIDs are 16 bits. mip.SEIP reads as the
  PLIC's line ORed with a software bit; SSIP, LCOFIP and (without
  menvcfg.STCE) STIP are writable. Interrupts M keeps come first (MEI,
  MSI, MTI, SEI, SSI, STI, LCOFI among each), taken below M or with MIE; the
  delegated ones below S or in S with SIE, never in M. With S, WFI is
  illegal in U whatever TW says, and in S when TW is set. TSR makes SRET
  and TVM satp, SFENCE.VMA and SINVAL.VMA illegal in S.
- H follows Spike, as the interpreter's H does (see "H" under
  Architecture for the rules; `rtl/csr.sv` and the walk in `rtl/core.sv`
  carry them):
  - V is a bit beside the privilege (`rvfi_virt`, `dbg_virt`). In V the
    S CSRs an instruction names are VS-mode's (`valias`); the debug port
    reads as M. `csr.sv` decides each CSR access while it is in EX
    (`x_illegal`, `x_virtual`): one the mode lacks is illegal, except that
    from VS or VU one HS-mode could reach is a virtual instruction; then
    each CSR's own gates (TVM, VTVM, the counteren and stateen bits,
    STCE, FS). EX decides the other virtual instructions (SRET, WFI,
    SFENCE.VMA and SINVAL by VTSR, VTW, VTVM; HFENCE, HLV and HSV in V;
    the CBOs by henvcfg; WRS.NTO by VTW).
  - Traps go to VS (from V, when medeleg and hedeleg, or hideleg for an
    interrupt, delegate them; an interrupt's cause one below its H
    number), else below M to HS, else M. An HS trap writes htval,
    htinst, SPV, SPVP and GVA; an M trap mtval2, mtinst, MPV and GVA.
    GVA is set for a fetch fault or breakpoint in V and for any data
    fault of a guest's access (HLV, HSV, MPRV with MPV). Interrupts M's
    first, then HS's (when in V, in U, or in S with SIE), then VS's (only
    in V, and in VU or with vsstatus.SIE), each by the spec's order.
    mideleg reads with VSSI, VSTI, VSEI and SGEI set. VSTIP is hvip's,
    or (henvcfg.STCE) `time + htimedelta >= vstimecmp`, which has an add
    in front of it and so runs a cycle further behind than STIP: the
    compares for that time plus 0, 1 and 2 are registered and how far
    mtime moved in the two cycles picks one.
  - Two-stage translation: a guest's access (V, or HLV/HSV, or MPRV with
    MPV) walks VS-stage by vsatp (unless Bare) and G-stage by hgatp's
    Sv39x4 (unless Bare) for every GPA it meets, each VS-stage PTE's
    address and the final one, as Spike's `walk` and `s2xlate` do. The
    walker reads the G-stage tables (`wk_g`), then the VS-stage PTE at
    the host address found (`wk_direct`), and so on. G-stage leaves must
    be U, a store needs R and W, and only mstatus.MXR counts; a GPA past
    41 bits, or anything wrong in a G-stage PTE, is a guest-page fault
    (cause 20, 21, 23) with htval/mtval2 the GPA >> 2 and htinst/mtinst
    0x3000 when it came reading a VS-stage PTE. A guest's TLB entries are
    4 KiB pages (VA straight to host PA) tagged as a guest's, keeping
    both stages' leaf bits, checked again on a hit as HS-mode's are.
    HLV, HSV and HLVX never use or fill the DTLB: they always walk (or,
    with both stages Bare, go untranslated), from MEM, at hstatus.SPVP's
    privilege. HLVX needs X in both stages and from PMP. SFENCE.VMA,
    the HFENCEs and writes to satp, vsatp and hgatp empty both TLBs.
  - mstatus.MPP resets to U, as Spike's does.
- Sv39 goes through an ITLB and a DTLB (`rtl/tlb.sv`, 16 entries each,
  fully associative, round robin), filled by one walker that reads a PTE
  per level on the data bus. They hold only leaves that passed, never a
  fault, with the PTE's D, A, U, X, W and R: a hit is checked again for
  the access in hand (privilege, SUM, MXR), and one those bits refuse
  walks again rather than faulting, so a fault is always what the table in
  memory says and a PTE software has just fixed needs no SFENCE.VMA. A
  Svnapot leaf is held as the 4 KiB page walked, as Spike does (vm.S gives
  pages inside a napot range PTEs of their own). No ASIDs, no G: SFENCE.VMA
  and SINVAL.VMA, whatever their operands, and any write to satp empty both
  TLBs, as Spike empties its own; SFENCE.W.INVAL and SFENCE.INVAL.IR only
  check privilege. A PTE read is checked by PMP as an
  S-mode load; one PMP refuses, or that the bus errors on, is an access
  fault of the original access's kind, with mtval the virtual address.
  The PTE checks are Spike's: reserved bits 60:54, PBMT 3 or PBMT without
  menvcfg.PBMTE, and D, A, U, N or PBMT on a pointer are faults; U pages
  are U's (S may load and store them with SUM, never fetch), MXR lets
  loads read X pages, superpages must be aligned, Svnapot is only the
  64 KiB size at level 0, and with Svade a clear A, or a clear D on a
  store, faults rather than being set. PBMT NC and IO change nothing (one
  hart, no caches). Translation applies to fetches below M and to loads
  and stores below M after MPRV. A 32-bit instruction straddling onto
  another page translates the second word on its own, and faults with
  mtval = pc + 2.
- A load or store that crosses a 4 KiB page is two pieces (MEM's XL and
  CHK for each, then two bus accesses):
  each translated and checked by PMP on its own, in order, a fault naming
  the failing piece's virtual address as Spike does, and then each its
  own bus access (so the bus takes sizes 1 to 8, not only powers of two),
  joined again for the register. As before, a store writes nothing unless
  both pieces pass, unlike Spike, which writes the first. RVFI's mem_addr
  is the virtual address; mem_paddr, the first byte's physical one, is
  what the testbench watches tohost by.
- Misaligned loads and stores are done, not trapped (Zicclsm): the data
  bus takes any alignment within a page. With C, IALIGN is 16, so no jump can be
  misaligned (JALR clears bit 0, and the rest have even offsets).
- A: an AMO is a read, the operation in the core, then a write, all on
  the data bus (MEM's WAIT, AMO_ST, AMO_ST_WAIT); the bus has no atomic
  operations, which is fine with one hart and no DMA. The reservation is
  one physical doubleword and a size: LR sets it, an SC succeeds only on the same
  size and doubleword, and every SC that retires clears it, as does
  nothing else (no other agent writes memory). An SC is translated and
  checked as a store (page faults, PMP, the device check) even when it
  will fail, as in Spike; one that fails never reaches the bus. Misaligned LR, SC and AMOs trap (cause 4 for LR, 6 for
  the rest) before PMP is checked; Zicclsm covers only plain loads and
  stores. PMP checks SC and AMOs as stores (W). LR and SC below
  0x80000000 (the devices) are access faults, as in Spike, which only
  reserves memory; AMOs on devices run. The checker resyncs Spike after
  every SC (Spike reserves a 64-byte set, so the two can differ on
  success) and after a misaligned atomic (Spike raises an access fault).
- C and Zcb are an expander in front of the decoder (`rtl/rvc_expand.sv`),
  so they add no datapath: the core decodes the 32-bit equivalent and
  keeps the 16 bits for mtval and RVFI. Zcd's C.FLD, C.FSD, C.FLDSP and
  C.FSDSP expand to FLD and FSD. HINTs run as the instruction they name.
- Every fetch is of an aligned word, and a fault (bus, PMP or walk) is
  queued with the word it belongs to, so it belongs to the parcel that
  needed it: the aligner faults only when the instruction at its pc needs
  a faulted word. A 32-bit instruction at 2 mod 4 straddles two words; a
  fault on the second has mtval = pc + 2, as in Spike. A compressed
  instruction in the last halfword of memory runs.
- mtvec and stvec keep MODE 0 or 1 (bit 1 is dropped, as in Spike); mepc
  and sepc drop bit 0 on a write. misa (with C) is read-only, and the checker resyncs
  Spike after a write to it, as it does for the interpreter.
- Interrupts are taken at the step boundary, in MEM, by the rules in the
  S-mode entry above (see the pipeline notes for when). The decision is on
  the live lines, which that cycle samples into mip (`csr.sv` shows the
  live lines in a sampling cycle, since the step may read mip and retire
  in that same cycle), so mip in a step is what the step was decided on.
  The interrupt is a step of its own (`rvfi_intr`), with xtval 0, to
  xtvec's base plus 4 * cause when MODE is 1 (vectored).
- `rvfi_irq` reports the lines each step sampled (and LCOFIP), and the
  testbench hands those to Spike, so lines may move at any cycle without
  a false divergence. The debug port shows mip as the last step sampled it (a
  register copied at each step's end), since the next step samples before
  the testbench reads.
- A WFI that is allowed retires (flushing what is behind it), then MEM
  waits until mie and the live lines share a bit, as Spike and the
  interpreter wait; the next instruction to reach MEM takes the interrupt,
  or (when it is not enabled where the hart is) runs. `sleeping` is high
  while it waits, and nothing moves from A2 into MEM meanwhile: the
  instructions refetched behind the WFI would otherwise reach MEM, make
  their accesses and retire before the wakeup (a load of mtime seeing a
  time before mtimecmp; `tests/rtl/audit-wfi.S`).
- The ID CSRs read zero; the checker copies their reads from the core.
- Counters: mcycle counts every cycle and minstret every retired
  instruction (not a trap), each unless mcountinhibit says not; a CSR
  write to a counter replaces that cycle's increment, and a write to
  mcountinhibit governs the instruction making it. mhpmevent3-31 keep a
  32-bit event (1 counts cycles, 2 instructions, the rest nothing; the
  checker tolerates Spike's other bits) and Sscofpmf's OF, MINH, SINH and
  UINH: a counter does not count in a mode whose bit is set, and one that
  wraps sets OF and, if OF was clear, raises LCOFIP. LCOFIP lands at the
  end of the step the wrap came in (so the next step samples it and
  hands it to Spike, whose counters do not count); during a WFI's wait,
  when no step is under way, at once, so the WFI ends at the wrap and the
  instruction after it sees LCOFIP. A wrap at the same edge as a write
  to that counter's mhpmevent leaves LCOFIP set and OF as written: the
  same as a wrap a cycle earlier, which is legal. scountovf shows the OF bits, below M only those
  mcounteren allows; the checker tolerates OF and scountovf, which Spike
  never sets. cycle, time, instret and
  hpmcounterN are illegal below M unless mcounteren's bit allows them,
  and in U unless scounteren's does too;
  time is the `mtime` port, which the testbench drives from its CLINT.
  Lockstep skips the cycle and hpm counters but compares minstret exactly.
- menvcfg holds FIOM, CBIE, CBCFE, CBZE, PBMTE and STCE, senvcfg FIOM,
  CBIE, CBCFE, CBZE and PMM (Spike's masks; CBIE's reserved 2 and PMM's
  reserved 1 become 0, as in Spike). tselect and tdata1 read zero and
  tdata2 is plain storage, as on the interpreter, because riscv-tests'
  breakpoint test reads them.
- Sstc: stimecmp (all ones out of reset) is S's below M only with STCE
  and mcounteren.TM. With STCE, STIP is the comparison `mtime >=
  stimecmp`, and software cannot write it; clearing STCE leaves STIP as
  it last was, as in Spike. Reads see the comparison at once. The
  interrupt decision takes it from registers, yet on this cycle's time,
  since mtime ticks right after a retirement and the next step may decide
  in that very cycle (on the time its commit hands Spike): mtime moves by
  at most one a cycle, so STIP for both time and time + 1 is registered
  (the second as the compare or `time == stimecmp - 1`, an equality rather
  than a second carry chain), and mtime's bit 0 having flipped picks it.
  stimecmp and STCE change only by CSR instructions, which flush. The
  testbench, for its part, drops `mtime_tick` after each edge before it
  reads the hart's state, or mtime (and mip.STIP) would read a count
  ahead of the commit's time. `tests/rtl/irq.S` catches the decision
  taken on the old time. The guest's compare (VSTIP, `time + htimedelta
  >= vstimecmp`) is a further cycle behind for the adder in front of it,
  so instructions see it through the same scheme; the debug port, which
  the testbench reads straight after a write to vstimecmp or htimedelta,
  compares at once instead. When the guest's time wraps past 2^64 the
  registered compares can hold VSTIP a cycle or two too long, but it was
  set the cycle before, so that is no more than interrupt latency.
- Smstateen and Ssstateen: mstateen0 holds SE0 and ENVCFG (Spike's other
  bits are tolerated), mstateen1-3 and hstateen1-3 SE alone, and
  sstateen0-3 read zero. Below M, senvcfg needs mstateen0.ENVCFG and
  sstateenN and hstateenN need mstateenN.SE; from VS, sstateenN needs
  hstateenN.SE too.
- The CBOs (Zicbom, Zicboz): illegal below M unless menvcfg enables them,
  and in U unless senvcfg does too (CBIE any nonzero value). As in Spike,
  the address is translated as one byte at x[rs1] (as a store for
  CBO.ZERO, as a load for the others, whose faults become a store's);
  then, as in sail and unlike Spike, PMP checks the whole 64-byte block,
  CHK taking a doubleword a cycle, before anything is written: with
  4-byte grains a one-byte check would let S zero memory PMP denies it.
  The checker resyncs after a CBO's store access fault, block included.
  Anything outside RAM (below 0x80000000, or at or past ram_top) is a
  store access fault, for CLEAN, FLUSH and INVAL too, as are LR and SC
  there; every fault's tval is x[rs1] (pointer-masked). CLEAN, FLUSH and
  INVAL then do nothing (no cache); ZERO writes its 64-byte block as
  eight doubleword stores on the bus, which RVFI does not report (Spike
  logs none).
  Zicbop's prefetches are ORIs with rd x0, so plain HINTs.
- Zimop's MOP.R.n and MOP.RR.n write x[rd] = 0; Zcmop's C.MOP.n (C.LUI's
  reserved zero immediate with odd rd below x16) expands to a write of
  x0. Zawrs's WRS.STO and WRS.NTO are NOPs in every mode, TW or VTW
  set or not, as in the interpreter and sail (`ZAWRS_NTO_IS_NOP`): TW traps
  only a WRS.NTO that outlasts its time limit, and this one never waits.
  Spike traps it under TW; the cosim resyncs after it (`resyncable`).
- Ssnpm: in U (after MPRV), unless MXR is set, senvcfg.PMM 2 or 3 masks
  the top 7 or 16 bits of a load's, store's, atomic's or CBO's address:
  sign-extended from the bit below under Sv39, zeroed under Bare. The
  masked address is what is translated, checked and reported in tval;
  RVFI's mem_addr is the address before masking, as Spike logs it.
- PMP (`rtl/pmp.sv`) follows the interpreter's rules (see "PMP" under
  Architecture): 16 entries at a 4-byte grain, reset clears A and L, cfg
  bits 6:5 read zero and R=0 W=1 becomes no permission, locks freeze an
  entry and the address below a locked TOR, and the lowest entry touching
  an access decides and must cover it all, M passing unmatched and
  unlocked. A fetch checks a whole page, in the cycle after its address
  is known, and keeps the answer beside the page's translation; a page
  that PMP does not treat all alike is checked a word at a time, a cycle
  ahead of each request. A refused fetch skips the bus and queues the
  fault behind the words already requested. A load or store is checked
  in CHK, after translation, at its privilege with MPRV applied, a piece
  at a time, and goes to the bus from registers in the next cycle (REQ);
  a PTE read likewise (the walker's PMP, then REQ). Compares are trees,
  not carry chains (see "Timing").
- F and D: `rtl/fpu.sv` is our own multicycle FPU (Ryan's choice over
  vendoring FPnew or calling softfloat through DPI). It unpacks every
  format into one form (single and half precision are the top 24 or 11
  bits of a 53-bit significand), does everything exactly but for a
  sticky bit, and rounds once, in a single round-and-pack path, to the
  destination's precision and exponent range: so S and H need no
  datapath of their own. Zfhmin is FLH and FSH (FLH boxes with 48 ones),
  FMV.X.H and FMV.H.X, and the FCVTs between H and S or D; Zfa adds FLI
  (a table), FMINM and FMAXM (any NaN gives the canonical NaN), FROUND
  and FROUNDNX (through the float-to-integer path, NX only for NX),
  FCVTMOD.W.D (Spike's algorithm, a modular 32-bit result) and the quiet
  FLEQ and FLTQ. Zfa's H forms, and FMVH/FMVP (RV32 only), are illegal. Add, subtract
  and multiply are the FMA with one operand 1.0 or no addend; the product
  is twelve 24x17 multiplies, one DSP48 each, summed over four cycles,
  then the addend is aligned and added in a 110-bit frame, a step a
  cycle (the sum and its magnitude in two). Divide and square root are
  restoring loops, a bit per cycle (57). From the FPU's start to `done`:
  14 cycles for the FMA family, 6
  for an integer-to-float conversion, 4 for float-to-integer, 7 for
  FROUND, 3 for the rest, about 62 for divide and square root. It makes softfloat's (RISC-V's) choices: canonical NaNs,
  tininess after rounding, NV for 0 * inf + qNaN, the integer
  conversions' saturation values (NaN converts to the largest positive),
  FCVT.W[U] sign-extended. Single-precision operands that are not
  NaN-boxed read as the canonical NaN, except to FMV.X.W and FSW, and
  every single-precision result is boxed. `make rtl-fpu-test` drives it
  alone with a million random cases weighted to the hard ones (zeros,
  infinities, NaNs, subnormals, results at the underflow and overflow
  thresholds, near-cancelling sums and FMAs, conversions at the integer
  limits) and compares results and flags with Spike's softfloat bit for
  bit; run it after any change to the FPU, since lockstep on programs
  rarely reaches the rounding corner cases.
- mstatus.FS Off makes every F and D instruction illegal, and fflags,
  frm and fcsr too. FS goes Dirty exactly where Spike's does: on a write
  to an f register (FP loads, moves to f, every arithmetic result), on
  any instruction that sets fflags, even to nothing (compares, FCVT to
  integer), and on a write to fcsr's views; not on FMV.X.*, FCLASS or FP
  stores. The rounding mode is checked where an instruction rounds (all
  arithmetic and every FCVT, the exact ones included, as in Spike): 5 and
  6, or 7 while frm holds 5 to 7, are illegal. The f registers start at
  zero. RVFI reports an f register write in `rvfi_frd_*`, and `dbg_f_*`
  reads them for the checker.
- `rtl/muldiv.sv` multiplies in a four-stage pipeline with no enables:
  twelve signed 25x18 DSP48 products of the operands' slices (taken as
  65-bit two's complement, so signed and unsigned are one case), a
  carry-save tree that sums them to two rows with no carry chain (a
  signed row enters with its sign bit inverted and one constant row takes
  the difference back), two 64-bit adds (the high half's for either
  carry), and the answer picked by the low half's carry. Every
  multiplication holds EX for 4 cycles whatever its operands:
  constant-time as Zkt requires (keep it so: Zkt lists MUL, MULH, MULHSU,
  MULHU and MULW; nothing may look at the data to decide a cycle count).
  Division is a restoring loop, a bit per cycle, that first sheds the
  dividend's leading zero bytes, so it takes 5 to 69 cycles (Zkt does not
  cover division); it works on magnitudes and puts the sign back. W forms
  run as 64-bit operations on the extended low words, and division by
  zero is special-cased, which gives every spec edge case.
- Returns are predicted in ID from an 8-entry circular return-address
  stack, told by the link registers (x1, x5) as the spec's hints say: a
  JAL or JALR that links pushes, a JALR through a link register that does
  not link it again pops, one linking the other link register pops and
  pushes. It moves as an instruction leaves ID, which never happens on a
  path a branch in EX leaves, so only a trap or flush puts it out of
  step. Only a return with no offset is predicted, so EX checks it as
  rs1 against the guessed target, with no add; anything wrong is EX's
  redirect as before.

`tests/rtl/randops.py` writes a random program of RV64I, M, A, F, D, Zfa,
Zfhmin, Zba, Zbb, Zbs and Zicond operations over edge-case and random
register values (Zfa and Zfhmin written with `.insn`, for older assemblers)
(and f registers holding FP edge values, some single precision not
NaN-boxed, with every rounding mode, fcsr reads and writes, and FP loads
and stores among them)
(`make obj_dir/rtl/randops-<seed>.elf`, `RTL_RAND_COUNT` long), about a
third of them in shapes C and Zcb compress (including loads and stores off
sp and s0, which point into a buffer and are never written by them; the
atomics, about one in twenty, go through gp to aligned words and
doublewords of that buffer, with LR/SC pairs that sometimes differ in
address or size, and a few loads and stores off sp are misaligned,
half of them across the buffer's middle); lockstep
compares every register after every step, so the program checks nothing
itself. With `--vm` (`make obj_dir/rtl/randvm-<seed>.elf`) the same kind
of program runs in S or U under Sv39: code through an identity gigapage,
the buffer through two 4 KiB pages at 0x4000_0000 mapped to physical
pages in the other order, with its middle on the boundary, so the
crossing accesses split onto pages that are not adjacent. `RTL_TESTS`
runs the seed `RTL_RAND_SEED` (default 1) of each; try other seeds after
changing the ALU, the multiplier, the FPU or the walk.

`tests/rtl/randvec.py` does the same for V (`make
obj_dir/rtl/randvec-<seed>.elf`, also in `RTL_TESTS`): instruction words
from every funct6 the unit decodes (and sometimes any), with random vm,
registers and widths, so the legality rules come up as often as the
operations; vtype changes through all three vset forms and reserved
values; FP and integer edge values at every width in the v and f
registers; frm, vxrm and vstart set at random; loads and stores of every
kind into a buffer (indexed ones with offsets from v24-v31, reloaded from
a table first); and at the end U-mode accesses that run into memory PMP
denies, for faults at element 0, past it (fault-only-first cuts vl) and
mid-instruction (vstart), then VS Off. It stays out of what sail and
Spike decide differently (see the generator's comments), since Spike is
the reference and the core takes sail's side. The arch suite has no vector
FP group, so this is what covers vector FP on the core: run a hundred
seeds or so after changing `rtl/vpu.sv`, with and without
`--mem-stall`.

`tests/rtl/traps.S` is a directed test of what the riscv-tests do not
reach: every exception the core raises (illegal encodings, ECALL from M
and U, EBREAK, reserved and absent compressed encodings, access faults,
fetches that straddle a word or the end of RAM), CSR privilege and
read-only rules, WARL legalization, U-mode, misaligned data, LR/SC
reservations and AMOs (and their traps), the
counters under mcounteren and mcountinhibit, and PMP (each mode, a
partial match, a page-crossing load, a refused fetch, MPRV and locks).
It only has to reach its end: lockstep with Spike does the checking.
`tests/rtl/irq.S` does the same for interrupts: the timer, msip, the
UART's THRE interrupt through the PLIC, priority, masking by mie and MIE,
interrupts from U, the three kinds of WFI, vectored mtvec and mip reads.
`tests/rtl/vm.S` does it for S-mode and Sv39: the S CSRs' WARL rules,
MPRV through the table, a list of S-mode accesses and fetches that fault
or not (U pages and SUM, MXR, A and D, PBMT with and without PBMTE,
Svnapot, superpages, reserved bits, a PTE PMP refuses or that is not
memory, non-canonical addresses, accesses across non-adjacent pages) run
once with nothing delegated and once delegated to S, TVM and TSR, U-mode
under translation with a fetch straddling onto an unmapped page, and the
S interrupts, delegated and not. Its faulting instructions are all 32
bits (norvc), so its handlers step over 4 bytes.
`tests/rtl/fp.S` does it for F and D: FP instructions and fcsr with FS
Off (in M and in U), which instructions mark FS Dirty, reserved and
dynamic rounding modes, the reserved encodings next to F's and D's (H
and Q formats, wrong selectors), NaN-boxing, and Zcd's compressed loads
and stores.
`tests/rtl/ext.S` does it for the small RVA23 extensions: the MOPs and
C.MOPs, WRS under TW, the CBOs (bare in M, gated by menvcfg and senvcfg,
on devices, and under Sv39 against the walk's and PMP's checks, with and
without MXR), Ssnpm through MPRV under Sv39 and Bare and with MXR, the
stateen gates, Sstc (STIP's rules, and the timer taken in M and delegated
to S), Sscofpmf (a counter wrapping into LCOFI, OF, a second wrap with OF
set, scountovf from S and U, the mode inhibits), and Zfa's and Zfhmin's
corners. The overflow, which Spike does not model, it checks itself.
`tests/rtl/audit-*.S` (with `tests/rtl/audit.h`) are the directed tests
behind the RVA23 audit of the RTL (Dec 2026), each checking itself where
Spike shares the bug or cannot see it: `audit-cbo` the CBOs' whole-block
PMP check and RAM's end, `audit-wfi` what follows a WFI and an overflow
waking one, `audit-vec` mask results over a wider source's upper
registers, viota.m's overlap, FLQ/FSQ, vmv<nr>r.v under vill (illegal:
its EEW is SEW) and a fault-only-first segment load's VS, `audit-hyp`
TVM in V = 1, SE in mstateen1-3/hstateen1-3, VSTIP after vstimecmp and
htimedelta writes and the commit log's hvip and mip values, `audit-mip`
CSRRS/CSRRC of mip with the PLIC's SEIP line high. With -DSOFT an
`expect` that fails is recorded and the run goes on, for triage.
The test programs are assembled with F, D, C, Zcb, Zfa, Zfhmin, Zicbom,
Zicboz and Zawrs, so the assembler
compresses what it can. `RTL_TESTS` is the riscv-tests rv64ui, rv64um,
rv64ua, rv64uc, rv64uf, rv64ud, rv64uzfa, rv64uzba, rv64uzbb,
rv64uzbs, rv64uzicond, rv64mi, rv64si and rv64ssvnapot `-p` tests and the
`-v` forms of the user ones (which run in U under Sv39, with S paging on
demand; these come from `make riscv-tests`), traps.elf, irq.elf, vm.elf,
fp.elf, ext.elf and one random program of each kind, and all of them pass against Spike,
also under `--mem-latency 5 --mem-stall 60`.

The top of `rtl/core.sv` is the contract the testbench holds the core to:
two valid/ready buses (fetch; data with right-aligned data and a byte
size), the interrupt lines and mtime, an RVFI-style retirement port (one
`rvfi_valid` cycle per step, an interrupt being a step of its own, as in
`Commit`), and combinational debug reads of x and f registers, CSRs and
the privilege. The testbench reads those ports, never the model's internals,
so any microarchitecture behind them is checked the same way.

`rtl/tb/tb.cpp` is the testbench, linked against the model Verilator
builds into `obj_dir/rtl/<model>/` (as `Vcore`, whatever the top module).
It loads the ELF into the interpreter's `Memory`, serves both buses from
it (`--mem-latency N`, and `--mem-stall P` to drop ready at random), and
turns each RVFI record into a `Commit` for `Cosim::step` and
`writeCommitLog`. Results come from tohost as in `simulate`, judged when a
retired store reaches its upper half and the bus has carried that write
(a posted store, or the system model's cache, can put either first); a store the bus saw there that no
RVFI record reports within 1000 cycles is an error of its own, as is an
RVFI `order` out of sequence.

The model is `rtl/soc.sv`: the core with the platform's devices in RTL,
at `src/platform.h`'s addresses on the data bus (everything else on it, and
the whole instruction bus, goes out to the testbench's memory, as it will to
the board's): `rtl/clint.sv`, `rtl/plic.sv` (31 sources, two contexts),
`rtl/uart.sv`, a 16550A with the interpreter's register behaviour and 16-byte
FIFOs, which speaks bytes (`uart_tx_*`, `uart_rx_*`; the board serializes
them), and `rtl/spi.sv`, a SiFive-compatible SPI master (`"sifive,spi0"` at
`0x10040000`, PLIC source 11, 8-byte TX/RX FIFOs, all four CPOL/CPHA modes,
`csmode` AUTO/HOLD/OFF, `fmt.dir` TX-only RX suppression and TXWM/RXWM IRQs)
wired to the Nexys A7 microSD slot in `rtl/fpga/nexys_a7.{sv,xdc}` and to a
SPI-mode SDHC v2.0 card model (`rtl/tb/sd_spi.h`, `--sd FILE` / `SD=`) in the
Verilator testbench, and `rtl/eth.sv`, a LiteEth-compatible RMII 100BASE-TX
Ethernet MAC (`"litex,liteeth"`, CSRs at `0x10050000`, 8 KiB dual-port BRAM
packet buffer at `0x10052000`, PLIC source 12, hardware auto-pad and IEEE
802.3 CRC-32 FCS, async 48 MHz ↔ 50 MHz per-slot toggle CDC) wired to the
Nexys A7's SMSC LAN8720A PHY in `rtl/fpga/nexys_a7.{sv,xdc}` (1200 MHz MMCM
producing 48 MHz CPU, 50 MHz MAC, and 50 MHz +45° `eth_refclk` via `ODDR`)
and to a behavioral RMII PHY (`rtl/tb/eth_rmii.h`, `--net SPEC` / `NET=`) in
Verilator. While the testbench runs an arch test (an ELF with
`.text.rvmodel`) it raises `arch_sig`, and sail's Simple Interrupt Generator
then answers at `0xC000000` in place of the PLIC's first 32 bytes, as
`tests/simulate.cpp`'s does for the interpreter: MEI and SEI levels, ORed
into the PLIC's lines, are how `Interrupts*` raise external interrupts.
SSI and MSI writes are taken and do nothing (the core has no input for a
one-time mip write; the model header raises MSI through the CLINT, and no
arch test raises SSI). The board ties `arch_sig` low, so it costs nothing
there. Each device answers a request in the next cycle; the SoC keeps
responses in order by holding a device request while a memory one is out and
the reverse. The interrupt lines are registered (a cycle behind the
registers), which lockstep allows since the core reports the lines each step
sampled. Where they differ from the interpreter's devices: THRE means the
transmit FIFO has drained, not that a write has gone, and the CLINT serves
any width by byte lanes within one doubleword (a misaligned access's bytes
past it are dropped). The SoC's `io_*` record of each device access as it is
answered is what the testbench puts in the step's `Commit` for Spike, beside
the test finisher's, which is still the interpreter's (`TestFinisher`,
mapped into `Memory` in boot mode). mtime moves one count per cycle
`mtime_tick` is high, shown in `mtime` in that same cycle: the testbench
pulses it once every two steps (the steps retired plus the cycles the core has
spent `sleeping`, as the interpreter counts a WFI's idle steps), right after
the edge that brings the count there, so time stands still between a step's
interrupt decision and its retirement, and the commit hands Spike the time
(sampled before the edge) the step decided on; Spike works out Sstc's STIP
from it itself. A board drives the tick from a divided clock instead. UART
output goes to the console line of the result. The self-test builds the same
SoC around its stand-in core (`-DCORE_MODULE=smoke_core`). `--wave FILE.fst`
writes a waveform.

Verilator's FST writer needs lz4 and zlib; on macOS the Makefile finds
Homebrew's lz4 with `brew --prefix lz4`, since Apple clang does not search
there. `tb.cpp` defines `sc_time_stamp()` because Apple's linker will not
leave libverilated's weak reference to it undefined.

When Spike is installed under `SPIKE`, the testbench is built over the
cosim objects and `rtl-sim`, `rtl-tests` and `rtl-selftest` pass
`--cosim --cosim-isa $(RTL_COSIM_ISA)`. `RTL_COSIM_ISA` now covers the
core's full RVA23 + H + V ISA
(`rv64imafdcbvh_zicond_zicsr_zifencei_zicntr_zihpm_zicclsm_zca_zcb_zcd_svinval_svnapot_svpbmt_zfa_zfhmin_zvbb_zvkb_zvfhmin_zvkt_zicbom_zicboz_zicbop_zimop_zcmop_zawrs_zihintpause_zihintntl_sstc_sscofpmf_smstateen_ssnpm`;
Spike has Svade unless told Svadu).
`RTL_COSIM_PRIV` is `MSU` (Spike's privilege-mode string, passed through
`Cosim`'s `priv` argument). `Cosim::start` already
drops from Spike every CSR the core's debug port says it lacks. Without
Spike the testbench builds without `--cosim` and judges by tohost alone.

`make rtl-selftest` checks the harness rather than the core: it runs
`tests/rtl/smoke.S` on `rtl/tb/smoke_core.sv`, a stand-in with just LUI,
AUIPC, ADDI, SW, SD and JAL, over a fast bus and a slow, stalling one, and
then (with Spike) a build of it with `SMOKE_BUG`, whose wrong ADDI the
check must report as `DIVERGED`. `make tests` runs it when Verilator is
on the PATH.

`make rtl-boot` runs the testbench in boot mode: `--boot FW` with no
ELFs loads FW (a raw image at 0x80000000, or an ELF's segments), the
kernel at +2 MiB with `--kernel`, and the device tree with `--dtb` at the
top of RAM (128 MiB by default, 2 MiB aligned), and starts at a QEMU-style
reset stub at 0x1000 that passes the hart ID in a0 and the DTB in a1. The
test finisher is mapped beside the CLINT, PLIC and UART, and ends the run
when the guest powers off or resets. The UART prints straight to stdout
and reads the keyboard (stdin in raw mode, polled every 1024 cycles and
handed over only while the receive FIFO has room; Ctrl-C still kills the run);
`--progress N` prints steps, cycles, pc and mode to stderr every N steps,
and there is no cycle limit. The device tree is
`dts/riscvalhalla-rtl.dts`, `dts/riscvalhalla.dts` with the RTL SoC's
SPI microSD slot and LiteEth RMII Ethernet MAC in place of the VirtIO
block and network slots (it claims the full ISA, V and H included): keep
the two in step otherwise. On
this Mac, with Linux 6.18 from `linux/build.sh`, the shell comes in under
a minute (about 21M instructions to a poweroff, CPI about 1.6 on the
seven-stage core; was 2.5 on the five-stage one).
`--cosim` works in boot mode too, for chasing a divergence: the boot has
run in lockstep with Spike through OpenSBI and into Linux.

### The board

The board is Ryan's Digilent Nexys A7-100T (xc7a100tcsg324-1, 128 MiB of
DDR2, a 100 MHz oscillator, a USB-UART, a microSD slot, and an SMSC
LAN8720A 100BASE-TX RMII Ethernet PHY). Its top is `rtl/fpga/nexys_a7.sv`:

- `rtl/mem/system.sv` is the SoC over `rtl/mem/memsys.sv`, the board's
  memory: a 4 KiB boot ROM at 0x1000 (where the core starts; `boot_addr`),
  RAM at 0x8000_0000 through `rtl/mem/cache.sv`, and err elsewhere. Data
  accesses crossing a doubleword are split first (`rtl/mem/dsplit.sv`).
  Each bus keeps its responses in order the way the SoC does.
- The cache (`rtl/mem/cache.sv`) is split 32 KiB 2-way set-associative I$
  and D$ (512 sets × 2 ways × 32-byte lines in block RAM), each fronted by
  a 512-byte (64-entry) direct-mapped LUTRAM L0 filter cache (1-cycle L0
  hits, 2-cycle L1 hits). D$ is write-through with posted write pipelining
  (up to 6 writes in flight, `MAX_WR = 6`, safely under `dram_bridge`'s
  8-entry response FIFO; reads and writes are never mixed in flight):
  backing memory receives every store in order with no dirty write-back,
  and because `tb.cpp` commits stores on the `m_req` handshake, Spike
  lockstep is never stale. On every D-store, Port B of the I$ tag RAM
  snoops the address and invalidates any matching I$ line (and L0 I$ slot),
  so code stores stay coherent without a `FENCE.I` port. Read misses fill
  critical-word-first (4 doubleword beats) with early restart on beat 0.
  Its memory port (`m_*`) is a doubleword per request with a byte mask and
  a response for each (data, or an acknowledgement for a write).
- `rtl/fpga/bootrom.S` is the ROM: it sets the UART to 3 Mbaud and loads
  blocks into RAM (`L` addr len bytes, answered `K` and the bytes' sum) and
  jumps (`J` entry dtb, with a0 = mhartid, a1 = dtb). `tools/fpga-load.py`
  is the host side: OpenSBI at 0x8000_0000, Linux at +2 MiB, the device tree
  at the top of RAM 2 MiB-aligned, then a terminal at 115200.
- DRAM is LiteDRAM, generated by `rtl/fpga/litedram/gen.sh` from
  `rtl/fpga/litedram/nexys_a7.yml` (litex-boards' digilent_nexys4ddr
  settings: A7DDRPHY at 1:2, 75 MHz, DDR2-300) and vendored there with its
  BIOS image and VexRiscv.v, so a build needs no LiteX. Its VexRiscv runs
  the BIOS once to initialize and calibrate the DRAM, printing on the UART
  at 115200 until `init_done`; then the board's UART is the SoC's.
  `rtl/fpga/dram_bridge.sv` crosses from the core's clock to LiteDRAM's
  native user port through two asynchronous FIFOs (`rtl/mem/afifo.sv`).
- Clocks: an MMCM (1200 MHz VCO from the 100 MHz oscillator) drives 48 MHz
  for the core/SoC/UART/SPI (`CLKOUT0`), 50 MHz for the internal RMII
  Ethernet MAC (`CLKOUT1`), and 50 MHz +45° via `ODDR` to `eth_refclk`
  (`CLKOUT2`) for the LAN8720A PHY. 48 MHz divides evenly into the UART's
  rates and a 12 MHz timebase (mtime counts every fourth cycle). The
  board's device tree, `dts/nexys-a7.dts`, is the RTL core's with those
  clocks (timebase 12 MHz, the UART at 48 MHz and 115200).
  `rtl/fpga/uart_phy.sv` serializes the UART's bytes at the divisor latch's
  rate.
- Reset: CPU_RESET resets everything; the core is held in reset until the
  MMCM locks and LiteDRAM is calibrated. `sd_reset` powers the microSD slot
  once hard reset releases, and `eth_rstn` holds the LAN8720A PHY in reset
  for ~42 ms (`2^21` cycles at 50 MHz) after MMCM lock. The finisher's
  poweroff or fail halts the core (LEDs 3 and 4, the fail code on 15:8);
  its reset restarts the core in the ROM, the bridge left running while the
  system is held for 1024 cycles so that an outstanding fill drains. LEDs 0
  and 1 are DRAM ready and calibration failed, 2 the core running.
- Pins and timing are `rtl/fpga/nexys_a7.xdc` (three asynchronous clock
  groups: 48 MHz core, 50 MHz RMII, LiteDRAM's PLL; LiteDRAM's reset
  synchronizer constraints are copied from its generated xdc, whose pin
  lines are placeholders). Bank 34 takes `INTERNAL_VREF 0.900`: the board
  routes ddram_dq[7] and ddram_clk_n through its VREF pins, and without it
  placement stops at DRC BIVRU-1. The PLL's reset chain (`u_dram/FDCE` ..
  `FDCE_7`, clocked by clk100) takes LiteDRAM's soft reset from its sys
  clock, so everything into `u_dram/FDCE/D` is a false path; clk100 is in
  neither clock group, and without it that crossing fails setup by about
  1.8 ns.

The bitstream is built with Vivado (Ryan's; openXC7's router has never
finished on this design): `make fpga-nexys` stages every source,
`bootrom.hex` and LiteDRAM's BIOS image with `rtl/fpga/vivado/build.tcl`
in `obj_dir/fpga/nexys_a7`, and on a machine with Vivado `vivado -mode
batch -source build.tcl` there writes `nexys_a7.bit` (and `.bin` for the
flash) and the utilization and timing reports. On the seven-stage core
with the split cache (main after its fit fix) and Vivado 2026.1 every
constraint is met: WNS +0.704 ns on the core's 48 MHz clock (`clk_unbuf`),
WHS +0.024 ns; about 39.5k LUTs (62%), 18.8k flip-flops, 27 RAMB36, 12
RAMB18 and 25 DSP48s. Vivado's Synth 8-4767 ("Trying to implement RAM ...
in registers") on a large array means it became flip-flops and multiplexers:
the split cache's first version needed 76k LUTs that way and did not fit.
H costs about 2.6k LUTs and 1.7k flip-flops there (39,523 to 42,158 LUTs,
66%; 18,838 to 20,492 FFs; no BRAM or DSP), nearly all of it the CSR file
(+2.9k: H's and VS's CSRs, the access checks, the three-way trap routing)
and the TLBs' guest tags (+0.35k); WNS falls from +0.704 to +0.199 ns. A
failing run still writes the bitstream, so
check `timing.rpt` ("All user specified timing constraints are met") rather
than the `.bit`. Linux boots on the board to the shell (OpenSBI 1.5.1's
fw_jump and the kernel from `linux/build.sh`, through `tools/fpga-load.py`).

Running Linux on the board, from the repository on the machine the board's
USB cable is plugged into (Ryan's hornet: Vivado on PATH, the UART at
/dev/ttyUSB1; on a Mac it is /dev/cu.usbserial-*1):

1. `boot/` (gitignored) needs `fw_jump.bin` (stock OpenSBI 1.5.1, generic
   fw_jump, from the release's opensbi-1.5.1-rv-bin.tar.xz) and `Image`
   (`linux/build.sh`). pyserial and dtc must be installed.
2. `make fpga-nexys`, then in `obj_dir/fpga/nexys_a7`: `vivado -mode batch
   -source build.tcl` (about 8 minutes on hornet; check `timing.rpt`), and
   `vivado -mode batch -nojournal -nolog -source program.tcl` to load
   `nexys_a7.bit` over JTAG. Programming resets the board, so no button is
   needed; it is also the way to start over without pressing CPU_RESET.
3. Wait for LED 0 (DRAM calibrated; a few seconds), make sure nothing else
   has the serial port open (screen, a previous loader), then from the
   repository root: `python3 tools/fpga-load.py /dev/ttyUSB1 --kernel
   boot/Image`. It loads at 3 Mbaud (about 12 s), jumps, and becomes a
   terminal at 115200; Linux reaches the shell in about two seconds.
   Ctrl-] leaves the terminal (the board keeps running).

The H extension on the board (checked 2026-12-09 on df08508's bitstream,
which meets timing with WNS +0.548 ns, 42.4k LUTs):

- `make board-tests` (BOARD_PORT, default /dev/ttyUSB1) runs bare-metal
  hypervisor tests on the board through `tools/board-test.py`, which loads
  the bitstream in `obj_dir/fpga/nexys_a7` again before each to reset the
  board (about five minutes in all). The tohost tests -- tests/h's directed
  H test, riscv-tests' three hypervisor tests and rv64ui-p-add -- go through
  `tests/board/mkimage.py`, which patches each test's tohost loop into a
  jump to `tests/board/reporter.S`, which prints tohost on the UART. Then,
  when it is cloned, riscv-hyp-tests, built with `tests/hyp/board` (its
  runtime on the UART, and 128 MiB, the suite's test pages at 64 MiB) and
  judged by `tests/hyp/check.sh` against `tests/hyp/expected-failures-rtl`.
  The board's results are the RTL's in Verilator, check for check. A
  freestanding memset or memcpy needs
  `optimize("no-tree-loop-distribute-patterns")`, or GCC compiles its loop
  into a call to itself (it did, and hung the suite in hfence_test).
- `make kvm-image` (`KVM_IMAGE=1 linux/build.sh`) builds `boot/Image-kvm`: a
  host kernel with KVM whose initramfs holds `/vmm` (`linux/kvm/vmm.c`, a
  minimal VMM: one vCPU, RAM, and SBI's legacy console, which KVM hands to
  user space), a guest kernel (`linux/kvm/guest.config`: console hvc0) and
  its device tree (`linux/kvm/guest.dts`). Boot it as in step 3 with
  `--kernel boot/Image-kvm`, then type `kvm` (`kvm 48` for a bigger guest;
  the device tree still says 32 MiB). The guest reaches its own shell in
  about three seconds; `poweroff` there returns to the host's. The guest's
  device tree needs `riscv,isa-extensions` (allnoconfig leaves
  RISCV_ISA_FALLBACK off, so `riscv,isa` alone gives it no extensions, F
  and D included) and an `rng-seed`, which vmm fills from the host's
  /dev/urandom: without one the guest, which has no device but its timer,
  waits minutes in boot for entropy. The KVM host stays in its initramfs
  even with a root filesystem card in the slot (its init does not switch
  root when /guest/Image is there). KVM_IMAGE, not KVM: the kernel's own
  makefiles use a variable named KVM, which an exported KVM=1 breaks.

V under Linux on the board (checked 2026-12-09 on aefddd1's bitstream): the
kernel from `linux/build.sh` has `CONFIG_RISCV_ISA_V` and
`CONFIG_RISCV_ISA_V_DEFAULT_ENABLE`, and its initramfs holds `/vtest`
(`linux/vtest.c`). At the shell, `run /vtest` (or `run /vtest N` for N
rounds of fresh data) checks the vector unit against scalar code over random
data and lengths: integer arithmetic at every LMUL, division's special
cases, widening dot products and reductions, FMA, divide, square root and
ordered sums bit for bit, conversions including Zvfhmin's, strided, indexed
and segment accesses, masks, vcompress and vrgather, fixed point, Zvbb and
Zvkb, GCC's own vectorized loops, vector stores and loads that fault on
fresh pages partway through (vstart), a fault-only-first strlen up to an
unmapped page, four processes holding patterns in all 32 registers while the
kernel preempts them, and pipe copies the kernel does with V. It passes on
the interpreter and on the board. Two kernel-config traps it took to get
there: kernels before 6.15 probe the compiler with `-march=rv64iv`, which
GCC 15 and later refuse, so `RISCV_ISA_V` silently drops out (`build.sh`
patches the probe to `rv64imv` and now requires both options); and
allnoconfig turns off the default-y `RISCV_ISA_V_DEFAULT_ENABLE`, without
which AT_HWCAP has no V and a program's first vector instruction is a
SIGILL. Linux discards the vector registers on every system call (the ABI
clobbers them), so a test of the context switch must not make one between
setting the registers and checking them.

Vivado reads some SystemVerilog differently from Verilator, and the
difference shows only on the board. The one found so far: `rtl/tlb.sv`'s
lookup read the entry arrays by an index passed into a function
(`covers(i, v)` reading `lvl[i]` and `vpn[i]`); Vivado then inferred those
arrays as RAMs ("Trying to implement RAM 'vpn_reg' in registers", Synth
8-4767) and the lookup never hit, so the first translated access walked the
page table forever. Pass an array element into a function as an argument
rather than its index, and treat Synth 8-4767 on an array that is read in
parallel as a bug. To check a suspect module, synthesize it alone
(`synth_design -mode out_of_context`, `write_verilog -mode funcsim`) and run
the netlist against the RTL in xsim with a small testbench; the free license
caps xsim at 50,000 instances (the whole core is over that) and has no ILA.

On the board, a bare-metal program inherits the boot ROM's 3 Mbaud;
`tools/fpga-load.py` listens at 115200 after the jump, as OpenSBI sets it, so
such a program must set the divisor (26 at 48 MHz) itself or its output looks
like 0xff bytes or nothing.

Everything but LiteDRAM and the clocking is simulated: the `system` model
(`make rtl-system`, built with `-DRTL_SYSTEM`, whose testbench serves the
cache's memory port from its memory, with `--mem-latency` and
`--mem-stall`) runs `RTL_TESTS` in lockstep with Spike (`make
rtl-system-tests`, less traps.S, which expects nothing at 0x1000 and RAM to
end at 4 MiB) and boots Linux (`make rtl-system-boot`). It starts in the
boot ROM (`--rom obj_dir/rtl/bootrom.bin`, which Spike gets too), waits for
the banner, hands it the device tree as an `L` block (checking the `K`
answer) and a `J`; the images are preloaded, since through the byte-wide
UART they would take most of an hour. On the five-stage core, CPI for the
boot was about 3.35 on it (2.5 on the bare testbench's one-cycle bus).
`make rtl-fpga-parts-test` (`rtl/tb/fpga_parts_tb.sv`) covers what the
system model does not: the DRAM bridge across a 48 and a 75 MHz clock
against a model of the native port (random readiness and read delays,
fills and masked writes checked against a copy), the UART serializer
looped back, the SPI master looped back, and the RMII Ethernet MAC
(auto-pad, CRC-32 FCS, corrupt-frame drop, 48/50 MHz CDC). What only the
board can show: LiteDRAM's calibration, the
clocking (Vivado's timing passes; see above), and Vivado's reading of the
RTL (see above).

### Benchmarks

`bench/` holds CoreMark (EEMBC's sources, `bench/coremark/LICENSE.md`, with
our `core_portme.*` and `ee_printf.c`) and Dhrystone (riscv-tests' version:
no inlining, byte-wise `strcpy`/`strcmp`; changed only so that
`NUMBER_OF_RUNS` comes from the command line and its checks print), on a
small runtime (`bench/rt`: the 16550 at 115200 for 48 MHz, `mcycle` timing,
tohost for the testbench, then the finisher's reset, which puts the board
back in its boot ROM for the next image). It needs no libc headers. One ELF
serves the testbench and, as a raw image, the board. `make bench` runs short
versions on the core's ideal bus and on the system model at
`BENCH_MEM_LATENCY` (20, about the board); `make bench-board` runs long ones
(CoreMark valid under its 10 s rule) on the board through `tools/bench.py`,
which also prints the scores. On a221f18 with GCC 16 at -O2, rv64gc:

| | CoreMark/MHz | DMIPS/MHz |
|---|---|---|
| ideal 1-cycle bus | 1.99 | 0.917 |
| system model, 1-cycle memory | 1.90 | 0.774 |
| system model, 20-cycle memory | 1.89 | 0.771 |
| system model, 40-cycle memory | 1.89 | 0.703 |
| the board (48 MHz: 91.1 CoreMark, 36.4 DMIPS) | 1.90 | 0.759 |

The cache's hit pipeline costs CoreMark about 5% at any memory latency;
Dhrystone loses 16% to it and more as memory slows. The board lands between
the 20- and 40-cycle models.

`bench/vec/vbench.c` measures the vector unit against scalar code: memcpy,
strlen (fault-only-first), strcmp, int32 saxpy, an int32 dot product into
64-bit sums (vwmacc) and a saturating u8 add, each at 64 B, 4 KiB and 64
KiB, RVV intrinsics at LMUL 8 (4 for the dot product's sources) against
scalar C built with `-fno-tree-vectorize` (memcpy and strlen a word at a
time, strcmp and the u8 add byte loops). It checks the two results against
each other and prints the best of three timed calls after a warm-up, in
cycles and instructions retired. `make vbench` runs it on the core's ideal
bus and on the system model; `make vbench-board` runs it bare metal on the
board; `tools/vbench.py` tabulates its output, `parse` mode included for a
console log. It is also `/vbench` in `linux/build.sh`'s initramfs (`run
/vbench`, or `run /vbench 4096` for one size), which reads rdcycle and
rdinstret, or rdtime scaled to 48 MHz where user space may not read cycles.
Speedups (scalar cycles over vector cycles; below 1, vector is slower), VLEN
128, with the burst and word paths (see "Two fast paths" above); the
element-serial unit before them (4a2c7d9, aefddd1) in brackets, for the
largest size:

| kernel | ideal bus 64 B / 4 KiB / 64 KiB | board, bare metal 64 B / 4 KiB / 64 KiB |
|---|---|---|
| memcpy | 1.25 / 0.84 / 0.82 (0.02) | 1.14 / 0.80 / 1.14 (0.09) |
| strlen | 1.40 / 1.83 / 1.82 (0.07) | 1.25 / 1.49 / 1.28 (0.11) |
| strcmp | 3.77 / 8.59 / 8.62 (0.36) | 3.51 / 7.07 / 5.15 (0.45) |
| saxpy_i32 | 2.10 / 3.28 / 3.28 (0.38) | 1.79 / 2.16 / 1.89 (0.53) |
| dot_i32 | 1.11 / 2.35 / 2.40 (0.47) | 1.12 / 2.08 / 1.77 (0.64) |
| addsat_u8 | 9.06 / 15.1 / 15.2 (0.50) | 7.95 / 9.71 / 6.89 (0.59) |

Vector loads and stores now move about a doubleword a cycle on a cache
hit, as the scalar core's do, so memcpy is even with scalar, and the
arithmetic kernels win by a doubleword of elements a cycle on top. At 64
KiB the board's runs are bound by DRAM misses for both. The board design
with both paths is 58.6k of 63.4k LUTs (the vector unit 16.4k, the word
path about 2.5k of that, and 8 DSPs) and meets 48 MHz with WNS +0.064 ns.
Before the VB2 queue, the burst's take signal waited on PMP's verdict
(MEM's state, the CHK mux, PMP, back into the vector unit's enables),
which was the critical path.

The board numbers under Linux were blocked by a hang: `/vbench`
stopped the whole board in its vector strlen. The cause was the core's
fault-only-first cut outliving its vle*ff (see the vector unit notes
above, fixed in 9f8eaef). Since the fix, `/vbench` runs to the end under
Linux on the board with every output matching. Under Linux the vector
cycle counts carry the kernel's first-use and trap overheads, so take the
speedups from the bare-metal table.

### Timing

The FPGA target is the Artix-7 A100T (xc7a100tcsg324-1), and the goal is
at least 50 MHz. `rtl/fpga/place.sh` synthesizes the core (Yosys with
slang, `synth_xilinx`) under `rtl/fpga/fpga_top.sv`, a harness that feeds
every input from a shift chain and folds the outputs into one pin, and
places it with openXC7's nextpnr; see the script for what it needs. Its
router does not converge on this part, so the number is nextpnr's
estimate after placement: for the seven-stage core, 54.2 MHz at seed 1,
54.4 MHz at seed 3 and 50.9 MHz at seed 7 (with the 4-cycle multiplier,
load forwarding and the return-address stack; 50.4, 52.1 and 49.9 before
them, and 49.9, 47.4 and 49.2 while the stack was written off EX's
redirect; the five-stage core placed at
59.1, 50.5 and 50.1 MHz; 9.5 MHz before it was pipelined). Placement varies with the seed by
several MHz, so check more than one (the script's second argument) and
look at the slack histogram in `pnr.log`, where a few failing endpoints
stand out from the rest. The paths nearest the limit are the FPU's
110-bit add, MULDIV's product sums, and the stage advances that run
from MEM's retirement back through A2, A1 and EX to ID and fetch (keep
anything new, such as the return stack's write, off EX's redirect). About
48k LUTs (75%) and 23 DSP48s.

What keeps it there, to preserve when changing the core:

- The buses are driven from registers: a fetch from fpc with the page's
  held translation and PMP answer, a data access from REQ, or a
  speculative load from A1 (its untranslated address, or the PPN of the
  last DTLB hit kept in `lp_*`: a 52-bit compare, never the DTLB's own) or
  from A2 (the address A1 translated, with the PPN its
  DTLB lookup registered; PMP answers in A2 but only decides whether MEM
  keeps the response, so it does not reach the bus). The 64-bit compare
  against `ram_top` for posted stores is a tree (`below()` in core.sv). A redirect
  lands in fpc and is requested the next cycle, so what decides a trap
  or a branch never reaches the ITLB, PMP or a bus in the same cycle.
- Exceptions are decided in EX (fetch faults, illegal instructions and
  CSRs, ECALL, EBREAK, misaligned atomics) and travel to MEM in
  registers; MEM's own checks (translation, PMP, the walk) end in
  registers too, and FIN retires what they decided a cycle later.
- No wide carry chains on a path that matters: this nextpnr places a
  chain's CARRY4s apart and joins them through general routing, so a
  64-bit add costs about 10 ns. Wide compares are trees (`lt` in
  `rtl/pmp.sv`), masks are shifts rather than decrements, a trap
  vector's add is 8 bits wide, and long sums are split over cycles (the
  FPU's product, MULDIV's sign fix-ups).
- Values derived from CSRs alone are registered, a cycle behind (see the
  CSR note under the pipeline above): among them xl_d (whether loads and
  stores translate, which picks the address PMP compares) and xtvec + 1.
- The interrupt decision reaches only MEM's retirement and the flush.
  The stages' advances follow `m_done` (MEM's retirement without it),
  and nothing a stage holds waits on a flush or redirect: only the valid
  bits do, and a flush takes precedence over every advance. Keep it so;
  the decision is a deep cone from priv, mie and mstatus, and the
  advances fan back through every stage to fetch.
- No enable on wide datapath registers that a DSP48 feeds or is fed by:
  MULDIV's partial products run every cycle.

New RTL files go in `RTL_SRC` in the Makefile, packages first (devices
in `RTL_DEV_SRC`, which the self-test's model shares). `RtlState` reads the
v registers through `dbg_v_*` and virtualization state through `dbg_virt`.
`readMemory` (used to resync memory after an SC) translates by walking the
Sv39 tables (and two-stage VS/G Sv39 + Sv39x4 tables for guests, with MPRV
and MPV applied) itself, without permission checks.

## Git

Commit straight to `main`; do not create a branch first.

## Style

Comments carry the reasoning, not the mechanics: they say which spec rule
forces a piece of code, or why a case that looks wrong is right. Match that —
a comment restating what the line does is noise here.
