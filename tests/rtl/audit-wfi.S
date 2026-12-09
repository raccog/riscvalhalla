# Audit #2 and #10: what follows a WFI waits with it. With MIE clear (so
# that the wakeup is not taken) and the timer enabled in mie, a WFI
# returns once mtime reaches mtimecmp; a load of mtime or a store to
# mtimecmp right behind it must not run before then. The store variant
# would leave the timer silent forever (the run times out), the load
# variant would see a time before mtimecmp. Then the same with an
# Sscofpmf overflow as the wakeup: the instruction after the WFI must see
# LCOFIP set.
#include "audit.h"

    audit_start
    li    t0, 1 << 7                # MTIE
    csrw  mie, t0

    # A load of mtime behind the WFI, a fast-path device load.
    li    a1, CLINT_MTIME
    li    a2, CLINT_MTIMECMP
    ld    t0, 0(a1)
    addi  a3, t0, 40
    sd    a3, 0(a2)
    .align 3
    wfi
    ld    t1, 0(a1)
    bltu  t1, a3, f1

    # A store to RAM and one to mtimecmp right behind it.
    ld    t0, 0(a1)
    addi  a3, t0, 40
    sd    a3, 0(a2)
    la    a4, word
    li    t0, -1
    .align 3
    wfi
    sd    t0, 0(a4)
    sd    t0, 0(a2)                 # silences the timer, so it must come after
    ld    t1, 0(a1)
    bltu  t1, a3, f2
    # A posted store straight behind it.
    ld    t0, 0(a1)
    addi  a3, t0, 40
    sd    a3, 0(a2)
    li    t0, -1
    .align 3
    wfi
    sd    t0, 0(a2)
    ld    t1, 0(a1)
    bltu  t1, a3, f3

    # #10: an overflow of a cycle counter wakes the WFI; the next
    # instruction reads LCOFIP.
    li    t0, 1 << 13               # LCOFIE alone
    csrw  mie, t0
    csrw  mcountinhibit, zero
    li    t0, -60
    csrw  mhpmcounter3, t0
    li    t0, 1                     # cycles
    csrw  mhpmevent3, t0
    .align 3
    wfi
    csrr  t1, mip
    srli  t1, t1, 13
    andi  t1, t1, 1
    beqz  t1, f4
    pass
f1: fail 1
f2: fail 2
f3: fail 3
f4: fail 4

irq_hook:
    mret

    audit_tail

    .data
    .align 3
word: .dword 0
