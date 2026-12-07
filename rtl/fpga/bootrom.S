# The board's boot ROM (rtl/mem/memsys.sv maps it at 0x1000, where the core
# starts): a loader that takes images over the UART into RAM and jumps to
# one, with a0 = mhartid and a1 = the device tree, as QEMU's reset stub and
# the testbench's do. tools/fpga-load.py is the host side.
#
# The protocol, every number little-endian:
#   'L' addr:8 len:4 bytes:len   store the bytes at addr; answered with 'K'
#                                and the 32-bit sum of the bytes, so the
#                                host can check each block before the next
#   'J' entry:8 dtb:8            jump to entry
# Anything else is answered with '?'. The UART runs at 3 Mbaud (divisor 1
# at the board's 48 MHz); the 16-byte receive FIFO covers the stores'
# write-through to DRAM between bytes, and the host waits for each 'K'.
#
# Built with -march=rv64i, so it runs on anything the core decodes.

    .equ UART, 0x10000000
    .equ RBR, 0
    .equ THR, 0
    .equ DLL, 0
    .equ IER, 1
    .equ DLM, 1
    .equ FCR, 2
    .equ LCR, 3
    .equ LSR, 5

    .section .text
    .globl _start
_start:
    li    s0, UART
    sb    zero, IER(s0)
    li    t0, 0x80              # DLAB, for the divisor
    sb    t0, LCR(s0)
    li    t0, 1
    sb    t0, DLL(s0)
    sb    zero, DLM(s0)
    li    t0, 0x03              # 8N1
    sb    t0, LCR(s0)
    li    t0, 0x07              # FIFOs on, both cleared
    sb    t0, FCR(s0)

    la    a0, banner
    jal   puts

command:
    jal   getc
    li    t0, 'L'
    beq   a0, t0, load
    li    t0, 'J'
    beq   a0, t0, jump
    li    a0, '?'
    jal   putc
    j     command

load:
    li    a1, 8
    jal   getn
    mv    s1, a0                # where
    li    a1, 4
    jal   getn
    mv    s2, a0                # how many
    li    s3, 0                 # their sum
1:  beqz  s2, 2f
    jal   getc
    sb    a0, 0(s1)
    add   s3, s3, a0
    addi  s1, s1, 1
    addi  s2, s2, -1
    j     1b
2:  li    a0, 'K'
    jal   putc
    li    s4, 4
3:  andi  a0, s3, 0xff
    jal   putc
    srli  s3, s3, 8
    addi  s4, s4, -1
    bnez  s4, 3b
    j     command

jump:
    li    a1, 8
    jal   getn
    mv    s1, a0
    li    a1, 8
    jal   getn
    mv    a1, a0
    csrr  a0, mhartid
    fence.i
    jr    s1

# a0 = the next byte received.
getc:
    lbu   t0, LSR(s0)
    andi  t0, t0, 1
    beqz  t0, getc
    lbu   a0, RBR(s0)
    ret

# a0 = the next a1 bytes received, little-endian. Uses t1-t3.
getn:
    mv    t3, ra
    li    t1, 0
    li    t2, 0
1:  jal   getc
    sll   a0, a0, t2
    or    t1, t1, a0
    addi  t2, t2, 8
    addi  a1, a1, -1
    bnez  a1, 1b
    mv    a0, t1
    mv    ra, t3
    ret

# Sends a0's byte, once the transmit FIFO has drained.
putc:
    lbu   t0, LSR(s0)
    andi  t0, t0, 0x20
    beqz  t0, putc
    sb    a0, THR(s0)
    ret

# Sends the string at a0. Uses t4, t5.
puts:
    mv    t5, ra
    mv    t4, a0
1:  lbu   a0, 0(t4)
    beqz  a0, 2f
    jal   putc
    addi  t4, t4, 1
    j     1b
2:  mv    ra, t5
    ret

banner:
    .asciz "\r\nriscvalhalla boot rom\r\n"
