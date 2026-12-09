# Directed test of the small RVA23 extensions on the RTL core: Zimop and
# Zcmop, Zawrs, Zicbom and Zicboz (bare and under Sv39, with PMP, the
# envcfg enables and devices), Zfa's and Zfhmin's corners, Sstc (STIP,
# taken in M and delegated to S), Sscofpmf (overflow, LCOFI, OF, scountovf,
# the mode inhibits), Smstateen and Ssstateen (the gates on senvcfg and
# sstateenN), and Ssnpm (U-mode pointer masking, bare and under Sv39,
# through MPRV, and MXR turning it off). It runs in lockstep with Spike,
# which compares every step; the counter overflow, which Spike does not
# model, it checks itself, failing through tohost.
#
# Everything not delegated traps to M, whose handler records the cause in
# s3 and steps over the instruction (2 or 4 bytes); an ECALL from S or U
# resumes M at s1. s2 counts interrupts.
#
#   VA (Sv39)        PA, flags
#   0x8000_0000      identity gigapage, RWX, S: where M and S run
#   0x0000_1000      pagea, RW U A D       0x0000_2000  pagea, R A
#   0x0000_3000      pagea, RW A (D clear) 0x0000_4000  pagea, RW D (A clear)
#   0x0000_5000      pagea, X A            0x0000_6000  pagea, RW A D
#   0x0000_7000      pagedeny, RW A D (PMP gives S nothing there)

    .option norelax
    .option norvc

#define PTE_V 0x01
#define PTE_R 0x02
#define PTE_W 0x04
#define PTE_X 0x08
#define PTE_U 0x10
#define PTE_A 0x40
#define PTE_D 0x80

#define MSTATUS_SIE  (1 << 1)
#define MSTATUS_MIE  (1 << 3)
#define MSTATUS_MPP  (3 << 11)
#define MSTATUS_FS   (3 << 13)
#define MSTATUS_MPRV (1 << 17)
#define MSTATUS_SUM  (1 << 18)
#define MSTATUS_MXR  (1 << 19)
#define MSTATUS_TW   (1 << 21)

#define CSR_STIMECMP  0x14d
#define CSR_MSTATEEN0 0x30c
#define CSR_MSTATEEN1 0x30d
#define CSR_SSTATEEN0 0x10c
#define CSR_SSTATEEN1 0x10d
#define CSR_SCOUNTOVF 0xda0

#define ENVCFG_CBIE_FLUSH (1 << 4)
#define ENVCFG_CBCFE (1 << 6)
#define ENVCFG_CBZE  (1 << 7)
#define ENVCFG_PMM7  (2 << 32)
#define ENVCFG_PMM16 (3 << 32)
#define MENVCFG_STCE (1 << 63)

#define UART 0x10000000
#define CLINT 0x02000000

# Zimop's MOP.R.n and MOP.RR.n, and Zcmop's C.MOP.n, by encoding.
#define MOP_R_0(rd, rs1)       .insn i 0x73, 4, rd, rs1, -2020
#define MOP_R_31(rd, rs1)      .insn i 0x73, 4, rd, rs1, -801
#define MOP_RR_0(rd, rs1, rs2) .insn r 0x73, 4, 0x41, rd, rs1, rs2
#define MOP_RR_7(rd, rs1, rs2) .insn r 0x73, 4, 0x67, rd, rs1, rs2
#define C_MOP_1   .2byte 0x6081
#define C_MOP_15  .2byte 0x6781

# Run `label` in mode `mode` (0 U, 1 S); an ECALL there comes back here.
.macro enter mode, label
    la    s1, 9f
    li    t0, MSTATUS_MPP
    csrc  mstatus, t0
    li    t0, (\mode) << 11
    csrs  mstatus, t0
    la    t0, \label
    csrw  mepc, t0
    mret
9:  csrci mstatus, MSTATUS_MIE  # MRET's MPIE leaves it set
.endm

.macro pte table, index, target, flags
    la    t0, \target
    srli  t0, t0, 12
    slli  t0, t0, 10
    li    t1, \flags
    or    t0, t0, t1
    la    t1, \table
    sd    t0, (\index * 8)(t1)
.endm

.macro fail code
    li    a0, (\code << 1) | 1
    j     report
.endm

    .section .text.init
    .globl _start
_start:
    la    t0, handler
    csrw  mtvec, t0
    la    t0, s_handler
    csrw  stvec, t0
    # PMP: entry 0 gives S and U nothing in pagedeny, entry 1 all the rest.
    la    t0, pagedeny
    srli  t0, t0, 2
    addi  t0, t0, 0x1ff         # NAPOT, 4 KiB
    csrw  pmpaddr0, t0
    li    t0, -1
    csrw  pmpaddr1, t0
    li    t0, 0x1f18
    csrw  pmpcfg0, t0
    li    t0, MSTATUS_FS
    csrs  mstatus, t0
    li    s2, 0
    li    s3, 0

    # The page tables.
    pte   pt2, 0, pt1, PTE_V
    pte   pt1, 0, pt0, PTE_V
    li    t0, (0x80000000 >> 12) << 10 | PTE_V | PTE_R | PTE_W | PTE_X | PTE_A | PTE_D
    la    t1, pt2
    sd    t0, 16(t1)
    pte   pt0, 1, pagea, PTE_V | PTE_R | PTE_W | PTE_U | PTE_A | PTE_D
    pte   pt0, 2, pagea, PTE_V | PTE_R | PTE_A
    pte   pt0, 3, pagea, PTE_V | PTE_R | PTE_W | PTE_A
    pte   pt0, 4, pagea, PTE_V | PTE_R | PTE_W | PTE_D
    pte   pt0, 5, pagea, PTE_V | PTE_X | PTE_A
    pte   pt0, 6, pagea, PTE_V | PTE_R | PTE_W | PTE_A | PTE_D
    pte   pt0, 7, pagedeny, PTE_V | PTE_R | PTE_W | PTE_A | PTE_D

    # ---------------------------------------------------------------
    # Zimop and Zcmop: the MOPs write rd = 0, the C.MOPs nothing.
    # ---------------------------------------------------------------
    li    a0, 5
    li    a1, 6
    li    a2, 7
    MOP_R_0(a0, a1)
    MOP_R_31(a1, a2)
    li    a0, 5
    MOP_RR_0(a0, a1, a2)
    MOP_RR_7(a2, a0, a1)
    li    ra, 9
    li    a5, 11
    .option push
    .option rvc
    C_MOP_1
    C_MOP_15
    .option pop

    # ---------------------------------------------------------------
    # Zawrs: NOPs in every mode, with or without TW (ZAWRS_NTO_IS_NOP:
    # WRS.NTO completes at once, so TW's timeout trap never comes; Spike
    # traps it, and the cosim resyncs after it).
    # ---------------------------------------------------------------
    wrs.nto
    wrs.sto
    enter 1, s_wrs
    li    t0, MSTATUS_TW
    csrs  mstatus, t0
    enter 1, s_wrs
    enter 0, u_wrs
    li    t0, MSTATUS_TW
    csrc  mstatus, t0
    enter 0, u_wrs

    # ---------------------------------------------------------------
    # The CBOs, bare in M: ZERO clears the 64-byte block holding the
    # address (not just from it), the rest do nothing; a device faults.
    # ---------------------------------------------------------------
    la    a0, pagea
    li    t0, -1
    li    t1, 0
1:  add   t2, a0, t1
    sd    t0, 0(t2)
    addi  t1, t1, 8
    li    t2, 256
    blt   t1, t2, 1b
    addi  a1, a0, 64 + 37       # the second block, from its middle
    cbo.zero (a1)
    ld    t1, 56(a0)
    ld    t1, 64(a0)
    ld    t1, 64 + 56(a0)
    ld    t1, 128(a0)
    cbo.clean (a0)
    cbo.flush (a0)
    cbo.inval (a0)
    li    a1, UART
    cbo.zero (a1)               # store access fault
    cbo.clean (a1)              # store access fault
    li    a1, CLINT + 8
    cbo.inval (a1)              # store access fault
    lw    t1, 0(a1)

    # Below M, menvcfg gates them; in U, senvcfg too.
    enter 1, s_cbo              # all illegal
    li    t0, ENVCFG_CBZE | ENVCFG_CBCFE | ENVCFG_CBIE_FLUSH
    csrw  menvcfg, t0
    csrr  t1, menvcfg
    li    t0, 2 << 4            # CBIE's reserved 2 becomes 0
    csrs  menvcfg, t0
    csrr  t1, menvcfg
    li    t0, 3 << 4
    csrs  menvcfg, t0           # INVAL invalidates
    csrr  t1, menvcfg
    enter 1, s_cbo              # all allowed
    enter 0, u_cbo              # all illegal
    li    t0, ENVCFG_CBZE | ENVCFG_CBCFE | ENVCFG_CBIE_FLUSH
    csrw  senvcfg, t0
    csrr  t1, senvcfg
    enter 0, u_cbo              # all allowed
    li    t0, ENVCFG_CBZE
    csrc  menvcfg, t0
    enter 0, u_cbo              # ZERO illegal again

    # Under Sv39, from S: the walk's checks, and PMP's on the byte.
    li    t0, ENVCFG_CBZE
    csrs  menvcfg, t0
    la    t0, pt2
    srli  t0, t0, 12
    li    t1, 8 << 60
    or    t0, t0, t1
    csrw  satp, t0
    enter 1, s_cbo_vm
    li    t0, MSTATUS_MXR
    csrs  mstatus, t0
    enter 1, s_cbo_vm           # now the X-only page can be cleaned
    li    t0, MSTATUS_MXR
    csrc  mstatus, t0

    # ---------------------------------------------------------------
    # Ssnpm: senvcfg.PMM masks U's data addresses. Through MPRV with MPP
    # U, under Sv39 (sign-extended) and bare (zero-extended); MXR turns it
    # off; M's own accesses are never masked.
    # ---------------------------------------------------------------
    li    t0, ENVCFG_PMM16
    csrs  senvcfg, t0
    csrr  t1, senvcfg
    li    t0, MSTATUS_MPP
    csrc  mstatus, t0           # MPP = U
    li    t0, MSTATUS_MPRV
    csrs  mstatus, t0
    li    a1, 0xabcd000000001010    # VA 0x1010 once masked
    li    t1, 0x5a5a
    sd    t1, 0(a1)
    ld    t2, 0(a1)
    li    a1, 0x1234800000001010    # bit 47 set: masked, not canonical
    ld    t2, 0(a1)             # load page fault
    li    t0, ENVCFG_PMM16
    csrc  senvcfg, t0
    li    t0, ENVCFG_PMM7
    csrs  senvcfg, t0
    li    a1, 0xfe00000000001010
    ld    t2, 0(a1)
    li    a1, 0x0200000000001018    # bit 57 only: masked away
    sd    t1, 0(a1)
    li    t0, MSTATUS_MXR
    csrs  mstatus, t0
    li    a1, 0xfe00000000001010
    ld    t2, 0(a1)             # unmasked: a page fault
    li    t0, MSTATUS_MXR
    csrc  mstatus, t0
    csrw  satp, zero            # bare: zero-extended
    la    a1, pagea
    li    t0, 0xfe00000000000000
    or    a1, a1, t0
    ld    t2, 8(a1)
    sd    t2, 16(a1)
    cbo.zero (a1)               # CBOs are masked too
    li    t0, MSTATUS_MPRV
    csrc  mstatus, t0
    ld    t2, 8(a1)             # M: not masked, so an access fault
    li    t0, ENVCFG_PMM7 | ENVCFG_PMM16
    csrc  senvcfg, t0
    li    t0, 1 << 32           # PMM's reserved 1 becomes 0
    csrs  senvcfg, t0
    csrr  t1, senvcfg

    # ---------------------------------------------------------------
    # Smstateen and Ssstateen: below M, senvcfg needs mstateen0.ENVCFG,
    # sstateenN mstateenN.SE (and only mstateen0 holds one).
    # ---------------------------------------------------------------
    csrr  t1, CSR_MSTATEEN0
    csrr  t1, CSR_MSTATEEN1
    csrr  t1, CSR_SSTATEEN0
    enter 1, s_stateen          # both illegal
    li    t0, 3 << 62
    csrw  CSR_MSTATEEN0, t0
    csrr  t1, CSR_MSTATEEN0
    li    t0, -1
    csrw  CSR_MSTATEEN0, t0
    csrr  t1, CSR_MSTATEEN0
    enter 1, s_stateen          # both allowed
    li    t0, 1 << 62
    csrc  CSR_MSTATEEN0, t0
    enter 1, s_stateen          # senvcfg illegal again

    # ---------------------------------------------------------------
    # Sstc. Without STCE stimecmp is M's alone and STIP is software's;
    # with it, STIP is time >= stimecmp.
    # ---------------------------------------------------------------
    csrr  t1, CSR_STIMECMP
    enter 1, s_stimecmp         # illegal: no STCE
    li    t0, 1 << 5
    csrs  mip, t0
    csrr  t1, mip
    csrc  mip, t0
    li    t0, MENVCFG_STCE
    csrs  menvcfg, t0
    csrw  CSR_STIMECMP, zero
    csrr  t1, mip               # STIP up
    li    t0, 1 << 5
    csrc  mip, t0               # no effect
    csrr  t1, mip
    li    t0, -1
    csrw  CSR_STIMECMP, t0
    csrr  t1, mip               # STIP down
    csrw  CSR_STIMECMP, zero
    li    t0, MENVCFG_STCE
    csrc  menvcfg, t0           # STIP stays as it was
    csrr  t1, mip
    li    t0, 1 << 5
    csrc  mip, t0
    csrr  t1, mip
    li    t0, MENVCFG_STCE
    csrs  menvcfg, t0
    li    t0, -1
    csrw  CSR_STIMECMP, t0
    enter 1, s_stimecmp         # illegal: no mcounteren.TM
    li    t0, 2
    csrs  mcounteren, t0
    # Taken in M from S (not delegated), then in S (delegated).
    li    t0, 1 << 5
    csrw  mie, t0
    enter 1, s_timer
    li    t0, 1 << 5
    csrw  mideleg, t0
    csrr  t1, mideleg
    enter 1, s_timer
    li    t0, 2
    beq   s2, t0, 1f            # one each
    fail  2
1:  csrw  mie, zero
    csrw  mideleg, zero

    # ---------------------------------------------------------------
    # Sscofpmf. mhpmevent3 counts cycles from just below the wrap: the
    # wrap sets OF and raises LCOFIP, taken in M. A second wrap with OF
    # still set raises nothing.
    # ---------------------------------------------------------------
    li    t0, 0x2222
    csrw  mideleg, t0
    csrr  t1, mideleg
    csrw  mideleg, zero
    li    t0, 0x2aaa
    csrw  mie, t0
    csrr  t1, mie
    csrw  mie, zero
    li    t0, 1 << 13
    csrs  mip, t0               # software can raise it too
    csrr  t1, mip
    csrc  mip, t0
    li    t0, 0xf000000000000000 | 0xffffffff
    csrw  mhpmevent4, t0
    csrr  t1, mhpmevent4
    csrw  mhpmevent4, zero

    li    s2, 0
    li    t0, 1 << 13
    csrw  mie, t0
    csrsi mstatus, MSTATUS_MIE
    li    t0, -40
    csrw  mhpmcounter3, t0
    li    t0, 1
    csrw  mhpmevent3, t0
    li    t1, 2000
1:  bnez  s2, 2f
    addi  t1, t1, -1
    bnez  t1, 1b
    fail  3                     # no interrupt
2:  csrr  t1, mhpmevent3
    bltz  t1, 3f
    fail  4                     # OF clear
3:  csrr  t1, CSR_SCOUNTOVF
    li    t2, 8
    beq   t1, t2, 4f
    fail  5
4:  li    t0, -40               # again, with OF still set
    csrw  mhpmcounter3, t0
    li    t1, 200
5:  addi  t1, t1, -1
    bnez  t1, 5b
    li    t0, 1
    beq   s2, t0, 6f
    fail  6
6:  csrr  t1, mip
    srli  t1, t1, 13
    andi  t1, t1, 1
    beqz  t1, 7f
    fail  7
7:  csrci mstatus, MSTATUS_MIE
    csrw  mie, zero
    # scountovf from S: only what mcounteren hands down.
    csrw  mcounteren, zero
    enter 1, s_scountovf
    li    t0, 8
    csrw  mcounteren, t0
    enter 1, s_scountovf
    enter 0, u_scountovf        # illegal in U

    # The mode inhibits: instret with MINH counts nothing in M.
    li    t0, (1 << 62) | 2
    csrw  mhpmevent5, t0
    csrw  mhpmcounter5, zero
    nop
    nop
    csrr  t1, mhpmcounter5
    beqz  t1, 1f
    fail  8
1:  li    t0, (1 << 61) | 2     # SINH: counts in M
    csrw  mhpmevent5, t0
    nop
    nop
    csrr  t1, mhpmcounter5
    bnez  t1, 1f
    fail  9
1:  csrw  mhpmevent5, zero

    # ---------------------------------------------------------------
    # Zfa and Zfhmin, where the random test seldom goes.
    # ---------------------------------------------------------------
    fli.d   fa0, 0.5
    fli.s   fa1, inf
    fli.d   fa2, nan
    fli.d   fa3, min
    fli.s   fa4, -1.0
    fround.d fa5, fa0, rup
    froundnx.s fa6, fa1
    li      t0, 0x4330000000000001
    fmv.d.x fa7, t0
    fround.d fa5, fa7
    fcvtmod.w.d a0, fa7, rtz
    li      t0, 0xc1e0000000200000  # -2^31 - 1
    fmv.d.x fa7, t0
    fcvtmod.w.d a0, fa7, rtz
    fminm.d fa5, fa0, fa2
    fmaxm.s fa5, fa1, fa4
    fleq.d  a0, fa0, fa2
    fltq.s  a0, fa4, fa1
    la      a1, pagea
    li      t0, 0x3c00bc00
    sw      t0, 0(a1)
    flh     ft0, 0(a1)
    flh     ft1, 2(a1)
    fcvt.d.h ft2, ft0
    fcvt.s.h ft3, ft1
    fli.d   ft4, 0.3125
    fcvt.h.d ft5, ft4, rne
    fcvt.h.s ft6, fa1
    fmv.x.h a0, ft5
    li      t0, 0x12348001
    fmv.h.x ft7, t0
    fsh     ft7, 4(a1)
    fsh     fa0, 6(a1)              # D bits: the low half is stored
    lw      t1, 4(a1)
    fcvt.s.h ft8, fa0               # not boxed: the canonical NaN
    csrr    t1, fflags

    li    a0, 1
report:
    la    t0, tohost
    sw    a0, 0(t0)
    sw    zero, 4(t0)
1:  j     1b

    # ---------------------------------------------------------------
    # Code run below M; each ends in an ECALL back to M.
    # ---------------------------------------------------------------
s_wrs:
    wrs.nto
    wrs.sto
    ecall
u_wrs:
    wrs.nto
    wrs.sto
    ecall

s_cbo:
    la    a0, pagea
    cbo.zero (a0)
    cbo.clean (a0)
    cbo.flush (a0)
    cbo.inval (a0)
    ecall
u_cbo:
    la    a0, pagea
    cbo.zero (a0)
    cbo.clean (a0)
    cbo.flush (a0)
    cbo.inval (a0)
    ecall

s_cbo_vm:
    li    a0, 0x2008
    cbo.clean (a0)              # R: fine
    cbo.zero (a0)               # store page fault (no W)
    li    a0, 0x3010
    cbo.inval (a0)              # fine: D is not looked at
    cbo.zero (a0)               # store page fault (D clear)
    li    a0, 0x4000
    cbo.flush (a0)              # store page fault (A clear)
    li    a0, 0x5000
    cbo.clean (a0)              # store page fault, unless MXR
    li    a0, 0x6040
    cbo.zero (a0)
    ld    t1, 0(a0)
    li    a0, 0x7000
    cbo.clean (a0)              # store access fault: PMP
    cbo.zero (a0)               # store access fault: PMP
    li    a0, 0x1000
    cbo.clean (a0)              # store page fault: U page, no SUM
    li    a0, 0x8000
    cbo.zero (a0)               # store page fault: not mapped
    li    a0, 0x0000400000000000
    cbo.clean (a0)              # store page fault: not canonical
    ecall

s_stateen:
    csrr  t1, senvcfg
    csrr  t1, CSR_SSTATEEN0
    csrr  t1, CSR_SSTATEEN1     # illegal: mstateen1.SE is 0
    ecall

s_stimecmp:
    csrr  t1, CSR_STIMECMP
    ecall

s_timer:
    csrsi sstatus, MSTATUS_SIE
    csrr  t1, time
    addi  t1, t1, 20
    csrw  CSR_STIMECMP, t1
    mv    t2, s2
1:  beq   t2, s2, 1b
    csrci sstatus, MSTATUS_SIE
    ecall

s_scountovf:
    csrr  t1, CSR_SCOUNTOVF
    ecall
u_scountovf:
    csrr  t1, CSR_SCOUNTOVF
    ecall

    # ---------------------------------------------------------------
    # Handlers
    # ---------------------------------------------------------------
    .align 2
s_handler:
    addi  s2, s2, 1
    li    t5, -1
    csrw  CSR_STIMECMP, t5
    sret

    .align 2
handler:
    csrr  t5, mcause
    bltz  t5, interrupt
    mv    s3, t5
    li    t6, 8
    beq   t5, t6, from_low
    li    t6, 9
    beq   t5, t6, from_low
    # Step over it: 2 or 4 bytes. MPRV off for the read, then back.
    csrr  t4, mstatus
    li    t6, MSTATUS_MPRV
    csrc  mstatus, t6
    csrr  t5, mepc
    lhu   t6, 0(t5)
    csrw  mstatus, t4
    andi  t6, t6, 3
    addi  t5, t5, 2
    li    t4, 3
    bne   t6, t4, 1f
    addi  t5, t5, 2
1:  csrw  mepc, t5
    mret
from_low:
    csrw  mepc, s1
    li    t5, MSTATUS_MPP
    csrs  mstatus, t5
    mret
interrupt:
    addi  s2, s2, 1
    slli  t5, t5, 1
    srli  t5, t5, 1
    li    t6, 5
    beq   t5, t6, sti
    # LCOFI: clear LCOFIP; OF stays set, and the counter counts on.
    li    t5, 1 << 13
    csrc  mip, t5
    mret
sti:
    li    t5, -1
    csrw  CSR_STIMECMP, t5
    mret

    .data
    .align 12
pt2:      .skip 4096
pt1:      .skip 4096
pt0:      .skip 4096
pagea:    .skip 4096
pagedeny: .skip 4096

    .section .tohost, "aw", @progbits
    .align 6
    .globl tohost
tohost: .dword 0
    .align 6
    .globl fromhost
fromhost: .dword 0
