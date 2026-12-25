# Where traps go, in each mode: they save the registers, call Rust, and put them back. The
# registers are a `Registers` of trap.rs: 32 of 8 bytes, by number, and x0's is only written.

    .equ FRAME, 256

# All but sp, which is what they are found by.
    .macro each_register instruction
    .irp n, 1, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27, 28, 29, 30, 31
    \instruction x\n, 8 * \n(sp)
    .endr
    .endm

    .section .text

# mscratch points at a frame at the top of machine mode's own stack.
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

# While a program runs, sscratch has the address of its `Context` of user.rs, which begins with
# its registers. While the kernel runs, it is 0.
    .balign 4
    .globl supervisor_vector
supervisor_vector:
    csrrw sp, sscratch, sp
    beqz  sp, from_kernel
    sd    zero, 0(sp)
    each_register sd
    csrrw t0, sscratch, zero
    sd    t0, 16(sp)
    csrr  t0, sepc
    sd    t0, 256(sp)
    csrr  t0, sstatus
    sd    t0, 264(sp)
    mv    a0, sp
    csrr  a1, scause
    csrr  a2, stval
    ld    sp, 272(a0)
    ld    tp, 280(a0)
    call  user_trap             # returns the `Context` to go on with

# a0 = a `Context`. Has the program run on from there.
    .globl enter_user
enter_user:
    ld    t0, 256(a0)
    csrw  sepc, t0
    ld    t0, 264(a0)
    csrw  sstatus, t0
    csrw  sscratch, a0
    mv    sp, a0
    each_register ld
    ld    sp, 16(sp)
    sret

# The kernel has interrupts off, so this is a mistake of its own. It may be that its stack is
# full, so this has another: the last part of `Core`, in main.rs.
from_kernel:
    ld    sp, 16(tp)
    sd    zero, 0(sp)
    each_register sd
    csrr  t0, sscratch
    sd    t0, 16(sp)
    mv    a0, sp
    call  kernel_trap           # does not return
