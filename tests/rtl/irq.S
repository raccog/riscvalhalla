# Directed test of the RTL core's interrupts, against the interpreter's
# devices on the testbench's bus: the CLINT's timer (MTI) and software
# interrupt (MSI), and the UART's transmit interrupt through the PLIC
# (MEI). It covers priority between pending interrupts, masking by mie and
# mstatus.MIE, interrupts taken from U-mode (where MIE does not mask M's),
# WFI with and without MIE, vectored mtvec, reads of mip, and Sstc's STIP
# from stimecmp. Like traps.S it checks nothing itself: lockstep with Spike
# compares every step.
#
# The handler counts interrupts in s2 and silences whichever one it took:
# mtimecmp to all ones, msip to 0, or the UART's IER to 0 and the PLIC
# source completed. An ECALL from U returns to M at s1.

#define CLINT_MSIP      0x02000000
#define CLINT_MTIMECMP  0x02004000
#define CLINT_MTIME     0x0200bff8
#define PLIC_PRIO10     0x0c000028
#define PLIC_ENABLE_M   0x0c002000
#define PLIC_THRESH_M   0x0c200000
#define PLIC_CLAIM_M    0x0c200004
#define UART_IER        0x10000001

#define MIE_MSIE (1 << 3)
#define MIE_MTIE (1 << 7)
#define MIE_MEIE (1 << 11)
#define MIE_STIE (1 << 5)
#define MSTATUS_MIE (1 << 3)

    .option norelax
    .section .text.init
    .globl _start
_start:
    la    t0, handler
    csrw  mtvec, t0
    # PMP: everything to U too.
    li    t0, -1
    csrw  pmpaddr0, t0
    li    t0, 0x1f
    csrw  pmpcfg0, t0
    li    s2, 0
    li    s5, CLINT_MTIMECMP
    li    s6, CLINT_MSIP

    # Out of reset mtimecmp is 0, so MTIP is already up: mip shows it, but
    # nothing is taken while mie and MIE are clear.
    csrr  t1, mip
    li    t0, -1
    sd    t0, 0(s5)             # timer off
    nop
    nop
    csrr  t1, mip

    # Timer: arm it a few ticks ahead and spin until the handler has run.
    li    t0, MIE_MTIE
    csrw  mie, t0
    csrsi mstatus, MSTATUS_MIE
    li    t0, CLINT_MTIME
    ld    t1, 0(t0)
    addi  t1, t1, 10
    sd    t1, 0(s5)
1:  beqz  s2, 1b

    # Software interrupt, taken as soon as msip is written.
    li    t0, MIE_MSIE | MIE_MTIE
    csrw  mie, t0
    li    t0, 1
    sw    t0, 0(s6)
    nop
    nop
    nop

    # Both pending at once, masked by MIE: mip shows both, and when MIE
    # is set MSI goes first, then MTI.
    csrci mstatus, MSTATUS_MIE
    sd    zero, 0(s5)           # MTIP now
    sw    t0, 0(s6)             # MSIP now
    nop
    nop
    csrr  t1, mip
    csrsi mstatus, MSTATUS_MIE
    nop
    nop
    nop

    # Pending but not enabled in mie: never taken.
    csrw  mie, zero
    sw    t0, 0(s6)
    nop
    nop
    csrr  t1, mip
    sw    zero, 0(s6)

    # External: the UART raises its THRE interrupt when ETBEI is enabled,
    # source 10 at the PLIC, context 0 (M), which drives MEIP.
    li    t0, 1
    li    t1, PLIC_PRIO10
    sw    t0, 0(t1)
    li    t0, 1 << 10
    li    t1, PLIC_ENABLE_M
    sw    t0, 0(t1)
    li    t1, PLIC_THRESH_M
    sw    zero, 0(t1)
    li    t0, MIE_MEIE
    csrw  mie, t0
    li    t0, 2
    li    t1, UART_IER
    sb    t0, 0(t1)
    nop
    nop
    nop
    nop

    # WFI with MIE clear: it waits for the timer, then falls through
    # without a trap.
    csrci mstatus, MSTATUS_MIE
    li    t0, MIE_MTIE
    csrw  mie, t0
    li    t0, CLINT_MTIME
    ld    t1, 0(t0)
    addi  t1, t1, 8
    sd    t1, 0(s5)
    wfi
    csrr  t1, mip
    li    t0, -1
    sd    t0, 0(s5)

    # WFI with MIE set: the wait ends in the interrupt, and mepc is the
    # instruction after the WFI.
    csrsi mstatus, MSTATUS_MIE
    li    t0, CLINT_MTIME
    ld    t1, 0(t0)
    addi  t1, t1, 8
    sd    t1, 0(s5)
    wfi
    nop

    # WFI with the interrupt already pending does not wait.
    csrci mstatus, MSTATUS_MIE
    li    t0, MIE_MSIE
    csrw  mie, t0
    li    t0, 1
    sw    t0, 0(s6)
    nop
    wfi
    sw    zero, 0(s6)

    # U-mode: M's interrupts are taken whatever mstatus.MIE says. msip is
    # set before the MRET, so U's first step is the interrupt.
    li    t0, 1
    sw    t0, 0(s6)
    la    s1, 2f
    la    t0, umode
    csrw  mepc, t0
    csrw  mstatus, zero         # MPP = U, MIE = 0
    mret
2:  # And a timer interrupt that arrives while U spins.
    li    t0, MIE_MTIE
    csrw  mie, t0
    la    s1, 3f
    la    t0, umode_spin
    csrw  mepc, t0
    csrw  mstatus, zero
    li    t0, CLINT_MTIME
    ld    t1, 0(t0)
    addi  t1, t1, 12
    sd    t1, 0(s5)
    mv    s3, s2
    mret
3:
    # Sstc: STIP is time >= stimecmp, taken here in M (not delegated).
    # Armed 1 to 8 ticks ahead with a run of one-cycle steps behind, so the
    # crossing lands on a step that reaches the interrupt decision in the
    # very cycle mtime ticks, which must decide on the new time (the one
    # the step's commit hands Spike), not the cycle before's.
    li    t0, 1
    slli  t0, t0, 63
    csrs  menvcfg, t0           # STCE
    li    t0, MIE_STIE
    csrw  mie, t0
    csrsi mstatus, MSTATUS_MIE
    li    s7, 1
6:  mv    s3, s2
    csrr  t1, time
    add   t1, t1, s7
    csrw  stimecmp, t1
    .rept 24
    addi  t2, t2, 1
    .endr
7:  beq   s2, s3, 7b
    addi  s7, s7, 1
    li    t0, 9
    bne   s7, t0, 6b
    csrci mstatus, MSTATUS_MIE
    csrw  mie, zero

    # Vectored mtvec: an interrupt goes to base + 4 * cause, an exception
    # to base.
    la    t0, vectors
    ori   t0, t0, 1
    csrw  mtvec, t0
    csrr  t1, mtvec
    li    t0, MIE_MSIE | MIE_MTIE | MIE_MEIE
    csrw  mie, t0
    csrsi mstatus, MSTATUS_MIE
    li    t0, 1
    sw    t0, 0(s6)             # MSI, vector 3
    nop
    sd    zero, 0(s5)           # MTI, vector 7
    nop
    li    t0, 2
    li    t1, UART_IER
    sb    t0, 0(t1)             # MEI, vector 11
    nop
    nop
    ebreak                      # an exception: vector 0
    csrci mstatus, MSTATUS_MIE
    csrw  mie, zero

    li    a0, 1
    la    t0, tohost
    sw    a0, 0(t0)
    sw    zero, 4(t0)
4:  j     4b

umode:
    nop
    ecall
umode_spin:
5:  beq   s2, s3, 5b
    ecall

    # Each vector notes which one it was in s4 and joins the handler.
    .align 6
vectors:
    j     vec0
    j     vec_bad
    j     vec_bad
    j     vec3
    j     vec_bad
    j     vec_bad
    j     vec_bad
    j     vec7
    j     vec_bad
    j     vec_bad
    j     vec_bad
    j     vec11
vec0:
    li    s4, 0
    j     handler
vec3:
    li    s4, 3
    j     handler
vec7:
    li    s4, 7
    j     handler
vec11:
    li    s4, 11
    j     handler
vec_bad:
    li    s4, -1
    j     handler

    .align 2
handler:
    csrr  t5, mcause
    bltz  t5, interrupt
    li    t6, 8
    beq   t5, t6, from_user
    csrr  t5, mepc              # step over it: 2 or 4 bytes (C)
    lhu   t6, 0(t5)
    andi  t6, t6, 3
    addi  t5, t5, 2
    li    t4, 3
    bne   t6, t4, 1f
    addi  t5, t5, 2
1:  csrw  mepc, t5
    mret
from_user:
    csrw  mepc, s1
    li    t5, 3 << 11           # return to M
    csrs  mstatus, t5
    mret
interrupt:
    addi  s2, s2, 1
    slli  t5, t5, 1
    srli  t5, t5, 1             # the cause without the interrupt bit
    li    t6, 3
    beq   t5, t6, msi
    li    t6, 7
    beq   t5, t6, mti
    li    t6, 5
    beq   t5, t6, sti
    # MEI: claim, quiet the UART, complete.
    li    t6, PLIC_CLAIM_M
    lw    t5, 0(t6)
    li    t4, UART_IER
    sb    zero, 0(t4)
    sw    t5, 0(t6)
    mret
msi:
    sw    zero, 0(s6)
    mret
mti:
    li    t5, -1
    sd    t5, 0(s5)
    mret
sti:
    li    t5, -1
    csrw  stimecmp, t5
    mret

    .section .tohost, "aw", @progbits
    .align 6
    .globl tohost
tohost: .dword 0
    .align 6
    .globl fromhost
fromhost: .dword 0
