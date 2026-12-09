# Audit #3 to #6, the vector unit:
#   #3  a mask result (compares, vmadc/vmsbc) may overlap a wider source
#       group only in its lowest register, and viota.m's destination group
#       may not overlap vs2 at all: Spike raises illegal-instruction, as
#       the spec makes these reserved (the core, writing in place, would
#       otherwise corrupt a source before reading it);
#   #4  LOAD-FP/STORE-FP with width 100 (FLQ/FSQ) is illegal without Q,
#       not an EEW-8 vector access;
#   #5  (not a bug) the whole-register loads and stores run with vill set,
#       but vmv<nr>r.v, whose EEW is SEW, depends on vtype and traps;
#   #6  a fault-only-first segment load that writes field 0 of element 0
#       and faults on field 1 leaves mstatus.VS Dirty.
#include "audit.h"

#define FLQ_F1_A0 .word 0x00054087      // flq  f1, 0(a0)
#define FSQ_F1_A0 .word 0x00154027      // fsq  f1, 0(a0)

    audit_start
    li    t0, MSTATUS_VS
    csrs  mstatus, t0

    # ----- #3: LMUL = 2, SEW = 8, vl = 32.
    li    t0, 32
    vsetvli t1, t0, e8, m2, ta, mu
    vid.v v2
    vid.v v4
    clear
    vmseq.vv v3, v2, v4             # v3 is vs2's second register
    expect CAUSE_ILLEGAL, 1
    clear
    vmseq.vv v5, v2, v4             # ... and here vs1's
    expect CAUSE_ILLEGAL, 2
    clear
    vmsltu.vx v3, v2, t0
    expect CAUSE_ILLEGAL, 3
    clear
    vmadc.vvm v3, v2, v4, v0
    expect CAUSE_ILLEGAL, 4
    clear
    vmsbc.vx  v5, v4, t0
    expect CAUSE_ILLEGAL, 5
    clear
    viota.m v2, v3                  # vd v2-v3 holds vs2
    expect CAUSE_ILLEGAL, 6
    # The lowest register is allowed, and so is no overlap at all.
    clear
    vmseq.vv v2, v2, v4
    vmseq.vv v4, v2, v4
    vmadc.vvm v6, v2, v4, v0
    viota.m v8, v1
    expect 0, 7
    # The FP compares likewise (SEW = 32, LMUL = 2).
    li    t0, 8
    vsetvli t1, t0, e32, m2, ta, mu
    clear
    vmfeq.vv v5, v2, v4
    expect CAUSE_ILLEGAL, 8
    clear
    vmfeq.vv v4, v2, v4
    expect 0, 9

    # ----- #4: FLQ and FSQ, where vtype would make them legal vle8/vse8.
    li    t0, 16
    vsetvli t1, t0, e8, m1, ta, mu
    la    a0, buf
    clear
    FLQ_F1_A0
    expect CAUSE_ILLEGAL, 10
    clear
    FSQ_F1_A0
    expect CAUSE_ILLEGAL, 11

    # ----- #5: vill set, then whole-register moves and loads/stores.
    li    t0, 1 << 63
    vsetvl t1, zero, t0
    csrr  t1, vtype
    bgez  t1, f12
    li    t0, 0x0123456789abcdef
    la    a0, buf
    sd    t0, 0(a0)
    sd    t0, 8(a0)
    clear
    vl1re8.v v8, (a0)
    vs1r.v  v8, (a0)
    expect 0, 13
    # vmv<nr>r.v's EEW is SEW, so unlike the whole-register loads and
    # stores it depends on vtype: illegal with vill (as in Spike).
    vmv1r.v v9, v8
    expect CAUSE_ILLEGAL, 16
    clear
    vmv8r.v v16, v8
    expect CAUSE_ILLEGAL, 17

    # ----- #6: vlseg2e8ff.v in S, from the last byte of a page whose next
    # page PMP refuses S: field 0 loads, field 1 faults.
    # PMP entry 0: NAPOT over `deny` (4 KiB), no permission.
    la    t0, deny
    srli  t0, t0, 2
    addi  t0, t0, 0x1ff
    csrw  pmpaddr0, t0
    li    t0, 0x18
    csrw  pmpcfg0, t0
    la    a0, deny
    li    t0, 0x77
    sb    t0, -1(a0)
    li    t0, 4
    vsetvli t1, t0, e8, m1, ta, mu
    vmv.v.i v4, 0
    vmv.v.i v5, 0
    # VS Clean.
    li    t0, MSTATUS_VS
    csrc  mstatus, t0
    li    t0, 2 << 9
    csrs  mstatus, t0
    clear
    enter 1, s_ff
    expect 5, 14                    # load access fault
    csrr  t0, mstatus
    srli  t0, t0, 9
    andi  t0, t0, 3
    li    t1, 3
    clear
    beq   t0, t1, 1f
    # VS not Dirty: then the load must have written nothing.
    vmv.x.s t2, v4
    andi  t2, t2, 0xff
    beqz  t2, 1f
    li    s3, 1
1:  expect 0, 15
    pass
f12: fail 12

s_ff:
    la    a0, deny
    addi  a0, a0, -1
    vlseg2e8ff.v v4, (a0)
    ecall

irq_hook:
    mret

    audit_tail

    .data
    .align 4
buf:  .skip 64
    .align 12
page: .skip 4096
deny: .skip 4096
