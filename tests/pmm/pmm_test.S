# Smnpm and Smmpm, bare metal: M-mode's own accesses under mseccfg.PMM,
# S-mode's under menvcfg.PMM (satp Bare, so the kept bits zero-extend), and
# MPRV's under whichever field its MPP names. Run on the hart and against
# Spike (make pmm-tests, cosim-pmm-tests). Each failed check exits with its
# number in tohost; a fault the test did not expect is check 99.

#define PMM7  (2 << 32)
#define PMM16 (3 << 32)
#define MSECCFG 0x747

    .section .text.init
    .globl _start
_start:
    la t0, trap
    csrw mtvec, t0
    li t0, -1                   # PMP: everything to S and U
    csrw pmpaddr0, t0
    li t0, 0x1f                 # NAPOT RWX
    csrw pmpcfg0, t0
    la s0, data                 # s0: the untagged address

    # Smmpm. PMLEN 16: bits 63:48 are ignored.
    li t0, PMM16
    csrw MSECCFG, t0
    li gp, 1
    li t1, 0xabcd
    slli t1, t1, 48
    or s1, s0, t1               # s1: data under a 16-bit tag
    ld t2, 0(s1)
    li t3, 0x5eed
    bne t2, t3, fail
    li gp, 2
    li t3, 0x1234
    sd t3, 8(s1)
    ld t2, 8(s0)
    bne t2, t3, fail
    # MXR does not switch it off in M.
    li gp, 3
    li t0, 1 << 19
    csrs mstatus, t0
    ld t2, 0(s1)
    li t3, 0x5eed
    bne t2, t3, fail
    csrc mstatus, t0
    # PMLEN 7 leaves bits 56:48 in the address: s1 faults.
    li gp, 4
    li t0, PMM7
    csrw MSECCFG, t0
    li s2, 0                    # s2 counts the load access faults
    ld t2, 0(s1)
    li t3, 1
    bne s2, t3, fail
    li gp, 5
    li t1, 0x7f
    slli t1, t1, 57
    or s3, s0, t1               # s3: data under a 7-bit tag
    ld t2, 0(s3)
    li t3, 0x5eed
    bne t2, t3, fail
    # Off: the tag is part of the address.
    li gp, 6
    csrw MSECCFG, zero
    ld t2, 0(s3)
    li t3, 2
    bne s2, t3, fail

    # Smnpm, through MPRV: MPP=S goes by menvcfg, MPP=M by mseccfg.
    li gp, 7
    li t0, PMM16
    csrw menvcfg, t0
    li t0, (1 << 17) | (1 << 11) # MPRV, MPP=S
    csrs mstatus, t0
    ld t2, 0(s1)
    li t3, 0x5eed
    bne t2, t3, fail
    li gp, 8
    li t0, 1 << 12
    csrs mstatus, t0            # MPP=M: mseccfg is off
    ld t2, 0(s1)
    li t3, 3
    bne s2, t3, fail
    li t0, (1 << 17) | (3 << 11)
    csrc mstatus, t0

    # Smnpm in S-mode itself.
    li t0, 1 << 11              # MPP=S
    csrs mstatus, t0
    la t0, s_code
    csrw mepc, t0
    mret
s_code:
    li gp, 9
    ld t2, 0(s1)
    li t3, 0x5eed
    bne t2, t3, fail
    li gp, 10
    li t3, 0x4321
    sd t3, 8(s1)
    ld t2, 8(s0)
    bne t2, t3, fail
    # senvcfg's does not reach S.
    ecall                       # to M: menvcfg.PMM = 0, senvcfg.PMM = 16
    li gp, 11
    ld t2, 0(s1)
    li t3, 4
    bne s2, t3, fail
    ecall                       # to M: done

pass:
    li t0, 1
    j finish
fail:
    slli t0, gp, 1
    ori t0, t0, 1
finish:
    la t1, tohost
    sd t0, 0(t1)
1:  j 1b

    # A load access fault (cause 5) is counted and skipped; an ecall from S
    # (cause 9) is the next step; anything else fails as check 99.
    .align 4
trap:
    csrr t5, mcause
    li t6, 5
    beq t5, t6, 2f
    li t6, 9
    bne t5, t6, 3f
    addi s4, s4, 1              # s4 counts the ecalls
    li t6, 1
    bne s4, t6, pass
    csrw menvcfg, zero
    li t6, PMM16
    csrw senvcfg, t6
1:  csrr t5, mepc
    addi t5, t5, 4
    csrw mepc, t5
    mret
2:  addi s2, s2, 1
    j 1b
3:  li gp, 99
    j fail

    .data
    .align 4
data:
    .dword 0x5eed, 0

    .section .tohost, "aw", @progbits
    .align 6
    .globl tohost
tohost: .dword 0
    .align 6
    .globl fromhost
fromhost: .dword 0
