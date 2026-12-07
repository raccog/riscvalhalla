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
# WFI is left to irq.S: here only the one that TW makes illegal runs.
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

    # Illegal instructions: all zeros (twice: a 16-bit encoding), an
    # undefined OP encoding, all ones, an unknown SYSTEM word, DRET (only in
    # debug mode),
    # and the reserved and absent compressed ones: C.ADDI4SPN with a zero
    # immediate, C.FLD (no D), C.ADDIW to x0, C.LUI with zero, C.JR x0,
    # C.LWSP to x0, Zcb's reserved C.SH form and an unused unary one.
    .word 0x00000000
    .word 0x06000033            # OP, funct7 0000011: nothing here defines it
    .word 0xffffffff
    .word 0x00200073
    .word 0x7b200073
    .half 0x0004                # C.ADDI4SPN x9, 0
    .half 0x2000                # C.FLD
    .half 0x2001                # C.ADDIW x0
    .half 0x6081                # C.LUI x1, 0
    .half 0x8002                # C.JR x0
    .half 0x4002                # C.LWSP x0
    .half 0x8c40                # C.SH with bit 6 set
    .half 0x9c79                # Zcb unary 110
    .half 0x9002                # C.EBREAK
    .option push
    .option norvc
    ebreak
    .option pop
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
    csrr  t1, 0x5c0             # illegal: no such CSR (a custom S one)

    # WARL legalization.
    li    t0, -1
    csrw  mie, t0               # only the M and S enables stick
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
    csrw  mepc, t0              # bit 0 dropped (IALIGN 16 with C)
    csrr  t1, mepc
    li    t0, 0x1000            # MPP = 2 (reserved) becomes U
    csrw  mstatus, t0
    csrr  t1, mstatus
    li    t0, 0x0800            # MPP = 1 (S) sticks
    csrw  mstatus, t0
    csrr  t1, mstatus
    li    t0, -1
    csrw  mstatus, t0
    csrr  t1, mstatus
    csrw  mstatus, zero
    csrw  misa, zero            # misa is read-only here: ignored, not a trap
    csrr  t1, misa
    csrr  t1, mip

    # With C, jumps to 2 mod 4 are fine: JAL, a branch and JALR (whose
    # bit 0 is cleared) each land on the second half of a word, and 32-bit
    # instructions there straddle two words.
    .option push
    .option norvc
    .word 0x006000ef            # jal ra, .+6
    .half 0x0001                # c.nop, jumped over
    .half 0x0001                # c.nop: lands here
    .word 0x00000363            # beq x0, x0, .+6
    .half 0x0001
    .half 0x0001
    .word 0x00001363            # bne x0, x0, .+6: not taken
    .half 0x0001
    .half 0x0001
    la    t0, 1f
    addi  t0, t0, 3
    jalr  ra, 0(t0)             # to 1f + 2: bit 0 cleared
    .balign 4
1:  .half 0x0001
    addi  t1, t1, 1             # straddles a word boundary
    addi  t1, t1, 2
    .option pop

    # Access faults: nothing at 0 or 0x1000.
    ld    t1, 0(zero)
    sd    t1, 16(zero)
    lbu   t1, 0x7ff(zero)
    li    t2, 0x1000
    jalr  ra, 0(t2)             # instruction access fault; the handler returns to ra
    li    t2, 0x1002
    jalr  ra, 0(t2)             # the same at 2 mod 4

    # A 32-bit instruction whose upper half is past the end of RAM faults
    # with mtval at that half; a compressed one at the very end runs.
    li    t2, 0x803ffffe        # the last halfword of the 4 MiB of RAM
    li    t0, 0x8082            # c.jr ra
    sh    t0, 0(t2)
    fence.i
    jalr  ra, 0(t2)             # runs, and comes back
    li    t0, 0x0513            # the low half of a 32-bit ADDI
    sh    t0, 0(t2)
    fence.i
    jalr  ra, 0(t2)             # instruction access fault, mtval 0x80400000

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

    # A: misaligned LR, SC and AMOs trap (Zicclsm does not cover them; the
    # checker resyncs, since Spike raises access faults there instead), and
    # so do LR and SC off memory, an AMO on nothing, and reserved encodings.
    # abuf is outside every PMP test entry, so the LR/SC cases really run.
    la    t0, abuf
    li    t1, 0x55
    lr.d  t2, (t0)
    sc.d  t3, t1, (t0)          # succeeds
    sc.d  t3, t1, (t0)          # fails: the last SC used the reservation up
    lr.w  t2, (t0)
    sc.d  t3, t1, (t0)          # fails: another size
    lr.w  t2, (t0)
    addi  t4, t0, 4
    sc.w  t3, t1, (t4)          # succeeds: the reservation is by doubleword
    lr.w  t2, (t0)
    addi  t4, t0, 8
    sc.w  t3, t1, (t4)          # fails: another doubleword
    amoadd.d t2, t1, (t0)
    amomaxu.w t2, t1, (t0)
    addi  t4, t0, 4
    amoadd.d t2, t1, (t4)       # store/AMO address misaligned
    lr.d  t2, (t4)              # load address misaligned
    sc.d  t3, t1, (t4)          # store/AMO address misaligned
    amoswap.w t2, t1, (zero)    # store/AMO access fault: nothing at 0
    lr.w  t2, (zero)            # load access fault
    sc.w  t3, t1, (zero)        # store/AMO access fault, with no reservation
    li    t4, 0x02004000        # the CLINT's mtimecmp: a device
    lr.d  t2, (t4)              # load access fault: not reservable
    amoor.d t2, zero, (t4)      # an AMO on a device is fine
    .word 0x1002a3af            # LR.W with rs2 = 1: illegal
    .word 0x3002a3af            # funct5 00110: illegal
    .word 0x0002c3af            # funct3 100: illegal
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
    csrw  menvcfg, t0           # FIOM and PBMTE stick
    csrr  t1, menvcfg
    csrw  menvcfg, zero
    csrr  t1, menvcfg
    csrw  tselect, t0           # no triggers: reads back 0
    csrr  t1, tselect
    csrr  t1, tdata1
    csrw  tdata2, t0
    csrr  t1, tdata2
    csrw  mcounteren, t0        # all 32 bits writable
    csrr  t1, mcounteren
    csrw  mcounteren, zero

    # In U, mcounteren and scounteren decide which counters can be read:
    # none first; then mcounteren allows cycle, instret and hpmcounter3
    # but not time, and scounteren none of them; then scounteren allows
    # cycle and instret.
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
7:  li    t0, 0b0101
    csrw  scounteren, t0
    la    s1, 9f
    la    t0, umode_cnt
    csrw  mepc, t0
    csrw  mstatus, zero
    mret
9:  csrw  mcounteren, zero
    csrw  scounteren, zero

    # U-mode: privileged things trap.
    la    s1, 3f
    la    t0, umode
    csrw  mepc, t0
    csrw  mstatus, zero         # MPP = U
    mret
3:  # Back in M (the handler set MPP = M). With S, WFI traps in U whatever
    # TW says; here TW is set too.
    # (irq.S runs the WFIs that wait.)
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
    sret                        # illegal from U
    sfence.vma                  # illegal from U
    .word 0x18000073            # SFENCE.W.INVAL (Svinval): illegal from U
    csrr  t1, sstatus           # illegal from U
    ecall                       # back to M, at s1
umode_cnt:
    rdcycle   t1
    rdtime    t1
    rdinstret t1
    csrr  t1, hpmcounter3
    csrr  t1, hpmcounter4
    ecall
umode_pmp:
    lr.w  t1, (a1)              # entry 0: R, so LR may
    sc.w  t2, t1, (a1)          # store/AMO access fault: an SC needs W
    amoor.w t2, zero, (a1)      # store/AMO access fault: so does an AMO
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
    jal   ra, umode_straddle    # the same, mtval at its second half
    ecall
    .align 2
    .half 0x0001                # c.nop, not run
umode_straddle:                 # a 32-bit NOP whose upper half is in umode_nox
    .half 0x0013
umode_nox:
    .half 0x0000
    nop
    ret
umode_wfi:
    wfi                         # illegal: U, and TW is set
    ecall

    .align 2
handler:
    csrr  t5, mcause
    li    t6, 1
    beq   t5, t6, fetch_fault
    li    t6, 8
    beq   t5, t6, from_user
    csrr  t5, mepc              # step over it: 2 or 4 bytes (C)
    lhu   t6, 0(t5)
    andi  t6, t6, 3
    addi  t5, t5, 2
    li    t4, 3
    bne   t6, t4, 1f
    addi  t5, t5, 2
1:  csrw  mepc, t5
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
abuf:    .fill 4, 8, 0
    .align 12
pagebuf: .dword 0
