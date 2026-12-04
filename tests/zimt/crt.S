# Entry and M-mode trap entry for the bare-metal Zimt programs. M-mode sets
# the machine up (m_setup, rt.c) and drops to U-mode at main; every trap
# comes back to m_trap on a stack of its own, with the interrupted
# registers in a frame it may change (x0..x31 at 8 * n).

    .section .text.init
    .globl _start
_start:
    la sp, m_stack_top
    la t0, trap_stack_top
    csrw mscratch, t0
    la t0, trap_entry
    csrw mtvec, t0
    call m_setup
    la t0, u_entry
    csrw mepc, t0
    li t0, 0x1800               # MPP = U
    csrc mstatus, t0
    la sp, u_stack_top
    mret

u_entry:
    call main
    li a7, 93                   # exit(main's result)
    ecall
1:  j 1b

    .align 4
trap_entry:
    csrrw sp, mscratch, sp
    addi sp, sp, -256
    .irp n, 1,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31
    sd x\n, 8*\n(sp)
    .endr
    csrr t0, mscratch
    sd t0, 16(sp)
    addi t0, sp, 256
    csrw mscratch, t0
    mv a0, sp
    call m_trap
    .irp n, 1,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31
    ld x\n, 8*\n(sp)
    .endr
    ld sp, 16(sp)
    mret

    .bss
    .align 4
    .space 8192
m_stack_top:
    .space 4096
trap_stack_top:
    .space 65536
u_stack_top:
