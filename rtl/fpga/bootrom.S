# The boot ROM (rtl/soc/peripherals.sv has it at 0x1000, where the core starts). It
# loads programs into RAM over the UART and runs them; tools/board.py is the other end.
#
# After a reset it first looks for an SD card with a boot image, which it loads and
# starts instead: sdboot.c. Without one it asks the network for something to start, for as
# long as it takes: netboot.c. A byte from the host stops either, and is then the first of
# a command.
#
# The line runs at 3 Mbaud, which is divisor 1 of a 48 MHz clock. Numbers are
# little-endian. The host sends commands:
#
#   'L' addr:8 len:4 data   write memory; the answer is 'K' and the sum of the bytes:4
#   'R' addr:8 len:4        read memory; the answer is the data, 'K' and the sum:4
#   'J' addr:8 a1:8         call a program, with mhartid in a0, on every hart
#
# and gets '?' for any other byte. A program is called in M mode. It finishes by
# returning, or by jumping to 0x1008 in M mode, with a status in a0. Then the ROM
# sends 0x04 and a0:8. A trap that nothing else handles sends 0x15, mcause:8,
# mepc:8 and mtval:8. After either, the ROM takes commands again. It uses no RAM,
# but for the parts in C, which have their code and stack at the end, up to 16 KiB.
#
# Hart 0 does all that. Any others wait here for a program, and again once it returns
# on them. They get its address and a1 through their mtimecmp registers.

    .equ ROM, 0x1000
    .equ ROM_SIZE, 0x1000
    .equ ROM_COPY, 0x87fff000
    .equ CLINT, 0x02000000
    .equ MTIMECMP, 0x4000
    .equ UART, 0x10000000
    .equ RBR, 0
    .equ THR, 0
    .equ DLL, 0
    .equ IER, 1
    .equ DLM, 1
    .equ FCR, 2
    .equ LCR, 3
    .equ MCR, 4
    .equ LSR, 5

    .section .text
    .globl _start
_start:
    j     reset
    .balign 8
exit:                           # 0x1008
    csrr  t0, mhartid
    bnez  t0, park
    mv    s1, a0
    jal   s11, setup
    li    a0, 0x04
    jal   putc
    mv    a0, s1
    jal   put8
    j     command

reset:
    csrr  t0, mhartid
    bnez  t0, park
    jal   s11, setup
    la    s1, banner
1:  lbu   a0, 0(s1)
    beqz  a0, 2f
    jal   putc
    addi  s1, s1, 1
    j     1b

    # The ROM is not cached, so loading would take more than twice as long from here. The code can run anywhere, and so a copy of it does, at the end of the DRAM.
2:  li    t0, ROM
    li    t1, ROM_COPY
    li    t2, ROM_COPY + ROM_SIZE
3:  ld    t3, 0(t0)
    sd    t3, 0(t1)
    addi  t0, t0, 8
    addi  t1, t1, 8
    bne   t1, t2, 3b
    fence.i
    li    sp, ROM_COPY
    li    s1, ROM_COPY - ROM
    la    t0, sd_boot
    add   t0, t0, s1
    jalr  t0                    # a0 = what to start, or 0, and a1 for it
    bnez  a0, 4f
    la    t0, net_boot
    add   t0, t0, s1
    jalr  t0
    beqz  a0, command
4:  mv    s1, a0
    j     start

    .balign 4
trap:
    csrr  s1, mcause
    csrr  s2, mepc
    csrr  s3, mtval
    jal   s11, setup
    li    a0, 0x15
    jal   putc
    mv    a0, s1
    jal   put8
    mv    a0, s2
    jal   put8
    mv    a0, s3
    jal   put8

command:
    jal   getc
    li    t0, 'L'
    beq   a0, t0, load
    li    t0, 'R'
    beq   a0, t0, read
    li    t0, 'J'
    beq   a0, t0, jump
    li    a0, '?'
    jal   putc
    j     command

load:
    jal   s11, get_range
1:  beq   s1, s2, sum
    jal   getc
    sb    a0, 0(s1)
    add   s3, s3, a0
    addi  s1, s1, 1
    j     1b

read:
    jal   s11, get_range
1:  beq   s1, s2, sum
    lbu   a0, 0(s1)
    add   s3, s3, a0
    jal   putc
    addi  s1, s1, 1
    j     1b

sum:
    li    a0, 'K'
    jal   putc
    mv    a0, s3
    li    a1, 4
    jal   putn
    j     command

jump:
    li    a1, 8
    jal   getn
    mv    s1, a0
    li    a1, 8
    jal   getn
    mv    a1, a0
start:                          # s1, with a1, on every hart
    li    t1, CLINT + 4
    li    t2, CLINT + MTIMECMP + 8
    li    t3, 1
1:  sd    s1, 0(t2)             # what no hart has reads zero
    ld    t0, 0(t2)
    bne   t0, s1, 4f
    sw    t3, 0(t1)
2:  lw    t0, 0(t1)             # it clears its msip when it has read this
    bnez  t0, 2b
    sd    a1, 0(t2)
    sw    t3, 0(t1)
3:  lw    t0, 0(t1)
    bnez  t0, 3b
    addi  t1, t1, 4
    addi  t2, t2, 8
    j     1b
4:  csrr  a0, mhartid
    la    ra, exit
    fence.i
    jr    s1

# The other harts: t0 = mhartid.
park:
    csrw  mstatus, zero         # so that an interrupt ends a WFI and does no more
    csrw  satp, zero
    sfence.vma
    la    t1, trap
    csrw  mtvec, t1
    li    t1, 1 << 3
    csrw  mie, t1
    li    t1, CLINT
    slli  t2, t0, 3
    add   t2, t2, t1
    li    t3, MTIMECMP
    add   t2, t2, t3            # its mtimecmp
    slli  t0, t0, 2
    add   t1, t1, t0            # its msip
1:  wfi
    lw    t0, 0(t1)
    beqz  t0, 1b
    ld    s1, 0(t2)
    sw    zero, 0(t1)
2:  lw    t0, 0(t1)
    beqz  t0, 2b
    ld    a1, 0(t2)
    li    t0, -1
    sd    t0, 0(t2)
    csrw  mie, zero
    sw    zero, 0(t1)
    j     4b

# Undoes what a program may have left behind. Returns to s11.
setup:
    csrw  mie, zero
    csrw  mstatus, zero         # MPRV above all
    csrw  satp, zero
    sfence.vma                  # programs may count on an empty TLB
    la    t0, trap
    csrw  mtvec, t0
    li    s0, UART
    sb    zero, MCR(s0)         # out of loopback, so that what is queued can go
1:  lbu   t0, LSR(s0)
    andi  t0, t0, 0x40
    beqz  t0, 1b
    li    t0, 0x83              # 8N1, and the divisor
    sb    t0, LCR(s0)
    li    t0, 1
    sb    t0, DLL(s0)
    sb    zero, DLM(s0)
    li    t0, 0x03
    sb    t0, LCR(s0)
    sb    zero, IER(s0)
    li    t0, 0x07              # FIFOs on and empty
    sb    t0, FCR(s0)
    jr    s11

# s1 and s2 = the ends of the range a command names; s3 = 0. Returns to s11.
get_range:
    li    a1, 8
    jal   getn
    mv    s1, a0
    li    a1, 4
    jal   getn
    add   s2, s1, a0
    li    s3, 0
    jr    s11

# a0 = the next byte received.
getc:
    lbu   t0, LSR(s0)
    andi  t0, t0, 1
    beqz  t0, getc
    lbu   a0, RBR(s0)
    ret

# a0 = the number in the next a1 bytes received.
getn:
    mv    t3, ra
    li    t1, 0
    li    t2, 0
    slli  a1, a1, 3
1:  jal   getc
    sll   a0, a0, t2
    or    t1, t1, a0
    addi  t2, t2, 8
    bne   t2, a1, 1b
    mv    a0, t1
    jr    t3

putc:
    lbu   t0, LSR(s0)
    andi  t0, t0, 0x20
    beqz  t0, putc
    sb    a0, THR(s0)
    ret

# Sends the number a0 in 8 bytes, or in a1.
put8:
    li    a1, 8
putn:
    mv    t3, ra
1:  jal   putc
    srli  a0, a0, 8
    addi  a1, a1, -1
    bnez  a1, 1b
    jr    t3

banner:
    .asciz "\r\nriscvalhalla boot ROM\r\n"
