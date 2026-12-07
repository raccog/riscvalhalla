#!/usr/bin/env python3
"""Writes a random test of the RTL core's integer operations, as assembly.

    tests/rtl/randops.py [--seed N] [--count N] [--vm] > randops.S

The program fills the registers with values chosen to hit edge cases (zero,
-1, the most negative number, word boundaries) and random ones, then runs
`count` instructions picked at random from RV64I's register and immediate
operations, M, Zba, Zbb, Zbs and Zicond, reloading a register now and then
so the edge values keep coming back. About a third are written in the
shapes C and Zcb compress (rd = rs1, registers x8-x15, small immediates,
loads and stores off sp and s0, which point into a buffer and are never
written), so the assembler emits the 16-bit forms. Some are A's: AMOs
of every kind and LR/SC pairs on the same buffer, through gp, which is
set to an aligned address in it first; an SC sometimes names another
address, or has no LR before it, and fails. A few loads and stores off sp
are at any byte offset (Zicclsm).

About a fifth are F's and D's: arithmetic in every rounding mode (static
and dynamic), FMAs, conversions both ways, compares, min/max, sign
injection, classify, moves, FP loads and stores (C.FLD/C.FSD/C.FLDSP/
C.FSDSP among them), and reads and writes of frm, fflags and fcsr. The f
registers start with values chosen for their edges (zeros, infinities,
NaNs quiet and signaling, subnormals, the largest and smallest normals,
integers at the conversion limits), sometimes single precision that is not
NaN-boxed; mstatus.FS starts Initial, so its going Dirty is checked too.

With --vm the program runs in S or U (the seed picks) under Sv39: its code
through an identity gigapage, and the buffer through two 4 KiB pages at
0x4000_0000 whose physical pages are in the other order, with the buffer
across the boundary, so misaligned accesses there split onto pages that
are not adjacent. It checks nothing itself: run in
lockstep with Spike, every step's registers are compared, which is the
check. The same seed always writes the same program.
"""

import argparse
import random
import struct

EDGE = [
    0, 1, 2, 3, 0x7f, 0x80, 0xff, 0x7fff, 0x8000, 0xffff,
    0x7fffffff, 0x80000000, 0xffffffff, 0x100000000,
    0x7fffffffffffffff, 0x8000000000000000, 0xffffffffffffffff,
    0xfffffffffffffffe, 0xffffffff80000000, 0x00000000ffff0000,
    63, 64, 31, 32,
]

# Register-register operations, by extension.
R_OPS = (
    "add sub sll slt sltu xor srl sra or and addw subw sllw srlw sraw".split()
    + "mul mulh mulhsu mulhu div divu rem remu mulw divw divuw remw remuw".split()
    + "sh1add sh2add sh3add add.uw sh1add.uw sh2add.uw sh3add.uw".split()
    + "andn orn xnor max maxu min minu rol ror rolw rorw".split()
    + "bclr bext binv bset".split()
    + "czero.eqz czero.nez".split()
)
# Register-immediate: (mnemonic, lowest, highest immediate).
I_OPS = [
    ("addi", -2048, 2047), ("slti", -2048, 2047), ("sltiu", -2048, 2047),
    ("xori", -2048, 2047), ("ori", -2048, 2047), ("andi", -2048, 2047),
    ("slli", 0, 63), ("srli", 0, 63), ("srai", 0, 63),
    ("addiw", -2048, 2047), ("slliw", 0, 31), ("srliw", 0, 31), ("sraiw", 0, 31),
    ("slli.uw", 0, 63), ("rori", 0, 63), ("roriw", 0, 31),
    ("bclri", 0, 63), ("bexti", 0, 63), ("binvi", 0, 63), ("bseti", 0, 63),
]
# One register in, one out.
U_OPS = "clz ctz cpop clzw ctzw cpopw sext.b sext.h zext.h orc.b rev8".split()

# Every register but x0, sp and s0 (the buffer's base for the compressed
# loads and stores); tohost's address is loaded into one at the end.
REGS = [f"x{i}" for i in range(1, 32) if i not in (2, 3, 8)]
AMOS = "add swap xor and or min max minu maxu".split()


def atomic(rng):
    """A few lines: an AMO, or an LR then perhaps some work and an SC."""
    w = rng.choice(["w", "d"])
    size = 4 if w == "w" else 8
    off = size * rng.randrange(BUF_BYTES // size)
    out = [f"addi      gp, s0, {off}"]
    if rng.random() < 0.6:
        op = rng.choice(AMOS)
        out.append(f"amo{op}.{w} {rng.choice(REGS)}, {rng.choice(REGS)}, (gp)")
        return out
    if rng.random() < 0.85:
        out.append(f"lr.{w}      {rng.choice(REGS)}, (gp)")
    for _ in range(rng.randrange(3)):
        rd = rng.choice(REGS)
        out.append(f"add       {rd}, {rd}, {rng.choice(REGS)}")
    if rng.random() < 0.25:     # elsewhere: fails
        off = size * rng.randrange(BUF_BYTES // size)
        out.append(f"addi      gp, s0, {off}")
    if rng.random() < 0.3 and off % 8 == 0:     # perhaps another width: fails too
        w = rng.choice(["w", "d"])
    out.append(f"sc.{w}      {rng.choice(REGS)}, {rng.choice(REGS)}, (gp)")
    return out
# The registers C's three-bit fields reach, s0 aside.
CREGS = [f"x{i}" for i in range(9, 16)]
BUF_BYTES = 512


def compressible(rng):
    """One instruction in a shape that C or Zcb has a 16-bit form for."""
    r = rng.choice(CREGS)
    k = rng.randrange(9)
    if k == 0:
        op = rng.choice("sub xor or and subw addw mul".split())
        return f"{op:9} {r}, {r}, {rng.choice(CREGS)}"
    if k == 1:
        rd = rng.choice(REGS)
        return rng.choice([f"add       {rd}, {rd}, {rng.choice(REGS)}",
                           f"mv        {rd}, {rng.choice(REGS)}"])
    if k == 2:
        op = rng.choice(["srli", "srai", "slli"])
        return f"{op:9} {r}, {r}, {rng.randint(1, 63)}"
    if k == 3:
        op = rng.choice(["andi", "addi", "addiw"])
        imm = rng.randint(-32, 31) or 1
        return f"{op:9} {r}, {r}, {imm}"
    if k == 4:
        rd = rng.choice(REGS)
        if rng.random() < 0.5:
            return f"li        {rd}, {rng.randint(-32, 31)}"
        return f"lui       {rd}, {rng.choice([rng.randint(1, 31), rng.randint(0xfffe0, 0xfffff)]):#x}"
    if k == 5:
        op = rng.choice("zext.b sext.b zext.h sext.h zext.w not".split())
        return f"{op:9} {r}, {r}"
    if k == 6:     # off s0: C's and Zcb's loads
        op, off = rng.choice([("lw", 4 * rng.randrange(32)), ("ld", 8 * rng.randrange(32)),
                              ("lbu", rng.randrange(4)), ("lh", 2 * rng.randrange(2)),
                              ("lhu", 2 * rng.randrange(2))])
        return f"{op:9} {r}, {off}(s0)"
    if k == 7:     # and stores
        op, off = rng.choice([("sw", 4 * rng.randrange(32)), ("sd", 8 * rng.randrange(32)),
                              ("sb", rng.randrange(4)), ("sh", 2 * rng.randrange(2))])
        return f"{op:9} {r}, {off}(s0)"
    rd = rng.choice(REGS)  # off sp, any register
    op, off = rng.choice([("lw", 4 * rng.randrange(64)), ("ld", 8 * rng.randrange(64)),
                          ("sw", 4 * rng.randrange(64)), ("sd", 8 * rng.randrange(64))])
    return f"{op:9} {rd}, {off}(sp)"


def misaligned(rng):
    """A load or store off sp at any byte offset in the buffer, often across
    its middle."""
    op, size = rng.choice([("lh", 2), ("lhu", 2), ("lw", 4), ("lwu", 4), ("ld", 8),
                           ("sh", 2), ("sw", 4), ("sd", 8)])
    if rng.random() < 0.5:      # across the buffer's middle (a page boundary with --vm)
        off = rng.randrange(BUF_BYTES // 2 - size + 1, BUF_BYTES // 2)
    else:
        off = rng.randrange(BUF_BYTES - size + 1)
    return f"{op:9} {rng.choice(REGS)}, {off}(sp)"


# F and D. Edge values as bit patterns, double and single precision.
FP_D = [
    0x0000000000000000, 0x8000000000000000, 0x3ff0000000000000, 0xbff0000000000000,
    0x7ff0000000000000, 0xfff0000000000000, 0x7ff8000000000000, 0x7ff4000000000000,
    0xfff8000000000001, 0x0000000000000001, 0x800fffffffffffff, 0x0010000000000000,
    0x7fefffffffffffff, 0xffefffffffffffff, 0x3fe0000000000000, 0x3ff8000000000000,
    0x41dfffffffc00000, 0x41e0000000000000, 0xc1e0000000000000, 0x41efffffffe00000,
    0x43e0000000000000, 0xc3e0000000000000, 0x43f0000000000000, 0x3fefffffffffffff,
    0x4340000000000000, 0x4330000000000001, 0x0008000000000000,
]
FP_S = [
    0x00000000, 0x80000000, 0x3f800000, 0xbf800000, 0x7f800000, 0xff800000,
    0x7fc00000, 0x7fa00000, 0xffc00001, 0x00000001, 0x807fffff, 0x00800000,
    0x7f7fffff, 0xff7fffff, 0x3f000000, 0x3fc00000, 0x4f000000, 0xcf000000,
    0x4f800000, 0x5f000000, 0xdf000000, 0x5f800000, 0x3f7fffff, 0x4b000001,
]
FREGS = [f"f{i}" for i in range(32)]
CFREGS = [f"f{i}" for i in range(8, 16)]
RMS = ["rne", "rtz", "rdn", "rup", "rmm", "dyn", "dyn"]
RM_BITS = {"rne": 0, "rtz": 1, "rdn": 2, "rup": 3, "rmm": 4, "dyn": 7}


def exact_cvt(fd, src, funct7, sel, rm):
    """A conversion that cannot round (FCVT.D.S, FCVT.D.W, FCVT.D.WU), which
    older assemblers take no rounding mode for, though the field is still
    checked: written out with .insn."""
    return f".insn r 0x53, {RM_BITS[rm]}, {funct7:#x}, {fd}, {src}, x{sel}"


def fp_value(rng):
    """A double's bits, or a NaN-boxed single's (now and then not boxed)."""
    r = rng.random()
    if r < 0.35:
        return rng.choice(FP_D)
    if r < 0.7:
        return 0xFFFFFFFF00000000 | rng.choice(FP_S)
    if r < 0.8:
        return 0xFFFFFFFF00000000 | rng.getrandbits(32)
    if r < 0.85:
        return rng.getrandbits(64)      # a single that is not NaN-boxed
    e = rng.randint(1023 - 70, 1023 + 70)
    return (rng.getrandbits(1) << 63) | (e << 52) | rng.getrandbits(52)


def fp_op(rng):
    """One F or D instruction, or a few lines."""
    fmt = rng.choice("sd")
    fd, fa, fb, fc = (rng.choice(FREGS) for _ in range(4))
    xd, xa = rng.choice(REGS), rng.choice(REGS)
    rm = rng.choice(RMS)
    k = rng.randrange(18)
    if k < 3:
        op = rng.choice(["fadd", "fsub", "fmul", "fdiv"])
        return [f"{op}.{fmt}   {fd}, {fa}, {fb}, {rm}"]
    if k == 3:
        op = rng.choice(["fmadd", "fmsub", "fnmsub", "fnmadd"])
        return [f"{op}.{fmt} {fd}, {fa}, {fb}, {fc}, {rm}"]
    if k == 4:
        return [f"fsqrt.{fmt}  {fd}, {fa}, {rm}"]
    if k == 5:
        op = rng.choice(["fsgnj", "fsgnjn", "fsgnjx", "fmin", "fmax"])
        return [f"{op}.{fmt} {fd}, {fa}, {fb}"]
    if k == 6:
        op = rng.choice(["feq", "flt", "fle"])
        return [f"{op}.{fmt}    {xd}, {fa}, {fb}"]
    if k == 7:
        it = rng.choice(["w", "wu", "l", "lu"])
        return [f"fcvt.{it}.{fmt} {xd}, {fa}, {rm}"]
    if k == 8:
        it = rng.choice(["w", "wu", "l", "lu"])
        if fmt == "d" and it in ("w", "wu"):
            return [exact_cvt(fd, xa, 0x69, ["w", "wu"].index(it), rm)]
        return [f"fcvt.{fmt}.{it} {fd}, {xa}, {rm}"]
    if k == 9:
        return [rng.choice([f"fcvt.s.d   {fd}, {fa}, {rm}", exact_cvt(fd, fa, 0x21, 0, rm)])]
    if k == 10:
        return [rng.choice([f"fclass.{fmt}  {xd}, {fa}", f"fmv.x.{'w' if fmt == 's' else 'd'}   {xd}, {fa}",
                            f"fmv.{'w' if fmt == 's' else 'd'}.x   {fd}, {xa}"])]
    if k == 11:     # loads and stores off s0 and sp: C.FLD, C.FSD, C.FLDSP, C.FSDSP among them
        r = rng.random()
        if r < 0.3:
            op = rng.choice(["fld", "fsd"])
            return [f"{op}       {rng.choice(CFREGS)}, {8 * rng.randrange(32)}(s0)"]
        if r < 0.5:
            op = rng.choice(["fld", "fsd"])
            return [f"{op}       {fd}, {8 * rng.randrange(64)}(sp)"]
        op, size = rng.choice([("flw", 4), ("fsw", 4), ("fld", 8), ("fsd", 8)])
        return [f"{op}       {fd}, {rng.randrange(BUF_BYTES - size + 1)}(sp)"]
    if k == 12:     # fcsr: frm (valid modes only: dyn would trap), fflags, the whole
        r = rng.random()
        if r < 0.3:
            return [f"fsrmi      {xd}, {rng.randrange(5)}"]
        if r < 0.5:
            return [f"fsflagsi   {xd}, {rng.randrange(32)}"]
        if r < 0.7:
            return [f"frcsr      {xd}"]
        return [f"frflags    {xd}"]
    if k == 13:     # a new edge value
        return [f"li         {xa}, {fp_value(rng):#x}", f"fmv.d.x    {fd}, {xa}"]
    fb7 = 1 if fmt == "d" else 0
    if k == 14:     # Zfa, by encoding (older assemblers lack it)
        r = rng.randrange(6)
        if r == 0:      # FLI
            return [f".insn r 0x53, 0, {0x78 | fb7:#x}, {fd}, x{rng.randrange(32)}, x1"]
        if r == 1:      # FMINM, FMAXM
            return [f".insn r 0x53, {rng.choice([2, 3])}, {0x14 | fb7:#x}, {fd}, {fa}, {fb}"]
        if r == 2:      # FROUND, FROUNDNX
            return [f".insn r 0x53, {RM_BITS[rm]}, {0x20 | fb7:#x}, {fd}, {fa}, x{rng.choice([4, 5])}"]
        if r == 3:      # FCVTMOD.W.D
            return [f".insn r 0x53, 1, 0x61, {xd}, {fa}, x8"]
        if r == 4:      # FLEQ, FLTQ
            return [f".insn r 0x53, {rng.choice([4, 5])}, {0x50 | fb7:#x}, {xd}, {fa}, {fb}"]
        # Values that round: near halves and integers, and past 2^52
        v = rng.choice([0.5, 1.5, 2.5, -0.5, -2.5, 1e15 + 0.5, 2.0 ** 52 + 1, 4503599627370495.5,
                        2147483647.5, -2147483648.75, 3e9, 1e-310])
        bits = struct.unpack("<Q", struct.pack("<d", v))[0]
        return [f"li         {xa}, {bits:#x}", f"fmv.d.x    {fd}, {xa}"]
    if k == 15:     # Zfhmin, by encoding
        r = rng.randrange(5)
        if r == 0:      # FLH, FSH
            op = rng.choice([".insn i 0x07, 1, {f}, {o}(sp)", ".insn s 0x27, 1, {f}, {o}(sp)"])
            return [op.format(f=fd, o=rng.randrange(BUF_BYTES - 1))]
        if r == 1:      # FMV.X.H, FMV.H.X
            return [rng.choice([f".insn r 0x53, 0, 0x72, {xd}, {fa}, x0", f".insn r 0x53, 0, 0x7a, {fd}, {xa}, x0"])]
        if r == 2:      # FCVT.S.H, FCVT.D.H
            return [f".insn r 0x53, {RM_BITS[rm]}, {rng.choice([0x20, 0x21]):#x}, {fd}, {fa}, x2"]
        if r == 3:      # FCVT.H.S, FCVT.H.D
            return [f".insn r 0x53, {RM_BITS[rm]}, 0x22, {fd}, {fa}, x{fb7}"]
        # A half-precision value, boxed: every class
        h = rng.choice([0x0000, 0x8000, 0x0001, 0x03ff, 0x0400, 0x3c00, 0x7bff, 0x7c00, 0xfc00,
                        0x7e00, 0x7d00, rng.randrange(1 << 16)])
        return [f"li         {xa}, {0xffffffffffff0000 | h:#x}", f"fmv.d.x    {fd}, {xa}"]
    # Operands close enough to cancel: b = a's neighbour
    return [f"fmv.x.d    {xa}, {fa}", f"addi       {xa}, {xa}, {rng.randint(-2, 2)}",
            f"fmv.d.x    {fb}, {xa}", f"fsub.{fmt}     {fd}, {fa}, {fb}, {rm}"]


# --vm: where the buffer is seen, and the PTE bits.
VM_BUF = 0x40000F00
PTE_V, PTE_R, PTE_W, PTE_X, PTE_U, PTE_A, PTE_D = 1, 2, 4, 8, 16, 64, 128


def vm_prologue(user):
    """M-mode: the page table, PMP for S and U, satp, and the drop to S or U."""
    u = PTE_U if user else 0
    leaf = PTE_V | PTE_R | PTE_W | PTE_A | PTE_D | u

    def pte(table, idx, pa, flags):
        return [f"    la    t0, {pa}" if isinstance(pa, str) else f"    li    t0, {pa:#x}",
                "    srli  t0, t0, 12", "    slli  t0, t0, 10", f"    ori   t0, t0, {flags:#x}",
                f"    la    t1, {table}", f"    sd    t0, {idx * 8}(t1)"]
    out = ["    li    t0, -1", "    csrw  pmpaddr0, t0", "    li    t0, 0x1f", "    csrw  pmpcfg0, t0"]
    out += pte("vm_root", 2, 0x80000000, leaf | PTE_X)
    out += pte("vm_root", 1, "vm_l1", PTE_V)
    out += pte("vm_l1", 0, "vm_l0", PTE_V)
    out += pte("vm_l0", 0, "vm_hi", leaf)       # the buffer's first part ...
    out += pte("vm_l0", 1, "vm_lo", leaf)       # ... and the rest, on the page below
    out += [
        "    la    t0, vm_root", "    srli  t0, t0, 12", "    li    t1, 8 << 60", "    or    t0, t0, t1",
        "    csrw  satp, t0",
        "    la    t0, 1f", "    csrw  mepc, t0",
        # FS Initial: F and D on.
        f"    li    t0, {(0 if user else 1 << 11) | 1 << 13:#x}", "    csrw  mstatus, t0",
        "    mret",
        "1:",
    ]
    return out


def value(rng):
    if rng.random() < 0.6:
        v = rng.choice(EDGE)
        if rng.random() < 0.3:
            v = (-v) & 0xFFFFFFFFFFFFFFFF
        return v
    return rng.getrandbits(64)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--seed", type=int, default=1)
    ap.add_argument("--count", type=int, default=3000)
    ap.add_argument("--vm", action="store_true")
    args = ap.parse_args()
    rng = random.Random(args.seed)

    out = [
        f"# Generated by tests/rtl/randops.py --seed {args.seed} --count {args.count}"
        + (" --vm" if args.vm else ""),
        "    .option norelax",
        "    .section .text.init",
        "    .globl _start",
        "_start:",
    ]
    if args.vm:
        out += vm_prologue(user=rng.random() < 0.5)
    else:
        out += ["    li    t0, 1 << 13", "    csrs  mstatus, t0"]     # FS Initial
    for f in FREGS:
        out += [f"    li    t0, {fp_value(rng):#x}", f"    fmv.d.x {f}, t0"]
    out.append(f"    fsrmi {rng.randrange(5)}")
    for r in REGS:
        out.append(f"    li    {r}, {value(rng):#x}")
    if args.vm:
        out += [f"    li    sp, {VM_BUF:#x}", f"    li    s0, {VM_BUF:#x}"]
    else:
        out += ["    la    sp, buf", "    la    s0, buf"]
    for _ in range(args.count):
        k = rng.random()
        if rng.random() < 0.2:
            out += [f"    {line}" for line in fp_op(rng)]
        elif rng.random() < 0.05:
            out += [f"    {line}" for line in atomic(rng)]
        elif rng.random() < 0.03:
            out.append(f"    {misaligned(rng)}")
        elif rng.random() < 0.35:
            out.append(f"    {compressible(rng)}")
        elif k < 0.05:
            out.append(f"    li    {rng.choice(REGS)}, {value(rng):#x}")
        elif k < 0.6:
            op = rng.choice(R_OPS)
            out.append(f"    {op:9} {rng.choice(REGS)}, {rng.choice(REGS)}, {rng.choice(REGS)}")
        elif k < 0.9:
            op, lo, hi = rng.choice(I_OPS)
            out.append(f"    {op:9} {rng.choice(REGS)}, {rng.choice(REGS)}, {rng.randint(lo, hi)}")
        else:
            op = rng.choice(U_OPS)
            out.append(f"    {op:9} {rng.choice(REGS)}, {rng.choice(REGS)}")
    out += [
        "    li    a0, 1",
        "    la    t0, tohost",
        "    sw    a0, 0(t0)",
        "    sw    zero, 4(t0)",
        "1:  j     1b",
        "",
        '    .section .tohost, "aw", @progbits',
        "    .align 6",
        "    .globl tohost",
        "tohost: .dword 0",
        "    .align 6",
        "    .globl fromhost",
        "fromhost: .dword 0",
        "",
        "    .data",
    ]
    words = [f"    .dword {value(rng):#x}" for _ in range(BUF_BYTES // 8)]
    if args.vm:
        # vm_hi's last 256 bytes are the buffer's first half, seen at
        # VM_BUF; vm_lo, the page below it, starts with the second half.
        half = (0x1000 - (VM_BUF & 0xFFF)) // 8
        out += ["    .balign 4096", "vm_root: .fill 512, 8, 0", "vm_l1: .fill 512, 8, 0",
                "vm_l0: .fill 512, 8, 0", "vm_lo:"]
        out += words[half:]
        out += [f"    .fill {512 - (len(words) - half)}, 8, 0", "vm_hi:",
                f"    .fill {512 - half}, 8, 0"]
        out += words[:half]
    else:
        out += ["    .align 3", "buf:"] + words
    print("\n".join(out))


if __name__ == "__main__":
    main()
