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
make lint                  # no RTL yet, prints a placeholder
make obj_dir/machine       # the bootable platform's front end, debug build
make release               # obj_dir/release/machine: -O3 -flto, own objects
make pgo                   # obj_dir/pgo/machine: release + PGO trained on a Linux boot
make dtb                   # dts/riscvalhalla.dts -> obj_dir/riscvalhalla.dtb
make boot [KERNEL=Image]   # boot boot/fw_jump.bin (gitignored) on the release build
linux/build.sh             # build boot/Image + boot/vmlinux (on macOS, in Docker)
make boot KERNEL=boot/Image
make cosim                 # obj_dir/cosim/{simulate,machine}: --cosim checks against Spike
make cosim-tests           # the same, less the unit tests, every step checked against Spike
make hyp-tests             # riscv-hyp-tests alone (cosim-hyp-tests: against Spike)
make zimt-tests            # Zimt (memory tagging): unit tests and the bare-metal test
make zimt-bench            # the tagging allocator's benchmark, with and without --zimt
make zimt-overhead         # what tagging costs: zimt_bench and riscv-tests' benchmarks, off and on
tools/zimt-overhead.py --boot      # the same for Linux to its prompt: plain, --zimt, KASAN
make cosim-zimt-tests      # both bare-metal Zimt programs against Spike
make pmm-tests             # pointer masking: unit tests and the bare-metal Smnpm/Smmpm test
make cosim-pmm-tests       # the bare-metal test against Spike
linux/build-opensbi.sh     # boot/fw_jump-zimt.bin: OpenSBI with mstateen0.C (Zimt)
make boot-zimt KERNEL=boot/Image  # --zimt, its device tree and that firmware; `mtag` at the prompt
KASAN=1 linux/build.sh     # boot/Image-kasan: hardware tag-based KASAN, its KUnit tests at boot
KASAN=1 linux/build-opensbi.sh    # boot/fw_jump-kasan.bin: also S-mode tagging on
make boot-kasan            # those two, --zimt; the KUnit results print before the prompt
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
./obj_dir/machine -v --stop-at "Type help." ...     # stop (exit 0) at init's prompt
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
`~/riscv/sail/sail-riscv-Mac-arm64/bin` and are pinned into `env.PATH` in the
gitignored `.claude/settings.local.json`; a `compiler_exe executable not found`
error is a PATH gap, not a missing toolchain.

Submodules must be initialized first: `git submodule update --init --recursive`.

## Architecture

An RV64 interpreting simulator in C++20. RTL is intended but not yet present.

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
- `src/platform.{h,cpp}` — `Platform`, a bootable machine: RAM at
  `0x80000000`, the test finisher (`sifive,test0`) at `0x100000`, the CLINT
  at `0x2000000`, the PLIC at `0xc000000` and the UART at `0x10000000` on
  PLIC source 10, matching QEMU's virt board so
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
  Ubuntu 24.04 image it builds (`riscvalhalla-linux-build`), with the
  checkout at `/repo` and the work directory in the `riscvalhalla-linux`
  volume: macOS's case-insensitive filesystem cannot hold a kernel tree, so
  only the two outputs land in the checkout, and source paths in vmlinux's
  DWARF are `/work/linux-<version>/...`. The kernel is 6.18.66 (LTS;
  Ryan moved it from 6.8.12 on 2026-12-05 for user pointer masking, new in
  6.13), with `linux/patches/*.patch` applied in order: the tree keeps a
  copy of what it was given and swaps a changed set in by reverting the
  old, last patch first (they touch the same files). `KASAN=1` builds in
  its own directory (`build-kasan` in the volume) with `linux/kasan.config`
  added, to `boot/Image-kasan`. Tested with Ubuntu 24.04's riscv64-linux-gnu-gcc 13.3. Linux reaches the shell in
  20-40M steps, and `poweroff` ends the run with status 0. With F, D and
  `CONFIG_FPU`, a full lp64d userland (BusyBox on a distribution libc) can
  run; what is missing is only a way to get one into the initramfs.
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
(traps on a line of their own), which is what `--commit-log` writes. An RTL
testbench is meant to fill the same `Commit` from its RVFI port and
implement `ArchState` (whole register files, CSRs, memory reads) over its
own state, and so reuse both the log and the checker unchanged.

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
  tinfo, tdata3, the contexts, dcsr/dpc/dscratch), so Spike traps
  on them as the hart does. OpenSBI probes several.
- `tolerated()` lists WARL bits the two choose differently (stateen bits
  Spike keeps writable, medeleg bits 0 and 18, reserved xtvec modes, misa
  being writable in Spike, tdata2 as plain storage on the hart, FS going
  Dirty in Spike on any FP instruction that could set fflags, and
  mhpmevent's selector, 32 bits on the hart and in sail, 56 in Spike). A difference
  only there is not reported, and Spike is given the hart's bits before the
  next step.
- `reservedField()`: a CSR instruction writing a reserved value to
  mstatus.MPP (0b10) or a PMM field (0b01, in senvcfg, henvcfg, menvcfg,
  mseccfg or hstatus.HUPMM) leaves the old value in sail and the hart, but
  U or 0b00 in Spike. Only after such a write, and only in that field, the
  difference is not reported and Spike gets the hart's value at once,
  after the step: aligned before the next step, as `tolerated()`'s bits
  are, the hart's value is already the one after it, so a CSR read in the
  step (or a trap's or xRET's MPP) would see the wrong one.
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
`sstateen0` therefore holds nothing either, which leaves SE1-3 nothing to
enable: `mstateen1-3` are read-only zero, as sail's legalizers make them,
so `sstateen1-3` trap below M whatever M-mode writes. Below M,
`Csrs::checkGates` refuses `sstateenN` without mstateenN.SE and
`senvcfg` without mstateen0.ENVCFG; both reset clear, so S-mode reaches
`senvcfg` only once M opts in (OpenSBI does, finding `mstateen0` by
probing it, and lists `smstateen` in its banner). The gate is on the CSR
alone: the CBO checks still read `senvcfg`'s bits. H's `hstateen0-3` hold
what `mstateen0-3` allow (SE0 and ENVCFG in 0); `henvcfg` needs
mstateen0.ENVCFG, and from a guest `sstateenN` and `senvcfg` also need
hstateen's bit, whose absence there is a virtual instruction. The DUT yaml needs
`MSTATEEN_ENVCFG_TYPE: rw`. `tests/stateen.cpp` covers the masks and gates.

Pointer masking: Ssnpm (and with it Supm, which on a hart with S asks
for nothing more), Smnpm and Smmpm. A PMM field (bits 33:32) masks the
upper 7 (0b10) or 16 (0b11) bits of every data address of one mode:
`senvcfg.PMM` U's (and VU's), `henvcfg.PMM` VS's, `menvcfg.PMM` S/HS's
(Smnpm) and `mseccfg.PMM` M's own (Smmpm; `mseccfg` holds nothing else,
since Smepmp, Zkr and Zicfilp are absent). 0b01 is reserved and a write of
it keeps the old field, as sail's legalizer does (Spike writes 0b00).
`Hart::maskAddress` applies it at the top of `load`, `store` and both CBO
paths, and the AMO case masks rs1 up front so LR/SC's reservation and an
AMO's misaligned tval see the masked address. It is idempotent, which is
what makes masking twice harmless. Which field applies is chosen as
Spike's `get_pmlen` does, by the access's privilege (MPRV's MPP counts;
`hstatus.HUPMM` for an HLV/HSV from U); below M, MXR turns it off, but not
in M; HLVX, fetches and page-table reads never see it, and every fault
names the masked address. Under Sv39 the kept bits are sign-extended, so a
tagged upper-half pointer is canonical once masked and PMLEN 16 still
leaves bits 47:39 to the canonical check; under Bare, and always in M,
they are zero-extended. The common path pays one test, `pmmActive`: the
OR of the five fields (mseccfg's and menvcfg's joined it with Smnpm and
Smmpm, at no measurable cost). riscv-arch-test has no pointer-masking
tests (the S group's CSR walk only checks PMM never reads 0b01);
`tests/ssnpm.cpp` covers all three, and `tests/pmm/pmm_test.S` runs M's
and S's masking bare metal, on the hart and against Spike. The 6.18
kernel turns U's on for a process through `PR_SET_TAGGED_ADDR_CTRL`
(probing senvcfg.PMM for PMLEN 7 and 16); it never masks S's own.

Zimt, memory tagging, is optional (`--zimt` on `simulate` and `machine`,
`Hart::enableZimt` before the hart runs) and off by default: it follows
the RISC-V memory-tagging task group's draft (riscv/riscv-memory-tagging,
read on 2026-12-04), which nothing ratified yet, and off, the arch tests
see senvcfg and mstateen0 exactly as sail does. It is claimed nowhere (not
the device tree, `sail.json`, the DUT yaml or `COSIM_DEFAULT_ISA`). What is
implemented is the draft's U-mode and S-mode: Zimt with Svatag's tag table,
4-bit tags, precise faults only (the draft dropped async). Ryan chose all
four of those, and later S-mode for the kernel's own memory (with Smnpm).

- `senvcfg.MT_MODE` (bits 35:34): 0b10 turns tagging on for U-mode, 0b11
  (7-bit tags) and the reserved 0b01 keep the field. Tagging also needs
  pointer masking on (`senvcfg.PMM`), and is off wherever masking is
  (MXR, M, a guest, HLV/HSV); MPRV with MPP=U is checked (the draft's
  `mstatus.MTAG_I` opt-out is not implemented). mseccfg/henvcfg's
  MT_MODE, `hstatus.VUMT_MODE` and Smvatag are not implemented.
- `menvcfg.MT_MODE` does the same for S-mode, with `menvcfg.PMM`
  (`Hart::tagPriv` picks the mode; `tagS` says which table the current
  check uses). S has its own table base `svitts` (0x5c3) and exclusion
  mask `menvmtagexclude0/1` (0x7c0/0x7c1, M-mode CSRs as the draft has
  them). Under Sv39 S's table spans the tags of the upper half,
  [2^64 - 2^38, 2^64). S's accesses to user (PTE_U) pages are never
  checked; MPRV with MPP=S is S's.
- The draft has no match-all tag, and Linux's hardware tag-based KASAN
  needs one (a native kernel pointer, its top bits all ones, carries tag
  0xF). `mtagcfg` (0x7c2, custom M-mode, riscvalhalla's alone) bit 0
  STCMA makes an untagged S-mode pointer match every memory tag, as Arm's
  TCMA1 and TCMA0: one whose tag bits are what masking extends the
  address with, 0xF for a kernel address under Sv39 and 0 under Bare
  (where the kernel starts, and where every access is checked). It is off
  at reset and checked first in `compareTags`, so dropping it is one line
  there and the CSR. Ryan chose this over the strict draft (2026-12-05).
  Bit 1, STCD, turns S-mode's checks off while leaving the tag
  instructions working (Arm's TCF = None), for the firmware call below.
- A pointer's tag is bits 63:60. Each 16-byte chunk has a 4-bit tag in
  U-mode's virtually indexed tag table, two to a byte (the even chunk in
  the low nibble), at `svittu + (va >> 5)`, read through U-mode's own
  translation: a fault there is a load page or access fault naming the
  tag's address (settag's is a store's).
- The draft leaves CSR numbers and the stateen bit open, so `svittu` (0x5c0,
  4 KiB aligned), `senvmtagexclude0` (0x5c1, bits 15:0, a write excluding
  all 16 keeps the old mask) and `senvmtagexclude1` (0x5c2, zero) are
  custom S-mode CSRs behind `mstateen0.C`, which is writable only with
  Zimt. It also leaves MTAG's PTE bit open: it is RSW bit 9 (`PTE_MTAG`),
  which sail and Spike ignore, so a tagged page is no reserved-bit fault
  anywhere.
- Checked: U-mode's loads, stores, AMOs (once, at the first access, with
  the tag rs1 carried: `maskAmoAddress` keeps it) and CBO.ZERO (all four
  chunks), vector elements one by one, each chunk an access touches.
  Under Sv39 only a tagged-data page (MTAG, not X) is checked, over both
  pages if an access straddles onto one; under Bare everything is. Never
  checked: an access based on sp (rs1 = x2, or C.*SP), or one made by code
  on a tag-check-exempt page (MTAG and X). A mismatch is a software-check
  exception (cause 18) with tval 4. Before any of that, an access
  overlapping the table is an access fault: under Sv39 the table spans
  the tags of [0, 2^38) (8 GiB from svittu; S's, see above), under Bare the tags of RAM,
  lowest byte to highest (the draft leaves Bare to the implementation).
- The instructions are Zimop's MOP.RR.0/1 with rs2's top bit clear and
  its low four bits an immediate: `settag rs1, #n` (MOP.RR.0, rd = 0) tags
  chunks 0..n; on MOP.RR.1, rd = 0 is `checktag rs1, #n` (always checks,
  whatever the pages say), rs1 = 0 and imm = 0 is `gentag rd` (a tag the
  exclusion mask allows, from a fixed-seed xorshift so runs repeat), and
  imm != 0 is `addtag rd, rs1, #imm`. With tagging off (Zimt present) they
  are MOPs, but addtag copies rs1; without Zimt every one writes 0.
  `executeZimt` sorts them out; `src/zimt.cpp` holds all of it.
- Cost: nothing is added to the common load/store path. `load` and
  `store` branch on the same PMM test as before (`pmmActive`) to
  `loadChecked`/`storeChecked`, so nothing that can change the hart joins
  the fast path. zimt.cpp must not call the interpreter's hot helpers that
  LTO inlines because they have one caller: calling `fetchInstr` from
  `checkAddressSlow` cost the PGO build 10% (115 to 103 MIPS), which is
  why it reads the instruction with `debugRead`. Measured on the 40M-step
  Linux boot (2026-12-04): release 64-65 MIPS before and after (within
  1%), PGO 115-116 both.
- `tests/zimt.cpp` covers the CSRs, the instructions on, off and absent,
  what is and is not checked, and the table's faults. `tests/zimt/` is a
  bare-metal runtime (M-mode turns tagging on with satp Bare, puts the
  table at the top of RAM, runs main in U-mode and counts and skips tag
  faults), a tagging allocator (`tagalloc.c`: a fresh nonzero tag per
  block, tag 0 for headers and freed memory, checktag on free), a directed
  test (`zimt_test.c`) and a benchmark (`zimt_bench.c`), all run with
  `--zimt --ram 8`. simulate's report adds `zimt:` lines of
  `Hart::tagStats` (`tagStatsReport`: checked accesses, tag loads and
  stores, mismatches; accesses made with tagging on and those sp-based or
  on untagged pages; Zimt instructions run; S-mode's share; tag-table
  pages written), as does machine's `-v`. Every count sits on Zimt's own
  paths, so a run without --zimt pays nothing (release Linux boot 65.3-65.6
  MIPS before them, 65.2-65.4 after).
- Overhead (`make zimt-overhead`, `tools/zimt-overhead.py --boot`, measured
  2026-12-05 on the release builds). `obj_dir/release/simulate` exists for
  it. `tests/zimt/bmark` builds riscv-tests' integer benchmarks on the
  Zimt runtime (main renamed `bench_main`, run `BMARK_REPS_*` times; spmv
  and mm need soft float, which will not link at 0x80000000); they carry
  no tags, so under --zimt every non-sp access is checked against tag 0.
  zimt_bench is also built with `-DZIMT_NOTAG`, an allocator with no
  tagging instructions, the baseline for its instruction counts.
  - Instructions: the tagging allocator adds 51% to zimt_bench's churn and
    67% to its tree (settag per chunk dominates: 494K settags for 841K
    chunks); untagged code adds none. Linux's KASAN kernel goes from 74.8M
    instructions to the prompt with kasan=off to 109.6M on (+47%; 106K
    settags, 712K chunks). The KASAN kernel's config (ftrace, frame
    pointers, KUnit) alone is 3.5x the plain kernel's 21.4M; its KUnit
    suite makes 321M.
  - Tag traffic: no tag cache is modeled, so every checked access reads
    one tag byte (two if it straddles chunks, which none of the benchmarks
    did): 0.74-1.0 tag reads per U data access for the benchmarks (sp-based
    ones go unchecked: 26% of towers', 12% of Dhrystone's), 0.59 reads and
    0.31 writes for zimt_bench. The KASAN boot checks 10.2M S accesses but
    reads only 2.2M tags: native kernel pointers match all (STCMA).
  - Storage: a tag byte per 32 bytes, 3.1%. The bare-metal table is fixed
    (RAM/32 at its top); zimt_bench wrote 12 KiB of it. KASAN reserves
    RAM/32 (4 MiB of 128) and wrote 132 KiB of it by the prompt; a Linux
    process's table is 8 GiB of MAP_NORESERVE, paid for as it is touched.
  - Simulator speed: --zimt with tagging never turned on costs nothing
    (65.3 MIPS either way). On, every access takes `checkAddressSlow`
    (re-reading the instruction for its base register, the table bounds,
    the tag): the U-mode benchmarks drop 1.5-1.7x (about 49 to 31 MIPS on
    simulate), multiply (0.02 accesses per instruction) not at all; the
    KASAN kernel runs 68.2 MIPS without Zimt and 39.9 with S-mode tagging
    on even under kasan=off, where STCMA skips every tag read, so the cost
    is the slow path itself, not the tag loads.
- Cosim: Spike has no Zimt, so `resyncable()` takes the four MOPs, a
  tag-check fault (whose access Spike makes; a store it made is undone
  from the hart's memory, read as the trapping step's privilege
  translated it, since stock OpenSBI does not delegate cause 18 and the
  hart is in M by then), and CSR instructions naming Zimt's CSRs; a
  settag's table bytes are copied into Spike. A U-mode load or store
  page or access fault whose tval is in the tag table (the tag of an
  access Spike makes without one; Linux fills the table's pages in that
  way) is resynced the same way (`isTagTableFault`, U's table or S's by
  the trap's privilege). `tolerated()` lets senvcfg and menvcfg's
  MT_MODE differ. Under pointer masking the hart logs a store's
  masked address and Spike the address as given, so while any PMM field
  is on, a hart store at Spike's address masked to PMLEN 7 or 16 (either
  extension) is the same store.
- GDB: no RISC-V gdb speaks memory tags (the packets are AArch64's), so
  `monitor tags ADDR [LEN]` prints each chunk's tag (from the current
  mode's table, svitts in S, through its translation, ADDR's tag bits
  ignored) and `monitor zimt` the
  state and counts (`tests/gdbstub.cpp`).
- Linux (`linux/patches/0001-riscv-zimt-memory-tagging.patch`, on 6.18,
  `CONFIG_RISCV_ISA_ZIMT`) uses it for user programs with arm64 MTE's
  ABI. It goes by "zimt" in the device tree, which only
  `obj_dir/riscvalhalla-zimt.dtb` names (the Makefile adds zimt and
  svatag to the default tree), and probes MT_MODE for 4-bit tags.
  `prctl(PR_SET_TAGGED_ADDR_CTRL)` with the tagged address ABI and
  `PR_MTE_TCF_SYNC` sets senvcfg.MT_MODE for the thread, with
  `PR_MTE_TAG_MASK`'s inverse as senvmtagexclude0 (async is refused); on a
  process's first enable the kernel maps its tag table, TASK_SIZE >> 5
  bytes (8 GiB) of `MAP_NORESERVE` anonymous memory, as svittu. Because
  Svatag keeps tags by virtual address in the process's own memory, swap,
  fork, the zero page and page migration need nothing: only mremap leaves
  tags behind at the old address. `PROT_MTE` (0x20, as arm64) on an
  anonymous or shmem mapping sets VM_MTE, which `vm_get_page_prot` turns
  into the PTE's MTAG bit (`_PAGE_MTAG`, RSW bit 9, kept out of
  `_PAGE_CHG_MASK` so mprotect can change it). A software-check exception
  (cause 18, a new vector entry) with stval 4 from U is SIGSEGV
  `SEGV_MTESERR`, si_addr decoded from the instruction (base register +
  offset, tag included). svittu, the exclusion mask and envcfg switch with
  the thread; exec turns tagging off. S needs mstateen0.C, which stock
  OpenSBI keeps but never sets, so `linux/build-opensbi.sh` builds
  1.5.1's generic fw_jump with `linux/opensbi/*.patch` as
  `boot/fw_jump-zimt.bin`. `linux/init.c`'s `mtag` command checks it
  end to end: prctl read-back, gentag, in-bounds use, overflow and
  wrong-tag faults with their si_code and si_addr, a tagged buffer passed
  to write(), tags across fork, plain memory unchecked until
  mprotect(PROT_MTE), use after free, and a 3000-allocation churn.
- The kernel's own memory (`linux/patches/0002-riscv-zimt-kasan-hw-tags.patch`,
  `CONFIG_KASAN_HW_TAGS`, `KASAN=1 linux/build.sh`): hardware tag-based
  KASAN, arm64 MTE's port redone for Zimt. A kernel pointer's tag is bits
  63:60 and KASAN's tag byte 0xF0 | it, so native pointers carry 0xFF
  (`__tag_set`/`__tag_reset`/`__tag_get` in page.h; `__pa`,
  `virt_addr_valid` and `page_to_virt` know tags). S-mode tagging is the
  firmware's to turn on (menvcfg is M's): `linux/opensbi/kasan/*.patch`,
  built by `KASAN=1 linux/build-opensbi.sh`, probes MT_MODE and sets it
  with PMM = PMLEN 7, mtagcfg.STCMA and menvmtagexclude0 = 0xC000 (KASAN
  reserves 0xE and 0xF; `mte_get_random_tag` retries past them anyway).
  The linear map is the only tagged-data memory (MTAG in
  `create_linear_mapping_range`, from the start, harmless with tagging
  off: native pointers match all). `arch/riscv/mm/kasan_hw_tags.c` probes
  S-mode tagging with addtag, backs the linear map's tags (RAM/32,
  4 MiB at 128 MiB) and maps them with 2 MiB pages where generic KASAN's
  shadow would be (S's 8 GiB span starts at KASAN_SHADOW_START), sets
  svitts, and reads tags back through the backing's linear-map alias,
  since Svatag faults regular accesses to the span and Zimt has no
  load-tag instruction. Sv39 only. vmalloc tagging is turned off
  (vmalloc pages are not MTAG, so it would check nothing), though 6.18
  needs `CONFIG_KASAN_VMALLOC` to build HW_TAGS at all; slabs align to
  16 (`ARCH_SLAB_MINALIGN`). A tag mismatch in the kernel is a
  `kasan_report`, then checks off and the access retried, as arm64 does:
  S can't write mtagcfg, so `linux/opensbi/kasan/0002-*` adds an SBI call
  in the experimental space (EID 0x085A4D54, function 0, a0 = on) that
  sets or clears STCD, and `mte_enable_kernel_sync` (KASAN's tests call
  it after each expected fault) turns them back on. On a firmware without
  that call the faulting access alone goes unchecked: emulated through the
  untagged pointer (integer loads, stores, AMOs, checktag) or else its
  base register made native (LR, whose reservation cannot survive the
  trap, FP, vector); kasan_atomics then fails, as its pointer stays
  native after its first LR/SC cmpxchg. `make boot-kasan` runs KASAN's
  KUnit suite at boot: 60 pass and 16 skip (generic-mode, stack, Clang or
  SLUB_RCU_DEBUG tests). The same, to the prompt, in lockstep with Spike:
  0 mismatches (about 45 minutes).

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
tests. The kernel config has no `RISCV_ISA_V`, so the boot never uses V.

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
Zihintntl, Zihintpause, Zihpm, and M/S/U mode with PMP (16 entries), Sv39 (16-bit ASIDs), Svbare, Svade, Svinval, Svpbmt, Smstateen, Sscofpmf, Ssnpm (so Supm), Smnpm, Smmpm, Ssstateen and Sstc, and H with the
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

## Git

Commit straight to `main`; do not create a branch first.

## Style

Comments carry the reasoning, not the mechanics: they say which spec rule
forces a piece of code, or why a case that looks wrong is right. Match that —
a comment restating what the line does is noise here.
