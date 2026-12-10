# Directed test: scalar accesses that end in CHK or with a walk fault,
# straight after a fault-only-first load that ran to its end (or was cut),
# with no other vector instruction between. The vector unit's "a fault
# here ends the instruction" (fault-only-first past element 0) outlives the
# vle8ff until the next vector instruction starts; MEM once read it for any
# step, so a failing SC, an LR off RAM or a scalar page fault then went to
# VEC and waited for a vector unit with nothing to do: the core hung. Linux
# hit it on the board when an interrupt fell between a vle8ff and the next
# vector instruction, at its exit path's `sc.d zero, a2, (sp)`.
#
# M runs the CHK cases (SC with no reservation, LR on a device), then S, under
# Sv39, a load from an unmapped page after a vle8ff. Lockstep with Spike.
#
#   VA 0x8000_0000 (1 GiB)  identity, RWX: where M and S run
#   VA 0x0000_1000          data, RW       VA 0x0000_2000  nothing
#include "audit.h"

#define PTE_LEAF_RW  0xc7       // V R W A D
#define PTE_LEAF_RWX 0xcf       // V R W X A D
#define PTE_PTR      0x01
#define UART         0x10000000

.macro ff_full                  # a vle8ff that runs to its end: vl = 16
    li    t0, 16
    vsetvli t1, t0, e8, m1, ta, ma
    la    a0, data
    vle8ff.v v8, (a0)
.endm

    audit_start
    li    t0, MSTATUS_VS
    csrs  mstatus, t0
    la    a0, data
    li    t0, 0x0101010101010101
    sd    t0, 0(a0)
    sd    t0, 8(a0)

    # An SC with no reservation fails (rd = 1) without a fault.
    ff_full
    la    a1, scratch
    sc.d  t2, zero, (a1)
    li    t3, 1
    bne   t2, t3, fail2

    # An LR on a device faults (load access).
    clear
    ff_full
    li    a1, UART
    lr.d  t2, (a1)
    expect 5, 3

    # A store-conditional to a device: a store access fault.
    clear
    li    t0, 16
    vsetvli t1, t0, e8, m1, ta, ma
    la    a0, data
    vle8ff.v v8, (a0)
    li    a1, UART
    sc.d  t2, zero, (a1)
    expect 7, 4

    # S under Sv39: a vle8ff to its end, then a scalar load from an unmapped
    # page (page fault, delegated to M here) and a store to one.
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
    sd    t1, 0(a0)
    la    a0, l0
    la    t1, data
    srli  t1, t1, 12
    slli  t1, t1, 10
    ori   t1, t1, PTE_LEAF_RW
    sd    t1, 8(a0)                     # VA 0x1000 -> data
    la    t0, root
    srli  t0, t0, 12
    li    t1, 8 << 60
    or    t0, t0, t1
    csrw  satp, t0
    sfence.vma
    clear
    enter 1, stest
    li    t6, 99                        # S saw both page faults
    bne   s3, t6, fail5
    pass

stest:
    li    t0, 16
    vsetvli t1, t0, e8, m1, ta, ma
    li    a0, 0x1000
    vle8ff.v v8, (a0)
    li    a1, 0x2000
    ld    t2, 0(a1)                     # load page fault (13)
    li    t6, 13
    bne   s3, t6, 1f
    li    s3, 0
    vle8ff.v v8, (a0)
    sd    t2, 0(a1)                     # store page fault (15)
    li    t6, 15
    bne   s3, t6, 1f
    li    s3, 99                        # both: M checks for 99
1:  ecall

fail2:
    fail  2
fail5:
    fail  5

irq_hook:
    mret

    audit_tail

    .data
    .align 3
scratch: .dword 0
    .align 12
root:   .zero 4096
l1:     .zero 4096
l0:     .zero 4096
data:   .zero 4096
