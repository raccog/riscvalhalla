# Audit #1 and #13: the CBOs' PMP and PMA checks cover the whole 64-byte
# block. PMP entry 0 (NA4) gives S nothing in the last 4-byte grain of
# `blk`: a CBO.ZERO from S anywhere in that block must raise a store access
# fault and write nothing, as sail (and the interpreter) check the block
# whole. Spike checks only the byte at x[rs1] and zeroes the block; the
# cosim brings it back into line after the trap. And CLEAN/FLUSH/INVAL of
# a block past the end of RAM fault as CBO.ZERO's does.
#include "audit.h"

    audit_start
    # Entry 0: NA4 over blk+60, no permission (S and U).
    la    t0, blk
    addi  t0, t0, 60
    srli  t0, t0, 2
    csrw  pmpaddr0, t0
    li    t0, 0x10                  # NA4, ---
    csrw  pmpcfg0, t0
    # CBIE=01 (flush), CBCFE, CBZE for S.
    li    t0, (1 << 4) | (1 << 6) | (1 << 7)
    csrw  menvcfg, t0

    # Fill blk with a pattern.
    la    a0, blk
    li    t0, 0x5a5a5a5a5a5a5a5a
    li    t1, 8
1:  sd    t0, 0(a0)
    addi  a0, a0, 8
    addi  t1, t1, -1
    bnez  t1, 1b

    clear
    enter 1, s_zero
    expect CAUSE_ST_ACC, 1
    # Nothing written: not the denied grain, nor the rest.
    la    a0, blk
    li    t0, 0x5a5a5a5a5a5a5a5a
    ld    t1, 0(a0)
    bne   t1, t0, f2
    ld    t1, 56(a0)
    bne   t1, t0, f2

    # CLEAN, FLUSH and INVAL (as a flush) from S over the same block: PMP
    # refuses a grain of it, so each faults too.
    clear
    enter 1, s_clean
    expect CAUSE_ST_ACC, 3
    clear
    enter 1, s_flush
    expect CAUSE_ST_ACC, 4
    clear
    enter 1, s_inval
    expect CAUSE_ST_ACC, 5

    # A block with no PMP entry over any of it: each one is fine.
    clear
    enter 1, s_fine
    expect 0, 6
    la    a0, blk2
    ld    t1, 8(a0)
    bnez  t1, f7

    # #13: past the end of RAM, in M: each faults.
    li    a0, 0xc0000000
    clear
    cbo.clean (a0)
    expect CAUSE_ST_ACC, 8
    clear
    cbo.flush (a0)
    expect CAUSE_ST_ACC, 9
    clear
    cbo.inval (a0)
    expect CAUSE_ST_ACC, 10
    clear
    cbo.zero (a0)
    expect CAUSE_ST_ACC, 11
    pass
f2: fail 2
f7: fail 7

s_zero:
    la    a0, blk
    addi  a0, a0, 8                 # inside the block, in a granted grain
    cbo.zero (a0)
    ecall
s_clean:
    la    a0, blk
    cbo.clean (a0)
    ecall
s_flush:
    la    a0, blk
    addi  a0, a0, 4
    cbo.flush (a0)
    ecall
s_inval:
    la    a0, blk
    addi  a0, a0, 32
    cbo.inval (a0)
    ecall
s_fine:
    la    a0, blk2
    li    t0, -1
    sd    t0, 8(a0)
    cbo.clean (a0)
    cbo.flush (a0)
    cbo.inval (a0)
    addi  a0, a0, 40
    cbo.zero (a0)
    ecall

irq_hook:
    mret

    audit_tail

    .data
    .align 6
blk:  .skip 64
blk2: .skip 64
