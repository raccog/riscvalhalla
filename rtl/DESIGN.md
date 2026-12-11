# RTL Design Choices

This document explains the architectural, microarchitectural, FPGA-timing,
and verification choices behind the SystemVerilog implementation in `rtl/`.
It covers the hart (`rtl/core.sv`), its execution units, the SoC
(`rtl/soc.sv`), the memory subsystem (`rtl/mem/`), and the Digilent Nexys
A7-100T FPGA build (`rtl/fpga/`).

---

## 1. Goals and Constraints

The RTL implementation is shaped by three constraints that pull against one
another:

1. **Lockstep architectural equivalence with Spike.** Every instruction
   retired by the core is compared step-by-step against Spike (`riscv-isa-sim`)
   through the same `Commit` / `Cosim` checker used by the C++ simulator.
   Microarchitectural shortcuts that break precise traps, CSR visibility, or
   memory ordering are rejected up front.
2. **Artix-7 A100T budget at ~50 MHz.** The target FPGA is the Digilent
   Nexys A7-100T (`xc7a100tcsg324-1`: 63,400 LUTs, 135 RAMB36s, 240 DSP48s).
   The core must fit alongside split 32 KiB 2-way I/D caches (with 512 B L0
   LUTRAM filter caches), boot ROM, peripherals (CLINT, PLIC, UART, SPI,
   RMII Ethernet), and a DDR2 memory controller (LiteDRAM), while closing
   timing at 48 MHz on the board (and placing at ≥50 MHz in openXC7's
   `nextpnr` during rapid iteration).
3. **Full RVA23U64/S64 + H + V Linux boot.** The RTL implements
   RV64IMAFDC (Zca, Zcb, Zcd, Zcmop), B (Zba, Zbb, Zbs), Zicond, Zfa,
   Zfhmin, V (VLEN 128, ELEN 64, with Zvbb/Zvkb, Zvfhmin, Zvkt), Zimop,
   Zawrs, Zicbom, Zicboz, Zicbop, Zihintpause, Zihintntl, Zicsr, Zifencei,
   Zicntr, Zihpm, Zkt, M/S/U privilege modes, 16-entry PMP, Sv39 (Svade,
   Svpbmt, Svnapot, Svinval), Sstc, Sscofpmf, Smstateen/Ssstateen, Ssnpm,
   and H (+ Sha).

The core evolved in stages rather than starting complex:

| Milestone | Microarchitecture | Linux boot CPI (fast bus) | Timing / FPGA status |
|---|---|---|---|
| Milestones 1–9 | Multicycle FSM | ~10.0 | ~9.5 MHz (`nextpnr`) |
| Pipeline + timing | 5-stage in-order (`IF/IA/ID/EX/MEM`) | ~2.5 | 50–59 MHz (`nextpnr`), 48 MHz routed in Vivado |
| 7 stages | 7-stage in-order (`IF/IA/ID/EX/A1/A2/MEM`) | ~1.6 | 50–52 MHz (`nextpnr`) |
| Scalar tuning | + 4-cycle multiplier, load forwarding, return-address stack, split I$/D$ | ~1.56 (~1.42 on system model) | 51–54 MHz (`nextpnr`), 48 MHz in Vivado (WNS +0.704 ns, ~39.5k LUTs) |
| Current (`core.sv`) | + H (+ Sha), V (`vpu.sv`), SPI microSD & LiteEth RMII MAC | ~1.56 | 48 MHz closed in Vivado on Nexys A7 (Linux, KVM guest, `/vtest` verified) |

---

## 2. Core Contract and Verification Boundary

`rtl/core.sv` defines a strict port contract and forbids hierarchical
peeking by the testbench (`rtl/tb/tb.cpp`):

- **Two valid/ready physical-address buses (`imem_*`, `dmem_*`)** with
  in-order responses and no response back-pressure. Keeping translation
  inside the core and exposing a simple request/response bus lets the same
  core plug into the bare Verilator memory model, the cached system model
  (`rtl/mem/system.sv`), and LiteDRAM (`rtl/fpga/nexys_a7.sv`).
- **RVFI retirement port (`rvfi_*`, including `rvfi_virt` and `rvfi_vst_*`)**
  plus **combinational debug ports (`dbg_x_*`, `dbg_f_*`, `dbg_v_*`,
  `dbg_csr_*`, `dbg_priv`, `dbg_virt`)**. Every step—whether a retired
  instruction, a synchronous exception, or an asynchronous interrupt—raises
  `rvfi_valid` for one cycle once all architectural state has committed at the
  clock edge. Vector stores stream element-by-element on `rvfi_vst_*` ahead of
  the step's RVFI record. Treating an interrupt as a step of its own matches
  the C++ simulator's `Commit` record directly.
- **Sampled interrupt reporting (`rvfi_irq`)** and **SoC device snooping
  (`io_*` in `rtl/soc.sv`)**. Rather than trying to keep Spike's internal
  cycle count in lockstep with pipeline stalls, the core reports the exact
  interrupt lines each step sampled, and `soc.sv` reports each MMIO access
  as it completes. The testbench hands those values to Spike before/during
  each step, so memory latency, cache misses, and bus stalls never cause
  false divergences.

Because the testbench depends only on this interface, the core was
rewritten from multicycle to 5-stage and then to 7-stage without changing
the verification harness.

---

## 3. Seven-Stage In-Order Pipeline

```
IF ──► IA ──► ID ──► EX ──► A1 ──► A2 ──► MEM (commit)
```

### Stage responsibilities

- **IF (Instruction Fetch)**: Requests 32-bit aligned words into a
  4-entry fetch queue (`FQ_DEPTH = 4`). Rather than translating and
  PMP-checking every word on the critical path, IF caches the active 4 KiB
  page's ITLB translation and whole-page PMP verdict and only re-checks
  when crossing a page boundary (or per-word on pages split by PMP).
- **IA (Instruction Align)**: Extracts 16-bit and 32-bit instructions from
  the fetch queue, handling 32-bit instructions straddling a 4-byte word
  boundary. Fetch faults (bus error, PMP, or page fault) ride alongside
  each queued word so an unused halfword past a branch or at the end of RAM
  never faults, while a fault on the upper half of a straddling 32-bit
  instruction reports `mtval = pc + 2`.
- **ID (Decode & Register Read)**: Expands 16-bit compressed encodings
  (C, Zcb, Zcd, Zcmop) to their 32-bit equivalents in `rtl/rvc_expand.sv`
  before `rtl/decode.sv`, so compressed instructions add zero datapath
  logic; the original 16 bits are retained for `mtval` and `rvfi_insn`.
  ID reads the register files (with retiring-step bypass) and performs
  static branch prediction: JALs and backward conditional branches are
  predicted taken, redirecting IF immediately. Returns (a JALR through x1
  or x5 with no offset) are predicted from an 8-entry return-address
  stack, pushed and popped by the link-register hints; the stack is
  written a cycle later from EX's registers, keeping its write enables off
  EX's redirect path.
- **EX (Execute)**: Runs the combinational ALU (`rtl/alu.sv`), resolves
  branches/jumps (redirecting IF on mispredicts and JALR), computes
  effective addresses (including Ssnpm pointer masking), checks CSR
  existence/privilege/virtual-instruction legality (including H's `VTVM`,
  `VTSR`, `VTW`, `henvcfg`, `hcounteren`, and `hstateen` gates), and runs the
  stall-in-place multicycle units (`rtl/muldiv.sv` and `rtl/fpu.sv`). Both
  multicycle units accept a `kill` signal so an older flush in MEM abandons
  them immediately; EX also holds off starting new `muldiv`/`fpu` work while
  MEM owns them for a vector step.
- **A1 (Address 1 — DTLB)**: Looks up plain, non-page-crossing loads and
  stores in the DTLB and registers the physical address. A plain RAM load
  whose physical address needs no DTLB compare (translation off, or the
  page of the last DTLB hit, kept in `lp_*`) is issued onto `dmem_*` from
  here, a cycle earlier than A2 would.
- **A2 (Address 2 — PMP & Speculative Load)**: Checks PMP on the registered
  physical address from A1. In parallel, a plain load targeting RAM that A1
  did not already send
  (`>= 0x8000_0000`) is issued speculatively onto `dmem_*` before PMP
  resolves, provided no older store or walker transaction is using the bus.
  PMP's verdict decides only whether MEM consumes the response or falls
  back to the slow path (`M_NEW`), keeping PMP off the data-bus request
  timing path.
- **MEM (Commit & Slow Path)**: Holds the oldest unretired instruction.
  All non-speculative side effects happen here:
  - Interrupt decisions (in an instruction's first cycle in MEM).
  - Synchronous exceptions and trap entry (`M_FIN` retires check-driven
    faults one cycle after they are decided).
  - Plain speculative loads arriving in `M_SPEC` retire as their response
    returns.
  - Plain RAM stores settled by A1/A2 below `ram_top` are **posted**: they
    retire as soon as the bus accepts the request and their write response
    is dropped (valid because RAM below `ram_top` is guaranteed hole-free
    and cannot bus-error).
  - Vector instructions (`OP-V` and vector loads/stores) run in `M_VEC`
    through `rtl/vpu.sv`, borrowing EX's `muldiv`/`fpu` and handing each
    element's memory access to MEM's `M_XL → M_CHK → M_REQ → M_WAIT` path.
  - Everything else—DTLB misses/page walks, page-crossing accesses,
    devices, hypervisor loads/stores (`HLV`/`HLVX`/`HSV`), atomics
    (`LR`/`SC`/`AMO`), CBOs, and CSRs—runs through MEM's non-speculative
    FSM (`M_NEW → M_XL → M_WALK → M_CHK → M_REQ → M_WAIT → M_AMO_ST →
    M_AMO_ST_WAIT`, `M_CSR`, `M_VEC`, `M_FIN`).

### Why A1 and A2 exist

Profiling the 5-stage pipeline (`--profile` on `rtl/tb/tb.cpp`) showed
loads and stores averaging ~4 cycles each in MEM (DTLB, PMP, request,
response). Splitting DTLB (`A1`) and PMP + speculative RAM load launch
(`A2`) ahead of MEM overlapped address translation, protection checks, and
RAM read latency with pipeline flow, cutting CPI from ~2.5 to ~1.6 across
both `RTL_TESTS` and a full Linux boot without lengthening the critical
path.

### Forwarding and hazard policy

- **Forwarding**: EX forwards results from A1, A2, and MEM (youngest
  first), **only for results produced in EX** (ALU, muldiv, FPU).
- **No forwarding from MEM-produced results**: Values produced inside MEM
  itself (loads, atomics, CSR reads) are not forwarded back to EX; a
  dependent instruction waits in EX until the value lands in the register
  file (or bypasses through ID on the retire edge). This avoids routing the
  64-bit data-bus response and CSR read muxes back across the chip into
  EX's ALU and branch comparators. The exception is a load whose response
  arrived while it was still in A1 or A2: it enters MEM with its value
  already extended into a register (`m_ld_fwd`) and is forwarded like an
  EX result, so a load-use stall is two cycles on the fast bus, not three.

### Flushing and `csr_quiet`

Any trap, `MRET`/`SRET`, `FENCE.I`, `SFENCE.VMA`, `HFENCE.*`, `HINVAL.*`,
`WFI`, or CSR write that can alter fetch/decode/execute/translation state
flushes all younger stages and refetches from `pc_wdata`. This invariant
guarantees that earlier stages never evaluate an instruction under stale
`priv`, `virt`, `frm`, `pmm`, `satp`/`vsatp`/`hgatp`, or PMP rules. Because
all vector instructions execute and check legality in MEM, `vset*` requires
no pipeline flush.

However, flushing on *every* CSR access hurt kernel code that frequently
toggles interrupts or reads scratch/epc registers. `core.sv` therefore
marks safe CSR operations as `csr_quiet` (no flush):
- Pure CSR reads.
- Writes to `xscratch`, `xepc`, `xcause`, `xtval`, and `fflags`.
- Writes to `mie`, `sie`, `mip`, `sip`, or writes to `mstatus`/`sstatus`
  that modify only `MIE`, `SIE`, `MPIE`, and `SPIE`.

Because those bits affect only the interrupt check performed in MEM,
younger instructions already in the pipeline remain valid.

---

## 4. Virtual Memory (Sv39 / Two-Stage H) and PMP

### TLBs and hardware walker (`rtl/tlb.sv`, `rtl/core.sv`)

- **Organization**: Separate 16-entry `ITLB` and `DTLB`, fully associative,
  round-robin replacement (overwriting an existing matching entry so an
  address never hits twice).
- **Leaves only, live permission re-check**: TLBs store only valid leaf
  translations (4 KiB, 2 MiB, or 1 GiB) with `{D, A, U, X, W, R}`, never
  faults. Every hit re-checks permissions live against current privilege,
  `SUM`, and `MXR`. A permission failure falls back to a full page walk
  rather than faulting directly from the TLB. This puts all fault logic in
  one place and ensures that a PTE updated by software (e.g., setting A/D
  under Svade) takes effect without requiring an `SFENCE.VMA`.
- **Two-stage translation (H)**: A guest access (`V = 1`, `HLV`/`HLVX`/`HSV`,
  or `MPRV` with `MPV = 1`) walks VS-stage via `vsatp` (Sv39) and G-stage via
  `hgatp` (Sv39x4, 11-bit root index) for every guest physical address—both
  each VS-stage PTE read (`wk_g → wk_direct`) and the final guest physical
  address. G-stage leaves require `U = 1` (and `R`+`W` on stores; only
  `mstatus.MXR` applies), and any GPA past 41 bits or invalid G-stage PTE
  raises a guest-page fault (causes 20, 21, 23) with `htval`/`mtval2 = GPA >> 2`
  (and `htinst`/`mtinst = 0x3000` on an implicit VS-stage PTE read fault).
  Guest TLB entries are tagged with `virt`, always cached at 4 KiB
  granularity mapping VA straight to host PA, and retain both VS-stage
  (`perm`) and G-stage (`gperm`) leaf bits so hits re-check both stages live.
  `HLV`, `HLVX`, and `HSV` bypass the DTLB and walk directly from MEM at
  `hstatus.SPVP` (`HLVX` requiring `X` in both stages and PMP).
- **No ASID, VMID, or G-bit tagging**: `satp`/`vsatp` store 16-bit ASIDs and
  `hgatp` stores a 14-bit VMID for software compatibility, but the RTL TLBs
  flush completely on any write to `satp`/`vsatp`/`hgatp` and on any
  `SFENCE.VMA`, `SINVAL.VMA`, `HFENCE.*`, or `HINVAL.*`, matching Spike's
  behavior and saving comparator LUTs.
- **Svnapot as 4 KiB entries**: A 64 KiB NAPOT leaf is validated by the
  walker and cached as the walked 4 KiB page (again matching Spike so
  inconsistent PTEs within a 64 KiB block remain faithful).
- **Non-speculative walks**: Data walks run only from MEM. An ITLB miss
  waits until the pipeline behind IF is completely drained (ID, EX, A1, A2,
  MEM empty, no queued instructions, no fetch in flight) before walking.
  This prevents a wrong-path speculative fetch from performing a PTE read
  that could hit a side-effecting MMIO address.
- **Pointer masking (Ssnpm)**: Applies `senvcfg.PMM` in U/VU, `henvcfg.PMM`
  in VS, and `hstatus.HUPMM` for hypervisor loads/stores from U (suppressed
  by `MXR`, sign-extending under translation and zero-extending under Bare).
- **Vivado synthesis note**: In `rtl/tlb.sv`, `covers()` receives each
  entry's fields (`eg`, `ev`, `el`) as explicit arguments rather than indexing
  entry arrays inside the function; indexing inside a function caused Vivado
  to infer parallel-read arrays as RAMs (`Synth 8-4767`) and break TLB hits
  on the board.

### Misaligned, page-crossing, and CBO accesses

Plain loads and stores never raise address-misaligned traps (Zicclsm). Any
access within a single 4 KiB page passes directly onto `dmem_*` (with `size`
1..8). An access crossing a 4 KiB page boundary is split inside MEM into
two pieces—each translated and PMP-checked in order—and for stores both
pieces must pass before either is written. Splitting doubleword-crossing
accesses for the 64-bit cache BRAMs is factored out of the core into
`rtl/mem/dsplit.sv`. For Zicbom/Zicboz (`CBO.CLEAN`/`FLUSH`/`INVAL`/`ZERO`),
MEM translates `x[rs1]` and then PMP-checks the entire 64-byte block (8
doublewords in `CHK`) before writing anything, preventing a 4-byte PMP grain
from being bypassed by `CBO.ZERO`.

### PMP (`rtl/pmp.sv`)

- 16 entries at 4-byte grain (`G = 0`, supporting OFF, TOR, NA4, NAPOT).
- For fetches, `pmp.sv` evaluates both the whole 4 KiB page (`ip_ok`,
  `ip_part`) and individual 4-byte words (`i_ok`). When a page is
  uniformly permitted (`!ip_part`), IF checks PMP once per page; only
  pages split by a PMP region fall back to per-word checks one cycle ahead
  of each fetch request.
- Wide range comparisons use balanced binary trees (`lt`) rather than
  64-bit subtractors so PMP never instantiates long `CARRY4` chains.

---

## 5. Execution Units

### Integer ALU (`rtl/alu.sv`)

Single-cycle combinational execution for RV64I, Zba, Zbb, Zbs, and Zicond.
W-forms share the 64-bit datapath by operating on the low 32 bits and
sign-extending. `clz64`, `ctz64`, and `cpop64` are written explicitly as
6-level reduction trees rather than bit-by-bit loops, preventing synthesis
from inferring 64-level priority chains.

### Multiplier and Divider (`rtl/muldiv.sv`)

- **Constant-time pipelined DSP48 multiplier (Zkt)**: The operands, as
  65-bit two's complement (so signed and unsigned are one case), are cut
  into three 25-bit by four 18-bit signed slices: twelve products, one
  DSP48 each (cycle 0). A carry-save tree of 3:2 compressors, with no
  carry chain, sums them to two rows (cycle 1; signed rows enter with the
  sign bit inverted and one constant row corrects for it); two 64-bit adds
  form the low half and the high half for either carry (cycle 2); the low
  half's carry picks the answer (cycle 3). Every
  `MUL`/`MULH`/`MULHSU`/`MULHU`/`MULW` holds EX for exactly **4 cycles**
  regardless of operand values, satisfying Zkt.
- **No enables anywhere in the multiplier**: Every stage runs each cycle
  on what the one before holds, while EX holds the operands steady; a
  `kill` only stops the count. Gating them with an enable previously
  pulled `start` and `kill` (from MEM's flush cone) into the DSP48 inputs
  and degraded placement timing.
- **Byte-skipping restoring divider**: Division is not covered by Zkt, so
  `muldiv.sv` sheds leading zero bytes from the dividend in one cycle and
  then runs a 1-bit-per-cycle restoring loop (5 to 69 cycles total).
- **Separate sign fix-up cycles (division)**: Signed divide operands are
  negated before computation and results negated afterward in dedicated
  cycles so 64-bit two's-complement carries never stack onto the divider's
  control logic.

### Floating-Point Unit (`rtl/fpu.sv`)

Rather than vendoring an external FPU (e.g., FPnew) or calling softfloat
via DPI, `rtl/fpu.sv` is a self-contained, single-operation multicycle FPU
supporting F, D, Zfa, and Zfhmin:

- **Single unified datapath across H, S, and D**: Operands are unboxed
  (checking RISC-V NaN-boxing) and unpacked into a common 53-bit
  significand (single occupies the top 24 bits, half the top 11). Add,
  subtract, and multiply all reuse the FMA path (`a * 1.0 + c` or
  `a * b + 0`).
- **Exact intermediate, single rounding**: The 53×53 product uses twelve
  24×17 DSP48 multiplies summed over four cycles, then aligns and adds the
  addend in a 110-bit frame (keeping a sticky bit for shifted-out bits).
  All operations feed a single `ROUND` stage that detects tininess *after*
  rounding and packs/NaN-boxes to the destination format. This guarantees
  no double-rounding (notably for `FCVT.H.D`) and eliminates format-specific
  rounding bugs.
- **Timing split on the 110-bit sum**: The 110-bit sum and its magnitude
  negation take separate cycles (14 cycles total for FMA/add/mul, 3–7 for
  converts/compares/FROUND, ~62 for 1-bit/cycle restoring `FDIV`/`FSQRT`).
- **Standalone verification**: `make rtl-fpu-test` (`rtl/tb/fpu_tb.cpp`)
  drives `rtl/fpu.sv` with 1,000,000 weighted corner-case vectors (zeros,
  infinities, sNaN/qNaN, subnormals, overflow/underflow thresholds,
  near-cancelling FMAs, integer saturation boundaries) against Spike's
  softfloat bit-for-bit.

### Vector Processing Unit (`rtl/vpu.sv`, `rtl/vregfile.sv`)

`rtl/vpu.sv` implements RVV 1.0 (`VLEN = 128`, `ELEN = 64`) along with
`Zvbb`/`Zvkb`, `Zvfhmin`, and `Zvkt`, matching `src/vector.cpp` and sail's
architectural choices (tail/inactive elements undisturbed, reserved `vtype`
sets `vill`, nonzero `vstart` illegal on arithmetic, fault-only-first traps
only at element 0):

- **Element-serial execution in MEM (`M_VEC`)**: Decode marks `OP-V` and
  vector loads/stores as `K_VEC` (carrying scalar operands `xs1`, `xs2`,
  `fs1`); all vector legality checks and execution happen in MEM once the
  instruction is oldest. Two fast paths take over what they can do exactly:
  unit-stride loads/stores stream a doubleword per access through MEM's
  VB2/VB3 stages (`V_BURST`), and common integer ops and multiplies below
  e64 go a doubleword of elements per cycle through `rtl/vsimd.sv`
  (`V_SW`); see AGENTS.md. Nothing younger ever depends on vector state, so
  `vset*` needs no pipeline flush. Running elements strictly in order also
  satisfies every spec-allowed destination/source overlap (widening over a
  source's top, narrowing over its bottom, mask results over anything) by
  construction without shadow register copies.
- **Shared execution and memory datapaths**: To stay within the A100T's LUT
  and DSP48 budget, `vpu.sv` borrows EX's `muldiv.sv` and `fpu.sv` one
  element at a time (EX starts nothing while a vector step is in MEM) and
  hands each element's load or store (`mreq`/`mdone`/`msoft`) to MEM's
  ordinary `M_XL → M_CHK → M_REQ → M_WAIT` path. Translation, two-stage H
  walks, PMP, page crossing, and faults are therefore identical to scalar
  accesses: a fault traps with `vstart = elem`, or cuts `vl = elem` for
  fault-only-first loads past element 0 (with `v_cut` gated to active
  `M_VEC` steps so a stale `mcut` flag never traps a following scalar fault).
- **LUTRAM register file (`rtl/vregfile.sv`)**: Stores the 32 128-bit
  registers as 64 doublewords in distributed RAM with three combinational
  read ports (`vs2`, `vs1`/index, `vd` old value) and one bit-masked
  doubleword write port, plus a 64-bit `written` bitmap so registers reset to
  zero without resetting the RAM itself. `v0` is mirrored in flip-flops so
  masked operations can read mask bits alongside three operand reads.
- **Verification**: Verified against the entire `riscv-arch-test` vector
  suite (`Vls*`, `Vx*`, `Zvbb*`, `Zvkb*`, `Zvfhmin`, `SmV`, `SmVF` via
  `make rtl-arch-tests`), randomized Spike-lockstep vector + FP + fault
  programs (`tests/rtl/randvec.py`), directed audit tests
  (`tests/rtl/audit-vec.S`, `vff-scalar.S`, `vff-page.S`), and Linux
  userspace `/vtest` on the Nexys A7.

---

## 6. CSRs, Interrupts, Counters, Hypervisor, and Atomics

- **Two-cycle CSR instructions**: CSR reads happen in `M_NEW` (which is
  also where interrupts are sampled), and writes/retirement happen in
  `M_CSR`. This keeps CSR read-modify-write + WARL legalization + trap
  checks off a single-cycle path.
- **Registered CSR-derived controls**: Because every CSR write that alters
  privilege, virtualization, translation, PMP, trap vectors, or Sstc
  comparison flushes the pipeline (and IF waits one settle cycle,
  `f_settle`), derived values such as `d_priv`, `xl_d`, PMP region masks,
  `xtvec + 1`, and Sstc's `mtime >= stimecmp` compare are registered one
  cycle behind `csr.sv`. No instruction can observe the lag, while `csr.sv`
  is isolated from A1, A2, PMP, and trap-target paths. For Sstc, `STIP` is
  pre-computed for both `time` and `time + 1` (using `time == stimecmp - 1`
  to avoid a second carry chain), selected by `mtime[0]` flipping; H's
  `VSTIP` (`time + htimedelta >= vstimecmp`) adds an extra pipeline stage for
  the adder and registers lookahead compares for `+0`, `+1`, and `+2`.
- **Hypervisor (`H` + `Sha`)**: `csr.sv` holds the virtualization bit `V`
  alongside nominal privilege (`VS`/`VU`), redirects supervisor CSR accesses
  to their `vs*` stand-ins (`valias`) when `V = 1`, and classifies CSR
  accesses in EX into illegal vs. virtual-instruction exceptions (`x_illegal`,
  `x_virtual`). Traps route three ways (`VS` when delegated by both
  `medeleg` and `hedeleg`, or `hideleg` for interrupts; else `HS`; else `M`),
  recording `SPV`/`SPVP`/`MPV`/`GVA` and `htval`/`htinst`/`mtval2`/`mtinst`.
  Interrupts resolve strictly in `M > HS > VS` order (`hvip`, `hideleg`,
  `mideleg` fixed VS/SGEI bits). Adding H cost ~2.6k LUTs and ~1.7k FFs
  (no BRAM or DSP48s), mostly in `csr.sv` and the TLBs' guest tags.
- **Interrupt decoupling and WFI**: Interrupts are sampled once per step on
  entry to MEM (`irq_sample`). Crucially, the interrupt decision feeds *only*
  `retire` and `flush`—not the stage-advance signals (`m_done`, `ps_go`).
  Because a flush overrides every advance, separating the deep interrupt
  logic cone (`priv`, `virt`, `mstatus`, `mie`, `mip`, `mideleg`, `hideleg`)
  from the pipeline-advance fanout saved several nanoseconds on the A100T.
  While `WFI` waits (`sleeping = 1`), A2 is held from entering MEM so
  refetched instructions behind `WFI` cannot retire before wakeup.
- **Atomics (`A`)**: With one hart and no DMA, `AMO*` instructions execute
  as a read, ALU op in MEM, and write over the ordinary `dmem_*` bus—no
  bus-level atomic protocol is needed. `LR`/`SC` maintains a single
  physical doubleword address and access size reservation; `SC` is always
  translated and checked as a store before testing the reservation so a
  faulting `SC` traps even if the reservation would have failed (matching
  Spike). `LR`/`SC` to MMIO (`< 0x8000_0000`) raises an access fault;
  `AMO`s to devices are permitted.
- **Counters (`rtl/counters.sv`)**: Implements `mcycle`, `minstret`,
  29 programmable 64-bit `mhpmcounter3..31` (events 1 = cycles, 2 =
  instructions), `mcounteren`/`scounteren`/`hcounteren`, mode inhibits
  (`MINH`/`SINH`/`UINH`/`VSINH`/`VUINH`), `scountovf`, and Sscofpmf overflow
  (`OF` + `LCOFIP`).

---

## 7. Artix-7 A100T Timing Strategy

Early synthesis of the multicycle core placed at ~9.5 MHz in openXC7's
`nextpnr`. Reaching and holding ~50 MHz on the 7-stage core rests on seven
concrete rules that should be preserved in future edits:

1. **Drive external buses from registers.** Fetch addresses come from
   registered `fpc` + cached page translation/PMP; data requests come
   either from `M_REQ` registers or A2's registered A1 translation. A
   branch mispredict or trap lands in `fpc` and requests on the next cycle.
2. **Avoid long carry chains on timing-critical paths.** OpenXC7's placer
   can split long `CARRY4` chains across slices (~10 ns for a 64-bit add).
   Wide comparisons (`lt` in `pmp.sv`, `below` against `ram_top` in
   `core.sv`) use binary trees; `clz64`/`ctz64`/`cpop64` use 6-level trees;
   trap vector calculation adds only the low 8 bits and selects
   pre-registered `xtvec[63:7] + 1` on carry (preventing Yosys from sharing
   a 57-bit adder behind delegation logic).
3. **Register exception and check verdicts.** Decode/EX exceptions travel
   in pipeline registers; MEM's translation/PMP/walk failures retire one
   cycle later via `M_FIN`.
4. **Register CSR-derived values one cycle behind flushing writes** (see
   Section 6).
5. **Keep flush/redirect off stage payload registers.** Pipeline stage
   data registers load whenever the stage is free; only the stage `valid`
   bits take `flush` or `redirect`, dramatically reducing fanout from the
   flush cone.
6. **Keep enables off DSP48-connected datapath registers** (`muldiv.sv`
   partial products) and split wide FPU carries (110-bit sum and magnitude
   in separate cycles).
7. **Watch for Vivado `Synth 8-4767` RAM-inference warnings.** Writing a
   small RAM from multiple control branches (`cache.sv`'s first version)
   or reading parallel entry arrays by an index inside a function (`tlb.sv`)
   can cause Vivado to explode a RAM into LUTs/FFs or mis-synthesize parallel
   reads; give each small array a single reset-free `always_ff` write port
   and pass parallel-read array elements explicitly as arguments.

OpenXC7's router does not converge on this design, so `rtl/fpga/place.sh`
(Yosys + slang + `nextpnr-himbaechel --no-route`, checked across seeds 1,
3, and 7) serves as a fast ~10-minute timing proxy, while Vivado
(`rtl/fpga/vivado/build.tcl`) performs full synthesis, routing, and
bitstream generation.

---

## 8. SoC, Memory System, and Nexys A7-100T Board

### SoC (`rtl/soc.sv`)

`soc.sv` wraps `core.sv` with RTL implementations of the QEMU `virt`-aligned
memory map plus board storage and Ethernet peripherals:
- `rtl/clint.sv` (`0x0200_0000`): `msip`, `mtimecmp`, `mtime` driven by
  an external `mtime_tick` pulse (pulsed every 2 steps/idle cycles in
  Verilator so `mtime` stays stationary during a step; pulsed every 4 core
  cycles = 12 MHz on the board).
- `rtl/plic.sv` (`0x0c00_0000`): 31 level-triggered sources, 3-bit
  priorities, 2 contexts (M and S). In `riscv-arch-test` runs (`arch_sig = 1`,
  tied low on the FPGA), Sail's Simple Interrupt Generator overlays the first
  32 bytes to drive MEI/SEI levels for the `Interrupts*` groups.
- `rtl/uart.sv` (`0x1000_0000`, PLIC source 10): 16550A register model
  with 16-byte TX/RX FIFOs, speaking a byte stream to either the testbench
  or `rtl/fpga/uart_phy.sv`.
- `rtl/spi.sv` (`0x1004_0000`, PLIC source 11): SiFive-compatible SPI master
  (`"sifive,spi0"`) with 8-byte TX/RX FIFOs, all four CPOL/CPHA modes,
  `csmode` AUTO/HOLD/OFF, TX-only RX suppression, and watermark IRQs, wired
  to the Nexys A7 microSD slot or Verilator's SDHC v2.0 model
  (`rtl/tb/sd_spi.h`).
- `rtl/eth.sv` (`0x1005_0000` CSRs, `0x1005_2000` 8 KiB packet buffer, PLIC
  source 12): LiteEth-compatible RMII 100BASE-TX Ethernet MAC
  (`"litex,liteeth"`) with 2 × 2 KiB RX and 2 × 2 KiB TX slots in dual-port
  byte-lane BRAMs, hardware auto-pad and 2-bit/cycle IEEE 802.3 CRC-32 FCS,
  and 1-bit toggle-flag CDC between the 48 MHz SoC clock and 50 MHz RMII
  clock, wired to the Nexys A7 LAN8720A PHY or Verilator's RMII PHY
  (`rtl/tb/eth_rmii.h`).
- SiFive test finisher (`0x0010_0000`): reports pass/fail/reset pulses to
  either end simulation or halt/reset the core on the FPGA.

To preserve strict in-order `dmem` responses without reorder buffers,
`soc.sv` holds a device request while any memory request is in flight and
vice versa. Interrupt lines out of the CLINT and PLIC are registered (one
cycle behind register writes), which is transparent to lockstep because
`rvfi_irq` reports what each step actually sampled.

### Memory subsystem and cache (`rtl/mem/`)

`rtl/mem/system.sv` connects `soc.sv` to `rtl/mem/memsys.sv`, which maps:
- `0x0000_1000`: 4 KiB read-only boot ROM (`rtl/fpga/bootrom.S`) in BRAM.
- `0x8000_0000`: 128 MiB RAM behind `rtl/mem/dsplit.sv` (splits
  doubleword-crossing accesses) and `rtl/mem/cache.sv`.
- Everything else: immediate bus error.

`rtl/mem/cache.sv` implements **split 32 KiB 2-way set-associative I$ and D$**
(512 sets × 2 ways × 32-byte lines each, in block RAM), each fronted by a
**512-byte (64-entry) direct-mapped LUTRAM L0 filter cache**, with
**write-through posted write pipelining**, **critical-word-first early
restart**, and **hardware I$ store-snoop coherence**:

- **Why split I$ and D$ with hardware store-snoop**: Instruction fetches and
  data accesses run concurrently with zero port contention and no I/D conflict
  misses; one cache continues serving hits while the other is filling. On every
  D-store, Port B of the I$ tag RAM snoops the store address and invalidates
  any matching I$ line (and the matching L0 I$ slot), preserving full
  coherence with code stores without requiring a `FENCE.I` sideband port from
  `core.sv`.
- **1-cycle L0 LUTRAM filter caches**: Artix-7 distributed RAM (`RAM64M`) has
  asynchronous reads, allowing L0 hits to register their response on the first
  clock edge (1-cycle hit latency while keeping `i_rsp_*`/`d_rsp_*` registered
  for timing). L0 misses resolve in L1 BRAM in parallel (2-cycle hit latency)
  and refill L0; full 8-byte stores also write-allocate into L0 D$.
- **Why write-through with posted write pipelining**: Backing memory still
  receives every store in order with no dirty write-back or reset flush, and
  `d_rsp_valid` returns as soon as `m_req_valid && m_req_ready` accepts the
  write (up to 6 writes in flight, staying safely under `dram_bridge`'s
  8-entry response FIFO). Because `tb.cpp` commits writes to its memory on the
  `m_req` handshake, Spike lockstep (including `SC` resync) never reads stale
  memory. Reads and writes are never mixed in flight on `m_*` (`wr_inflight`
  drains to 0 before any fill starts), preserving `dram_bridge.sv`'s response
  FIFO contract.
- **Critical-word-first + early restart**: Read misses request the missed
  doubleword first (wrapped across the 4-beat 32-byte line) and answer
  `i_rsp_valid`/`d_rsp_valid` on beat 0 while the remaining three beats finish
  filling in the background.
- **Fitting the FPGA**: every small array (L0 data and tags, LRU bits) has
  one write port in an `always_ff` of its own with no reset, and the I$ valid
  bits live in the I$ tag block RAM beside each tag (as D$'s do), cleared by
  the snoop through port B. Written from several branches of the control
  block instead, Vivado built them from flip-flops and multiplexers (Synth
  8-4767): 38k LUTs for the cache alone, so the board's design needed 76k of
  the A100T's 63.4k. Now the cache is about 1.9k LUTs. A snoop that clears
  an I$ tag holds I$ lookups for that cycle, since port A must not read the
  RAM port B writes; only stores into cached code pay it.
- **Impact**: On the first 10M cycles of Linux boot on the `system` model,
  CPI drops from 1.74 → 1.42 at `--mem-latency 1` and from 2.48 → 1.43 at
  `--mem-latency 15` (a 1.74× speedup, with store CPI dropping from 8.52 →
  1.88 and load CPI from 4.42 → 1.94).

### Nexys A7-100T integration (`rtl/fpga/nexys_a7.sv`)

- **Clock domains**: The board's 100 MHz oscillator feeds both an MMCM
  (1200 MHz VCO) generating **48 MHz** for the core/SoC/cache/UART/SPI
  (`CLKOUT0`), **50 MHz** for the internal RMII Ethernet MAC (`CLKOUT1`),
  and **50 MHz +45°** driven via an `ODDR` primitive to `eth_refclk` for
  the SMSC LAN8720A PHY (`CLKOUT2`), and LiteDRAM's PLL (**75 MHz** user
  clock, DDR2-300 at 1:2 PHY ratio). 48 MHz was chosen over 50 MHz because
  it divides evenly into the 3 Mbaud boot-ROM loader (`16 × 3 MHz`),
  115200 baud console (divisor 26, <0.2% error), and a clean 12 MHz `mtime`
  timebase (`/ 4`).
- **Clock-domain crossing (`rtl/fpga/dram_bridge.sv`, `rtl/mem/afifo.sv`)**:
  The 48 MHz core and 75 MHz LiteDRAM domains meet only across two Gray-coded
  async FIFOs bridging the cache's 64-bit `m_*` port to LiteDRAM's native
  user port. Because the cache has at most four fill reads or six posted
  writes outstanding (`MAX_WR = 6`)—never both—an 8-entry response FIFO can
  never fill, keeping `rdata_ready` tied high and simplifying DRAM flow
  control. The 48 MHz ↔ 50 MHz Ethernet crossing uses dual-port BRAM slots
  and 2-FF synchronized toggle flags inside `rtl/eth.sv`.
- **Vendored LiteDRAM**: Generated once via `rtl/fpga/litedram/gen.sh` and
  checked in (`litedram_core.v`, `VexRiscv.v`, BIOS `.init` files) so
  Vivado builds require no LiteX installation. On power-up, LiteDRAM's
  embedded VexRiscv runs its calibration BIOS while driving the board UART
  at 115200 baud; once `init_done` asserts, the core leaves reset and the
  UART switches to `rtl/uart.sv` / `rtl/fpga/uart_phy.sv`.
- **microSD and Ethernet PHY**: `sd_reset` powers the microSD slot once hard
  reset releases (with unused `sd_dat1`/`sd_dat2` held high in SPI mode).
  `eth_rstn` holds the LAN8720A PHY in reset for ~42 ms (`2^21` cycles at
  50 MHz) after MMCM lock so it initializes cleanly with `eth_refclk` running.
- **Boot ROM loader (`rtl/fpga/bootrom.S`, `tools/fpga-load.py`)**:
  Switches the UART to 3 Mbaud and accepts checksummed 4 KiB `L`oad blocks
  followed by a `J`ump command (`a0 = mhartid`, `a1 = dtb`), loading
  OpenSBI + Linux (~3.4 MB) in ~12–15 seconds before switching back to
  115200 baud for the console. Soft reset via the test finisher holds the
  system in reset for 1024 cycles while keeping the DRAM bridge alive so any
  in-flight fill drains cleanly without corrupting LiteDRAM state.
- **Board constraints (`rtl/fpga/nexys_a7.xdc`)**: Declares three
  asynchronous clock groups (48 MHz core, 50 MHz RMII MAC, and LiteDRAM's
  PLL clocks), sets `INTERNAL_VREF 0.900` on Bank 34 (required because
  Nexys A7 routes `ddram_dq[7]` and `ddram_clk_n` on VREF pins), and marks
  the soft-reset crossing from LiteDRAM's sys clock into its `clk100` PLL
  reset chain (`u_dram/FDCE/D`) as a false path.
- **Parts testbench (`rtl/tb/fpga_parts_tb.sv`)**: `make rtl-fpga-parts-test`
  self-checks the four components outside the core's ISA tests—`dram_bridge`
  across 48/75 MHz clocks, `uart_phy` loopback, `spi` loopback, and `eth`
  RMII frame TX/RX/padding/CRC-error handling across 48/50 MHz clocks.

---

## 9. Board Verification, Benchmarks, and Open Trade-offs

### On-board verification (Nexys A7-100T)

- **Timing closure & Linux boot**: Built in Vivado 2026.1 at 48 MHz with all
  timing constraints met (the 7-stage core + split cache closed at ~39.5k
  LUTs / 62%, WNS +0.704 ns; adding H brought it to ~42.4k LUTs / 66%, WNS
  +0.548 ns; full RVA23 + H + V + SPI + Ethernet runs on the board).
- **Hypervisor & KVM on hardware**: `make board-tests` runs the bare-metal H
  directed test, `riscv-tests` hypervisor tests, and `riscv-hyp-tests` on the
  Nexys A7, matching Verilator check for check. `boot/Image-kvm`
  (`make kvm-image`) boots a Linux KVM host that launches a nested Linux
  guest via `/vmm` in ~3 seconds.
- **Vector on hardware**: Linux boots with `CONFIG_RISCV_ISA_V` enabled and
  passes `/vtest` (random scalar-vs-vector checks across LMULs, FP, Zvfhmin,
  Zvbb/Zvkb, strided/indexed/segment accesses, faulting `vstart`,
  fault-only-first `strlen`, and preempted multi-process context switching)
  as well as `/vbench`.

### Benchmarks (`bench/`)

Measured bare metal with GCC 16 (`-O2 -march=rv64gc` for scalar; `rv64gcv`
for `vbench`):

| Configuration | CoreMark/MHz | DMIPS/MHz |
|---|---|---|
| Ideal 1-cycle bus (`core/sim`) | 1.99 | 0.917 |
| System model, 1-cycle memory | 1.90 | 0.774 |
| System model, 20-cycle memory | 1.89 | 0.771 |
| System model, 40-cycle memory | 1.89 | 0.703 |
| Nexys A7-100T at 48 MHz (91.1 CoreMark, 36.4 DMIPS) | **1.90** | **0.759** |

On `bench/vec/vbench.c` (`VLEN = 128`, LMUL 8) at 4 KiB on the board, vector
code runs 0.80× (`memcpy`), 1.49× (`strlen`), 7.07× (`strcmp`), 2.16×
(`saxpy_i32`), 2.08× (`dot_i32`) and 9.71× (`addsat_u8`) the speed of scalar,
up from 0.05×–0.57× when every element went through MEM's full
`M_XL → M_CHK → M_REQ → M_WAIT` sequence.

### Open trade-offs and future work

- **Vector throughput**: Shifts, fixed-point, widening adds, FP and
  reductions are still element-serial, as are strided, indexed and segment
  accesses; the board has about 4.8k LUTs left for more of them.
- **Cache write-back / write-combining**: `rtl/mem/cache.sv` already hides
  most DDR2 latency via split 2-way I$/D$, 512 B L0 LUTRAMs, posted write
  pipelining, and critical-word-first early restart; further gains on
  sustained store streams would come from a write-combining buffer or
  write-back D$.
- **TLB ASID/VMID tagging**: Storing ASID/VMID/G tags in `rtl/tlb.sv` would
  avoid full TLB flushes across context and VM switches, trading off
  comparator LUTs.
- **Optional RVA23 extensions**: Extensions left optional by RVA23 (`Zbc`,
  `Zbkb`, `Zbkx`, full `Zfh`, `Svadu`, `AIA`, `Sdtrig`) remain unimplemented
  in both the simulator and RTL.
