# Runs before OpenSBI and again before Linux, to have cycles and instructions counted
# from the start of the boot and readable in U mode (see cpi.c). The boot ROM starts it
# here, at 0x80200000, in M mode; and here is where OpenSBI's fw_jump.bin goes when it
# is done, in S mode. The kernel is 2 MiB further on. a0 and a1 are for them.
#
# OpenSBI lets U mode read `time` only, and S mode is free to add to that, but Linux
# does so only from its perf driver, which stops the counters first.

    .equ OPENSBI, 0x80000000
    .equ KERNEL, 0x80400000

    .globl _start
_start:
    lla   t0, been_here
    lw    t1, 0(t0)
    bnez  t1, supervisor

    li    t1, 1
    sw    t1, 0(t0)
    csrw  mcycle, zero
    csrw  minstret, zero
    li    t0, OPENSBI
    jr    t0

supervisor:
    csrwi scounteren, 7
    li    t0, KERNEL
    jr    t0

    .balign 4
been_here:
    .word 0
