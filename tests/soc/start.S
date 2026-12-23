# Calls main, and returns what it does to the boot ROM. tools/board.py zeroes .bss.
    .section .text.start
    .globl _start
_start:
    la    sp, __stack_top
    mv    s0, ra
    call  main
    mv    ra, s0
    ret
