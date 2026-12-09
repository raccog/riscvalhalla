# Audit #7, #9, #12 and #14, the hypervisor's CSRs:
#   #7  mstatus.TVM does not count in V = 1: from VS or VU, hgatp is a
#       virtual-instruction exception, and so is satp from VU, whatever TVM;
#   #12 bit 63 (SE) of mstateen1-3 and hstateen1-3 is writable with H, and
#       gates sstateen1-3 and hstateen1-3 as SE0 gates the 0s;
#   #9  VSTIP, from the guest's Sstc compare, reads right straight after a
#       write to vstimecmp or htimedelta;
#   #14 writes to mip.VSSIP and to hvip under a live VSTIP report what
#       they wrote (the commit log's CSR value).
#include "audit.h"

#define CSR_HGATP 0x680
#define CSR_HIP   0x644
#define CSR_HVIP  0x645

    audit_start
    csrw  hgatp, zero
    csrw  vsatp, zero

    # ----- #7: TVM set.
    li    t0, MSTATUS_TVM
    csrs  mstatus, t0
    clear
    enter 1, read_hgatp, 1          # VS
    expect CAUSE_VIRTUAL, 1
    clear
    enter 0, read_hgatp, 1          # VU
    expect CAUSE_VIRTUAL, 2
    clear
    enter 0, read_satp, 1           # VU
    expect CAUSE_VIRTUAL, 3
    clear
    enter 1, read_hgatp, 0          # HS: TVM traps it
    expect CAUSE_ILLEGAL, 4
    li    t0, MSTATUS_TVM
    csrc  mstatus, t0

    # ----- #12: the SE bits of mstateen1-3 and hstateen1-3.
    li    t0, 1 << 63
    csrw  CSR_MSTATEEN1, t0
    csrr  t1, CSR_MSTATEEN1
    bne   t1, t0, f5
    csrw  CSR_MSTATEEN3, t0
    csrr  t1, CSR_MSTATEEN3
    bne   t1, t0, f5
    csrs  CSR_MSTATEEN0, t0         # (SE0, for hstateen0 below)
    csrw  CSR_HSTATEEN1, t0
    csrr  t1, CSR_HSTATEEN1
    bne   t1, t0, f6
    # From HS: hstateen1 and sstateen1 are now reachable.
    clear
    enter 1, read_stateen1, 0
    expect 0, 7
    # From VS: sstateen1, with hstateen1.SE set.
    clear
    enter 1, read_sstateen1, 1
    expect 0, 8
    # hstateen1.SE clear: VS's sstateen1 is a virtual-instruction exception.
    csrw  CSR_HSTATEEN1, zero
    clear
    enter 1, read_sstateen1, 1
    expect CAUSE_VIRTUAL, 9
    # mstateen1.SE clear: HS's sstateen1 is illegal, hstateen1 reads zero.
    csrw  CSR_MSTATEEN1, zero
    csrr  t1, CSR_HSTATEEN1
    bnez  t1, f6
    clear
    enter 1, read_sstateen1, 0
    expect CAUSE_ILLEGAL, 10

    # ----- #9: menvcfg.STCE, henvcfg.STCE, mcounteren.TM.
    li    t0, MENVCFG_STCE
    csrs  menvcfg, t0
    csrs  CSR_HENVCFG, t0
    li    t0, 2
    csrs  mcounteren, t0
    csrw  CSR_HTIMEDELTA, zero
    li    t0, -1
    csrw  CSR_VSTIMECMP, t0
    csrr  t1, mip
    andi  t1, t1, 1 << 6
    bnez  t1, f11
    csrw  CSR_VSTIMECMP, zero       # VSTIP at once
    csrr  t1, mip
    andi  t1, t1, 1 << 6
    beqz  t1, f12
    csrr  t1, CSR_HIP
    andi  t1, t1, 1 << 6
    beqz  t1, f12
    csrr  t1, time
    addi  t1, t1, 1000
    csrw  CSR_VSTIMECMP, t1         # not yet ...
    csrr  t1, mip
    andi  t1, t1, 1 << 6
    bnez  t1, f13
    li    t0, 100000
    csrw  CSR_HTIMEDELTA, t0        # ... but with the guest's time ahead, yes
    csrr  t1, mip
    andi  t1, t1, 1 << 6
    beqz  t1, f14

    # ----- #14: hvip under that live VSTIP, and mip.VSSIP.
    csrw  CSR_HVIP, zero
    li    t0, 1 << 2
    csrs  mip, t0
    csrr  t1, CSR_HVIP
    andi  t1, t1, 1 << 2
    beqz  t1, f15
    csrc  mip, t0
    csrw  CSR_VSTIMECMP, t0
    li    t0, -1
    csrw  CSR_VSTIMECMP, t0
    pass
f5:  fail 5
f6:  fail 6
f11: fail 11
f12: fail 12
f13: fail 13
f14: fail 14
f15: fail 15

read_hgatp:
    csrr  t1, hgatp
    ecall
read_satp:
    csrr  t1, satp
    ecall
read_stateen1:
    csrr  t1, CSR_HSTATEEN1
    csrr  t1, CSR_SSTATEEN1
    ecall
read_sstateen1:
    csrr  t1, CSR_SSTATEEN1
    ecall

irq_hook:
    mret

    audit_tail
