# Directed test of the RTL core's traps and CSRs, for what the rv64ui-p
# tests do not reach: every exception RV64I can raise, CSR access rules,
# WARL legalization, U-mode, and misaligned data in hardware. It checks
# nothing itself -- it just has to reach the end -- because it is meant to
# run in lockstep with Spike (make rtl-sim RTL_SIM_ARGS=... obj_dir/rtl/traps.elf,
# or make rtl-tests, which includes it), where every step's registers, CSRs
# and stores are compared.
#
# WFI is the exception: one that is allowed waits for an interrupt, and
# there are none yet, so only the one that TW makes illegal runs.
#
# The trap handler steps over the instruction that trapped, except where
# that cannot work: a fetch fault returns to ra, and an ECALL from U-mode
# resumes M-mode code at the address in s1.

    .option norelax
    .section .text.init
    .globl _start
_start:
    la    t0, handler
    csrw  mtvec, t0

    # Illegal instructions: all zeros (a 16-bit encoding, without C), an
    # undefined OP encoding, all ones, an unknown SYSTEM word, and SRET (no S).
    .word 0x00000000
    .word 0x06000033            # OP, funct7 0000011: nothing here defines it
    .word 0xffffffff
    .word 0x00200073
    .word 0x10200073

    ebreak
    ecall

    # CSRs: a read-only one written, a missing one, and the forms that
    # only read a read-only CSR (legal).
    li    t0, 5
    csrw  mvendorid, t0         # illegal: read-only
    csrr  t1, mvendorid
    csrs  mvendorid, zero       # legal: rs1 = x0 does not write
    csrrsi t1, mhartid, 0       # legal: uimm = 0 does not write
    csrrsi t1, mhartid, 1       # illegal
    csrr  t1, 0x7c0             # illegal: no such CSR
    csrr  t1, satp              # illegal: no S-mode

    # WARL legalization.
    li    t0, -1
    csrw  mie, t0               # only MEIE, MTIE, MSIE stick
    csrr  t1, mie
    csrw  mie, zero
    csrrw t1, mscratch, t0
    csrrc t1, mscratch, t0
    csrrsi t1, mscratch, 0x15
    la    t0, handler
    addi  t0, t0, 3
    csrw  mtvec, t0             # MODE 3 is reserved: bit 1 is dropped
    csrr  t1, mtvec
    la    t0, handler
    csrw  mtvec, t0
    li    t0, 0x80000007
    csrw  mepc, t0              # bit 0 dropped, bit 1 reads 0 without C
    csrr  t1, mepc
    li    t0, 0x1000            # MPP = 2 (reserved) becomes U
    csrw  mstatus, t0
    csrr  t1, mstatus
    li    t0, 0x0800            # MPP = 1 (S, absent) becomes U
    csrw  mstatus, t0
    csrr  t1, mstatus
    li    t0, -1
    csrw  mstatus, t0
    csrr  t1, mstatus
    csrw  mstatus, zero
    csrw  misa, zero            # misa is read-only here: ignored, not a trap
    csrr  t1, misa
    csrr  t1, mip

    # Misaligned jumps: the jump traps, rd stays as it was.
    li    ra, 0x55
    .word 0x006000ef            # jal ra, .+6
    .word 0x00000363            # beq x0, x0, .+6
    .word 0x00001363            # bne x0, x0, .+6: not taken, no trap
    la    t0, 1f
    addi  t0, t0, 2
    jalr  ra, 0(t0)
1:  addi  t0, t0, 1
    jalr  ra, 0(t0)             # bit 0 is cleared: lands on the same .+2, traps
2:

    # Access faults: nothing at 0 or 0x1000.
    ld    t1, 0(zero)
    sd    t1, 16(zero)
    lbu   t1, 0x7ff(zero)
    li    t2, 0x1000
    jalr  ra, 0(t2)             # instruction access fault; the handler returns to ra

    # Misaligned data, done in hardware (Zicclsm).
    la    t0, scratch
    li    t1, 0x1122334455667788
    sd    t1, 3(t0)
    sw    t1, 13(t0)
    sh    t1, 23(t0)
    ld    t2, 3(t0)
    lw    t2, 13(t0)
    lhu   t2, 23(t0)
    lwu   t2, 1(t0)

    # U-mode: privileged things trap.
    la    s1, 3f
    la    t0, umode
    csrw  mepc, t0
    csrw  mstatus, zero         # MPP = U
    mret
3:  # Back in M (the handler set MPP = M). With TW set, WFI traps in U.
    # (A WFI that is allowed waits for an interrupt, and nothing raises
    # one yet, so none runs here.)
    li    t0, 1 << 21
    csrw  mstatus, t0
    la    s1, 4f
    la    t0, umode_wfi
    csrw  mepc, t0
    mret
4:  csrw  mstatus, zero

    li    a0, 1
    la    t0, tohost
    sw    a0, 0(t0)
    sw    zero, 4(t0)
5:  j     5b

umode:
    csrr  t1, mstatus           # illegal from U
    csrr  t1, mscratch          # illegal from U
    mret                        # illegal from U
    ecall                       # back to M, at s1
umode_wfi:
    wfi                         # illegal: TW is set
    ecall

    .align 2
handler:
    csrr  t5, mcause
    li    t6, 1
    beq   t5, t6, fetch_fault
    li    t6, 8
    beq   t5, t6, from_user
    csrr  t5, mepc
    addi  t5, t5, 4
    csrw  mepc, t5
    mret
fetch_fault:
    csrw  mepc, ra
    mret
from_user:
    csrw  mepc, s1
    li    t5, 3 << 11           # return to M
    csrs  mstatus, t5
    mret

    .section .tohost, "aw", @progbits
    .align 6
    .globl tohost
tohost: .dword 0
    .align 6
    .globl fromhost
fromhost: .dword 0

    .data
    .align 3
scratch: .dword 0, 0, 0, 0
