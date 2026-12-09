# Appended to a tohost test's image by tests/board/mkimage.py, which patches
# the test's tohost loops to jump here. Prints "TOHOST=<16 hex digits>" (the
# value the test left in tohost: 1 is a pass) on the board's UART at 115200
# baud from the 48 MHz clock, after a wait for the loader on the host to
# switch its port from 3 Mbaud, and again every second or two after that.
# Runs in whatever mode the loop was in, M or HS (HS with satp Bare), and
# touches no memory but tohost, the UART and its own string.
    .option norvc
    .globl _start
_start:
    li    s6, 0x10000000
    li    t0, 0x80              # LCR.DLAB
    sb    t0, 3(s6)
    li    t0, 26                # 48 MHz / (16 * 26) = 115200
    sb    t0, 0(s6)
    sb    zero, 1(s6)
    li    t0, 3                 # 8N1
    sb    t0, 3(s6)
again:
    li    t2, DELAY
1:  addi  t2, t2, -1
    bnez  t2, 1b
    li    s7, TOHOST
    ld    s8, 0(s7)
    la    s1, msg
2:  lbu   a0, 0(s1)
    beqz  a0, 3f
    jal   putc
    addi  s1, s1, 1
    j     2b
3:  li    s2, 60
4:  srl   a0, s8, s2
    andi  a0, a0, 15
    li    t0, 10
    blt   a0, t0, 5f
    addi  a0, a0, 'a' - '0' - 10
5:  addi  a0, a0, '0'
    jal   putc
    addi  s2, s2, -4
    bgez  s2, 4b
    li    a0, '\r'
    jal   putc
    li    a0, '\n'
    jal   putc
    j     again
putc:
6:  lbu   t0, 5(s6)             # LSR.THRE
    andi  t0, t0, 0x20
    beqz  t0, 6b
    sb    a0, 0(s6)
    ret
msg: .asciz "TOHOST="
