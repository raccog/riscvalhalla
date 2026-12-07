# Directed test of S-mode and Sv39 on the RTL core, for what the rv64si
# and -v riscv-tests do not reach. Like traps.S it checks nothing itself:
# it runs in lockstep with Spike, which compares every step.
#
# M builds a page table (below), checks the S CSRs' WARL rules, and loads
# and stores through it with MPRV. Then S runs a list of accesses that
# fault or not -- U pages and SUM, MXR, Svade's A and D, PBMT with and
# without menvcfg.PBMTE, Svnapot, superpages, reserved bits, a PTE PMP
# refuses or that is not memory, a non-canonical address, loads and stores
# that cross onto another page -- and fetches that fault, once with
# nothing delegated (the faults go to M) and once with them delegated to S.
# Then TVM and TSR, U-mode under translation (with a fetch that straddles
# onto an unmapped page), and the S interrupts, delegated and not.
#
# Every instruction that can fault here is 32 bits (norvc), so both
# handlers step over one by adding 4. A fetch fault returns to ra; an
# ECALL from S resumes M at s1, and one from U resumes S at s2.
#
#   VA                        PA, flags
#   0x8000_0000 (1 GiB)       identity, RWX, S: where M and S run
#   0x0000_1000               pagea, RW U        0x0000_2000  pagec, RW U
#   0x0000_3000               pagea, R           0x0000_4000  pagea, RW, D clear
#   0x0000_5000               pagea, RW, A clear 0x0000_6000  pagea, X only
#   0x0000_7000               pagea, PBMT NC     0x0000_8000  pagea, PBMT 3 (reserved)
#   0x0001_3000               Svnapot: 64 KiB at 0x8030_0000
#   0x0001_4000               N with a PPN that is not a 64 KiB one
#   0x0002_0000               ucode, RX U        0x0002_1000  nothing
#   0x0002_2000               a pointer at level 0 0x0002_3000 W only
#   0x0002_4000               pagea, RW, G and the software bits set
#   0x0020_0000 (2 MiB)       0x8020_0000, RW    0x0040_0000  misaligned megapage
#   0x0060_0000               reserved bit 54
#   0x4000_0000               table in ptdeny, which PMP refuses
#   0xc000_0000               table at 0x1000, which is not memory

    .option norelax
    .option norvc

#define PTE_V 0x01
#define PTE_R 0x02
#define PTE_W 0x04
#define PTE_X 0x08
#define PTE_U 0x10
#define PTE_G 0x20
#define PTE_A 0x40
#define PTE_D 0x80

# table[idx] = the PTE for physical address `pa` (a register) with `flags`.
.macro pte table, idx, pa, flags
    srli  t0, \pa, 12
    slli  t0, t0, 10
    li    t1, \flags
    or    t0, t0, t1
    la    t2, \table
    sd    t0, (\idx * 8)(t2)
.endm

    .section .text.init
    .globl _start
_start:
    la    t0, mhandler
    csrw  mtvec, t0
    la    t0, shandler
    csrw  stvec, t0

    # PMP: entry 0 refuses ptdeny (4 KiB) to S and U; entry 15 allows the rest.
    la    t0, ptdeny
    srli  t0, t0, 2
    ori   t0, t0, 0x1ff >> 1
    csrw  pmpaddr0, t0
    li    t0, -1
    csrw  pmpaddr15, t0
    li    t0, 0x18
    csrw  pmpcfg0, t0
    li    t0, 0x1f << 56
    csrw  pmpcfg2, t0

    # The page table.
    la    a1, pt1
    pte   pt2, 0, a1, PTE_V
    la    a1, ptdeny
    pte   pt2, 1, a1, PTE_V
    li    a1, 0x80000000
    pte   pt2, 2, a1, PTE_V | PTE_R | PTE_W | PTE_X | PTE_A | PTE_D
    li    a1, 0x1000
    pte   pt2, 3, a1, PTE_V
    la    a1, pt0
    pte   pt1, 0, a1, PTE_V
    li    a1, 0x80200000
    pte   pt1, 1, a1, PTE_V | PTE_R | PTE_W | PTE_A | PTE_D
    li    a1, 0x80201000
    pte   pt1, 2, a1, PTE_V | PTE_R | PTE_W | PTE_A | PTE_D
    li    a1, 0x80200000
    pte   pt1, 3, a1, PTE_V | PTE_R | PTE_W | PTE_A | PTE_D | (1 << 54)
    la    a1, pagea
    pte   pt0, 1, a1, PTE_V | PTE_R | PTE_W | PTE_U | PTE_A | PTE_D
    pte   pt0, 3, a1, PTE_V | PTE_R | PTE_A
    pte   pt0, 4, a1, PTE_V | PTE_R | PTE_W | PTE_A
    pte   pt0, 5, a1, PTE_V | PTE_R | PTE_W | PTE_D
    pte   pt0, 6, a1, PTE_V | PTE_X | PTE_A
    pte   pt0, 7, a1, PTE_V | PTE_R | PTE_W | PTE_A | PTE_D | (1 << 61)
    pte   pt0, 8, a1, PTE_V | PTE_R | PTE_W | PTE_A | PTE_D | (3 << 61)
    pte   pt0, 0x22, a1, PTE_V
    pte   pt0, 0x23, a1, PTE_V | PTE_W | PTE_A | PTE_D
    pte   pt0, 0x24, a1, PTE_V | PTE_R | PTE_W | PTE_A | PTE_D | PTE_G | 0x300
    la    a1, pagec
    pte   pt0, 2, a1, PTE_V | PTE_R | PTE_W | PTE_U | PTE_A | PTE_D
    li    a1, 0x80308000
    pte   pt0, 0x13, a1, PTE_V | PTE_R | PTE_W | PTE_A | PTE_D | (1 << 63)
    li    a1, 0x80304000
    pte   pt0, 0x14, a1, PTE_V | PTE_R | PTE_W | PTE_A | PTE_D | (1 << 63)
    la    a1, ucode
    pte   pt0, 0x20, a1, PTE_V | PTE_R | PTE_X | PTE_U | PTE_A

    # WARL: what sticks in the S CSRs and their M-side kin.
    li    t0, -1
    csrw  medeleg, t0           # not 0 (C), not 11 (ECALL from M)
    csrr  t1, medeleg
    csrw  mideleg, t0           # SSI, STI, SEI
    csrr  t1, mideleg
    csrw  mie, t0
    csrw  sie, zero             # clears only what mideleg hands S
    csrr  t1, mie
    csrr  t1, sie
    csrw  mideleg, zero
    csrw  sie, t0               # no effect: nothing delegated
    csrr  t1, sie
    csrr  t1, sip
    csrw  mie, zero
    csrw  medeleg, zero
    csrw  sstatus, t0           # SIE, SPIE, SPP, FS, SUM, MXR
    csrr  t1, sstatus
    csrr  t1, mstatus
    csrw  mstatus, zero
    li    t0, 3 << 13           # FS Dirty sets SD
    csrw  mstatus, t0
    csrr  t1, sstatus
    csrw  mstatus, zero
    li    t0, -1
    csrw  mip, t0               # SSIP, STIP, SEIP
    csrr  t1, mip
    csrw  mip, zero
    csrw  stvec, t0             # MODE 3: bit 1 dropped
    csrr  t1, stvec
    la    t0, shandler
    csrw  stvec, t0
    li    t0, -1
    csrw  sepc, t0
    csrr  t1, sepc
    csrw  scause, t0
    csrw  stval, t0
    csrw  sscratch, t0
    csrw  scounteren, t0
    csrr  t1, scounteren
    csrw  scounteren, zero
    csrw  senvcfg, t0           # FIOM
    csrr  t1, senvcfg
    csrw  senvcfg, zero
    li    t0, (9 << 60) | (0x1234 << 44) | 0x5678
    csrw  satp, t0              # Sv48 is not here: the write is ignored
    csrr  t1, satp
    li    t0, (8 << 60) | (0xffff << 44) | 0x5678
    csrw  satp, t0
    csrr  t1, satp
    li    t0, -1
    csrw  satp, t0              # ignored too
    csrr  t1, satp
    csrw  satp, zero

    # Translation on. M is not translated, but its loads and stores are
    # under MPRV when MPP is S or U.
    la    t0, pt2
    srli  t0, t0, 12
    li    t1, 8 << 60
    or    t0, t0, t1
    csrw  satp, t0
    li    a0, 0x1000
    ld    t1, 0(a0)             # load access fault: nothing there in M
    li    t0, (1 << 17) | (1 << 11)     # MPRV, MPP = S
    csrw  mstatus, t0
    ld    t1, 0(a0)             # load page fault: a U page, without SUM
    li    t0, 1 << 18
    csrs  mstatus, t0
    ld    t1, 0(a0)             # with SUM
    sd    t1, 8(a0)
    li    a0, 0x200008
    ld    t1, 0(a0)             # the megapage
    li    t0, (1 << 17)         # MPP = U
    csrw  mstatus, t0
    li    a0, 0x1000
    ld    t1, 0(a0)
    li    a0, 0x200008
    ld    t1, 0(a0)             # load page fault: not U's
    csrw  mstatus, zero

    # S, with nothing delegated: the faults go to M.
    la    s1, 1f
    la    t0, sfaults
    csrw  mepc, t0
    li    t0, 1 << 11
    csrw  mstatus, t0
    mret
1:  # Again, with the faults S can handle delegated to it, and PBMTE set.
    li    t0, (1 << 1) | (1 << 2) | (1 << 3) | (1 << 5) | (1 << 7) | (1 << 8) \
            | (1 << 12) | (1 << 13) | (1 << 15)
    csrw  medeleg, t0
    li    t0, 1 << 62
    csrw  menvcfg, t0
    la    s1, 2f
    la    t0, sfaults
    csrw  mepc, t0
    li    t0, 1 << 11
    csrw  mstatus, t0
    mret
2:  # TVM and TSR, with illegal instructions going to M again.
    csrw  medeleg, zero
    la    s1, 3f
    la    t0, stvm
    csrw  mepc, t0
    li    t0, (1 << 11) | (1 << 20) | (1 << 22)
    csrw  mstatus, t0
    mret
3:  # U-mode, under S: its ECALL and page faults delegated, then not.
    li    t0, (1 << 8) | (1 << 12) | (1 << 13) | (1 << 15)
    csrw  medeleg, t0
    la    s1, 4f
    la    t0, sumode
    csrw  mepc, t0
    li    t0, 1 << 11
    csrw  mstatus, t0
    mret
4:  csrw  medeleg, zero
    la    s1, 5f
    la    t0, sumode
    csrw  mepc, t0
    li    t0, 1 << 11
    csrw  mstatus, t0
    mret
5:  # S interrupts. Delegated, SSIP, which S sets itself, waits for SIE; a
    # software SEIP, which only M can set, is taken in S at once with SIE;
    # STIP, likewise M's, is taken in U whatever SIE says. Not delegated,
    # SSIP goes to M from S, even with MIE clear.
    li    t0, 0x222
    csrw  mideleg, t0
    csrw  mie, t0
    li    t0, 1 << 5            # STIP: pending, but S's are never taken in M
    csrs  mip, t0
    nop
    csrc  mip, t0
    la    s1, 6f
    la    t0, sints
    csrw  mepc, t0
    li    t0, 1 << 11
    csrw  mstatus, t0
    mret
6:  csrw  mideleg, zero
    li    t0, 2
    csrw  mie, t0
    csrs  mip, t0               # SSIP: M's now, and pending (MIE is clear)
    la    s1, 7f
    la    t0, sints_m
    csrw  mepc, t0
    li    t0, 1 << 11
    csrw  mstatus, t0
    mret
7:  csrw  mie, zero
    csrw  satp, zero

    li    a0, 1
    la    t0, tohost
    sw    a0, 0(t0)
    sw    zero, 4(t0)
8:  j     8b

# S-mode: accesses through the table, each either fine or a fault the
# handler (M's or S's) steps over.
sfaults:
    li    a0, 0x1000
    ld    t1, 0(a0)             # load page fault: U page, no SUM
    sd    t1, 0(a0)             # store page fault
    li    t0, 1 << 18
    csrs  sstatus, t0
    ld    t1, 0(a0)             # SUM
    sd    t1, 0(a0)
    li    a0, 0x1ffc
    ld    t1, 0(a0)             # crosses onto 0x2000, another page
    sd    t1, 0(a0)
    lw    t1, 2(a0)
    sh    t1, 3(a0)
    li    a0, 0x2ffd
    sw    t1, 0(a0)             # store page fault at 0x3000: R only
    lw    t1, 0(a0)             # fine: 0x3000 may be read
    li    a0, 0x4ffc
    lw    t1, 2(a0)             # load page fault at 0x5000: A clear
    csrc  sstatus, t0
    li    a0, 0x3000
    ld    t1, 0(a0)
    sd    t1, 0(a0)             # store page fault: R only
    li    a0, 0x4000
    ld    t1, 0(a0)
    sd    t1, 0(a0)             # store page fault: D clear (Svade)
    amoadd.w t1, zero, (a0)     # store page fault: an AMO is a store
    lr.w  t1, (a0)
    sc.w  t1, t1, (a0)          # store page fault, even with the reservation
    li    a0, 0x5000
    ld    t1, 0(a0)             # load page fault: A clear (Svade)
    li    a0, 0x6000
    ld    t1, 0(a0)             # load page fault: X only
    li    t0, 1 << 19
    csrs  sstatus, t0
    ld    t1, 0(a0)             # MXR
    sd    t1, 0(a0)             # store page fault: MXR does not give W
    csrc  sstatus, t0
    li    a0, 0x7000
    ld    t1, 0(a0)             # PBMT NC: a page fault unless menvcfg.PBMTE
    li    a0, 0x8000
    ld    t1, 0(a0)             # load page fault: PBMT 3 is reserved
    li    a0, 0x13008
    ld    t1, 0(a0)             # Svnapot: at 0x8030_3008
    sd    a0, 0(a0)
    li    a0, 0x14000
    ld    t1, 0(a0)             # load page fault: N with PPN[3:0] = 0100
    li    a0, 0x200ff8
    ld    t1, 0(a0)             # the megapage
    sd    t1, 0(a0)
    li    a0, 0x400000
    ld    t1, 0(a0)             # load page fault: a misaligned megapage
    li    a0, 0x600000
    ld    t1, 0(a0)             # load page fault: a reserved bit
    li    a0, 0x22000
    ld    t1, 0(a0)             # load page fault: a pointer at level 0
    li    a0, 0x23000
    ld    t1, 0(a0)             # load page fault: W without R
    li    a0, 0x24000
    ld    t1, 0(a0)             # G and the software bits change nothing
    li    a0, 0x40000000
    ld    t1, 0(a0)             # load access fault: PMP refuses the PTE
    sd    t1, 0(a0)             # store access fault
    li    a0, 0xc0000000
    ld    t1, 0(a0)             # load access fault: the PTE is not in memory
    li    a0, 0x4000000000
    ld    t1, 0(a0)             # load page fault: not canonical
    li    a0, 0xffffffc000000000
    ld    t1, 0(a0)             # load page fault: canonical, nothing there
    li    a0, 0x200000
    jalr  ra, 0(a0)             # instruction page fault: not executable
    li    a0, 0x20000
    jalr  ra, 0(a0)             # instruction page fault: U's code, even to S
    li    t0, 1 << 18
    csrs  sstatus, t0
    jalr  ra, 0(a0)             # SUM does not let S execute it either
    csrc  sstatus, t0
    li    a0, 0x6000
    jalr  ra, 0(a0)             # the X-only page: runs pagea's RET
    csrr  t1, satp
    csrw  satp, t1
    sfence.vma
    sfence.vma a0, zero
    .word 0x16050073            # sinval.vma a0
    .word 0x18000073            # sfence.w.inval
    .word 0x18100073            # sfence.inval.ir
    csrr  t1, sstatus
    csrr  t1, mstatus           # illegal: M's
    ecall                       # back to M

# S-mode with TVM and TSR.
stvm:
    csrr  t1, satp              # illegal: TVM
    sfence.vma                  # illegal: TVM
    .word 0x16000073            # sinval.vma: illegal, TVM
    .word 0x18000073            # sfence.w.inval: fine
    sret                        # illegal: TSR
    ecall

# S-mode sends U to ucode, at VA 0x20000; U's ECALL resumes at s2.
sumode:
    la    s2, 1f
    li    t0, 0x20000
    csrw  sepc, t0
    li    t0, 1 << 8
    csrc  sstatus, t0           # SPP = U
    sret
1:  ecall

# S-mode interrupts, delegated.
sints:
    li    t0, 2
    csrs  sip, t0               # SSIP: pending, but SIE is clear
    nop
    li    t0, 2
    csrs  sstatus, t0           # SIE: taken now
    nop
    csrc  sstatus, t0
    ecall                       # M sets SEIP: see mhandler
    li    t0, 2
    csrs  sstatus, t0           # taken
    nop
    csrc  sstatus, t0
    ecall                       # M trades SEIP for STIP
    la    s2, 1f
    la    t0, ucode_stip
    li    t1, 0x80000000
    sub   t0, t0, t1            # ... its VA: ucode is at 0x20000
    la    t1, ucode
    li    t2, 0x80000000
    sub   t1, t1, t2
    sub   t0, t0, t1
    li    t1, 0x20000
    add   t0, t0, t1
    csrw  sepc, t0
    li    t0, 1 << 8
    csrc  sstatus, t0
    sret                        # STIP: taken in U, with SIE clear
1:  ecall                       # M clears STIP

# S-mode interrupts, not delegated: SSIP goes to M.
sints_m:
    nop
    ecall

    .align 2
# M's handler. ECALL from S (and the S interrupt sequence's) resume M at
# s1, after setting up what sints needs next; from U, resume S at s2.
mhandler:
    csrr  t5, mcause
    bltz  t5, minterrupt
    li    t6, 1
    beq   t5, t6, mfetch
    li    t6, 12
    beq   t5, t6, mfetch
    li    t6, 8
    beq   t5, t6, mfrom_u
    li    t6, 9
    beq   t5, t6, mfrom_s
    csrr  t5, mepc
    addi  t5, t5, 4
    csrw  mepc, t5
    mret
mfetch:
    csrw  mepc, ra
    mret
mfrom_u:
    csrw  mepc, s2
    li    t5, 3 << 11
    csrc  mstatus, t5
    li    t5, 1 << 11           # back to S
    csrs  mstatus, t5
    mret
mfrom_s:
    # sints's ECALLs: the first sets SEIP, the second trades it for STIP,
    # and the third clears STIP and ends it.
    la    t5, sints
    csrr  t6, mepc
    bltu  t6, t5, 1f
    la    t5, sints_m
    bgeu  t6, t5, 1f
    csrr  t5, mip
    andi  t5, t5, (1 << 9) | (1 << 5)
    li    t6, 1 << 5
    beq   t5, t6, 3f            # third
    csrr  t6, mepc
    addi  t6, t6, 4
    csrw  mepc, t6
    li    t6, 1 << 9
    bnez  t5, 2f
    csrs  mip, t6               # first: SEIP
    mret
2:  csrc  mip, t6               # second: STIP for SEIP
    li    t6, 1 << 5
    csrs  mip, t6
    mret
3:  csrc  mip, t6
1:  csrw  mepc, s1
    li    t5, 3 << 11
    csrs  mstatus, t5
    mret
minterrupt:
    li    t5, 0x222             # an S interrupt M kept: clear it
    csrc  mip, t5
    mret

    .align 2
# S's handler: interrupts are cleared at their source or masked; fetch
# faults return to ra; an ECALL from U resumes S at s2; the rest are
# stepped over.
shandler:
    csrr  t5, scause
    bltz  t5, sinterrupt
    li    t6, 12
    beq   t5, t6, sfetch
    li    t6, 8
    beq   t5, t6, sfrom_u
    csrr  t5, sepc
    addi  t5, t5, 4
    csrw  sepc, t5
    sret
sfetch:
    csrw  sepc, ra
    sret
sfrom_u:
    csrw  sepc, s2
    li    t5, 1 << 8
    csrs  sstatus, t5           # back to S
    sret
sinterrupt:
    # SSIP is S's to clear; STIP and SEIP are M's, so S masks them.
    slli  t5, t5, 1
    srli  t5, t5, 1
    li    t6, 1
    sll   t5, t6, t5
    li    t6, 2
    beq   t5, t6, 1f
    csrc  sie, t5
    sret
1:  csrc  sip, t5
    sret

# U-mode code, mapped at VA 0x20000; its last instruction straddles onto
# 0x21000, which is not mapped.
    .balign 4096
ucode:
    li    a0, 0x1000
    ld    t1, 0(a0)             # its own page
    sd    t1, 0(a0)
    li    a0, 0x1ffc
    ld    t1, 0(a0)             # across two of its pages
    li    a0, 0x3000
    ld    t1, 0(a0)             # load page fault: S's page
    li    a0, 0x200008
    ld    t1, 0(a0)             # load page fault: S's megapage
    li    a0, 0x80000000
    ld    t1, 0(a0)             # load page fault: S's gigapage
    csrr  t1, sstatus           # illegal
    jal   ra, ustraddle         # instruction page fault at 0x21000
    ecall
ucode_stip:
    nop                         # STIP is taken before this
    ecall
    .fill (ucode + 0xffc - .), 1, 0
    .half 0x0001                # c.nop, not run
ustraddle:
    .half 0x0013                # addi x0, x0, 0, its upper half on the next page
    .half 0x0000

    .section .tohost, "aw", @progbits
    .align 6
    .globl tohost
tohost: .dword 0
    .align 6
    .globl fromhost
fromhost: .dword 0

    .data
    .balign 4096
pt2:    .fill 512, 8, 0
pt1:    .fill 512, 8, 0
pt0:    .fill 512, 8, 0
ptdeny: .fill 512, 8, 0
pagea:  ret                     # run through the X-only page at 0x6000
        .fill 511 * 2 + 1, 4, 0
pageb:  .fill 512, 8, 0         # keeps pagec from following pagea
pagec:  .fill 512, 8, 0
