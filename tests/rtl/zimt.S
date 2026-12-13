// Directed bare-metal test for Zimt + Svatag + Smvatag + Smnpm + Smmpm,
// running identically on both the C++ simulator and the Verilator RTL core.
// Reports pass (tohost = 1) or failure code ((code << 1) | 1).

    .option norelax
    .option norvc

// Provisional CSR numbers (matching src/rv64gc.h and rtl/core_pkg.sv)
#define CSR_SVITTU           0x182
#define CSR_SVITTS           0x183
#define CSR_SENVMTAGEXCLUDE0 0x184
#define CSR_SENVMTAGEXCLUDE1 0x185
#define CSR_VSVITTU          0x282
#define CSR_VSVITTS          0x283
#define CSR_MVITT            0x382
#define CSR_HENVMTAGEXCLUDE0 0x684
#define CSR_HENVMTAGEXCLUDE1 0x685
#define CSR_MSECCFG          0x747
#define CSR_MMTAGEXCLUDE0    0x748
#define CSR_MMTAGEXCLUDE1    0x749
#define CSR_MENVMTAGEXCLUDE0 0x74a
#define CSR_MENVMTAGEXCLUDE1 0x74b

#define CSR_SENVCFG          0x10a
#define CSR_MENVCFG          0x30a
#define CSR_HENVCFG          0x60a
#define CSR_MSTATEEN0        0x30c
#define CSR_HSTATEEN0        0x60c
#define CSR_HSTATUS          0x600
#define CSR_HEDELEG          0x602
#define CSR_HTVAL            0x643
#define CSR_HTINST           0x64a
#define CSR_HGATP            0x680
#define CSR_VSSTATUS         0x200
#define CSR_VSTVEC           0x205
#define CSR_VSCAUSE          0x242
#define CSR_VSTVAL           0x243
#define CSR_VSATP            0x280

#define ENVCFG_CBCFE         (1 << 6)
#define ENVCFG_CBZE          (1 << 7)
#define MENVCFG_PBMTE        (1 << 62)

#define MSTATUS_MPRV         (1 << 17)
#define MSTATUS_SUM          (1 << 18)
#define MSTATUS_MXR          (1 << 19)
#define MSTATUS_FS_INIT      (1 << 13)
#define MSTATUS_VS_INIT      (1 << 9)
#define MSTATUS_MPP_SHIFT    11
#define MSTATUS_GVA          (1 << 38)
#define MSTATUS_MPV          (1 << 39)
#define MSTATUS_MTAG_I       (1 << 40)

#define HSTATUS_GVA          (1 << 6)
#define HSTATUS_SPV          (1 << 7)
#define HSTATUS_SPVP         (1 << 8)
#define HSTATUS_HU           (1 << 9)
#define HSTATUS_MTAG_I       (1 << 10)

#define CAUSE_ILLEGAL        2
#define CAUSE_LOAD_ACCESS    5
#define CAUSE_STORE_ACCESS   7
#define CAUSE_ECALL_U        8
#define CAUSE_ECALL_S        9
#define CAUSE_ECALL_VS       10
#define CAUSE_LOAD_PAGE      13
#define CAUSE_STORE_PAGE     15
#define CAUSE_SOFTWARE_CHECK 18
#define CAUSE_LOAD_GUEST     21
#define CAUSE_VIRTUAL        22
#define CAUSE_STORE_GUEST    23

#define TVAL_MTAG            4

// Zimt instruction encoders (MOP.RR.0 / MOP.RR.1 with rs2[4]=0)
.macro insn_settag rs1_num, cnt
    .word (0x41 << 25) | (((\cnt) & 0xf) << 20) | ((\rs1_num) << 15) | (4 << 12) | 0x73
.endm
.macro insn_checktag rs1_num, cnt
    .word (0x43 << 25) | (((\cnt) & 0xf) << 20) | ((\rs1_num) << 15) | (4 << 12) | 0x73
.endm
.macro insn_gentag rd_num
    .word (0x43 << 25) | (0 << 20) | (0 << 15) | (4 << 12) | ((\rd_num) << 7) | 0x73
.endm
.macro insn_addtag rd_num, rs1_num, imm4
    .word (0x43 << 25) | (((\imm4) & 0xf) << 20) | ((\rs1_num) << 15) | (4 << 12) | ((\rd_num) << 7) | 0x73
.endm
// Hypervisor load/store encoders (rs1 = a0 (10), rs2 = a1 (11), rd = a2 (12))
.macro insn_hlv_d_a2_a0
    .word 0x6c054673
.endm
.macro insn_hsv_d_a1_a0
    .word 0x6eb54073
.endm
.macro insn_hlvx_wu_a2_a0
    .word 0x68354673
.endm
// CBO.ZERO / CBO.CLEAN / CBO.FLUSH on a0 (10)
.macro insn_cbo_zero_a0
    .word 0x0045200f
.endm
.macro insn_cbo_clean_a0
    .word 0x0015200f
.endm
.macro insn_cbo_flush_a0
    .word 0x0025200f
.endm
.macro insn_hfence_gvma
    .word 0x62000073
.endm
.macro insn_hfence_vvma
    .word 0x22000073
.endm

// Trap recording registers (never clobbered by tests):
//   s0: last trap cause (0 = none)
//   s1: last trap tval
//   s2: return label for ECALL from lower priv
//   s3: last trap hstatus (captured in M handler)
//   s4: last trap htinst / mtinst

.macro clear_trap
    li    s0, 0
    li    s1, 0
.endm

.macro fail code
    li    a0, ((\code) << 1) | 1
    j     report
.endm

.macro expect_trap cause, code
    li    t6, \cause
    beq   s0, t6, 99f
    fail  \code
99:
.endm

.macro expect_tval val, code
    li    t6, \val
    beq   s1, t6, 98f
    fail  \code
98:
.endm

.macro expect_eq reg, val, code
    li    t6, \val
    beq   \reg, t6, 97f
    fail  \code
97:
.endm

.macro expect_eq_reg r1, r2, code
    beq   \r1, \r2, 96f
    fail  \code
96:
.endm

// Enter lower privilege mode (mode: 0=U, 1=S; virt: 0 or 1) at `target`.
// An ECALL returns to M right after the macro.
.macro enter_mode mode, target, virt=0
    la    s2, 90f
    li    t0, (3 << MSTATUS_MPP_SHIFT) | MSTATUS_MPV
    csrc  mstatus, t0
    li    t0, ((\mode) << MSTATUS_MPP_SHIFT) | ((\virt) << 39)
    csrs  mstatus, t0
    la    t0, \target
    csrw  mepc, t0
    mret
90:
.endm

.macro enter_va mode, va, virt=0
    la    s2, 91f
    li    t0, (3 << MSTATUS_MPP_SHIFT) | MSTATUS_MPV
    csrc  mstatus, t0
    li    t0, ((\mode) << MSTATUS_MPP_SHIFT) | ((\virt) << 39)
    csrs  mstatus, t0
    li    t0, \va
    csrw  mepc, t0
    mret
91:
.endm

    .section .text.init
    .globl _start
_start:
    // Open PMP for S/U/VS/VU
    li    t0, -1
    csrw  pmpaddr0, t0
    li    t0, 0x1f
    csrw  pmpcfg0, t0

    // Enable FP and V
    li    t0, MSTATUS_FS_INIT | MSTATUS_VS_INIT
    csrs  mstatus, t0

    // Install M-mode trap handler
    la    t0, m_handler
    csrw  mtvec, t0

    // ================================================================
    // Suite 1: CSR legality, WARL, stateen gating, VS aliasing
    // ================================================================

    // 1.1: mseccfg PMM [33:32] & MT_MODE [35:34] WARL (1 keeps old)
    li    t0, (2 << 32) | (2 << 34)
    csrw  CSR_MSECCFG, t0
    csrr  t1, CSR_MSECCFG
    expect_eq_reg t1, t0, 1

    // Writing reserved 1 to both keeps old value 2
    li    t2, (1 << 32) | (1 << 34)
    csrw  CSR_MSECCFG, t2
    csrr  t1, CSR_MSECCFG
    expect_eq_reg t1, t0, 2

    // Switch to 3/3 then clear back to 0
    li    t0, (3 << 32) | (3 << 34)
    csrw  CSR_MSECCFG, t0
    csrr  t1, CSR_MSECCFG
    expect_eq_reg t1, t0, 3
    csrw  CSR_MSECCFG, zero

    // 1.2: menvcfg / senvcfg / henvcfg PMM & MT_MODE WARL
    li    t0, (2 << 32) | (3 << 34)
    csrw  CSR_MENVCFG, t0
    csrr  t1, CSR_MENVCFG
    srli  t2, t1, 32
    andi  t2, t2, 0xf
    expect_eq t2, 0xe, 4
    li    t2, (1 << 32) | (1 << 34)
    csrw  CSR_MENVCFG, t2
    csrr  t1, CSR_MENVCFG
    srli  t2, t1, 32
    andi  t2, t2, 0xf
    expect_eq t2, 0xe, 5
    csrw  CSR_MENVCFG, zero

    csrw  CSR_SENVCFG, t0
    csrr  t1, CSR_SENVCFG
    srli  t2, t1, 32
    andi  t2, t2, 0xf
    expect_eq t2, 0xe, 6
    csrw  CSR_SENVCFG, zero

    csrw  CSR_HENVCFG, t0
    csrr  t1, CSR_HENVCFG
    srli  t2, t1, 32
    andi  t2, t2, 0xf
    expect_eq t2, 0xe, 7
    csrw  CSR_HENVCFG, zero

    // 1.3: hstatus.VUMT_MODE [51:50] WARL & hstatus.MTAG_I [10] & mstatus.MTAG_I [40]
    li    t0, (3 << 50) | HSTATUS_MTAG_I
    csrw  CSR_HSTATUS, t0
    csrr  t1, CSR_HSTATUS
    srli  t2, t1, 50
    andi  t2, t2, 3
    expect_eq t2, 3, 8
    srli  t2, t1, 10
    andi  t2, t2, 1
    expect_eq t2, 1, 9
    // Reserved 1 in VUMT_MODE keeps 3
    li    t0, (1 << 50)
    csrw  CSR_HSTATUS, t0
    csrr  t1, CSR_HSTATUS
    srli  t2, t1, 50
    andi  t2, t2, 3
    expect_eq t2, 3, 10
    csrw  CSR_HSTATUS, zero

    li    t0, MSTATUS_MTAG_I
    csrs  mstatus, t0
    csrr  t1, mstatus
    and   t1, t1, t0
    expect_eq_reg t1, t0, 11
    csrc  mstatus, t0

    // 1.4: VITT 4K alignment
    li    t0, 0x12345fff
    csrw  CSR_MVITT, t0
    csrr  t1, CSR_MVITT
    li    t2, 0x12345000
    expect_eq_reg t1, t2, 12
    csrw  CSR_MVITT, zero

    // 1.5: *mtagexclude0 low-16 WARL (all 16 low bits set -> bit 0 cleared)
    li    t0, 0xffff
    csrw  CSR_MMTAGEXCLUDE0, t0
    csrr  t1, CSR_MMTAGEXCLUDE0
    expect_eq t1, 0xfffe, 13
    li    t0, -1
    csrw  CSR_MMTAGEXCLUDE0, t0
    csrr  t1, CSR_MMTAGEXCLUDE0
    li    t2, -2
    expect_eq_reg t1, t2, 14
    csrw  CSR_MMTAGEXCLUDE0, zero

    // 1.6: medeleg bit 18 (CAUSE_SOFTWARE_CHECK) writable
    li    t0, (1 << CAUSE_SOFTWARE_CHECK)
    csrs  medeleg, t0
    csrr  t1, medeleg
    and   t1, t1, t0
    expect_eq_reg t1, t0, 15
    csrc  medeleg, t0

    // 1.7: mstateen0.MT (bit 55) & hstateen0.MT (bit 55) gating + VS aliasing
    csrw  CSR_MSTATEEN0, zero
    enter_mode 1, s_stateen_blocked
    expect_trap CAUSE_ILLEGAL, 16

    // Enable SE (bit 63) + MT (bit 55) in mstateen0; leave hstateen0.MT = 0
    li    t0, (1 << 63) | (1 << 55)
    csrw  CSR_MSTATEEN0, t0
    csrw  CSR_HSTATEEN0, zero
    clear_trap
    enter_mode 1, s_stateen_ok
    expect_trap 0, 17
    csrr  t1, CSR_SVITTU
    li    t2, 0x80020000
    expect_eq_reg t1, t2, 18

    // In VS with hstateen0.MT == 0 -> virtual instruction exception (22)
    clear_trap
    enter_mode 1, vs_stateen_blocked, 1
    expect_trap CAUSE_VIRTUAL, 19

    // Enable hstateen0.MT -> VS svittu/svitts alias vsvittu/vsvitts
    li    t0, (1 << 55)
    csrw  CSR_HSTATEEN0, t0
    clear_trap
    enter_mode 1, vs_stateen_ok, 1
    expect_trap 0, 20
    csrr  t1, CSR_VSVITTU
    li    t2, 0x80030000
    expect_eq_reg t1, t2, 21
    csrr  t1, CSR_VSVITTS
    li    t2, 0x80040000
    expect_eq_reg t1, t2, 22
    // Verify HS svittu was NOT overwritten by VS write
    csrr  t1, CSR_SVITTU
    li    t2, 0x80020000
    expect_eq_reg t1, t2, 23

    // ================================================================
    // Suite 2: Disabled mode instructions & Zimop fallbacks
    // ================================================================
    csrw  CSR_MSECCFG, zero
    li    a0, 0x12345678
    li    a1, 0x99999999
    insn_gentag 11                     // a1 = gentag() -> 0
    expect_eq a1, 0, 24
    insn_addtag 11, 10, 5              // a1 = addtag(a0, 5) -> a0 (unchanged)
    expect_eq_reg a1, a0, 25
    clear_trap
    li    a0, 0xdeadbeef0000           // unmapped pointer, no-op when disabled
    insn_settag 10, 3
    insn_checktag 10, 3
    expect_trap 0, 26
    // Non-Zimt MOP.RR.0 (rd = a1 != 0) -> 0
    li    a1, 0x55
    .word (0x41 << 25) | (1 << 20) | (10 << 15) | (4 << 12) | (11 << 7) | 0x73
    expect_eq a1, 0, 27
    // Non-Zimt MOP.RR.1 with rs2[4] = 1 -> 0
    li    a1, 0x55
    .word (0x43 << 25) | (0x10 << 20) | (10 << 15) | (4 << 12) | (11 << 7) | 0x73
    expect_eq a1, 0, 28

    // ================================================================
    // Suite 3: gentag & addtag (4-bit and 7-bit)
    // ================================================================
    // Enable M-mode 4-bit tagging: PMM=2, MT_MODE=2
    li    t0, (2 << 32) | (2 << 34)
    csrw  CSR_MSECCFG, t0

    // Exclude all 4-bit tags except 0xA (bit 10)
    li    t0, 0xffff ^ (1 << 10)
    csrw  CSR_MMTAGEXCLUDE0, t0
    insn_gentag 10                     // a0 = gentag()
    li    t1, (0xa << 60)
    expect_eq_reg a0, t1, 29

    // Clear exclusions and generate 4 tags (verify low 60 bits == 0)
    csrw  CSR_MMTAGEXCLUDE0, zero
    insn_gentag 10
    insn_gentag 11
    insn_gentag 12
    insn_gentag 13
    slli  t0, a0, 4
    expect_eq t0, 0, 30
    // At least one of 4 generated tags should be non-zero
    or    t0, a0, a1
    or    t0, t0, a2
    or    t0, t0, a3
    bnez  t0, 1f
    fail  31
1:
    // addtag 4-bit wraparound: (0xE << 60 | 0x80001230) + (5 << 60) = (0x3 << 60 | 0x80001230)
    li    a0, (0xe << 60) | 0x80001230
    insn_addtag 11, 10, 5
    li    t0, (0x3 << 60) | 0x80001230
    expect_eq_reg a1, t0, 32

    // Enable M-mode 7-bit tagging: PMM=2, MT_MODE=3
    li    t0, (2 << 32) | (3 << 34)
    csrw  CSR_MSECCFG, t0

    // Exclude all tags in 1..127 -> only tag 0 permitted -> gentag == 0
    li    t0, -1
    csrw  CSR_MMTAGEXCLUDE0, t0        // bit 0 cleared by WARL
    csrw  CSR_MMTAGEXCLUDE1, t0
    insn_gentag 10
    expect_eq a0, 0, 33

    // Allow tag 0 and tag 100 (bit 36 of excl1): addtag 7-bit wraparound
    li    a0, (0x7e << 57) | 0x0180001230
    insn_addtag 11, 10, 5
    li    t0, (0x03 << 57) | 0x0180001230
    expect_eq_reg a1, t0, 34

    csrw  CSR_MMTAGEXCLUDE0, zero
    csrw  CSR_MMTAGEXCLUDE1, zero
    csrw  CSR_MSECCFG, zero

    // ================================================================
    // Suite 4: M-mode Bare settag/checktag/load/store/sp/VITT/FP/AMO/CBO/V
    // ================================================================
    // Layout: data_buf < vitt_buf (4K aligned each).
    // 4-bit Bare: mvitt = vitt_buf - (0x80000000 >> 5) = vitt_buf - 0x04000000.
    // Then VITT covers [vitt_buf, vitt_buf + 0x03ffffff], above data_buf!
    la    s5, data_buf
    la    s6, vitt_buf
    li    t0, 0x04000000
    sub   t0, s6, t0
    csrw  CSR_MVITT, t0

    // Clear vitt_buf (4 KiB)
    mv    t0, s6
    li    t1, 512
1:  sd    zero, 0(t0)
    addi  t0, t0, 8
    addi  t1, t1, -1
    bnez  t1, 1b

    // Enable M-mode 4-bit tagging
    li    t0, (2 << 32) | (2 << 34)
    csrw  CSR_MSECCFG, t0

    // Tag chunk 0 with 0x5 and chunk 1 with 0xA (same byte in VITT -> 0xA5)
    li    t0, (5 << 60)
    or    a0, s5, t0
    insn_settag 10, 0                  // 1 chunk (chunk 0)
    li    t0, (0xa << 60)
    addi  a1, s5, 16
    or    a1, a1, t0
    insn_settag 11, 0                  // 1 chunk (chunk 1)

    // Verify raw tag byte (disable MT briefly to read vitt_buf)
    csrw  CSR_MSECCFG, zero
    li    t0, 0x80000000
    sub   t1, s5, t0
    srli  t1, t1, 5
    add   t1, s6, t1
    lbu   t2, 0(t1)
    expect_eq t2, 0xa5, 35

    // Re-enable M-mode 4-bit tagging
    li    t0, (2 << 32) | (2 << 34)
    csrw  CSR_MSECCFG, t0

    // checktag on chunk 0 (tag 5) passes; on chunks 0..1 with tag 5 fails
    clear_trap
    insn_checktag 10, 0
    expect_trap 0, 36
    clear_trap
    insn_checktag 10, 1
    expect_trap CAUSE_SOFTWARE_CHECK, 37
    expect_tval TVAL_MTAG, 38

    // Matching SD/LD on chunk 0 succeeds
    li    t3, 0x1122334455667788
    clear_trap
    sd    t3, 0(a0)
    ld    t4, 0(a0)
    expect_trap 0, 39
    expect_eq_reg t4, t3, 40

    // Mismatching SD on chunk 0 traps & does NOT overwrite memory
    li    t0, (7 << 60)
    or    a2, s5, t0
    li    t5, 0xbad0bad0bad0bad0
    clear_trap
    sd    t5, 0(a2)
    expect_trap CAUSE_SOFTWARE_CHECK, 41
    expect_tval TVAL_MTAG, 42
    ld    t4, 0(a0)
    expect_eq_reg t4, t3, 43

    // Cross-chunk LD (offset 12, size 8 -> chunks 0 [tag 5] and 1 [tag A]) traps
    clear_trap
    ld    t4, 12(a0)
    expect_trap CAUSE_SOFTWARE_CHECK, 44

    // sp (x2) exemption: load/store via sp with wrong tag succeeds
    mv    sp, a2
    clear_trap
    ld    t4, 0(sp)
    expect_trap 0, 45
    expect_eq_reg t4, t3, 46
    // Compressed C.LDSP exemption
    .option push
    .option rvc
    c.ldsp t4, 0(sp)
    .option pop
    expect_trap 0, 47
    expect_eq_reg t4, t3, 48

    // VITT overlap protection: load, store, and settag on vitt_buf trap Access Fault
    clear_trap
    ld    t4, 0(s6)
    expect_trap CAUSE_LOAD_ACCESS, 49
    expect_eq_reg s1, s6, 50
    clear_trap
    sd    zero, 0(s6)
    expect_trap CAUSE_STORE_ACCESS, 51
    clear_trap
    mv    a3, s6
    insn_settag 13, 0
    expect_trap CAUSE_STORE_ACCESS, 52

    // FP load/store tag check
    fmv.d.x f1, t3
    clear_trap
    fsd   f1, 8(a0)
    fld   f2, 8(a0)
    expect_trap 0, 53
    fmv.x.d t4, f2
    expect_eq_reg t4, t3, 54
    clear_trap
    fld   f2, 8(a2)                    // wrong tag
    expect_trap CAUSE_SOFTWARE_CHECK, 55

    // AMO + LR/SC tag check (including unreserved SC!)
    clear_trap
    li    t0, 1
    amoadd.d t4, t0, (a0)
    expect_trap 0, 56
    expect_eq_reg t4, t3, 57
    clear_trap
    amoadd.d t4, t0, (a2)              // wrong tag
    expect_trap CAUSE_SOFTWARE_CHECK, 58
    clear_trap
    sc.d  t4, t0, (a2)                 // unreserved SC still tag-checks!
    expect_trap CAUSE_SOFTWARE_CHECK, 59
    clear_trap
    lr.d  t4, (a0)
    sc.d  t5, t3, (a0)
    expect_trap 0, 60
    expect_eq t5, 0, 61

    // CBO.ZERO: 64 bytes = chunks 0..3. Currently chunk 0=5, chunk 1=A -> must trap & keep chunk 0 intact!
    clear_trap
    insn_cbo_zero_a0
    expect_trap CAUSE_SOFTWARE_CHECK, 62
    ld    t4, 0(a0)
    expect_eq_reg t4, t3, 63
    // Tag all 4 chunks with 5 -> CBO.ZERO succeeds and zeroes all 64 bytes
    insn_settag 10, 3
    clear_trap
    insn_cbo_zero_a0
    expect_trap 0, 64
    ld    t4, 0(a0)
    expect_eq t4, 0, 65

    // Vector: tag chunks 0..1 with 5, write & read via vse64.v / vle64.v
    li    t0, 4
    vsetvli t1, t0, e64, m1, ta, ma
    li    t2, 0x42
    vmv.v.x v1, t2
    clear_trap
    vse64.v v1, (a0)
    vle64.v v2, (a0)
    expect_trap 0, 66
    vmv.x.s t4, v2
    expect_eq t4, 0x42, 67
    // Wrong tag on vle64.v element 0 -> traps SOFTWARE_CHECK
    clear_trap
    vle64.v v2, (a2)
    expect_trap CAUSE_SOFTWARE_CHECK, 68

    // Vector fault-only-first (vle8ff.v): chunk 0 = tag 5, chunk 1 = tag A.
    // Reading 32 bytes with pointer tag 5 must NOT trap and must trim vl to 16!
    insn_settag 11, 0                  // chunk 1 back to tag A
    li    t0, 32
    vsetvli t1, t0, e8, m2, ta, ma
    clear_trap
    vle8ff.v v4, (a0)
    expect_trap 0, 69
    csrr  t4, vl
    expect_eq t4, 16, 70

    // 7-bit Bare mode: mvitt = vitt_buf - (0x80000000 >> 4) = vitt_buf - 0x08000000
    csrw  CSR_MSECCFG, zero
    li    t0, 0x08000000
    sub   t0, s6, t0
    csrw  CSR_MVITT, t0
    li    t0, (2 << 32) | (3 << 34)
    csrw  CSR_MSECCFG, t0

    // settag 16 chunks (cnt=15) with 7-bit tag 0x5A
    li    t0, (0x5a << 57)
    or    a0, s5, t0
    clear_trap
    insn_settag 10, 15
    insn_checktag 10, 15
    expect_trap 0, 71
    // Change chunk 15 (offset 240) to tag 0x5B -> checktag 16 chunks traps
    addi  a1, s5, 240
    li    t0, (0x5b << 57)
    or    a1, a1, t0
    insn_settag 11, 0
    clear_trap
    insn_checktag 10, 15
    expect_trap CAUSE_SOFTWARE_CHECK, 72
    // Load at offset 240 with tag 0x5B passes, with tag 0x5A fails
    clear_trap
    ld    t4, 0(a1)
    expect_trap 0, 73
    clear_trap
    ld    t4, 240(a0)
    expect_trap CAUSE_SOFTWARE_CHECK, 74

    // Turn off M-mode tagging before Sv39 tests
    csrw  CSR_MSECCFG, zero

    // ================================================================
    // Suite 5: Sv39 U-mode & S-mode (PTE.MTAG, Rule 5, Rule 6, RO VITT, MPRV)
    // ================================================================
    // Identity-map RAM [0x80000000..0xbfffffff] via L2[2] = 1 GiB leaf (R|W|X|U)
    // and build a dedicated L2[0] -> L1 -> L0 tree for low VAs:
    //   VA 0x0010_0000 -> u_code_norm  (R|X|U, MTAG=0)
    //   VA 0x0010_1000 -> u_code_ex    (R|X|U, MTAG=1)  [tagcheck-exempt code]
    //   VA 0x0010_2000 -> u_code_r5a   (R|X|U, MTAG=0)  [Rule 5 straddle page 0]
    //   VA 0x0010_3000 -> u_code_r5b   (R|X|U, MTAG=1)  [Rule 5 straddle page 1]
    //   VA 0x0010_4000 -> u_data_t     (R|W|U, MTAG=1)  [tagged-data page]
    //   VA 0x0010_5000 -> u_data_n     (R|W|U, MTAG=0)  [normal data page, adj for Rule 6]
    //   VA 0x0010_6000 -> u_data_unmap_tag (R|W|U, MTAG=1) [VITT page for this is unmapped!]
    //   VA 0x0010_7000 -> s_data_t     (R|W,   MTAG=1)  [S-mode tagged-data page]
    //   VA 0x0020_0000 -> u_vitt_rw    (R|W|U, MTAG=0)  [svittu base = 0x001f_7000?]
    // Let's choose svittu = 0x0020_0000!
    // Under Sv39 4-bit: tag_va(VA) = svittu + (VA >> 5).
    //   VA 0x0010_4000 -> tag_va = 0x0020_0000 + 0x0000_8200 = 0x0020_8200 (page 0x0020_8000, RW)
    //   VA 0x0010_5000 -> tag_va = 0x0020_8280 (same RW page 0x0020_8000)
    //   VA 0x0010_6000 -> tag_va = 0x0020_8300 ... wait, put unmapped-VITT data at VA 0x0012_0000:
    //     tag_va(0x0012_0000) = 0x0020_0000 + 0x9000 = 0x0020_9000 (UNMAPPED!)
    //   VA 0x0013_ff00 -> tag_va = 0x0020_0000 + 0x9ff8 -> wait: for RO VITT boundary:
    //     Put VA 0x0010_0000..0x0011_ffff -> tag_va in 0x0020_8000..0x0020_8fff (RW)
    //     Put VA 0x0012_0000..0x0013_ffff -> tag_va in 0x0020_9000..0x0020_9fff (RO!)
    //     Put VA 0x0014_0000              -> tag_va = 0x0020_a000 (UNMAPPED!)
    //   Check page-crossing settag at VA 0x0011_ffe0 (2 chunks -> 0x0011_ffe0 [tag_va 0x0020_8fff, RW]
    //     and 0x0012_0000 [tag_va 0x0020_9000, RO]) -> MUST fault Store Page on 0x0020_9000 AND leave
    //     0x0020_8fff untouched!
    //   And for S-mode: svitts = 0x0020_0000 - (1<<33) ... wait, S-mode VA has bit 38 = 1!
    //     VA_S = 0xffff_ffc0_0010_7000 -> idx = (1<<38) | 0x0010_7000 -> idx >> 5 = (1<<33) + 0x8380.
    //     So set svitts = (0xffff_ffc0_0020_0000 - (1<<33)) & ~0xfff, then
    //     tag_va(VA_S) = 0xffff_ffc0_0020_8380 (map L2[256] -> same L1/L0!).
    //     Wait: L2[256] is VA 0xffff_ffc0_0000_0000! Exact mirror of L2[0] (VA 0x0000_0000)!

    // Zero page tables (pt_l2, pt_l1, pt_l0_a, pt_l0_b)
    la    t0, pt_l2
    li    t1, (4 * 512)
1:  sd    zero, 0(t0)
    addi  t0, t0, 8
    addi  t1, t1, -1
    bnez  t1, 1b

    // Helper: make PTE = ((pa >> 12) << 10) | flags
    // L2[2] = 1 GiB leaf at PA 0x80000000 (D|A|X|W|R|V = 0xcf, U=0 so S-mode can execute!)
    la    s7, pt_l2
    li    t0, (0x80000000 >> 2) | 0xcf
    sd    t0, (2 * 8)(s7)

    // L2[0] -> pt_l1 (V=1); L2[256] -> pt_l1 (V=1, mirrors low VA at 0xffffffc0_00000000!)
    la    t0, pt_l1
    srli  t0, t0, 2
    ori   t0, t0, 0x01
    sd    t0, (0 * 8)(s7)
    li    t4, 256 * 8
    add   t4, s7, t4
    sd    t0, 0(t4)

    // L1[0] (VA 0x0000_0000..0x001f_ffff) -> pt_l0_a
    // L1[1] (VA 0x0020_0000..0x003f_ffff) -> pt_l0_b
    la    t1, pt_l1
    la    t0, pt_l0_a
    srli  t0, t0, 2
    ori   t0, t0, 0x01
    sd    t0, (0 * 8)(t1)
    la    t0, pt_l0_b
    srli  t0, t0, 2
    ori   t0, t0, 0x01
    sd    t0, (1 * 8)(t1)

    // Populate pt_l0_a (VPN[0] = VA[20:12]):
    la    t1, pt_l0_a
    li    t5, (1 << 58)                // PTE.MTAG

    // Copy small U-mode helper code into u_page_c0..c3 (for MTAG=0, MTAG=1, and Rule 5 straddle)
    la    a0, u_page_c0
    la    a1, u_code_norm_src
    li    a2, 64
    jal   ra, memcpy_words

    la    a0, u_page_c1
    la    a1, u_code_ex_src
    li    a2, 64
    jal   ra, memcpy_words

    // Rule 5 straddle: place 32-bit `ld t4, 0(a0)` at u_page_r5a + 0xffe (2 bytes in r5a, 2 in r5b)
    // followed by `ecall` at u_page_r5b + 2!
    la    a0, u_page_r5a
    li    t4, 0xffe
    add   a0, a0, t4
    li    t2, 0x00053e83               // ld t4, 0(a0)
    sh    t2, 0(a0)
    srli  t2, t2, 16
    la    a1, u_page_r5b
    sh    t2, 0(a1)
    li    t2, 0x00000073               // ecall
    sw    t2, 2(a1)

    // Base t1 at pt_l0_a + (0x100 * 8) so entries 0x100..0x1ff use small offsets
    li    t4, 0x100 * 8
    add   t1, t1, t4

    // 0x100: u_page_c0 (R|X|U|A|D|V = 0xd9, MTAG=0)
    la    t0, u_page_c0
    srli  t0, t0, 2
    ori   t0, t0, 0xd9
    sd    t0, (0x00 * 8)(t1)

    // 0x101: u_page_c1 (R|X|U|A|D|V = 0xd9, MTAG=1)
    la    t0, u_page_c1
    srli  t0, t0, 2
    ori   t0, t0, 0xd9
    or    t0, t0, t5
    sd    t0, (0x01 * 8)(t1)

    // 0x102: u_page_r5a (R|X|U|A|D|V = 0xd9, MTAG=0)
    la    t0, u_page_r5a
    srli  t0, t0, 2
    ori   t0, t0, 0xd9
    sd    t0, (0x02 * 8)(t1)

    // 0x103: u_page_r5b (R|X|U|A|D|V = 0xd9, MTAG=1)
    la    t0, u_page_r5b
    srli  t0, t0, 2
    ori   t0, t0, 0xd9
    or    t0, t0, t5
    sd    t0, (0x03 * 8)(t1)

    // 0x104: u_data_t (R|W|U|A|D|V = 0xd7, MTAG=1)
    la    t0, u_data_t
    srli  t0, t0, 2
    ori   t0, t0, 0xd7
    or    t0, t0, t5
    sd    t0, (0x04 * 8)(t1)

    // 0x105: u_data_n (R|W|U|A|D|V = 0xd7, MTAG=0)
    la    t0, u_data_n
    srli  t0, t0, 2
    ori   t0, t0, 0xd7
    sd    t0, (0x05 * 8)(t1)

    // 0x107: s_data_t (R|W|A|D|V = 0xc7, U=0, MTAG=1)
    la    t0, s_data_t
    srli  t0, t0, 2
    ori   t0, t0, 0xc7
    or    t0, t0, t5
    sd    t0, (0x07 * 8)(t1)

    // 0x140: u_data_t again (R|W|U|A|D|V = 0xd7, MTAG=1) -> tag_va = 0x0020_a000 (UNMAPPED!)
    la    t0, u_data_t
    srli  t0, t0, 2
    ori   t0, t0, 0xd7
    or    t0, t0, t5
    sd    t0, (0x40 * 8)(t1)

    // Populate pt_l0_b (VA 0x0020_0000 + VPN[0]*4096):
    la    t1, pt_l0_b
    // 0x008: u_vitt_rw (R|W|U|A|D|V = 0xd7, MTAG=0) -> VA 0x0020_8000 (also S VA 0xffffffc0_0020_8000 with U=1...
    //   wait: S-mode tag loads use S priv, and U=1 pages fail S-mode loads unless SUM=1!
    //   So let's map 0x008 as U=1 for U-mode, and 0x00b as U=0 for S-mode!)
    la    t0, u_vitt_rw
    srli  t0, t0, 2
    ori   t0, t0, 0xd7
    sd    t0, (0x008 * 8)(t1)

    // 0x009: u_vitt_ro (R|U|A|D|V = 0xd3, W=0, MTAG=0) -> VA 0x0020_9000 (RO!)
    la    t0, u_vitt_ro
    srli  t0, t0, 2
    ori   t0, t0, 0xd3
    sd    t0, (0x009 * 8)(t1)

    // 0x00b: s_vitt_rw (R|W|A|D|V = 0xc7, U=0, MTAG=0) -> S VA 0xffffffc0_0020_b000
    la    t0, s_vitt_rw
    srli  t0, t0, 2
    ori   t0, t0, 0xc7
    sd    t0, (0x00b * 8)(t1)

    // Zero u_vitt_rw, s_vitt_rw, u_data_t, u_data_n
    la    t0, u_vitt_rw
    li    t1, 512
1:  sd    zero, 0(t0)
    addi  t0, t0, 8
    addi  t1, t1, -1
    bnez  t1, 1b

    la    t0, s_vitt_rw
    li    t1, 512
1:  sd    zero, 0(t0)
    addi  t0, t0, 8
    addi  t1, t1, -1
    bnez  t1, 1b

    // Pre-write known sentinel into u_vitt_rw[0xfff] for page-crossing RO settag check
    la    t0, u_vitt_rw
    li    t4, 0xfff
    add   t0, t0, t4
    li    t1, 0x33
    sb    t1, 0(t0)

    // Enable Sv39 satp
    la    t0, pt_l2
    srli  t0, t0, 12
    li    t1, (8 << 60)
    or    t0, t0, t1
    csrw  satp, t0
    sfence.vma

    // Enable U-mode 4-bit tagging: senvcfg PMM=2, MT_MODE=2; svittu = 0x0020_0000
    li    t0, (2 << 32) | (2 << 34)
    csrw  CSR_SENVCFG, t0
    li    t0, 0x00200000
    csrw  CSR_SVITTU, t0

    // 5.1: Run u_code_norm (VA 0x0010_0000, MTAG=0) in U-mode:
    //   - load from u_data_n (0x0010_5000, MTAG=0) with wrong tag 0x9 -> succeeds
    //   - settag 0x5 on u_data_t (0x0010_4000) -> succeeds
    //   - load u_data_t with tag 0x5 -> succeeds
    //   - load u_data_t with wrong tag 0x9 -> traps CAUSE_SOFTWARE_CHECK (stepped over by handler!)
    //   - Rule 6 straddle load at 0x0010_4ffc (4 bytes in u_data_t, 4 in u_data_n) with tag 0x9 -> traps!
    //   - settag crossing RW->RO VITT at 0x0011_ffe0 (2 chunks) -> traps CAUSE_STORE_PAGE (15)
    //   - checked store to VA 0x0014_0000 (unmapped VITT 0x0020_a000) -> traps CAUSE_LOAD_PAGE (13)
    li    a5, 0                        // sub-test trap counter / checks inside U
    clear_trap
    enter_va 0, 0x00100000
    // Verify u_code_norm reached the end with all 5 checks passed!
    expect_eq a5, 0x1f, 75
    // Verify u_vitt_rw[0xfff] stayed 0x33 (atomic settag rollback on RO second page!)
    la    t0, u_vitt_rw
    li    t4, 0xfff
    add   t0, t0, t4
    lbu   t1, 0(t0)
    expect_eq t1, 0x33, 76

    // 5.2: Run u_code_ex (VA 0x0010_1000, MTAG=1 -> tagcheck-exempt!) in U-mode:
    //   loads u_data_t with wrong tag 0x9 -> MUST NOT TRAP!
    clear_trap
    enter_va 0, 0x00101000
    expect_trap 0, 77

    // 5.3: Rule 5 straddle: execute 32-bit `ld t4, 0(a0)` at 0x0010_2ffe (page 0 MTAG=0, page 1 MTAG=1)
    //   with a0 = (0x9 << 60) | 0x0010_4000 -> NOT exempt -> MUST TRAP CAUSE_SOFTWARE_CHECK!
    li    a0, (9 << 60) | 0x00104000
    clear_trap
    enter_va 0, 0x00102ffe
    expect_trap CAUSE_SOFTWARE_CHECK, 78

    // 5.4: MPRV + mstatus.MTAG_I:
    //   From M-mode with MPRV=1, MPP=U (0): load u_data_t (0x0010_4000) with wrong tag 0x9.
    //   With mstatus.MTAG_I=0 -> traps CAUSE_SOFTWARE_CHECK; with MTAG_I=1 -> succeeds!
    li    t0, (3 << MSTATUS_MPP_SHIFT) | MSTATUS_MPV | MSTATUS_MTAG_I
    csrc  mstatus, t0
    li    t0, MSTATUS_MPRV
    csrs  mstatus, t0
    li    a0, (9 << 60) | 0x00104000
    clear_trap
    ld    t4, 0(a0)
    expect_trap CAUSE_SOFTWARE_CHECK, 79
    li    t0, MSTATUS_MTAG_I
    csrs  mstatus, t0
    clear_trap
    ld    t4, 0(a0)
    expect_trap 0, 80
    li    t0, MSTATUS_MPRV | MSTATUS_MTAG_I
    csrc  mstatus, t0

    // 5.5: S-mode tagging, SUM=1 U-page exemption, MXR=1 suppression
    //   menvcfg: PMM=2, MT_MODE=2.
    //   VA_S for s_data_t = 0xffff_ffc0_0010_7000 -> idx>>5 = (1<<33) + 0x8380.
    //   Want tag_va = 0xffff_ffc0_0020_b380 -> svitts = 0xffff_ffc0_0020_3000 - (1<<33).
    li    t0, (2 << 32) | (2 << 34)
    csrw  CSR_MENVCFG, t0
    li    t0, 0xffffffc000203000
    li    t1, (1 << 33)
    sub   t0, t0, t1
    csrw  CSR_SVITTS, t0

    // Enter S-mode:
    //   1) SUM=1 access to U-page u_data_t (0x0010_4000) with wrong tag 0x9 -> succeeds!
    //   2) S-page s_data_t (0xffff_ffc0_0010_7000) with wrong tag 0x9 -> traps CAUSE_SOFTWARE_CHECK!
    //   3) MXR=1 load from s_data_t with wrong tag 0x9 -> succeeds!
    //   4) MXR=1 checktag on s_data_t with wrong tag 0x9 -> STILL traps CAUSE_SOFTWARE_CHECK!
    li    a5, 0
    clear_trap
    enter_mode 1, s_mode_checks
    expect_eq a5, 0xf, 81

    // Clean up S/U tagging
    csrw  CSR_MENVCFG, zero
    csrw  CSR_SENVCFG, zero
    csrw  satp, zero
    sfence.vma

    // ================================================================
    // Suite 6: Hypervisor (HLV/HSV/HLVX, VUMT_MODE, hstatus.MTAG_I, GVA,
    //          VS-mode 2-stage translation, G-stage PTE.MTAG fault, htinst->MTAG_I)
    // ================================================================
    // Build G-stage root table (16 KiB aligned): G-stage L2[2] = 1 GiB leaf at PA 0x80000000 (U|R|W|X|A|D|V = 0xdf)
    // and G-stage L2[0] = 1 GiB leaf at PA 0x80000000? No, keep identity: G-stage L2[2] maps 0x80000000..0xbfffffff.
    // Also map G-stage L2[1] (GPA 0x40000000) with PTE.MTAG=1 to test G-stage reserved PTE.MTAG fault!
    la    t0, gpt_l2
    li    t1, 2048
1:  sd    zero, 0(t0)
    addi  t0, t0, 8
    addi  t1, t1, -1
    bnez  t1, 1b

    la    s7, gpt_l2
    li    t0, (0x80000000 >> 2) | 0xdf
    sd    t0, (2 * 8)(s7)
    // GPA 0x40000000 has PTE.MTAG = 1 (reserved on G-stage!)
    li    t0, (0x80000000 >> 2) | 0xdf
    li    t1, (1 << 58)
    or    t0, t0, t1
    sd    t0, (1 * 8)(s7)

    // hgatp = Sv39x4 (mode=8) | (gpt_l2 >> 12)
    la    t0, gpt_l2
    srli  t0, t0, 12
    li    t1, (8 << 60)
    or    t0, t0, t1
    csrw  CSR_HGATP, t0

    // vsatp = same Sv39 page table pt_l2 (GPAs are identity-mapped in 0x80000000..0xbfffffff!)
    la    t0, pt_l2
    srli  t0, t0, 12
    li    t1, (8 << 60)
    or    t0, t0, t1
    csrw  CSR_VSATP, t0
    insn_hfence_gvma
    insn_hfence_vvma

    // Enable VS-mode & VU-mode 4-bit tagging:
    //   henvcfg: PMM=2, MT_MODE=2
    //   senvcfg: PMM=2, MT_MODE=2 (controls VU-mode & HS HLV/HSV with SPVP=0)
    //   vsvittu = 0x0020_0000
    //   hstatus: HUPMM=2 (bits 49:48), VUMT_MODE=2 (bits 51:50), SPVP=0 (VU), HU=1
    li    t0, (2 << 32) | (2 << 34)
    csrw  CSR_HENVCFG, t0
    csrw  CSR_SENVCFG, t0
    li    t0, 0x00200000
    csrw  CSR_VSVITTU, t0
    li    t0, (2 << 48) | (2 << 50) | HSTATUS_HU
    csrw  CSR_HSTATUS, t0

    // 6.1: HS-mode HLV.D / HSV.D / HLVX.WU on VU tagged page (VA 0x0010_4000, tag 5)
    //   - HLV.D with tag 5 -> succeeds
    //   - HLV.D with wrong tag 9 -> traps CAUSE_SOFTWARE_CHECK, mstatus.GVA == 1!
    //   - HSV.D with wrong tag 9 -> traps CAUSE_SOFTWARE_CHECK, mstatus.GVA == 1!
    //   - With hstatus.MTAG_I = 1: HLV.D with wrong tag 9 -> succeeds!
    //   - HLVX.WU on u_page_c1 (VA 0x0010_1000, MTAG=1, X=1) -> succeeds!
    li    a5, 0
    clear_trap
    enter_mode 1, hs_hlv_checks
    expect_eq a5, 0x1f, 82

    // 6.1b: U-mode HLV.D with hstatus.HU=1 uses hstatus.HUPMM & hstatus.VUMT_MODE
    //   (even with senvcfg = 0!). Place a small U-mode HLV.D stub in u_page_c0?
    //   Even simpler: keep satp=Bare so U-mode runs directly from RAM (PMP open)!
    csrw  CSR_SENVCFG, zero
    li    a5, 0
    clear_trap
    enter_mode 0, u_hu_hlv_checks
    expect_eq a5, 0x3, 87
    li    t0, (2 << 32) | (2 << 34)
    csrw  CSR_SENVCFG, t0

    // 6.2: Enter VU-mode (mode=0, virt=1) at VA 0x0010_1000 (u_code_ex: MTAG=1 -> wrong-tag load succeeds!)
    clear_trap
    enter_va 0, 0x00101000, 1
    expect_trap 0, 83

    // 6.3: G-stage PTE.MTAG = 1 fault & nonzero htinst depositing code-page MTAG into hstatus.MTAG_I!
    //   Point pt_l1[2] (VA 0x0040_0000) to a VS L0 page table at GPA 0x4000_0000 (which has G-stage
    //   PTE.MTAG=1 -> implicit VS-PT G-stage fault -> htinst = 0x3000 != 0!).
    //   Execute `ld t4, 0(a0)` from u_page_c1 (VA 0x0010_1040, MTAG=1) in VU -> traps to HS handler,
    //   which must see scause=21 (CAUSE_LOAD_GUEST), htinst!=0, and hstatus.MTAG_I == 1!
    la    t1, pt_l1
    li    t0, (0x40000000 >> 2) | 0x01 // non-leaf pointing to GPA 0x4000_0000
    sd    t0, (2 * 8)(t1)
    insn_hfence_gvma
    insn_hfence_vvma

    // Put `ld t4, 0(a0); ecall` at u_page_c1 + 0x40 (VA 0x0010_1040, MTAG=1)
    la    t0, u_page_c1
    li    t1, 0x00053e83               // ld t4, 0(a0)
    sw    t1, 0x40(t0)
    li    t1, 0x00000073               // ecall
    sw    t1, 0x44(t0)

    // Install HS trap handler and delegate CAUSE_LOAD_GUEST (21) to HS
    la    t0, hs_trap_handler
    csrw  stvec, t0
    li    t0, (1 << CAUSE_LOAD_GUEST)
    csrw  medeleg, t0
    // Clear senvcfg so 0x0040_0000 does not trigger VU VITT overlap before G-stage walk
    csrw  CSR_SENVCFG, zero
    // Clear hstatus.MTAG_I before entering VU
    li    t0, HSTATUS_MTAG_I
    csrc  CSR_HSTATUS, t0

    li    a0, 0x00400000
    li    a5, 0
    li    a6, 0
    enter_va 0, 0x00101040, 1
    // hs_trap_handler caught CAUSE_LOAD_GUEST, saved scause in a5, htinst in a6, hstatus in a7, and ecalled to M!
    expect_eq a5, CAUSE_LOAD_GUEST, 84
    bnez  a6, 1f                       // htinst must be nonzero!
    fail  85
1:  srli  t0, a7, 10
    andi  t0, t0, 1
    expect_eq t0, 1, 86                // hstatus.MTAG_I must have been set to 1 from code-page MTAG!

    // Clean up hypervisor state before Suites 7-9
    csrw  medeleg, zero
    csrw  CSR_HEDELEG, zero
    csrw  CSR_HGATP, zero
    csrw  CSR_VSATP, zero
    csrw  CSR_HENVCFG, zero
    csrw  CSR_HSTATUS, zero
    insn_hfence_gvma
    insn_hfence_vvma

    // ================================================================
    // Suite 7: PMM=0 gate, PMLEN16 (PMM=3), settag idempotency (unmapped,
    //          PBMT=IO vs PBMT=NC), and PMP enforcement on tag memory
    // ================================================================
    // 7.1: MT_MODE=2 WITHOUT PMM (PMM=0) -> tagging completely disabled!
    li    t0, (2 << 34)
    csrw  CSR_MSECCFG, t0
    li    a0, 0x12345678
    li    a1, 0x99999999
    insn_gentag 11
    expect_eq a1, 0, 88
    insn_addtag 11, 10, 5
    expect_eq_reg a1, a0, 89
    clear_trap
    li    a0, 0xdeadbeef0000
    insn_settag 10, 1
    insn_checktag 10, 1
    expect_trap 0, 90

    // 7.2: PMLEN16 (PMM=3) in 4-bit and 7-bit modes: non-zero metadata in [56:48] ignored
    la    s5, data_buf
    la    s6, vitt_buf
    li    t0, 0x04000000
    sub   t0, s6, t0
    csrw  CSR_MVITT, t0
    li    t0, (3 << 32) | (2 << 34)    // PMM=3 (PMLEN16), MT_MODE=2 (4-bit)
    csrw  CSR_MSECCFG, t0
    li    t0, (0xb << 60) | (0x55 << 48)
    or    a0, s5, t0
    clear_trap
    insn_settag 10, 0
    insn_checktag 10, 0
    ld    t4, 0(a0)
    expect_trap 0, 91
    li    t0, (0xc << 60) | (0x55 << 48)
    or    a1, s5, t0
    clear_trap
    ld    t4, 0(a1)
    expect_trap CAUSE_SOFTWARE_CHECK, 92

    // 7-bit PMLEN16 with metadata bits [56:48] = 0x1ff
    li    t0, 0x08000000
    sub   t0, s6, t0
    csrw  CSR_MVITT, t0
    li    t0, (3 << 32) | (3 << 34)    // PMM=3, MT_MODE=3 (7-bit)
    csrw  CSR_MSECCFG, t0
    li    t0, (0x4d << 57) | (0x1ff << 48)
    or    a0, s5, t0
    clear_trap
    insn_settag 10, 0
    ld    t4, 0(a0)
    expect_trap 0, 93
    li    t0, (0x4e << 57) | (0x1ff << 48)
    or    a1, s5, t0
    clear_trap
    ld    t4, 0(a1)
    expect_trap CAUSE_SOFTWARE_CHECK, 94

    // 7.3: Unmapped VITT PA (0x5000_0000) -> settag Store Access, checktag Load Access
    li    t0, (2 << 32) | (2 << 34)
    csrw  CSR_MSECCFG, t0
    li    t0, 0x50000000 - 0x04000000
    csrw  CSR_MVITT, t0
    li    t0, (3 << 60)
    or    a0, s5, t0
    clear_trap
    insn_settag 10, 0
    expect_trap CAUSE_STORE_ACCESS, 95
    clear_trap
    insn_checktag 10, 0
    expect_trap CAUSE_LOAD_ACCESS, 96
    csrw  CSR_MSECCFG, zero

    // 7.4: Sv39 + PBMTE=1: PBMT=IO (2) rejects settag (Store Access) while checktag/LD pass;
    //      PBMT=NC (1) accepts settag!
    // Map in pt_l0_b (VA 0x0020_0000 + VPN0*4096):
    //   0x00c (VA 0x0020_c000): u_vitt_io (R|W|U|PBMT=2 [IO]) -> data VA 0x0018_0000 (VPN0=0x180)
    //   0x00d (VA 0x0020_d000): u_vitt_nc (R|W|U|PBMT=1 [NC]) -> data VA 0x001a_0000 (VPN0=0x1a0)
    // Also map data VA 0x0018_0000 & 0x001a_0000 -> u_data_t (R|W|U|MTAG) in pt_l0_a!
    la    t1, pt_l0_a
    li    t5, (1 << 58)                // PTE.MTAG
    la    t0, u_data_t
    srli  t0, t0, 2
    ori   t0, t0, 0xd7
    or    t0, t0, t5
    li    t4, 0x180 * 8
    add   t2, t1, t4
    sd    t0, 0(t2)
    li    t4, 0x1a0 * 8
    add   t2, t1, t4
    sd    t0, 0(t2)

    la    t1, pt_l0_b
    la    t0, u_vitt_io
    srli  t0, t0, 2
    ori   t0, t0, 0xd7
    li    t2, (2 << 61)                // PBMT = IO
    or    t0, t0, t2
    sd    t0, (0x00c * 8)(t1)

    la    t0, u_vitt_nc
    srli  t0, t0, 2
    ori   t0, t0, 0xd7
    li    t2, (1 << 61)                // PBMT = NC
    or    t0, t0, t2
    sd    t0, (0x00d * 8)(t1)

    // Pre-seed u_vitt_io[0] = 0x07, u_vitt_nc[0] = 0x00
    la    t0, u_vitt_io
    li    t1, 0x07
    sb    t1, 0(t0)
    la    t0, u_vitt_nc
    sb    zero, 0(t0)

    // Copy u_edge_pbm_src into u_page_c0 (VA 0x0010_0000)
    la    a0, u_page_c0
    la    a1, u_edge_pbm_src
    li    a2, 64
    jal   ra, memcpy_words

    // Restore pt_l1[2] = 0 (was used by 6.3), enable Sv39, PBMTE=1, U-mode TAG4
    la    t1, pt_l1
    sd    zero, (2 * 8)(t1)
    la    t0, pt_l2
    srli  t0, t0, 12
    li    t1, (8 << 60)
    or    t0, t0, t1
    csrw  satp, t0
    sfence.vma

    li    t0, MENVCFG_PBMTE | ENVCFG_CBCFE | ENVCFG_CBZE
    csrw  CSR_MENVCFG, t0
    li    t0, (2 << 32) | (2 << 34) | ENVCFG_CBCFE | ENVCFG_CBZE
    csrw  CSR_SENVCFG, t0
    li    t0, 0x00200000
    csrw  CSR_SVITTU, t0

    li    a5, 0
    clear_trap
    enter_va 0, 0x00100000
    expect_eq a5, 0x1f, 97
    la    t0, u_vitt_io
    lbu   t1, 0(t0)
    expect_eq t1, 0x07, 98             // IO VITT untouched!
    la    t0, u_vitt_nc
    lbu   t1, 0(t0)
    expect_eq t1, 0x09, 99             // NC VITT updated to 0x09!

    // 7.5: PMP enforcement on U-mode VITT page (u_vitt_nc):
    //   Entry 0: NAPOT 4 KiB covering u_vitt_nc; Entry 1: open fallback (-1, 0x1f)
    la    t0, u_vitt_nc
    srli  t0, t0, 2
    ori   t0, t0, 0x1ff                // 4 KiB NAPOT
    csrw  pmpaddr0, t0
    li    t0, -1
    csrw  pmpaddr1, t0
    // R-only (0x19) on u_vitt_nc: checktag & SD pass, settag raises CAUSE_STORE_ACCESS!
    li    t0, 0x19 | (0x1f << 8)
    csrw  pmpcfg0, t0
    sfence.vma

    la    a0, u_page_c0
    la    a1, u_edge_pmp_ro_src
    li    a2, 64
    jal   ra, memcpy_words
    li    a5, 0
    clear_trap
    enter_va 0, 0x00100000
    expect_eq a5, 0x7, 100

    // Denied (0x18: R=W=X=0) on u_vitt_nc: checktag & SD raise CAUSE_LOAD_ACCESS, settag CAUSE_STORE_ACCESS!
    li    t0, 0x18 | (0x1f << 8)
    csrw  pmpcfg0, t0
    sfence.vma
    la    a0, u_page_c0
    la    a1, u_edge_pmp_deny_src
    li    a2, 64
    jal   ra, memcpy_words
    li    a5, 0
    clear_trap
    enter_va 0, 0x00100000
    expect_eq a5, 0x7, 101

    // Restore open PMP
    li    t0, -1
    csrw  pmpaddr0, t0
    li    t0, 0x1f
    csrw  pmpcfg0, t0
    sfence.vma

    // ================================================================
    // Suite 8: Reverse Rule 5, Both-Exempt Rule 5, Reverse Rule 6,
    //          Non-canonical settag/checktag, Multi-chunk settag entering VITT,
    //          CBO.CLEAN/FLUSH, and settag/checktag immunity to MPRV
    // ================================================================
    // Add pages to pt_l0_a:
    //   0x106: u_data_t2 (R|W|U|MTAG) -> adj after u_data_n (0x105, MTAG=0) for Reverse Rule 6!
    //   0x108: u_page_r5c (R|X|U, MTAG=0) -> wait: put r5c at 0x10c right after r5b_ex at 0x10b?
    //   Even simpler: map 0x108 = u_page_exa (X|U|MTAG=1), 0x109 = u_page_r5c (X|U|MTAG=0) -> straddle 0x108ffe (1->0)
    //                 and 0x10a = u_page_exb (X|U|MTAG=1), 0x10b = u_page_exc (X|U|MTAG=1) -> straddle 0x10affe (1->1)
    la    t1, pt_l0_a
    li    t4, 0x100 * 8
    add   t1, t1, t4
    li    t5, (1 << 58)

    la    t0, u_data_t2
    srli  t0, t0, 2
    ori   t0, t0, 0xd7
    or    t0, t0, t5
    sd    t0, (0x06 * 8)(t1)

    la    t0, u_page_exa
    srli  t0, t0, 2
    ori   t0, t0, 0xd9
    or    t0, t0, t5
    sd    t0, (0x08 * 8)(t1)

    la    t0, u_page_r5c
    srli  t0, t0, 2
    ori   t0, t0, 0xd9
    sd    t0, (0x09 * 8)(t1)

    la    t0, u_page_exb
    srli  t0, t0, 2
    ori   t0, t0, 0xd9
    or    t0, t0, t5
    sd    t0, (0x0a * 8)(t1)

    la    t0, u_page_exc
    srli  t0, t0, 2
    ori   t0, t0, 0xd9
    or    t0, t0, t5
    sd    t0, (0x0b * 8)(t1)

    // Place 32-bit `ld t4, 0(a0); ecall` across 0x108ffe..0x109005 (MTAG 1 -> 0) and 0x10affe..0x10b005 (MTAG 1 -> 1)
    li    t2, 0x00053e83               // ld t4, 0(a0)
    la    a0, u_page_exa
    li    t4, 0xffe
    add   a0, a0, t4
    sh    t2, 0(a0)
    srli  t3, t2, 16
    la    a1, u_page_r5c
    sh    t3, 0(a1)
    li    t3, 0x00000073               // ecall
    sw    t3, 2(a1)

    la    a0, u_page_exb
    li    t4, 0xffe
    add   a0, a0, t4
    sh    t2, 0(a0)
    srli  t3, t2, 16
    la    a1, u_page_exc
    sh    t3, 0(a1)
    li    t3, 0x00000073               // ecall
    sw    t3, 2(a1)
    sfence.vma

    // 8.1: Reverse Rule 5 (MTAG 1 -> 0 at 0x0010_8ffe): NOT exempt -> MUST trap!
    li    a0, (9 << 60) | 0x00104000
    clear_trap
    enter_va 0, 0x00108ffe
    expect_trap CAUSE_SOFTWARE_CHECK, 102

    // 8.2: Both-exempt Rule 5 (MTAG 1 -> 1 at 0x0010_affe): EXEMPT -> MUST NOT trap!
    li    a0, (9 << 60) | 0x00104000
    clear_trap
    enter_va 0, 0x0010affe
    expect_trap 0, 103

    // 8.3: Reverse Rule 6, non-canonical settag/checktag, multi-chunk settag entering VITT,
    //      CBO.CLEAN / CBO.FLUSH (checked inside u_edge_s8_src at VA 0x0010_0000)
    la    a0, u_page_c0
    la    a1, u_edge_s8_src
    li    a2, 96
    jal   ra, memcpy_words
    li    a5, 0
    clear_trap
    enter_va 0, 0x00100000
    expect_eq a5, 0x3f, 104

    // 8.4: settag / checktag immune to MPRV!
    //   M-mode MPRV=1, MPP=U, mseccfg=0, senvcfg=TAG4: settag/checktag are no-ops, LD traps!
    li    t0, (3 << MSTATUS_MPP_SHIFT) | MSTATUS_MPV | MSTATUS_MTAG_I
    csrc  mstatus, t0
    li    t0, MSTATUS_MPRV
    csrs  mstatus, t0
    csrw  CSR_MSECCFG, zero
    li    a0, (9 << 60) | 0x00104000
    clear_trap
    insn_settag 10, 0
    insn_checktag 10, 0
    expect_trap 0, 105
    clear_trap
    ld    t4, 0(a0)
    expect_trap CAUSE_SOFTWARE_CHECK, 106
    //   Vice versa: mseccfg=TAG4, senvcfg=0, MPRV=1: settag/checktag use M-mode mvitt, LD unchecked!
    csrw  CSR_SENVCFG, zero
    la    s5, data_buf
    la    s6, vitt_buf
    li    t0, 0x04000000
    sub   t0, s6, t0
    csrw  CSR_MVITT, t0
    li    t0, (2 << 32) | (2 << 34)
    csrw  CSR_MSECCFG, t0
    li    t0, (0x6 << 60)
    or    a0, s5, t0
    clear_trap
    insn_settag 10, 0
    insn_checktag 10, 0
    expect_trap 0, 107
    li    t0, (0x3 << 60)
    or    a1, s5, t0
    clear_trap
    insn_checktag 11, 0
    expect_trap CAUSE_SOFTWARE_CHECK, 108
    // LD under MPRV (U with senvcfg=0) is unchecked!
    li    a0, 0x00104000
    clear_trap
    ld    t4, 0(a0)
    expect_trap 0, 109
    li    t0, MSTATUS_MPRV
    csrc  mstatus, t0

    // Clean Sv39 before Suite 9
    csrw  satp, zero
    sfence.vma

    // ================================================================
    // Suite 9: Per-privilege gentag exclusion masks, Vector edge cases,
    //          VS 2-stage G-stage VITT faults, and medeleg/hedeleg delegation
    // ================================================================
    // 9.1: Per-privilege exclusion masks in gentag (M=2, HS=5, VS=9, U=12, VU=12)
    li    t0, (2 << 32) | (2 << 34)
    csrw  CSR_MSECCFG, t0
    csrw  CSR_MENVCFG, t0
    csrw  CSR_HENVCFG, t0
    csrw  CSR_SENVCFG, t0
    li    t0, 0xffff ^ (1 << 2)
    csrw  CSR_MMTAGEXCLUDE0, t0
    li    t0, 0xffff ^ (1 << 5)
    csrw  CSR_MENVMTAGEXCLUDE0, t0
    li    t0, 0xffff ^ (1 << 9)
    csrw  CSR_HENVMTAGEXCLUDE0, t0
    li    t0, 0xffff ^ (1 << 12)
    csrw  CSR_SENVMTAGEXCLUDE0, t0

    // M-mode -> 2
    insn_gentag 10
    li    t0, (2 << 60)
    expect_eq_reg a0, t0, 110
    // HS-mode -> 5
    enter_mode 1, priv_gentag_sub, 0
    li    t0, (5 << 60)
    expect_eq_reg a0, t0, 111
    // VS-mode -> 9
    enter_mode 1, priv_gentag_sub, 1
    li    t0, (9 << 60)
    expect_eq_reg a0, t0, 112
    // U-mode -> 12
    enter_mode 0, priv_gentag_sub, 0
    li    t0, (12 << 60)
    expect_eq_reg a0, t0, 113
    // VU-mode -> 12
    enter_mode 0, priv_gentag_sub, 1
    li    t0, (12 << 60)
    expect_eq_reg a0, t0, 114

    csrw  CSR_MMTAGEXCLUDE0, zero
    csrw  CSR_MENVMTAGEXCLUDE0, zero
    csrw  CSR_HENVMTAGEXCLUDE0, zero
    csrw  CSR_SENVMTAGEXCLUDE0, zero
    csrw  CSR_MENVCFG, zero
    csrw  CSR_HENVCFG, zero
    csrw  CSR_SENVCFG, zero

    // 9.2: Vector edge cases in M-mode Bare 4-bit (masked inactive, strided, vle8ff elem 0 & VITT)
    // data_buf chunk 0 = 0xa, chunk 1 = 0x5
    la    s5, data_buf
    la    s6, vitt_buf
    li    t0, 0x04000000
    sub   t0, s6, t0
    csrw  CSR_MVITT, t0
    li    t0, (2 << 32) | (2 << 34)
    csrw  CSR_MSECCFG, t0

    li    t0, (0xa << 60)
    or    a0, s5, t0
    insn_settag 10, 0                  // chunk 0 = 0xa
    li    t0, (0x5 << 60)
    addi  a1, s5, 16
    or    a1, a1, t0
    insn_settag 11, 0                  // chunk 1 = 0x5

    // Masked vle8.v across 32 bytes (e8, m2) with v0 = 0x0000ffff (elem 0..15 active, 16..31 inactive):
    // MUST NOT TRAP!
    li    t0, 4
    vsetvli t1, t0, e32, m1, ta, ma
    li    t2, 0x0000ffff
    vmv.v.x v0, t2                     // v0[31:0] = 0x0000ffff
    li    t0, 32
    vsetvli t1, t0, e8, m2, ta, ma
    clear_trap
    vle8.v v4, (a0), v0.t
    expect_trap 0, 115
    // Now set bit 16 of v0 (0x0001ffff) -> elem 16 active in chunk 1 (tag 0x5 != 0xa) -> MUST TRAP!
    li    t0, 4
    vsetvli t1, t0, e32, m1, ta, ma
    li    t2, 0x0001ffff
    vmv.v.x v0, t2
    li    t0, 32
    vsetvli t1, t0, e8, m2, ta, ma
    clear_trap
    vle8.v v4, (a0), v0.t
    expect_trap CAUSE_SOFTWARE_CHECK, 116

    // Strided vlse64.v (e64, m1, vl=2, stride=16): elem 0 chunk 0 (0xa), elem 1 chunk 1 (0x5) -> traps!
    li    t0, 2
    vsetvli t1, t0, e64, m1, ta, ma
    li    a2, 16
    clear_trap
    vlse64.v v2, (a0), a2
    expect_trap CAUSE_SOFTWARE_CHECK, 117

    // vle8ff.v with elem 0 mismatching tag -> MUST TRAP (not trim vl to 0)!
    li    t0, 32
    vsetvli t1, t0, e8, m2, ta, ma
    li    t0, (0x3 << 60)
    or    a3, s5, t0
    clear_trap
    vle8ff.v v4, (a3)
    expect_trap CAUSE_SOFTWARE_CHECK, 118

    // vle8ff.v starting 16 B before vitt_buf (vitt_buf - 16): tag chunk (vitt_buf - 16) with 0xa;
    // elem 0..15 succeed, elem 16 hits VITT overlap -> trims vl to 16 without trapping!
    addi  a3, s6, -16
    li    t0, (0xa << 60)
    or    a3, a3, t0
    insn_settag 13, 0
    li    t0, 32
    vsetvli t1, t0, e8, m2, ta, ma
    clear_trap
    vle8ff.v v4, (a3)
    expect_trap 0, 119
    csrr  t4, vl
    expect_eq t4, 16, 120
    csrw  CSR_MSECCFG, zero

    // 9.3: VS 2-stage G-stage VITT faults (RO G-stage VITT & unmapped G-stage VITT)
    // Build 4 KiB G-stage table (gpt_l2[2] -> gpt_l1[0] -> gpt_l0[0..511]) covering 0x80000000..0x801fffff,
    // except:
    //   - page for u_vitt_ro is R-only in G-stage (0xd3: U|R|A|D|V, W=0)!
    //   - page for u_vitt_unmap_g is UNMAPPED (0) in G-stage!
    la    t0, gpt_l2
    li    t1, 2048
1:  sd    zero, 0(t0)
    addi  t0, t0, 8
    addi  t1, t1, -1
    bnez  t1, 1b

    la    t0, gpt_l1
    li    t1, 512
1:  sd    zero, 0(t0)
    addi  t0, t0, 8
    addi  t1, t1, -1
    bnez  t1, 1b

    la    s7, gpt_l2
    la    t0, gpt_l1
    srli  t0, t0, 2
    ori   t0, t0, 0x01
    sd    t0, (2 * 8)(s7)              // GPA 0x8000_0000 -> gpt_l1

    la    t1, gpt_l1
    la    t0, gpt_l0
    srli  t0, t0, 2
    ori   t0, t0, 0x01
    sd    t0, (0 * 8)(t1)              // GPA 0x8000_0000..0x801f_ffff -> gpt_l0

    // Fill gpt_l0[0..511] identity RWX|U (0xdf)
    la    t1, gpt_l0
    li    t2, 0x80000000
    li    t3, 512
1:  srli  t0, t2, 2
    ori   t0, t0, 0xdf
    sd    t0, 0(t1)
    addi  t1, t1, 8
    li    t4, 4096
    add   t2, t2, t4
    addi  t3, t3, -1
    bnez  t3, 1b

    // Make u_vitt_ro R-only (0xd3) in G-stage gpt_l0
    la    t0, u_vitt_ro
    li    t2, 0x80000000
    sub   t3, t0, t2
    srli  t3, t3, 12
    slli  t3, t3, 3
    la    t1, gpt_l0
    add   t1, t1, t3
    srli  t4, t0, 2
    ori   t4, t4, 0xd3                 // U|R|A|D|V (W=0 in G-stage!)
    sd    t4, 0(t1)

    // Make u_vitt_unmap_g UNMAPPED (0) in G-stage gpt_l0
    la    t0, u_vitt_unmap_g
    sub   t3, t0, t2
    srli  t3, t3, 12
    slli  t3, t3, 3
    la    t1, gpt_l0
    add   t1, t1, t3
    sd    zero, 0(t1)

    // In VS-stage pt_l0_b (mapped at S VA 0xffffffc0_0020_0000 + VPN0*4096):
    //   0x008 (0xffffffc0_0020_8000): s_vitt_rw (VS RW, G-stage RW)
    //   0x009 (0xffffffc0_0020_9000): u_vitt_ro (VS RW [0xc7], G-stage RO!)
    //   0x00a (0xffffffc0_0020_a000): u_vitt_unmap_g (VS RW [0xc7], G-stage UNMAPPED!)
    la    t1, pt_l0_b
    la    t0, s_vitt_rw
    srli  t0, t0, 2
    ori   t0, t0, 0xc7
    sd    t0, (0x008 * 8)(t1)
    la    t0, u_vitt_ro
    srli  t0, t0, 2
    ori   t0, t0, 0xc7                 // VS thinks RW, G-stage says RO!
    sd    t0, (0x009 * 8)(t1)
    la    t0, u_vitt_unmap_g
    srli  t0, t0, 2
    ori   t0, t0, 0xc7                 // VS thinks RW, G-stage UNMAPPED!
    sd    t0, (0x00a * 8)(t1)

    // Map VS S-mode tagged data at 0xffffffc0_0014_0000 (pt_l0_a[0x140], U=0, MTAG=1) -> s_data_t
    // With vsvitts = 0xffffffc0_0020_0000 - (1<<33):
    //   tag_va(0xffffffc0_0011_fff0) = 0xffffffc0_0020_8fff (s_vitt_rw, G-stage RW)
    //   tag_va(0xffffffc0_0012_0000) = 0xffffffc0_0020_9000 (u_vitt_ro, G-stage RO!)
    //   tag_va(0xffffffc0_0014_0000) = 0xffffffc0_0020_a000 (u_vitt_unmap_g, G-stage UNMAPPED!)
    la    t1, pt_l0_a
    li    t4, 0x140 * 8
    add   t1, t1, t4
    la    t0, s_data_t
    srli  t0, t0, 2
    ori   t0, t0, 0xc7
    li    t5, (1 << 58)
    or    t0, t0, t5
    sd    t0, 0(t1)

    // Seed sentinel 0x44 at s_vitt_rw[0xfff]
    la    t0, s_vitt_rw
    li    t4, 0xfff
    add   t0, t0, t4
    li    t1, 0x44
    sb    t1, 0(t0)

    la    t0, gpt_l2
    srli  t0, t0, 12
    li    t1, (8 << 60)
    or    t0, t0, t1
    csrw  CSR_HGATP, t0
    la    t0, pt_l2
    srli  t0, t0, 12
    or    t0, t0, t1
    csrw  CSR_VSATP, t0
    insn_hfence_gvma
    insn_hfence_vvma

    li    t0, (2 << 32) | (2 << 34)
    csrw  CSR_HENVCFG, t0
    li    t0, 0xffffffc000200000
    li    t1, (1 << 33)
    sub   t0, t0, t1
    csrw  CSR_VSVITTS, t0

    // Delegate LOAD_GUEST (21) and STORE_GUEST (23) to HS? Catch in M-mode directly via m_handler
    // so we can inspect mcause, mtval, and mtval2!
    csrw  medeleg, zero
    li    a5, 0
    clear_trap
    enter_mode 1, vs_gstage_vitt_checks, 1
    expect_eq a5, 0x3, 121
    // Verify s_vitt_rw[0xfff] stayed 0x44 (atomic rollback on G-stage Store Guest Page Fault!)
    la    t0, s_vitt_rw
    li    t4, 0xfff
    add   t0, t0, t4
    lbu   t1, 0(t0)
    expect_eq t1, 0x44, 122

    // 9.4: Trap delegation for CAUSE_SOFTWARE_CHECK (18) via medeleg & hedeleg:
    //   Re-map pt_l0_b[0x008] as U=1 (0xd7) for VU-mode at vsvittu = 0x0020_0000,
    //   and copy a tiny VU load at u_page_c0 (VA 0x0010_0000)!
    la    t1, pt_l0_b
    la    t0, u_vitt_rw
    srli  t0, t0, 2
    ori   t0, t0, 0xd7
    sd    t0, (0x008 * 8)(t1)
    la    a0, u_page_c0
    la    a1, vu_mismatch_src
    li    a2, 16
    jal   ra, memcpy_words
    insn_hfence_gvma
    insn_hfence_vvma

    li    t0, (2 << 32) | (2 << 34)
    csrw  CSR_SENVCFG, t0
    li    t0, 0x00200000
    csrw  CSR_VSVITTU, t0

    // Case A: medeleg[18]=1, hedeleg[18]=0 -> VU mismatch traps to HS (scause=18, stval=4, hstatus.GVA=1)
    la    t0, hs_swchk_handler
    csrw  stvec, t0
    li    t0, (1 << CAUSE_SOFTWARE_CHECK)
    csrw  medeleg, t0
    csrw  CSR_HEDELEG, zero
    li    a5, 0
    li    a6, 0
    li    a7, 0
    enter_va 0, 0x00100000, 1
    expect_eq a5, CAUSE_SOFTWARE_CHECK, 123
    expect_eq a6, TVAL_MTAG, 124
    andi  t0, a7, HSTATUS_GVA
    bnez  t0, 1f
    fail  125
1:
    // Case B: medeleg[18]=1, hedeleg[18]=1 -> VU mismatch traps to VS (vscause=18, vstval=4)
    la    t0, vs_swchk_handler
    csrw  CSR_VSTVEC, t0
    li    t0, (1 << CAUSE_SOFTWARE_CHECK)
    csrw  CSR_HEDELEG, t0
    li    a5, 0
    li    a6, 0
    enter_va 0, 0x00100000, 1
    expect_eq a5, CAUSE_SOFTWARE_CHECK, 126
    expect_eq a6, TVAL_MTAG, 127

    // All tests passed!
    li    a0, 1
    j     report

// ====================================================================
// Sub-routines executed in lower privilege modes
// ====================================================================
s_stateen_blocked:
    csrr  t0, CSR_SVITTU
    ecall

s_stateen_ok:
    li    t0, 0x80020123
    csrw  CSR_SVITTU, t0
    ecall

vs_stateen_blocked:
    csrr  t0, CSR_SVITTU
    ecall

vs_stateen_ok:
    li    t0, 0x80030456
    csrw  CSR_SVITTU, t0
    li    t0, 0x80040789
    csrw  CSR_SVITTS, t0
    ecall

// Copied to u_page_c0 (VA 0x0010_0000, MTAG=0): position-independent!
u_code_norm_src:
    // 1) Load normal page u_data_n (0x0010_5000) with wrong tag 0x9 -> no trap
    li    a0, (9 << 60) | 0x00105000
    li    s0, 0
    ld    t0, 0(a0)
    bnez  s0, 1f
    ori   a5, a5, 1
1:
    // 2) settag 0x5 on u_data_t (0x0010_4000) and load with tag 0x5 -> no trap
    li    a0, (5 << 60) | 0x00104000
    insn_settag 10, 0
    li    s0, 0
    ld    t0, 0(a0)
    bnez  s0, 2f
    ori   a5, a5, 2
2:
    // 3) Load u_data_t with wrong tag 0x9 -> CAUSE_SOFTWARE_CHECK (18)
    li    a0, (9 << 60) | 0x00104000
    li    s0, 0
    ld    t0, 0(a0)
    li    t1, CAUSE_SOFTWARE_CHECK
    bne   s0, t1, 3f
    ori   a5, a5, 4
3:
    // 4) Rule 6 straddle load at 0x0010_4ffc with wrong tag 0x9 -> CAUSE_SOFTWARE_CHECK (18)
    li    a0, (9 << 60) | 0x00104ffc
    li    s0, 0
    ld    t0, 0(a0)
    li    t1, CAUSE_SOFTWARE_CHECK
    bne   s0, t1, 4f
    ori   a5, a5, 8
4:
    // 5) Page-crossing settag at 0x0011_fff0 (chunk 0 -> 0x0020_8fff RW, chunk 1 -> 0x0020_9000 RO) -> CAUSE_STORE_PAGE (15),
    //    AND checked store to 0x0014_0000 (unmapped VITT) -> CAUSE_LOAD_PAGE (13)
    li    a0, (6 << 60) | 0x0011fff0
    li    s0, 0
    insn_settag 10, 1
    li    t1, CAUSE_STORE_PAGE
    bne   s0, t1, 5f
    li    a0, (5 << 60) | 0x00140000
    li    s0, 0
    sd    zero, 0(a0)
    li    t1, CAUSE_LOAD_PAGE
    bne   s0, t1, 5f
    ori   a5, a5, 16
5:
    ecall

// Copied to u_page_c1 (VA 0x0010_1000, MTAG=1 -> tagcheck-exempt!):
u_code_ex_src:
    li    a0, (9 << 60) | 0x00104000
    ld    t0, 0(a0)
    ecall

s_mode_checks:
    // 1) SUM=1 access to U-page u_data_t with wrong tag 0x9 -> succeeds
    li    t0, MSTATUS_SUM
    csrs  sstatus, t0
    li    a0, (9 << 60) | 0x00104000
    li    s0, 0
    ld    t1, 0(a0)
    bnez  s0, 1f
    ori   a5, a5, 1
1:
    // 2) S-page s_data_t (0xffffffc0_0010_7000, canonical with top nibble 0xF vs tag 0x0) -> CAUSE_SOFTWARE_CHECK
    li    a0, 0xffffffc000107000
    li    s0, 0
    ld    t1, 0(a0)
    li    t2, CAUSE_SOFTWARE_CHECK
    bne   s0, t2, 2f
    ori   a5, a5, 2
2:
    // 3) MXR=1 suppresses regular load tag check on s_data_t
    li    t0, MSTATUS_MXR
    csrs  sstatus, t0
    li    s0, 0
    ld    t1, 0(a0)
    bnez  s0, 3f
    ori   a5, a5, 4
3:
    // 4) MXR=1 does NOT suppress checktag on s_data_t
    li    s0, 0
    insn_checktag 10, 0
    li    t2, CAUSE_SOFTWARE_CHECK
    bne   s0, t2, 4f
    ori   a5, a5, 8
4:
    li    t0, MSTATUS_SUM | MSTATUS_MXR
    csrc  sstatus, t0
    ecall

hs_hlv_checks:
    // 1) HLV.D with matching tag 5 on 0x0010_4000 -> succeeds
    li    a0, (5 << 60) | 0x00104000
    li    s0, 0
    insn_hlv_d_a2_a0
    bnez  s0, 1f
    ori   a5, a5, 1
1:
    // 2) HLV.D with wrong tag 9 -> CAUSE_SOFTWARE_CHECK, mstatus.GVA == 1
    li    a0, (9 << 60) | 0x00104000
    li    s0, 0
    insn_hlv_d_a2_a0
    li    t1, CAUSE_SOFTWARE_CHECK
    bne   s0, t1, 2f
    srli  t2, s3, 38
    andi  t2, t2, 1
    beqz  t2, 2f
    ori   a5, a5, 2
2:
    // 3) HSV.D with wrong tag 9 -> CAUSE_SOFTWARE_CHECK, mstatus.GVA == 1
    li    a1, 0x1234
    li    s0, 0
    insn_hsv_d_a1_a0
    li    t1, CAUSE_SOFTWARE_CHECK
    bne   s0, t1, 3f
    srli  t2, s3, 38
    andi  t2, t2, 1
    beqz  t2, 3f
    ori   a5, a5, 4
3:
    // 4) With hstatus.MTAG_I = 1: HLV.D with wrong tag 9 -> succeeds
    li    t0, HSTATUS_MTAG_I
    csrs  CSR_HSTATUS, t0
    li    s0, 0
    insn_hlv_d_a2_a0
    csrc  CSR_HSTATUS, t0
    bnez  s0, 4f
    ori   a5, a5, 8
4:
    // 5) HLVX.WU on u_page_c1 (VA 0x0010_1000) -> succeeds (HLVX never masks or tag-checks)
    li    a0, 0x00101000
    li    s0, 0
    insn_hlvx_wu_a2_a0
    bnez  s0, 5f
    ori   a5, a5, 16
5:
    ecall

u_hu_hlv_checks:
    // U-mode HLV.D (HU=1) uses hstatus.HUPMM & hstatus.VUMT_MODE even with senvcfg=0
    li    a0, (5 << 60) | 0x00104000
    li    s0, 0
    insn_hlv_d_a2_a0
    bnez  s0, 1f
    ori   a5, a5, 1
1:  li    a0, (9 << 60) | 0x00104000
    li    s0, 0
    insn_hlv_d_a2_a0
    li    t1, CAUSE_SOFTWARE_CHECK
    bne   s0, t1, 2f
    ori   a5, a5, 2
2:  ecall

    .align 2
hs_trap_handler:
    csrr  a5, scause
    csrr  a6, CSR_HTINST
    csrr  a7, CSR_HSTATUS
    ecall

    .align 2
hs_swchk_handler:
    csrr  a5, scause
    csrr  a6, stval
    csrr  a7, CSR_HSTATUS
    ecall

    .align 2
vs_swchk_handler:
    csrr  a5, scause                   // aliases vscause in VS-mode
    csrr  a6, stval                    // aliases vstval in VS-mode
    ecall

priv_gentag_sub:
    insn_gentag 10
    ecall

// Suite 7.4: U-mode PBMT=IO vs PBMT=NC VITT tests (copied to VA 0x0010_0000)
u_edge_pbm_src:
    // 1) settag on PBMT=IO VITT (VA 0x0018_0000 -> tag_va 0x0020_c000) -> CAUSE_STORE_ACCESS
    li    a0, (5 << 60) | 0x00180000
    li    s0, 0
    insn_settag 10, 0
    li    t1, CAUSE_STORE_ACCESS
    bne   s0, t1, 1f
    ori   a5, a5, 1
1:  // 2) checktag on PBMT=IO VITT with pre-seeded tag 7 -> succeeds
    li    a0, (7 << 60) | 0x00180000
    li    s0, 0
    insn_checktag 10, 0
    bnez  s0, 2f
    ori   a5, a5, 2
2:  // 3) checked LD on PBMT=IO VITT with tag 7 -> succeeds
    li    s0, 0
    ld    t0, 0(a0)
    bnez  s0, 3f
    ori   a5, a5, 4
3:  // 4) settag on PBMT=NC VITT (VA 0x001a_0000 -> tag_va 0x0020_d000) with tag 9 -> succeeds
    li    a0, (9 << 60) | 0x001a0000
    li    s0, 0
    insn_settag 10, 0
    bnez  s0, 4f
    ori   a5, a5, 8
4:  // 5) checktag on PBMT=NC VITT with tag 9 -> succeeds
    li    s0, 0
    insn_checktag 10, 0
    bnez  s0, 5f
    ori   a5, a5, 16
5:  ecall

// Suite 7.5a: U-mode PMP R-only on u_vitt_nc (VA 0x001a_0000 -> 0x0020_d000)
u_edge_pmp_ro_src:
    li    a0, (9 << 60) | 0x001a0000
    li    s0, 0
    insn_checktag 10, 0
    bnez  s0, 1f
    ori   a5, a5, 1
1:  li    s0, 0
    sd    zero, 0(a0)
    bnez  s0, 2f
    ori   a5, a5, 2
2:  li    s0, 0
    insn_settag 10, 0
    li    t1, CAUSE_STORE_ACCESS
    bne   s0, t1, 3f
    ori   a5, a5, 4
3:  ecall

// Suite 7.5b: U-mode PMP denied on u_vitt_nc
u_edge_pmp_deny_src:
    li    a0, (9 << 60) | 0x001a0000
    li    s0, 0
    insn_checktag 10, 0
    li    t1, CAUSE_LOAD_ACCESS
    bne   s0, t1, 1f
    ori   a5, a5, 1
1:  li    s0, 0
    sd    zero, 0(a0)
    li    t1, CAUSE_LOAD_ACCESS
    bne   s0, t1, 2f
    ori   a5, a5, 2
2:  li    s0, 0
    insn_settag 10, 0
    li    t1, CAUSE_STORE_ACCESS
    bne   s0, t1, 3f
    ori   a5, a5, 4
3:  ecall

// Suite 8.3: Reverse Rule 6, non-canonical settag/checktag, multi-chunk settag entering VITT, CBO.CLEAN/FLUSH
u_edge_s8_src:
    // 1) Reverse Rule 6: 8-byte load at 0x0010_5ffc (u_data_n [MTAG=0] -> u_data_t2 [MTAG=1])
    //    Tag chunk 0x0010_6000 = 0x6, leave 0x0010_5ff0 = 0x0 -> load with tag 6 traps!
    li    a0, (6 << 60) | 0x00106000
    insn_settag 10, 0
    li    a0, (6 << 60) | 0x00105ffc
    li    s0, 0
    ld    t0, 0(a0)
    li    t1, CAUSE_SOFTWARE_CHECK
    bne   s0, t1, 1f
    // Tag chunk 0x0010_5ff0 = 0x6 too -> now load succeeds!
    li    a1, (6 << 60) | 0x00105ff0
    insn_settag 11, 0
    li    s0, 0
    ld    t0, 0(a0)
    bnez  s0, 1f
    ori   a5, a5, 1
1:  // 2) Non-canonical settag at 0x0000_0040_0000_0000 -> CAUSE_STORE_PAGE, tval = 0x40_0000_0000
    li    a0, (4 << 60) | (1 << 38)
    li    s0, 0
    insn_settag 10, 0
    li    t1, CAUSE_STORE_PAGE
    bne   s0, t1, 2f
    li    t1, (1 << 38)
    bne   s1, t1, 2f
    ori   a5, a5, 2
2:  // 3) Non-canonical checktag at 0x0000_0040_0000_0000 -> CAUSE_LOAD_PAGE, tval = 0x40_0000_0000
    li    s0, 0
    insn_checktag 10, 0
    li    t1, CAUSE_LOAD_PAGE
    bne   s0, t1, 3f
    li    t1, (1 << 38)
    bne   s1, t1, 3f
    ori   a5, a5, 4
3:  // 4) Multi-chunk settag entering VITT on chunk 1: VA 0x001f_fff0 (2 chunks -> chunk 1 = 0x0020_0000)
    //    (Note: chunk 0's tag_va 0x0020_ffff is unmapped unless we use a mapped chunk 0; test directly at VITT start
    //    or at 0x0020_0000: wait, test CBO.CLEAN/FLUSH here and settag at 0x001f_fff0? Wait: 0x001f_fff0>>5 = 0xffff -> unmapped!
    //    Instead, test settag at 0x0020_0000 -> CAUSE_STORE_ACCESS, tval = 0x0020_0000!)
    li    a0, (7 << 60) | 0x00200000
    li    s0, 0
    insn_settag 10, 1
    li    t1, CAUSE_STORE_ACCESS
    bne   s0, t1, 4f
    li    t1, 0x00200000
    bne   s1, t1, 4f
    ori   a5, a5, 8
4:  // 5) CBO.CLEAN and CBO.FLUSH on tagged page 0x0010_4000 with wrong tag 0xf -> no trap!
    li    a0, (0xf << 60) | 0x00104000
    li    s0, 0
    insn_cbo_clean_a0
    insn_cbo_flush_a0
    bnez  s0, 5f
    ori   a5, a5, 16
5:  // 6) CBO.CLEAN overlapping VITT (0x0020_0000) -> CAUSE_STORE_ACCESS
    li    a0, 0x00200000
    li    s0, 0
    insn_cbo_clean_a0
    li    t1, CAUSE_STORE_ACCESS
    bne   s0, t1, 6f
    ori   a5, a5, 32
6:  ecall

// Suite 9.3: VS-mode 2-stage G-stage VITT faults
vs_gstage_vitt_checks:
    // 1) settag crossing RW G-stage VITT (0xffffffc0_0011_fff0) into RO G-stage VITT (0xffffffc0_0012_0000)
    //    -> CAUSE_STORE_GUEST (23)
    li    a0, 0x7fffffc00011fff0
    li    s0, 0
    insn_settag 10, 1
    li    t1, CAUSE_STORE_GUEST
    bne   s0, t1, 1f
    ori   a5, a5, 1
1:  // 2) checked store to 0xffffffc0_0014_0000 (whose tag GPA is UNMAPPED in G-stage) -> CAUSE_LOAD_GUEST (21)
    li    a0, 0x7fffffc000140000
    li    s0, 0
    sd    zero, 0(a0)
    li    t1, CAUSE_LOAD_GUEST
    bne   s0, t1, 2f
    ori   a5, a5, 2
2:  ecall

// Suite 9.4: VU-mode wrong-tag load (copied to VA 0x0010_0000)
vu_mismatch_src:
    li    a0, (9 << 60) | 0x00104000
    ld    t0, 0(a0)
    ecall

// Copy a2 32-bit words from a1 to a0
memcpy_words:
    beqz  a2, 2f
1:  lw    t0, 0(a1)
    sw    t0, 0(a0)
    addi  a0, a0, 4
    addi  a1, a1, 4
    addi  a2, a2, -1
    bnez  a2, 1b
2:  ret

// ====================================================================
// M-mode trap handler & HTIF report
// ====================================================================
    .align 2
m_handler:
    csrr  t5, mcause
    li    t6, CAUSE_ECALL_U
    beq   t5, t6, 2f
    li    t6, CAUSE_ECALL_S
    beq   t5, t6, 2f
    li    t6, CAUSE_ECALL_VS
    beq   t5, t6, 2f
    mv    s0, t5
    csrr  s1, mtval
    csrr  s3, mstatus
    // Advance mepc past the faulting instruction (2 or 4 bytes).
    // All faulting instructions in this test are 4-byte non-compressed.
    csrr  t5, mepc
    addi  t5, t5, 4
    csrw  mepc, t5
    mret
2:  // ECALL from lower privilege: return to M at s2
    li    t5, (3 << MSTATUS_MPP_SHIFT) | MSTATUS_MPV
    csrc  mstatus, t5
    li    t5, (3 << MSTATUS_MPP_SHIFT)
    csrs  mstatus, t5
    csrw  mepc, s2
    mret

report:
    csrw  CSR_MSECCFG, zero
    csrw  satp, zero
    la    t0, tohost
    sw    a0, 0(t0)
    sw    zero, 4(t0)
1:  j     1b

    .section .tohost, "aw", @progbits
    .align 6
    .globl tohost
tohost:   .dword 0
    .align 6
    .globl fromhost
fromhost: .dword 0

    .data
    .align 12
data_buf:   .space 4096
    .align 12
vitt_buf:   .space 4096
    .align 12
pt_l2:      .space 4096
pt_l1:      .space 4096
pt_l0_a:    .space 4096
pt_l0_b:    .space 4096
    .align 14
gpt_l2:     .space 16384
    .align 12
gpt_l1:     .space 4096
gpt_l0:     .space 4096
u_page_c0:  .space 4096
u_page_c1:  .space 4096
u_page_r5a: .space 4096
u_page_r5b: .space 4096
u_page_r5c: .space 4096
u_page_exa: .space 4096
u_page_exb: .space 4096
u_page_exc: .space 4096
u_data_t:   .space 4096
u_data_n:   .space 4096
u_data_t2:  .space 4096
s_data_t:   .space 4096
u_vitt_rw:  .space 4096
u_vitt_ro:  .space 4096
u_vitt_io:  .space 4096
u_vitt_nc:  .space 4096
u_vitt_unmap_g: .space 4096
s_vitt_rw:  .space 4096
