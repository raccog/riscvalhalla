# Directed test: the /vff loop that hung Linux on the board, bare: in U
# under Sv39, over 2 MiB of 4 KiB pages (more than the cache and the DTLB
# hold), for each page j a few scalar stores near its end, then a vle8ff of
# 128 bytes from 64 - (j % 48) bytes before its end, onto page j + 1, which
# is mapped; the string ends 17 bytes before the boundary. Three sweeps.
# Runs in lockstep with Spike; checks vl and the terminator's index itself.
#
#   VA 0x8000_0000 (1 GiB)        identity, RWX U: where M and U run
#   VA 0x0020_0000 .. 0x003f_ffff  4 KiB pages onto `area` (2 MiB)
#include "audit.h"

#define PTE_LEAF_RW  0xd7       // V R W U A D
#define PTE_LEAF_RWX 0xdf       // V R W X U A D
#define PTE_PTR      0x01
#define AREA_VA      0x00200000

    audit_start
    li    t0, MSTATUS_VS
    csrs  mstatus, t0

    # Fill the area with nonzero bytes.
    la    a0, area
    li    a1, 512 * 4096
    li    a2, 0x0101010101010101
1:  sd    a2, 0(a0)
    addi  a0, a0, 8
    addi  a1, a1, -8
    bnez  a1, 1b

    # The table: root[2] the identity gigapage, root[0] -> l1, l1[1] -> l0
    # (VA 2 MiB to 4 MiB), l0[j] -> area + j pages.
    la    a0, root
    li    t0, (0x80000000 >> 12) << 10 | PTE_LEAF_RWX
    sd    t0, 16(a0)
    la    t1, l1
    srli  t1, t1, 12
    slli  t1, t1, 10
    ori   t1, t1, PTE_PTR
    sd    t1, 0(a0)
    la    a0, l1
    la    t1, l0
    srli  t1, t1, 12
    slli  t1, t1, 10
    ori   t1, t1, PTE_PTR
    sd    t1, 8(a0)
    la    a0, l0
    la    t1, area
    srli  t1, t1, 12
    slli  t1, t1, 10
    ori   t1, t1, PTE_LEAF_RW
    li    t2, 1 << 10
    li    a1, 512
2:  sd    t1, 0(a0)
    add   t1, t1, t2
    addi  a0, a0, 8
    addi  a1, a1, -1
    bnez  a1, 2b

    la    t0, root
    srli  t0, t0, 12
    li    t1, 8 << 60
    or    t0, t0, t1
    csrw  satp, t0
    sfence.vma
#ifdef LINUXISH
    # As Linux has it: U's ECALLs and S's timer (Sstc) go to S, whose
    # handler re-arms stimecmp a little ahead and returns.
    # S runs at the alias VA 0xc000_0000 of the same memory, not U.
    la    a0, root
    li    t0, (0x80000000 >> 12) << 10 | 0xcf
    sd    t0, 24(a0)
    sfence.vma
    la    t0, shandler
    li    t1, 0x40000000
    add   t0, t0, t1
    csrw  stvec, t0
    li    t0, 1 << 8
    csrw  medeleg, t0
    li    t0, 1 << 5
    csrw  mideleg, t0
    li    t0, MENVCFG_STCE
    csrs  0x30a, t0                     # menvcfg
    li    t0, 2
    csrs  mcounteren, t0
#ifndef NOTIMER
    csrr  t0, time
    addi  t0, t0, 20
    csrw  CSR_STIMECMP, t0
    li    t0, 1 << 5
    csrw  sie, t0
#endif
#endif
    enter 0, utest
    pass

utest:
    li    s9, 3                         # sweeps
    li    s6, 128
3:  li    s5, 0                         # j
4:  li    t0, 48
    remu  t1, s5, t0
#ifdef NOCROSS
    li    t0, 200
#else
    li    t0, 64
#endif
    sub   s7, t0, t1                    # bytes before the boundary: 64 - j % 48
    slli  a0, s5, 12
    li    t0, AREA_VA + 4096
    add   a0, a0, t0                    # page j + 1
    sub   a0, a0, s7                    # the start
    # Scalar stores, as the C loop's: the string, then its terminator 17
    # bytes before the boundary.
    li    t0, 0x61
    mv    t1, a0
    addi  t2, s7, -17
    beqz  t2, 6f
5:  sb    t0, 0(t1)
    addi  t1, t1, 1
    addi  t2, t2, -1
    bnez  t2, 5b
6:  sb    zero, 0(t1)
    mv    s8, t1
#ifndef NOVEC
    vsetvli t1, s6, e8, m8, ta, ma
#ifdef PLAIN
    vle8.v v8, (a0)
#else
    vle8ff.v v8, (a0)
#endif
    csrr  t2, vl
    bne   t2, s6, 9f
    vmseq.vi v0, v8, 0
    vfirst.m t3, v0
    addi  t4, s7, -17
    bne   t3, t4, 9f
#endif
#if defined(LINUXISH) && !defined(NOECALL)
    ecall
#endif
    # Put the byte back for the next sweep.
    li    t0, 0x61
    sb    t0, 0(s8)
    addi  s5, s5, 1
    li    t0, 511
    bltu  s5, t0, 4b
    addi  s9, s9, -1
    bnez  s9, 3b
#ifdef LINUXISH
    li    a7, 1
#endif
    ecall
9:  li    a0, (2 << 1) | 1
    j     report

irq_hook:
    mret

#ifdef LINUXISH
    .align 2
shandler:
    csrw  sscratch, t0
    csrr  t0, scause
    bltz  t0, 1f
    # An ECALL: a7 = 1 means done (hand it to M); else step over it.
    bnez  a7, 2f
    csrr  t0, sepc
    addi  t0, t0, 4
    csrw  sepc, t0
    csrr  t0, sscratch
    sret
1:
#ifdef KSAVE
    # As Linux's trap entry and a context switch: VS off, then on to save
    # and restore every vector register and vl/vtype/vstart, then sstatus
    # back as it was.
    la    t0, ksave_area
    sd    t1, 0(t0)
    sd    t2, 8(t0)
    sd    a0, 16(t0)
    sd    a1, 24(t0)
    li    t1, MSTATUS_VS
    csrrc a1, sstatus, t1               # a1: sstatus as it was
    csrs  sstatus, t1                   # VS on (Dirty) for the save
    csrr  t1, vstart
    sd    t1, 32(t0)
    csrr  t1, vtype
    sd    t1, 40(t0)
    csrr  t1, vl
    sd    t1, 48(t0)
    la    a0, kvregs
    vsetvli t1, x0, e8, m8, ta, ma
    vse8.v v0, (a0)
    add   a0, a0, t1
    vse8.v v8, (a0)
    add   a0, a0, t1
    vse8.v v16, (a0)
    add   a0, a0, t1
    vse8.v v24, (a0)
    la    a0, kvregs
    vle8.v v0, (a0)
    add   a0, a0, t1
    vle8.v v8, (a0)
    add   a0, a0, t1
    vle8.v v16, (a0)
    add   a0, a0, t1
    vle8.v v24, (a0)
    la    t0, ksave_area
    ld    t1, 48(t0)
    ld    t2, 40(t0)
    vsetvl x0, t1, t2
    ld    t1, 32(t0)
    csrw  vstart, t1
    csrw  sstatus, a1
    ld    t1, 0(t0)
    ld    t2, 8(t0)
    ld    a0, 16(t0)
    ld    a1, 24(t0)
#endif
    csrr  t0, time
    addi  t0, t0, 37
    csrw  CSR_STIMECMP, t0
    csrr  t0, sscratch
    sret
2:  ecall                               # from S: M's handler resumes at s1 and passes
#endif

    audit_tail

    .data
    .align 12
root:   .zero 4096
l1:     .zero 4096
l0:     .zero 4096
ksave_area: .zero 64
    .align 6
kvregs: .zero 512

    .bss
    # Past 0x8008_0000, where tests/board/mkimage.py puts its reporter.
    .zero 0x100000
    .align 12
area:   .zero 512 * 4096
