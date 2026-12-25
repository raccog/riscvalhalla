# Where traps go, in each mode: they save the registers, call Rust, and put them back. What is
# saved is a `Registers` in trap.rs: 32 of 8 bytes, by number, and x0's is only written.

    .equ FRAME, 256

# All but sp, which is what they are found by.
    .macro each_register instruction
    .irp n, 1, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27, 28, 29, 30, 31
    \instruction x\n, 8 * \n(sp)
    .endr
    .endm

    .section .text

# From machine mode, which is a mistake, or from the kernel. That may have come here because
# its stack is bad, so this has another: mscratch points at a frame at its top.
    .balign 4
    .globl machine_vector
machine_vector:
    csrrw sp, mscratch, sp
    sd    zero, 0(sp)
    each_register sd
    csrr  t0, mscratch
    sd    t0, 16(sp)
    csrw  mscratch, sp
    mv    a0, sp
    call  machine_trap
    each_register ld
    ld    sp, 16(sp)
    mret

# From the kernel, on its own stack.
    .balign 4
    .globl supervisor_vector
supervisor_vector:
    addi  sp, sp, -FRAME
    sd    zero, 0(sp)
    each_register sd
    addi  t0, sp, FRAME
    sd    t0, 16(sp)
    mv    a0, sp
    call  supervisor_trap
    each_register ld
    addi  sp, sp, FRAME
    sret
