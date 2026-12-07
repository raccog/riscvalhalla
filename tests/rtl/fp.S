# Directed test of F and D's rules around the arithmetic, which the
# rv64uf/rv64ud tests (and randops' random FP instructions) do not reach:
# mstatus.FS (Off makes every FP instruction and fcsr illegal; which
# instructions mark it Dirty), the rounding mode's validity (5 and 6, and
# a dynamic mode while frm holds 5 to 7), the reserved encodings next to
# F's and D's (H and Q formats, wrong rs2 selectors), NaN-boxing, and
# Zcd's compressed loads and stores. Like traps.S it checks nothing
# itself: it runs in lockstep with Spike, which compares every step's
# registers (x and f), CSRs (mstatus and fcsr among them) and stores.
#
# The trap handler steps over the instruction that trapped; an ECALL from
# U-mode resumes M-mode code at the address in s1.

    .option norelax
    .option norvc
    .section .text.init
    .globl _start
_start:
    la    t0, handler
    csrw  mtvec, t0
    li    t0, -1                # PMP: everything, for U
    csrw  pmpaddr0, t0
    li    t0, 0x1f
    csrw  pmpcfg0, t0
    la    a1, data

    # FS is Off out of reset: all illegal, fcsr's views included.
    fadd.d    f1, f2, f3
    fld       f1, 0(a1)
    fsd       f1, 0(a1)
    flw       f1, 0(a1)
    fmv.x.d   t1, f1
    fmv.d.x   f1, t1
    fclass.d  t1, f1
    csrr      t1, fflags
    csrr      t1, frm
    csrr      t1, fcsr
    csrw      fcsr, zero
    .option rvc
    c.fld     f8, 0(a1)
    c.fsdsp   f8, 0(sp)
    .option norvc

    # FS Initial. What leaves it be: moves to x, FCLASS, stores and reads
    # of fcsr. Each one that marks it Dirty is followed by putting it back.
    li    s2, 3 << 13           # FS
    li    s3, 1 << 13           # Initial
    csrs  mstatus, s3
    fmv.x.d   t1, f1
    fmv.x.w   t1, f1
    fclass.s  t1, f1
    fclass.d  t1, f1
    fsd       f1, 8(a1)
    fsw       f1, 16(a1)
    frcsr     t1
    frflags   t1
    frrm      t1
    fld       f1, 0(a1)         # a load into f: Dirty
    csrc  mstatus, s2
    csrs  mstatus, s3
    fsgnj.d   f2, f1, f1        # writes f: Dirty
    csrc  mstatus, s2
    csrs  mstatus, s3
    feq.d     t1, f1, f2        # writes x, but sets fflags (if only to 0): Dirty
    csrc  mstatus, s2
    csrs  mstatus, s3
    fcvt.l.d  t1, f1            # the same
    csrc  mstatus, s2
    csrs  mstatus, s3
    fmv.w.x   f3, t1            # writes f: Dirty
    csrc  mstatus, s2
    csrs  mstatus, s3
    csrwi     fflags, 0         # a write to any of fcsr's views: Dirty
    csrc  mstatus, s2
    csrs  mstatus, s3
    csrwi     frm, 1
    csrc  mstatus, s2
    li    t0, 2 << 13           # Clean
    csrs  mstatus, t0
    fscsr     t1, zero
    csrr      t1, mstatus       # SD
    csrr      t1, sstatus

    # Rounding modes. 5 and 6 are reserved; 7 is frm, which may hold
    # anything (it is WARL only in that it keeps 3 bits) but is checked
    # where an instruction rounds. FCVT.D.S and FCVT.D.W cannot round but
    # check it too; the sign injections, min/max, compares and moves use
    # the field as a selector or not at all.
    li    t0, 0x3ff0000000000000
    fmv.d.x   f4, t0            # 1.0
    li    t0, 0x4008000000000000
    fmv.d.x   f5, t0            # 3.0
    .insn r 0x53, 5, 0x01, f6, f4, f5      # fadd.d, rm 5: illegal
    .insn r 0x53, 6, 0x01, f6, f4, f5      # fadd.d, rm 6: illegal
    .insn r 0x53, 4, 0x01, f6, f4, f5      # rmm
    .insn r 0x53, 5, 0x21, f6, f4, x0      # fcvt.d.s, rm 5: illegal
    .insn r 0x53, 6, 0x69, f6, a1, x0      # fcvt.d.w, rm 6: illegal
    fsrmi     t1, 5             # frm 5: legal to write ...
    fadd.d    f6, f4, f5        # ... but dyn now is illegal
    fdiv.s    f6, f4, f5
    fsqrt.d   f6, f4
    fmadd.d   f6, f4, f5, f4
    fcvt.w.d  t1, f4
    .insn r 0x53, 7, 0x21, f6, f4, x0      # fcvt.d.s, dyn: illegal too
    fsgnj.d   f6, f4, f5        # no rounding: fine
    fmin.d    f6, f4, f5
    flt.d     t1, f4, f5
    fsrmi     t1, 7
    fmul.d    f6, f4, f5        # illegal
    fsrmi     t1, 6
    fmul.d    f6, f4, f5        # illegal
    fsrmi     t1, 4
    fdiv.d    f6, f4, f5        # 1/3, rounded away
    fsrmi     t1, 2
    fdiv.d    f6, f4, f5        # rounded down
    li        t0, 0xff
    csrw      fcsr, t0          # frm 7, all flags
    csrr      t1, fcsr
    csrwi     fcsr, 0

    # Reserved encodings beside F and D.
    .insn r 0x53, 0, 0x02, f6, f4, f5      # fadd.h: illegal (no Zfh)
    .insn r 0x53, 0, 0x03, f6, f4, f5      # fadd.q: illegal
    .insn r4 0x43, 0, 2, f6, f4, f5, f4    # fmadd.h: illegal
    .insn r 0x53, 0, 0x20, f6, f4, x2      # fcvt.s.h: illegal
    .insn r 0x53, 0, 0x20, f6, f4, x0      # fcvt.s.s: illegal
    .insn r 0x53, 0, 0x21, f6, f4, x1      # fcvt.d.d: illegal
    .insn r 0x53, 0, 0x2d, f6, f4, x1      # fsqrt.d with rs2 1: illegal
    .insn r 0x53, 3, 0x11, f6, f4, f5      # fsgnj.d funct3 3: illegal
    .insn r 0x53, 2, 0x15, f6, f4, f5      # fmin.d funct3 2: illegal
    .insn r 0x53, 3, 0x51, x6, f4, f5      # feq.d funct3 3: illegal
    .insn r 0x53, 0, 0x61, x6, f4, x4      # fcvt with rs2 4: illegal
    .insn r 0x53, 2, 0x71, x6, f4, x0      # fmv.x.d funct3 2: illegal
    .insn r 0x53, 0, 0x71, x6, f4, x1      # fmv.x.d rs2 1: illegal
    .insn r 0x53, 1, 0x79, f6, x4, x0      # fmv.d.x funct3 1: illegal
    .insn i 0x07, 1, f6, 0(a1)             # flh: illegal
    .insn i 0x07, 4, f6, 0(a1)             # flq: illegal
    .insn s 0x27, 1, f6, 0(a1)             # fsh: illegal

    # NaN-boxing: a single-precision operand whose upper half is not all
    # ones reads as the canonical NaN, except to FMV.X.W and FSW, which
    # take the low word as it is.
    li    t0, 0x123456783f800000
    fmv.d.x   f7, t0            # 1.0f, not boxed
    li    t0, 0xffffffff3f800000
    fmv.d.x   f8, t0            # 1.0f, boxed
    fadd.s    f9, f7, f8
    fadd.s    f9, f8, f8
    fsgnj.s   f9, f7, f8
    fsgnjn.s  f9, f8, f7
    fclass.s  t1, f7
    fmv.x.w   t1, f7
    fsw       f7, 24(a1)
    feq.s     t1, f7, f8
    fcvt.d.s  f9, f7
    fcvt.s.d  f9, f7            # a double: no boxing to check
    fmax.s    f9, f7, f8
    flw       f9, 24(a1)        # boxed on the way in
    fmv.w.x   f9, t0            # and here
    fcvt.s.l  f9, t0

    # Zcd: C.FLD, C.FSD, C.FLDSP, C.FSDSP (f0 included).
    .option rvc
    mv    s0, a1
    c.fld     f8, 8(s0)
    c.fsd     f8, 32(s0)
    mv    t2, sp
    mv    sp, a1
    c.fldsp   f0, 16(sp)
    c.fsdsp   f0, 40(sp)
    mv    sp, t2
    .option norvc

    # U-mode: FS on, then off.
    la    t0, umode
    csrw  mepc, t0
    li    t0, 3 << 11
    csrc  mstatus, t0           # MPP = U
    la    s1, 1f
    mret
1:  csrc  mstatus, s2           # FS Off
    li    t0, 3 << 11
    csrc  mstatus, t0
    la    t0, umode_off
    csrw  mepc, t0
    la    s1, 2f
    mret
2:
    li    a0, 1
    la    t0, tohost
    sw    a0, 0(t0)
    sw    zero, 4(t0)
3:  j     3b

umode:
    fld       f1, 0(a1)
    fmul.d    f2, f1, f1
    fcvt.wu.d t1, f2
    csrr      t1, fcsr
    csrwi     fflags, 3
    ecall
umode_off:
    fmul.d    f2, f1, f1        # illegal
    csrr      t1, fflags        # illegal
    ecall

    .align 2
handler:
    csrr  t5, mcause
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
from_user:
    csrw  mepc, s1
    li    t5, 3 << 11           # return to M
    csrs  mstatus, t5
    mret

    .data
    .align 3
data:
    .dword 0x400921fb54442d18   # pi
    .dword 0xc000000000000000   # -2.0
    .dword 0x0000000000000001   # the smallest subnormal
    .dword 0
    .dword 0
    .dword 0
    .dword 0

    .section .tohost, "aw", @progbits
    .align 6
    .globl tohost
tohost: .dword 0
    .align 6
    .globl fromhost
fromhost: .dword 0
