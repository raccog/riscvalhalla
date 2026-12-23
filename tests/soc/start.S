# Calls main on hart 0, and returns what it does to the boot ROM. Any other harts call
# other_main, which a program for one hart need not have. tools/board.py zeroes .bss.
#
# Without a boot ROM ra is 0. Then main's result goes to `result`, plus 1, at a fixed
# place where tests/rtl.rs looks for it.
    .section .text.start
    .globl _start
_start:
    j     1f
    .balign 8
result:                         # at _start + 8
    .dword 0
1:  la    sp, __stack_top
    mv    s0, ra
    csrr  t0, mhartid
    bnez  t0, 3f
    call  main
    bnez  s0, 2f
    addi  a0, a0, 1
    la    t0, result
    sd    a0, 0(t0)
    j     .
2:  mv    ra, s0
    ret
3:  slli  t0, t0, 11            # 2 KiB of stack for each
    sub   sp, sp, t0
    call  other_main
    bnez  s0, 2b
    j     .

    .weak other_main
other_main:
    ret
