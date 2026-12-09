// Shared by the directed tests of the RVA23 audit (tests/rtl/audit-*.S):
// they run in lockstep with Spike, and check themselves where Spike shares
// the bug or cannot see it, failing through tohost with a code.
//
// Every trap not delegated goes to M: `handler` records the cause in s3
// and steps over the instruction (2 or 4 bytes), except an ECALL from below
// M (causes 8, 9, 10), which resumes M at s1. An interrupt counts in s2 and
// calls `irq_hook` (each test defines it: it must silence the source and
// end in mret).

    .option norelax
    .option norvc

#define MSTATUS_SIE  (1 << 1)
#define MSTATUS_MIE  (1 << 3)
#define MSTATUS_MPIE (1 << 7)
#define MSTATUS_MPP  (3 << 11)
#define MSTATUS_FS   (3 << 13)
#define MSTATUS_VS   (3 << 9)
#define MSTATUS_MPRV (1 << 17)
#define MSTATUS_TVM  (1 << 20)
#define MSTATUS_TW   (1 << 21)
#define MSTATUS_MPV  (1 << 39)

#define CSR_STIMECMP   0x14d
#define CSR_VSTIMECMP  0x24d
#define CSR_HENVCFG    0x60a
#define CSR_HTIMEDELTA 0x605
#define CSR_HSTATEEN0  0x60c
#define CSR_HSTATEEN1  0x60d
#define CSR_MSTATEEN0  0x30c
#define CSR_MSTATEEN1  0x30d
#define CSR_MSTATEEN3  0x30f
#define CSR_SSTATEEN0  0x10c
#define CSR_SSTATEEN1  0x10d
#define CSR_SCOUNTOVF  0xda0

#define MENVCFG_STCE (1 << 63)

#define CLINT_MSIP     0x02000000
#define CLINT_MTIMECMP 0x02004000
#define CLINT_MTIME    0x0200bff8

#define CAUSE_ILLEGAL  2
#define CAUSE_ST_ACC   7
#define CAUSE_VIRTUAL  22

// Run `label` in mode `mode` (0 U, 1 S) with V = `virt`; an ECALL there
// comes back here, in M with MIE clear.
.macro enter mode, label, virt=0
    la    s1, 9f
    li    t0, MSTATUS_MPP | MSTATUS_MPV
    csrc  mstatus, t0
    li    t0, ((\mode) << 11) | ((\virt) << 39)
    csrs  mstatus, t0
    la    t0, \label
    csrw  mepc, t0
    mret
9:  csrci mstatus, MSTATUS_MIE
.endm

.macro fail code
    li    a0, (\code << 1) | 1
    j     report
.endm

// s3 must hold `cause` (0: no trap) since the last `clear`.
.macro clear
    li    s3, 0
.endm
.macro expect cause, code
    li    t6, \cause
    beq   s3, t6, 8f
#ifdef SOFT
    li    t6, 1 << \code
    or    s4, s4, t6
#else
    fail  \code
#endif
8:
.endm

// With SOFT (for triage), an `expect` that fails is recorded in s4 and the
// run goes on; pass then reports the mask of them as the test number.
.macro pass
#ifdef SOFT
    beqz  s4, 7f
    slli  a0, s4, 1
    ori   a0, a0, 1
    j     report
7:
#endif
    li    a0, 1
    j     report
.endm

// The shared tail: report, the handler, tohost.
.macro audit_tail
report:
    la    t0, tohost
    sw    a0, 0(t0)
    sw    zero, 4(t0)
1:  j     1b

    .align 2
handler:
    csrr  t5, mcause
    bltz  t5, 3f
    li    t6, 8
    beq   t5, t6, 2f
    li    t6, 9
    beq   t5, t6, 2f
    li    t6, 10
    beq   t5, t6, 2f
    mv    s3, t5
    # Step over it: 2 or 4 bytes.
    csrr  t5, mepc
    lhu   t6, 0(t5)
    andi  t6, t6, 3
    addi  t5, t5, 2
    li    t4, 3
    bne   t6, t4, 1f
    addi  t5, t5, 2
1:  csrw  mepc, t5
    mret
2:  csrw  mepc, s1
    li    t5, MSTATUS_MPP | MSTATUS_MPV
    csrs  mstatus, t5
    li    t5, MSTATUS_MPV
    csrc  mstatus, t5
    mret
3:  addi  s2, s2, 1
    j     irq_hook

    .section .tohost, "aw", @progbits
    .align 6
    .globl tohost
tohost: .dword 0
    .align 6
    .globl fromhost
fromhost: .dword 0
.endm

// Start: mtvec, PMP open to S and U (entry 15, so tests can use the
// lower ones), FS on, counters cleared.
.macro audit_start
    .section .text.init
    .globl _start
_start:
    la    t0, handler
    csrw  mtvec, t0
    li    t0, -1
    csrw  pmpaddr15, t0
    li    t0, 0x1f << 56
    csrw  pmpcfg2, t0
    li    t0, MSTATUS_FS
    csrs  mstatus, t0
    li    s2, 0
    li    s3, 0
    li    s4, 0
.endm
