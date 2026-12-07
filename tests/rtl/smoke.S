# The RTL harness's self-test (make rtl-selftest), run on rtl/tb/smoke_core.sv:
# only LUI, AUIPC, ADDI, SW, SD and JAL, then a pass through HTIF. Linked
# with riscv-tests' env/p/link.ld, which puts .tohost where it expects.

    .option norelax               # la must stay auipc + addi, not use gp
    .option norvc                 # the stand-in core has no C
    .section .text.init
    .globl _start
_start:
    addi  t0, zero, 0x123         # t0 = 0x123 (SMOKE_BUG makes it 0x124)
    lui   t1, 0x12345
    addi  t1, t1, 0x678           # t1 = 0x12345678
    auipc t2, 0                   # t2 = _start + 12
    la    t3, scratch             # auipc + addi
    sd    t1, 0(t3)               # a store the checker compares
    sw    t0, 8(t3)
    jal   ra, 1f                  # ra = return address, skip the trap below
    .word 0                       # never reached: an illegal instruction
1:  addi  a0, zero, 1
    la    t4, tohost
    sw    a0, 0(t4)               # tohost = 1: pass, in two words as the
    sw    zero, 4(t4)             # riscv-tests environment writes it
2:  jal   zero, 2b

    .section .tohost, "aw", @progbits
    .align 6
    .globl tohost
tohost: .dword 0
    .align 6
    .globl fromhost
fromhost: .dword 0

    .data
scratch: .dword 0, 0
