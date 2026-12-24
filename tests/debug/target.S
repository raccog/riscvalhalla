# What dmi_test.py and gdb_test.py debug. All harts run it, with their stacks apart. The
# labels are what the tests know of it, and `nop`s have a purpose where a comment says so.
    .option norvc
    .section .text
    .globl _start
_start:
    csrr  s0, mhartid
    la    sp, stacks
    addi  t0, s0, 1
    slli  t0, t0, 9
    add   sp, sp, t0
    la    t0, handler
    csrw  mtvec, t0
    li    t0, 0x6000            # floating point on
    csrs  mstatus, t0
    la    s1, counters
    slli  t0, s0, 6
    add   s1, s1, t0            # each counts in a line of its own

# M-mode, for ever: a counter in s2 and memory, a function, and a load and a store.
    .globl loop, work, load_here, store_here, amo_here
loop:
    addi  s2, s2, 1
    sd    s2, 0(s1)
    mv    a0, s2
    call  work
    la    t1, watched
load_here:
    ld    t2, 0(t1)
store_here:
    sd    a0, 8(t1)
amo_here:
    amoadd.d t2, a0, (t1)
    j     loop

work:
    slli  a0, a0, 1
    addi  a0, a0, 1
    ret

# Instructions to step over, one at a time.
    .globl steps, step_branch, step_target, step_ecall, step_after, step_wfi, step_end
steps:
    li    a0, 1
step_branch:
    bnez  a0, step_target
    li    a0, 99
step_target:
    addi  a0, a0, 1
step_ecall:
    ecall
step_after:
    addi  a0, a0, 1
step_wfi:
    wfi
    .option push
    .option rvc
    c.addi a0, 1
    c.nop
    .option pop
    .word 0xffffffff            # illegal
step_end:
    j     step_end

    .balign 4
    .globl handler
handler:
    csrr  t3, mepc
    addi  t3, t3, 4
    csrw  mepc, t3
    mret

# U-mode, with Sv39: one gigapage maps 0x4000_0000 and what follows it to RAM.
    .globl to_user, user_loop, asleep, page_table
to_user:
    li    t0, (3 << 11) | (1 << 17)
    csrc  mstatus, t0
    la    t0, page_table
    srli  t0, t0, 12
    li    t1, 8 << 60
    or    t0, t0, t1
    csrw  satp, t0
    sfence.vma
    la    t0, user_loop
    li    t1, 0x40000000
    sub   t0, t0, t1
    csrw  mepc, t0
    mret
user_loop:
    addi  s3, s3, 1
    j     user_loop

# Asleep, with nothing that could wake it.
asleep:
    csrw  mie, zero
1:  wfi
    j     1b

    .data
    .balign 64
    .globl watched, counters, buffer
watched:
    .dword 0x1122334455667788, 0
    .balign 64
counters:
    .zero 192
buffer:
    .zero 4096
    .balign 4096
page_table:
    .dword 0
    .dword (0x80000000 >> 12 << 10) | 0xdf
    .zero 4096 - 16
stacks:
    .zero 1536
