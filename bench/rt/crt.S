# Runs main and then bench_report on hart 0, and returns to the boot ROM. Other harts go
# straight back to wait there. tools/board.py zeroes .bss.
    .section .text.start, "ax"
    .globl _start
_start:
    csrr  t0, mhartid
    beqz  t0, 1f
    ret
1:  la    sp, __stack_top
    addi  sp, sp, -16
    sd    ra, 0(sp)
    csrwi mcountinhibit, 0
    call  main
    call  bench_report
    ld    ra, 0(sp)
    li    a0, 0
    ret
