# A directed test of the H extension, for running on the hart and, above
# all, in lockstep with Spike (make h-tests; make cosim-h-tests): every step
# of a guest's life is compared there, which no riscv-tests or arch-test
# program reaches. It boots in M, sets up a G-stage that maps guest
# physical gigapage 0 onto RAM (so a guest address is the physical one less
# 0x80000000, and auipc-relative code and data work at both), and enters
# VS-mode. The guest checks what it sees and asks HS-mode (by ECALL, a7
# naming the service) for what only a hypervisor can do. Pass or fail
# reaches tohost from HS-mode; a trap that reaches M-mode is a failure.
#
# The handlers record each trap in `rec` (cause, tval, htval, htinst,
# hstatus) and return past the trapping instruction, so the guest can
# check what was recorded.

#define OFF         0x80000000
#define MSTATUS_MPV (1 << 39)
#define MSTATUS_MPP_S (1 << 11)
#define HSTATUS_SPV (1 << 7)
#define HSTATUS_SPVP (1 << 8)
#define HSTATUS_GVA (1 << 6)

# Record layout.
#define R_CAUSE   0
#define R_TVAL    8
#define R_HTVAL   16
#define R_HTINST  24
#define R_HSTATUS 32
#define R_VALUE   40
#define R_COUNT   48

# Services the guest asks of HS (a7).
#define SVC_PASS   0
#define SVC_FAIL   1
#define SVC_VSSIP  2
#define SVC_HLV    3

.option norvc

# Fail with test number `n` unless `a` == `b`.
.macro expect a, b, n
    li a0, \n
    bne \a, \b, guest_fail
.endm

    .section .text.init
    .globl _start
_start:
    la t0, mtrap
    csrw mtvec, t0
    li t0, -1
    csrw pmpaddr0, t0
    li t0, 0x1f                 # NAPOT, RWX
    csrw pmpcfg0, t0
    la t0, strap
    csrw stvec, t0
    la t0, vstrap
    li t1, OFF
    sub t0, t0, t1
    csrw vstvec, t0

    # G-stage: gigapage 0 -> RAM, a user page with A and D.
    la t0, groot
    li t1, ((OFF >> 12) << 10) | 0xdf
    sd t1, 0(t0)
    srli t0, t0, 12
    li t1, 8 << 60
    or t0, t0, t1
    li t1, 1 << 44              # VMID 1
    or t0, t0, t1
    csrw hgatp, t0
    hfence.gvma

    # Delegation: VS-ECALL, guest-page faults and virtual instructions to
    # HS; page faults and U-ECALL on to VS; VS's software interrupt to VS.
    li t0, (1 << 8) | (1 << 10) | (1 << 13) | (1 << 15) | (1 << 21) | (1 << 22) | (1 << 23)
    csrw medeleg, t0
    li t0, (1 << 8) | (1 << 13) | (1 << 15)
    csrw hedeleg, t0
    li t0, 1 << 2               # VSSI
    csrw hideleg, t0
    li t0, 1 << 2
    csrw mie, t0
    li t0, 0xffffffff
    csrw mcounteren, t0
    csrw hcounteren, t0
    csrw scounteren, t0

    # MPRV with MPV: M-mode's loads go through the guest's translation
    # (here the G-stage alone), so a guest address reaches `data`.
    li t0, MSTATUS_MPV | MSTATUS_MPP_S | (1 << 17)
    csrs mstatus, t0
    la t1, data
    li t2, OFF
    sub t1, t1, t2
    ld t1, 0(t1)
    li t0, 1 << 17
    csrc mstatus, t0
    la t2, data
    ld t2, 0(t2)
    beq t1, t2, 1f
    li t0, 0x3ff
    la t1, tohost
    sd t0, 0(t1)
1:
    # Into VS at guest_main.
    li t0, MSTATUS_MPV | MSTATUS_MPP_S
    csrs mstatus, t0
    la t0, guest_main
    li t1, OFF
    sub t0, t0, t1
    csrw mepc, t0
    mret

# Anything reaching M fails, naming the cause.
mtrap:
    csrr t0, mcause
    slli t0, t0, 1
    addi t0, t0, 0x201
    la t1, tohost
    sd t0, 0(t1)
1:  j 1b

    .text
# HS-mode's handler: services for a VS ECALL, and a record of anything else.
strap:
    csrw sscratch, t0
    la t0, hs_save
    sd t1, 0(t0)
    sd t2, 8(t0)
    la t1, rec
    csrr t2, scause
    sd t2, R_CAUSE(t1)
    csrr t2, stval
    sd t2, R_TVAL(t1)
    csrr t2, htval
    sd t2, R_HTVAL(t1)
    csrr t2, htinst
    sd t2, R_HTINST(t1)
    csrr t2, hstatus
    sd t2, R_HSTATUS(t1)
    ld t2, R_COUNT(t1)
    addi t2, t2, 1
    sd t2, R_COUNT(t1)
    csrr t2, scause
    li t0, 10
    bne t2, t0, strap_skip
    # A VS ECALL: a7 names the service.
    beqz a7, hs_pass
    li t0, SVC_FAIL
    beq a7, t0, hs_fail
    li t0, SVC_VSSIP
    bne a7, t0, 1f
    li t0, 1 << 2
    csrs hvip, t0
    j strap_skip
1:  li t0, SVC_HLV
    bne a7, t0, strap_skip
    # HLV.D, HLV.WU and HLVX.WU at a0 as the guest sees it (SPVP is S:
    # the trap came from VS); HSV.W of a1 there too.
    hlv.d t2, (a0)
    sd t2, R_VALUE(t1)
    hlv.wu t2, (a0)
    sd t2, R_HTINST(t1)
    hsv.w a1, (a0)
    hlvx.wu t2, (a2)
    sd t2, R_TVAL(t1)
strap_skip:
    csrr t0, sepc
    addi t0, t0, 4
    csrw sepc, t0
    la t0, hs_save
    ld t1, 0(t0)
    ld t2, 8(t0)
    csrr t0, sscratch
    sret
hs_pass:
    li t0, 1
    la t1, tohost
    sd t0, 0(t1)
1:  j 1b
hs_fail:
    slli t0, a0, 1
    addi t0, t0, 1
    la t1, tohost
    sd t0, 0(t1)
1:  j 1b

# VS-mode's handler (at a guest address): a record, and a return past the
# trapping instruction -- or, from VU, back to VS at vu_return. An
# interrupt returns to where it was taken, with the pending bit cleared.
vstrap:
    csrw sscratch, t0           # vsscratch
    la t0, vs_save
    sd t1, 0(t0)
    sd t2, 8(t0)
    la t1, vrec
    csrr t2, scause             # vscause
    sd t2, R_CAUSE(t1)
    csrr t2, stval
    sd t2, R_TVAL(t1)
    ld t2, R_COUNT(t1)
    addi t2, t2, 1
    sd t2, R_COUNT(t1)
    csrr t2, scause
    bltz t2, vs_interrupt
    li t0, 8
    bne t2, t0, 1f
    la t0, vu_return
    csrw sepc, t0
    li t0, 1 << 8               # SPP = S
    csrs sstatus, t0
    j vs_out
1:  csrr t0, sepc
    addi t0, t0, 4
    csrw sepc, t0
    j vs_out
vs_interrupt:
    li t0, 1 << 1
    csrc sip, t0                # vsip.SSIP, which is hvip.VSSIP
vs_out:
    la t0, vs_save
    ld t1, 0(t0)
    ld t2, 8(t0)
    csrr t0, sscratch
    sret

guest_fail:
    li a7, SVC_FAIL
    ecall
1:  j 1b

# The guest. Everything here runs in VS (or VU) at guest addresses.
guest_main:
    # 1-3: sscratch is vsscratch; sstatus is vsstatus, which has SPP set
    # by nothing yet; cycle is readable through hcounteren.
    li t0, 0x55
    csrw sscratch, t0
    csrr t1, sscratch
    expect t0, t1, 1
    csrr t1, sstatus
    andi t1, t1, 0x100
    expect t1, zero, 2
    csrr t1, cycle
    li t0, 0
    beq t1, t0, guest_fail      # it has counted something by now

    # 4-6: a guest-page fault, taken in HS.
    la s0, rec
    li t0, 0x40000008
    ld t1, 0(t0)
    ld t1, R_CAUSE(s0)
    li t2, 21
    expect t1, t2, 4
    ld t1, R_HTVAL(s0)
    li t2, 0x40000008 >> 2
    expect t1, t2, 5
    ld t1, R_HSTATUS(s0)
    li t2, HSTATUS_SPV | HSTATUS_SPVP | HSTATUS_GVA
    and t1, t1, t2
    expect t1, t2, 6

    # 7-8: a virtual instruction, taken in HS with the instruction as tval.
vi_insn:
    csrr t1, hstatus
    ld t1, R_CAUSE(s0)
    li t2, 22
    expect t1, t2, 7
    ld t1, R_TVAL(s0)
    lwu t2, vi_insn
    expect t1, t2, 8

    # 9-10: the VS-stage. The guest maps its gigapage 0 to itself (no U),
    # gigapage 3 to it again as user pages, and 0x40000000's 4 KiB page
    # to `data` through tables of its own.
    la t0, vsroot
    li t1, 0xcf                 # V R W X A D, no U
    sd t1, 0(t0)
    li t1, 0xdf                 # and with U, for VU
    sd t1, 24(t0)
    la t1, vsl1
    srli t1, t1, 12
    slli t1, t1, 10
    ori t1, t1, 1
    sd t1, 8(t0)
    la t2, vsl0
    srli t2, t2, 12
    slli t2, t2, 10
    ori t2, t2, 1
    la t1, vsl1
    sd t2, 0(t1)
    la t1, data
    srli t1, t1, 12
    slli t1, t1, 10
    ori t1, t1, 0xc7            # V R W A D
    la t2, vsl0
    sd t1, 0(t2)
    srli t0, t0, 12
    li t1, 8 << 60
    or t0, t0, t1
    csrw satp, t0               # vsatp
    sfence.vma
    li t0, 0x40000000
    ld t1, 0(t0)
    la t2, data
    ld t2, 0(t2)
    expect t1, t2, 9
    li t1, 0x1234
    sd t1, 8(t0)
    la t2, data
    ld t2, 8(t2)
    expect t1, t2, 10

    # 11-12: a VS-stage page fault is the guest's own.
    la s1, vrec
    li t0, 0x40001000
    ld t1, 0(t0)
    ld t1, R_CAUSE(s1)
    li t2, 13
    expect t1, t2, 11
    ld t1, R_TVAL(s1)
    expect t1, t0, 12

    # 13-15: a VS-stage table in unmapped guest physical memory: a store
    # guest-page fault naming the PTE, with htinst marking the walk's read.
    la t0, vsroot
    li t1, (0x40000000 >> 12) << 10 | 1
    sd t1, 16(t0)               # gigapage 2 -> a table at gpa 0x40000000
    sfence.vma
    li t0, 0x80000000
    sd zero, 0(t0)
    ld t1, R_CAUSE(s0)
    li t2, 23
    expect t1, t2, 13
    ld t1, R_HTVAL(s0)
    li t2, (0x40000000 + 0) >> 2
    expect t1, t2, 14
    ld t1, R_HTINST(s0)
    li t2, 0x3000
    expect t1, t2, 15

    # 16: into VU (at gigapage 3's alias of vu_code) and its ECALL back
    # to VS, through hedeleg.
    la t0, vu_code
    li t1, 0xc0000000
    add t0, t0, t1
    csrw sepc, t0
    li t0, 1 << 8
    csrc sstatus, t0            # SPP = U
    sret
vu_code:
    csrr t0, cycle              # scounteren lets it
    wfi                         # a virtual instruction, for HS
    ecall
1:  j 1b
vu_return:
    ld t1, R_CAUSE(s1)
    li t2, 8
    expect t1, t2, 16
    ld t1, R_CAUSE(s0)
    li t2, 22
    expect t1, t2, 21
    ld t1, R_HSTATUS(s0)
    andi t1, t1, HSTATUS_SPVP
    expect t1, zero, 22

    # 17: VS's software interrupt, raised by HS in hvip, taken in VS as an
    # SSI once sstatus.SIE (vsstatus's) is set.
    csrci sstatus, 2            # the SRETs so far have left SIE set
    li t0, 1 << 1
    csrs sie, t0                # vsie.SSIE
    li a7, SVC_VSSIP
    ecall
    ld t3, R_COUNT(s1)
    csrsi sstatus, 2            # SIE: the interrupt is taken here
    nop
    csrci sstatus, 2
    ld t1, R_CAUSE(s1)
    li t2, 0x8000000000000001
    expect t1, t2, 17
    ld t1, R_COUNT(s1)
    addi t3, t3, 1
    expect t1, t3, 18

    # 19-21: HS's HLV/HSV at the guest's 0x40000000.
    li a0, 0x40000000
    li a1, 0x77
    la a2, vi_insn
    li a7, SVC_HLV
    ecall
    la t0, data
    li t1, 0x0123456789abcdef
    ld t2, R_VALUE(s0)
    expect t1, t2, 19
    lw t1, 0(t0)
    li t2, 0x77
    expect t1, t2, 20
    ld t1, R_TVAL(s0)           # HLVX.WU of the guest's code
    lwu t2, vi_insn
    expect t1, t2, 23

    li a7, SVC_PASS
    ecall
1:  j 1b

    .data
    .balign 16384
groot:  .zero 16384
vsroot: .zero 4096
vsl1:   .zero 4096
vsl0:   .zero 4096
data:   .dword 0x0123456789abcdef, 0
    .balign 64
rec:    .zero 64
vrec:   .zero 64
hs_save: .zero 16
vs_save: .zero 16

    .section .tohost, "aw", @progbits
    .balign 64
    .globl tohost
tohost: .dword 0
    .balign 64
    .globl fromhost
fromhost: .dword 0
