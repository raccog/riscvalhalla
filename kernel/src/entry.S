# Every core starts here, in machine mode, with nothing of use in its registers.
    .section .text.entry
    .globl _start
_start:
    # Off a reset no interrupt is enabled, but a boot ROM may have left some.
    csrw  mie, zero
    csrr  t0, mhartid
    bnez  t0, park

    la    sp, __stack_top

    # Rust counts on its zeroed statics being zero, and RAM is not after a reset.
    la    t0, __bss_start
    la    t1, __bss_end
1:  bgeu  t0, t1, 2f
    sd    zero, 0(t0)
    addi  t0, t0, 8
    j     1b

2:  call  kernel_main           # does not return

# Where a core waits for ever. WFI may end for no reason, so it is in a loop.
    .globl park
park:
    wfi
    j     park
