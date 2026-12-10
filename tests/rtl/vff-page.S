# Directed test: vector loads in S-mode under Sv39 whose elements cross
# from one 4 KiB page onto the next, both mapped -- fault-only-first
# (vle8ff) and plain (vle8), with the second page's translation in the
# DTLB and not (sfence.vma first). Linux hung on the board in a vle8ff
# strlen that ran over a page boundary; this runs in lockstep with Spike.
#
#   VA 0x8000_0000 (1 GiB)  identity, RWX: where M and S run
#   VA 0x0000_1000          pagea, RW      VA 0x0000_2000  pageb, RW
#   VA 0x0000_3000          nothing (vle8ff stops there, past element 0)
#include "audit.h"
#ifdef UMODE
#define SFENCE
#else
#define SFENCE sfence.vma
#endif

#ifdef UMODE
#define PTE_LEAF_RW  0xd7       // V R W U A D
#define PTE_LEAF_RWX 0xdf       // V R W X U A D
#define RUN_MODE 0
#else
#define PTE_LEAF_RW  0xc7       // V R W A D
#define PTE_LEAF_RWX 0xcf       // V R W X A D
#define RUN_MODE 1
#endif
#define PTE_PTR      0x01

    audit_start
    li    t0, MSTATUS_VS
    csrs  mstatus, t0

    # Fill pagea and pageb with nonzero bytes (a strlen never stops early).
    la    a0, pagea
    li    a1, 8192
    li    a2, 1
1:  sb    a2, 0(a0)
    addi  a2, a2, 7
    andi  a2, a2, 0x7f
    ori   a2, a2, 1
    addi  a0, a0, 1
    addi  a1, a1, -1
    bnez  a1, 1b

    # The table.
    la    a0, root
    li    t0, (0x80000000 >> 12) << 10 | PTE_LEAF_RWX
    sd    t0, 16(a0)                    # root[2]: the identity gigapage
    la    t1, l1
    srli  t1, t1, 12
    slli  t1, t1, 10
    ori   t1, t1, PTE_PTR
    sd    t1, 0(a0)                     # root[0] -> l1
    la    a0, l1
    la    t1, l0
    srli  t1, t1, 12
    slli  t1, t1, 10
    ori   t1, t1, PTE_PTR
    sd    t1, 0(a0)                     # l1[0] -> l0
    la    a0, l0
    la    t1, pagea
    srli  t1, t1, 12
    slli  t1, t1, 10
    ori   t1, t1, PTE_LEAF_RW
    sd    t1, 8(a0)                     # l0[1]: VA 0x1000 -> pagea
    la    t1, pageb
    srli  t1, t1, 12
    slli  t1, t1, 10
    ori   t1, t1, PTE_LEAF_RW
    sd    t1, 16(a0)                    # l0[2]: VA 0x2000 -> pageb

    la    t0, root
    srli  t0, t0, 12
    li    t1, 8 << 60
    or    t0, t0, t1
    csrw  satp, t0
    sfence.vma
    enter RUN_MODE, stest
    pass

    # S: for each start, 0x2000 - k for k in the list, a vle8ff and a vle8
    # of 128 bytes (e8, m8), cold (sfence.vma first) and warm.
stest:
    la    s5, starts
    li    s6, 128
2:  ld    s7, 0(s5)
    beqz  s7, 5f
    li    a0, 0x2000
    sub   a0, a0, s7
    vsetvli t1, s6, e8, m8, ta, ma
    SFENCE
    vle8ff.v v8, (a0)
    csrr  t2, vl
    bne   t2, s6, 9f
    vle8ff.v v16, (a0)
    csrr  t2, vl
    bne   t2, s6, 9f
    SFENCE
    vle8.v v8, (a0)
    vle8.v v16, (a0)
    vmsne.vv v0, v8, v16
    vfirst.m t3, v0
    bgez  t3, 9f
    # A load from pageb running into the unmapped 0x3000: cut past element 0.
    li    a0, 0x3000
    sub   a0, a0, s7
    SFENCE
    vle8ff.v v8, (a0)
    csrr  t2, vl
    bne   t2, s7, 9f
    vsetvli t1, s6, e8, m8, ta, ma
    vle8ff.v v8, (a0)
    csrr  t2, vl
    bne   t2, s7, 9f
    vsetvli t1, s6, e8, m8, ta, ma
    addi  s5, s5, 8
    j     2b
5:  ecall
9:  li    a0, (2 << 1) | 1              # vl or data wrong: report it as test 2
    j     report

irq_hook:
    mret

    audit_tail

    .data
    .align 3
starts: .dword 1, 2, 7, 8, 9, 17, 50, 64, 100, 127, 0
    .align 12
root:   .zero 4096
l1:     .zero 4096
l0:     .zero 4096
pagea:  .zero 4096
pageb:  .zero 4096
