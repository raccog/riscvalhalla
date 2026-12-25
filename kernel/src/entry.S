# Every core starts here, in machine mode, with nothing of use in its registers. This gives it a
# stack, has machine.rs set it up, and leaves for `kernel_main` in supervisor mode, for good.
#
# It is one path for all cores, but core 0 goes first. The others wait for its interrupt,
# since only then .bss is cleared.

    .equ CORES, 2               # as many as kernel.ld has stacks for; also in main.rs
    .equ CLINT, 0x02000000
    .equ MSIE, 1 << 3

    .section .text.entry
    .globl _start
_start:
    csrw  mie, zero
    csrw  mstatus, zero         # so that an interrupt ends a WFI and does no more
    csrr  a0, mhartid
    beqz  a0, first
    li    t0, CORES
    bgeu  a0, t0, park

    # Another core. It must not touch .bss or a stack before core 0 says so.
    li    t0, MSIE
    csrw  mie, t0
    li    t1, CLINT
    slli  t0, a0, 2
    add   t1, t1, t0            # its msip
1:  wfi
    lw    t0, 0(t1)
    beqz  t0, 1b
    sw    zero, 0(t1)
2:  lw    t0, 0(t1)             # or it could be taken for a second interrupt
    bnez  t0, 2b
    fence iorw, iorw            # what core 0 wrote before that is there now
    j     start

    # Rust counts on its zeroed statics being zero, and RAM is not after a reset.
first:
    la    t0, __bss_start
    la    t1, __bss_end
1:  bgeu  t0, t1, start
    sd    zero, 0(t0)
    addi  t0, t0, 8
    j     1b

start:
    addi  t0, a0, 1

    # From here on a trap is reported.
    slli  t1, t0, 12            # 4 KiB for each core
    la    t2, __machine_stacks
    add   t1, t1, t2
    addi  t1, t1, -FRAME
    csrw  mscratch, t1
    la    t1, machine_vector
    csrw  mtvec, t1

    li    t1, 20 << 10
    mul   t1, t1, t0
    la    sp, __kernel_stacks
    add   sp, sp, t1

    # This core's `Core` of main.rs.
    li    t1, 24
    mul   t1, t1, a0
    la    tp, cores
    add   tp, tp, t1
    sd    a0, 0(tp)
    sd    sp, 8(tp)
    slli  t1, t0, 13            # 8 KiB
    la    t2, __panic_stacks
    add   t1, t1, t2
    addi  t1, t1, -FRAME
    sd    t1, 16(tp)

    call  machine_setup         # also says where MRET goes
    .globl leave_machine_mode
leave_machine_mode:
    mret

# Where a core stops for ever. WFI may end for no reason, so it is in a loop. Also a trap
# vector, for which it has to be aligned.
    .balign 4
    .globl park
park:
    wfi
    j     park

    .section .bss.cores, "aw", @nobits
    .balign 8
cores:
    .space 24 * CORES
