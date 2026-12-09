# Audit #8: a CSRRS/CSRRC of mip computes what it writes from the
# software-writable SEIP bit, not from the PLIC's SEIP line ORed into what
# it reads. With the line high (the UART's THRE interrupt at the PLIC's S
# context) and the software bit clear, clearing SSIP through mip must leave
# the software bit clear, so that mip.SEIP falls with the line.
#include "audit.h"

#define PLIC_PRIO10    0x0c000028
#define PLIC_ENABLE_S  0x0c002080
#define PLIC_THRESH_S  0x0c201000
#define PLIC_CLAIM_S   0x0c201004
#define UART_IER       0x10000001

    audit_start
    csrw  mie, zero
    li    t0, 1
    li    t1, PLIC_PRIO10
    sw    t0, 0(t1)
    li    t0, 1 << 10
    li    t1, PLIC_ENABLE_S
    sw    t0, 0(t1)
    li    t1, PLIC_THRESH_S
    sw    zero, 0(t1)
    li    t0, 2                     # ETBEI: THRE raises the line
    li    t1, UART_IER
    sb    t0, 0(t1)
    li    t2, 100
1:  csrr  t0, mip
    andi  t0, t0, 1 << 9
    bnez  t0, 2f
    addi  t2, t2, -1
    bnez  t2, 1b
    fail  1                         # the line never rose
2:  csrci mip, 1 << 1               # CSRRC: SSIP
    csrsi mip, 1 << 1               # CSRRS: SSIP
    csrci mip, 1 << 1
    li    t0, 1 << 5
    csrc  mip, t0                   # and with a register
    # Drop the line: no more THRE interrupts, the source claimed and done.
    li    t1, UART_IER
    sb    zero, 0(t1)
    li    t1, PLIC_CLAIM_S
    lw    t0, 0(t1)
    sw    t0, 0(t1)
    li    t2, 100
1:  csrr  t0, mip
    andi  t0, t0, 1 << 9
    beqz  t0, 2f
    addi  t2, t2, -1
    bnez  t2, 1b
    fail  2                         # SEIP stuck
2:  pass

irq_hook:
    mret

    audit_tail
