# Directed test of the RTL core's traps and CSRs, for what the rv64ui-p
# tests do not reach: every exception RV64I can raise, CSR access rules,
# WARL legalization, U-mode, and misaligned data in hardware. It checks
# nothing itself -- it just has to reach the end -- because it is meant to
# run in lockstep with Spike (make rtl-sim RTL_SIM_ARGS=... obj_dir/rtl/traps.elf,
# or make rtl-tests, which includes it), where every step's registers, CSRs
# and stores are compared.
#
# The counters get the same treatment: what mcounteren allows and denies
# in U, and how writes, inhibits and wraparound move minstret, which
# lockstep compares to the step.
#
# PMP: the CSRs' WARL rules, then a set of entries that U-mode, MPRV and
# M-mode loads, stores and a fetch run into (NA4, TOR, NAPOT, a partial
# match, a page-crossing load whose second page is refused, and locks).
# Entry 15 grants everything else, since with no entry U has no memory.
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

    # PMP WARL: bits 6:5 read zero; R=0 W=1 is reserved (no permission
    # here, W dropped on Spike, which the checker tolerates); pmpaddr keeps
    # 54 bits; pmpcfg1 and entries past 15 do not exist.
    li    t0, 0x0662
    csrw  pmpcfg0, t0
    csrr  t1, pmpcfg0
    li    t0, -1
    csrw  pmpaddr3, t0
    csrr  t1, pmpaddr3
    csrw  pmpcfg0, zero
    csrr  t1, 0x3a1             # illegal: pmpcfg1 is RV32's
    csrr  t1, 0x3c0             # illegal: pmpaddr16

    # Entry 15 (NAPOT, everything, RWX) under the test entries:
    #   0  NA4  scratch+0           R
    #   1  TOR  scratch+4..+16      RW
    #   2  NAPOT scratch+32, 16 B   none
    #   3  NA4  umode_nox           RW, not X
    #   5  NA4  pagebuf             none (the page before it is open)
    li    t0, -1
    csrw  pmpaddr15, t0
    la    a1, scratch
    srli  t0, a1, 2
    csrw  pmpaddr0, t0
    addi  t0, a1, 16
    srli  t0, t0, 2
    csrw  pmpaddr1, t0
    addi  t0, a1, 32
    srli  t0, t0, 2
    ori   t0, t0, 1
    csrw  pmpaddr2, t0
    la    t0, umode_nox
    srli  t0, t0, 2
    csrw  pmpaddr3, t0
    la    t0, pagebuf
    srli  t0, t0, 2
    csrw  pmpaddr5, t0
    li    t0, 0x0000100013180B11
    csrw  pmpcfg0, t0
    li    t0, 0x1F << 56
    csrw  pmpcfg2, t0
    csrr  t1, pmpcfg0
    csrr  t1, pmpaddr2

    # M: unlocked entries do not bind M, but a partial match fails anyone.
    sw    t0, 0(a1)
    lw    t1, 32(a1)
    lw    t1, 2(a1)             # load access fault: entry 0 has only part

    # U-mode runs into each entry.
    la    s1, 8f
    la    t0, umode_pmp
    csrw  mepc, t0
    csrw  mstatus, zero
    mret
8:  # MPRV: M's loads and stores act as MPP (U), its fetches do not.
    li    t0, 1 << 17
    csrw  mstatus, t0
    lw    t1, 0(a1)
    lw    t1, 32(a1)            # load access fault
    csrw  mstatus, zero
    lw    t1, 32(a1)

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

    # Counters. minstret is compared with Spike's after every step, so it
    # has to count exactly; mcycle and the hpm counters are the core's own,
    # and Spike takes what the core reads from them.
    csrr  t1, minstret
    csrr  t1, instret
    csrr  t1, mcycle
    csrr  t1, cycle
    csrr  t1, time
    li    t0, 1000
    csrw  minstret, t0          # the write wins over this step's increment
    csrr  t1, minstret
    csrw  mcycle, t0
    li    t0, -1
    csrw  minstret, t0          # and wraps
    nop
    csrr  t1, minstret
    li    t0, 4                 # IR: minstret stops, including for this write
    csrw  mcountinhibit, t0
    csrr  t1, minstret
    nop
    csrr  t1, minstret
    li    t0, -1
    csrw  mcountinhibit, t0     # TM (bit 1) is read-only zero
    csrr  t1, mcountinhibit
    csrw  mcountinhibit, zero
    li    t0, 2                 # hpm3 counts instructions retired
    csrw  mhpmevent3, t0
    li    t0, -1
    csrw  mhpmevent4, t0        # only the event field sticks
    csrr  t1, mhpmevent4
    csrw  mhpmcounter3, zero
    csrr  t1, mhpmcounter3
    csrr  t1, hpmcounter31
    csrw  cycle, zero           # illegal: user counters are read-only
    csrw  time, zero            # illegal
    csrr  t1, 0xb01             # illegal: there is no mtime CSR
    li    t0, -1
    csrw  menvcfg, t0           # nothing writable without S and its kin
    csrr  t1, menvcfg
    csrw  tselect, t0           # no triggers: reads back 0
    csrr  t1, tselect
    csrr  t1, tdata1
    csrw  tdata2, t0
    csrr  t1, tdata2
    csrw  mcounteren, t0        # all 32 bits writable
    csrr  t1, mcounteren
    csrw  mcounteren, zero

    # In U, mcounteren decides which counters can be read: none first,
    # then cycle, instret and hpmcounter3 but not time.
    la    s1, 6f
    la    t0, umode_cnt
    csrw  mepc, t0
    csrw  mstatus, zero
    mret
6:  li    t0, 0b1101
    csrw  mcounteren, t0
    la    s1, 7f
    la    t0, umode_cnt
    csrw  mepc, t0
    csrw  mstatus, zero
    mret
7:  csrw  mcounteren, zero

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

    # PMP locks: entry 8 (NAPOT scratch+64, 16 B, R) binds M too; entry 10
    # is a locked empty TOR, which freezes pmpaddr9 below it.
    addi  t0, a1, 64
    srli  t0, t0, 2
    ori   t0, t0, 1
    csrw  pmpaddr8, t0
    addi  t0, a1, 96
    srli  t0, t0, 2
    csrw  pmpaddr9, t0
    csrw  pmpaddr10, t0
    li    t0, (0x1F << 56) | 0x880099
    csrw  pmpcfg2, t0
    lw    t1, 64(a1)
    sw    t1, 64(a1)            # store access fault, in M
    csrw  pmpaddr8, zero        # ignored: locked
    csrw  pmpaddr9, zero        # ignored: below a locked TOR
    csrw  pmpaddr10, zero       # ignored: locked
    csrw  pmpaddr11, zero
    csrw  pmpcfg2, zero         # entries 8 and 10 keep theirs
    csrr  t1, pmpcfg2
    csrr  t1, pmpaddr8
    csrr  t1, pmpaddr9
    lw    t1, 64(a1)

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
umode_cnt:
    rdcycle   t1
    rdtime    t1
    rdinstret t1
    csrr  t1, hpmcounter3
    csrr  t1, hpmcounter4
    ecall
umode_pmp:
    lw    t1, 0(a1)             # entry 0: R
    sw    t1, 0(a1)             # store access fault
    lw    t1, 2(a1)             # load access fault: entry 0 matches part
    ld    t1, 8(a1)             # entry 1: RW
    sd    t1, 8(a1)
    sd    t1, 12(a1)            # store access fault: entry 1 matches part
    lw    t1, 32(a1)            # load access fault: entry 2
    lw    t1, 48(a1)            # entry 15
    la    a2, pagebuf
    lw    t1, -4(a2)
    ld    t1, -4(a2)            # load access fault at pagebuf (second page)
    jal   ra, umode_nox         # instruction access fault; back at ra
    ecall
    .align 2
umode_nox:
    nop
    ret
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
    .align 7
scratch: .fill 16, 8, 0
    .align 12
pagebuf: .dword 0
