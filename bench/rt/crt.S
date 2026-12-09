    .section .text.init
    .globl _start
_start:
    la t0, trap
    csrw mtvec, t0
    li t0, (1 << 13)          # mstatus.FS = initial
    csrs mstatus, t0
    csrwi mcountinhibit, 0
    la sp, _stack_top
    la t0, _bss_start
    la t1, _bss_end
1:  bgeu t0, t1, 2f
    sd zero, 0(t0)
    addi t0, t0, 8
    j 1b
2:  call main
    call bench_report
    call bench_exit
3:  j 3b

    .align 4
trap:
    csrr a0, mcause
    csrr a1, mepc
    csrr a2, mtval
    call bench_trap
4:  j 4b

    .section .tohost, "aw", @progbits
    .align 6
    .globl tohost
tohost: .dword 0
    .align 6
    .globl fromhost
fromhost: .dword 0
