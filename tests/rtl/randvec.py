#!/usr/bin/env python3
"""Writes a random test of the RTL core's vector unit (V, Zvfhmin, Zvbb,
Zvkb), as assembly.

    tests/rtl/randvec.py [--seed N] [--count N] > randvec.S

Like randops.py it checks nothing itself: it runs in lockstep with Spike,
which compares every step's registers (x, f and v), CSRs and stores. The
arch suite covers each instruction on its own, at every SEW and LMUL, but
not vector FP (there is no group for it here) nor the rules around the
instructions; this is for those:

- Instructions are words picked from every funct6 the unit decodes (and
  now and then any funct6 at all), with random vm, registers and widths,
  so that the legality rules (alignment, overlap, widening limits, SEW
  that an op refuses) are hit as often as the operations. One that is
  illegal traps, and the handler steps over it.
- vtype changes often, through all three vset forms and reserved values
  (vill, and then everything traps until the next good vset), with AVLs
  above, at and below VLMAX, and rd = rs1 = x0 (which keeps vl).
- The vector registers start, and are reloaded now and then, with FP edge
  values at every width (zeros, infinities, quiet and signaling NaNs,
  subnormals, NaN-boxing gone wrong) and integer ones; the f registers
  likewise, and frm, vxrm and vstart are set at random now and then (a
  nonzero vstart makes the next arithmetic instruction illegal, and a load
  or store start there).
- Loads and stores of every kind go to a buffer, through s0; indexed ones
  read their offsets from v24-v31, reloaded first from a table of small
  numbers so they stay in it.
- At the end, U-mode runs fault-only-first loads and plain loads and
  stores that cross into memory PMP denies it, so that a fault comes at
  element 0, at a later element (vl is cut), and mid-instruction (vstart
  is left at the element), and then vector instructions with VS Off.
"""

import argparse
import random

OPV = 0x57
LOADFP, STOREFP = 0x07, 0x27

# funct6 the unit decodes, by funct3 group.
OPI = [0b000000, 0b000010, 0b000011, 0b000100, 0b000101, 0b000110, 0b000111,
       0b001001, 0b001010, 0b001011, 0b001100, 0b001110, 0b001111,
       0b010000, 0b010001, 0b010010, 0b010011, 0b010100, 0b010101, 0b010111,
       0b011000, 0b011001, 0b011010, 0b011011, 0b011100, 0b011101, 0b011110, 0b011111,
       0b100000, 0b100001, 0b100010, 0b100011, 0b100101, 0b100111,
       0b101000, 0b101001, 0b101010, 0b101011, 0b101100, 0b101101, 0b101110, 0b101111,
       0b110000, 0b110001, 0b110101]
OPM = list(range(0b000000, 0b001100)) + [0b001110, 0b001111, 0b010000, 0b010010, 0b010100, 0b010111] \
    + list(range(0b011000, 0b101000)) + [0b101001, 0b101011, 0b101101, 0b101111] \
    + list(range(0b110000, 0b111000)) + [0b111000, 0b111010, 0b111011, 0b111100, 0b111101, 0b111110, 0b111111]
OPF = [0b000000, 0b000001, 0b000010, 0b000011, 0b000100, 0b000101, 0b000110, 0b000111,
       0b001000, 0b001001, 0b001010, 0b001110, 0b001111, 0b010000, 0b010010, 0b010011, 0b010111,
       0b011000, 0b011001, 0b011011, 0b011100, 0b011101, 0b011111,
       0b100000, 0b100001, 0b100100, 0b100111] + list(range(0b101000, 0b110000)) \
    + [0b110000, 0b110001, 0b110010, 0b110011, 0b110100, 0b110110, 0b111000,
       0b111100, 0b111101, 0b111110, 0b111111]
# The vs1 selectors of the unary groups.
MUNARY0 = [0b00010, 0b00011, 0b00100, 0b00101, 0b00110, 0b00111,
           0b01000, 0b01001, 0b01010, 0b01100, 0b01101, 0b01110]       # vzext/vsext, Zvbb
MUNARY1 = [0b00001, 0b00010, 0b00011, 0b10000, 0b10001]                 # vmsbf.. viota vid
MWXUNARY = [0b00000, 0b10000, 0b10001]                                  # vmv.x.s vcpop vfirst
FUNARY0 = list(range(0, 8)) + list(range(8, 16)) + list(range(16, 24))  # conversions
FUNARY1 = [0b00000, 0b00100, 0b00101, 0b10000]                          # sqrt rsqrt7 rec7 class

D_EDGE = [0x0000000000000000, 0x8000000000000000, 0x3FF0000000000000, 0xBFF0000000000000,
          0x7FF0000000000000, 0xFFF0000000000000, 0x7FF8000000000000, 0x7FF4000000000000,
          0x0000000000000001, 0x000FFFFFFFFFFFFF, 0x0010000000000000, 0x7FEFFFFFFFFFFFFF,
          0x3FF8000000000000, 0x400921FB54442D18, 0xC1E0000000000000, 0x43E0000000000000,
          0x47EFFFFFE0000000, 0x3810000000000000, 0x36A0000000000000, 0x8008000000000000]
S_EDGE = [0x00000000, 0x80000000, 0x3F800000, 0xBF800000, 0x7F800000, 0xFF800000,
          0x7FC00000, 0x7FA00000, 0x00000001, 0x007FFFFF, 0x00800000, 0x7F7FFFFF,
          0x3FC00000, 0x40490FDB, 0xCF000000, 0x4F000000, 0x477FE000, 0x387FC000, 0x33800000,
          0x80400000, 0x00200000, 0x00100000]
H_EDGE = [0x0000, 0x8000, 0x3C00, 0xBC00, 0x7C00, 0xFC00, 0x7E00, 0x7D00, 0x0001, 0x03FF,
          0x0400, 0x7BFF, 0x3E00, 0x4248, 0xF800, 0x7800]
I_EDGE = [0, 1, 2, 0x7F, 0x80, 0xFF, 0x7FFF, 0x8000, 0xFFFF, 0x7FFFFFFF, 0x80000000,
          0xFFFFFFFF, 0x7FFFFFFFFFFFFFFF, 0x8000000000000000, 0xFFFFFFFFFFFFFFFF, 3, 5, 63, 64, 65]


def opv(f6, vm, vs2, vs1, f3, vd):
    return (f6 << 26) | (vm << 25) | (vs2 << 20) | (vs1 << 15) | (f3 << 12) | (vd << 7) | OPV


def vmem(store, nf, mop, vm, rs2, rs1, width, vd, mew=0):
    return ((nf - 1) << 29) | (mew << 28) | (mop << 26) | (vm << 25) | (rs2 << 20) | (rs1 << 15) \
        | (width << 12) | (vd << 7) | (STOREFP if store else LOADFP)


class Gen:
    def __init__(self, seed):
        self.r = random.Random(seed)
        self.out = []

    def emit(self, s):
        self.out.append(s)

    def word(self, w, note=''):
        self.emit(f'    .word 0x{w:08x}' + (f'    # {note}' if note else ''))

    def lane(self):
        r = self.r
        k = r.randrange(6)
        if k == 0:
            return r.choice(D_EDGE)
        if k == 1:
            return r.choice(S_EDGE) | (r.choice(S_EDGE) << 32)
        if k == 2:
            return sum(r.choice(H_EDGE) << (16 * i) for i in range(4))
        if k == 3:
            return r.choice(I_EDGE)
        if k == 4:
            return r.getrandbits(64)
        return sum(r.choice([0, 1, 0x7F, 0x80, 0xFF, r.getrandbits(8)]) << (8 * i) for i in range(8))

    def reg(self, lmul_hint=True):
        r = self.r
        if lmul_hint and r.random() < 0.7:
            return r.choice([0, 8, 16, 24, 2, 4, 6, 12, 20, 28, 1, 3, 9, 30])
        return r.randrange(32)

    def vset(self):
        r = self.r
        sew = r.choice([0, 0, 1, 1, 2, 2, 3, 3])
        lmul = r.choice([0, 1, 2, 3, 5, 6, 7, 0, 1])
        if r.random() < 0.04:
            lmul = 4                                    # reserved
        vt = lmul | (sew << 3) | (r.randrange(2) << 6) | (r.randrange(2) << 7)
        if r.random() < 0.03:
            vt |= 1 << r.choice([8, 9, 10])             # reserved bits
        if r.random() < 0.03:
            vt |= 4 << 3                                # SEW 128
        kind = r.randrange(10)
        rd = r.choice([10, 11, 12, 0])
        if kind < 6:
            rs1 = r.choice([0, 0, 13, 14])
            if rs1 == 13:
                self.emit(f'    li    a3, {r.choice([0, 1, 2, 3, 5, 7, 8, 15, 16, 17, 31, 32, 64, 127, 128, 200, -1])}')
            if rs1 == 14:
                self.emit(f'    li    a4, {r.randrange(0, 140)}')
            if rs1 == 0 and r.random() < 0.5:
                rd = 0
            self.word((vt & 0x7FF) << 20 | rs1 << 15 | 7 << 12 | rd << 7 | OPV, 'vsetvli')
        elif kind < 8:
            self.word(0b11 << 30 | (vt & 0x3FF) << 20 | r.randrange(32) << 15 | 7 << 12 | rd << 7 | OPV,
                      'vsetivli')
        else:
            self.emit(f'    li    a5, {vt}')
            self.emit(f'    li    a3, {r.choice([0, 1, 4, 16, 33, 1000])}')
            self.word(0b1000000 << 25 | 15 << 20 | 13 << 15 | 7 << 12 | rd << 7 | OPV, 'vsetvl')

    def arith(self):
        r = self.r
        f3 = r.choice([0, 1, 1, 2, 3, 4, 5, 5, 6])
        if r.random() < 0.03:
            f6 = r.randrange(64)
        else:
            f6 = r.choice(OPI if f3 in (0, 3, 4) else OPM if f3 in (2, 6) else OPF)
        vm = 1 if r.random() < 0.6 else 0
        vd, vs2, vs1 = self.reg(), self.reg(), self.reg()
        if f3 in (4, 6):
            vs1 = r.randrange(10, 18)               # a0-a7
        elif f3 == 5:
            vs1 = r.randrange(32)                   # f registers
        elif f3 == 3:
            vs1 = r.randrange(32)
        if f3 == 2 and f6 == 0b010010:
            vs1 = r.choice(MUNARY0)
        if f3 == 2 and f6 == 0b010100:
            vs1 = r.choice(MUNARY1)
            if vs1 == 0b10001:
                vs2 = 0
        if f3 == 2 and f6 == 0b010000:
            vs1 = r.choice(MWXUNARY)
            vd = r.randrange(10, 18)
        if f3 == 6 and f6 == 0b010000:
            vs2 = 0
        if f3 == 1 and f6 == 0b010010:
            vs1 = r.choice(FUNARY0)
        if f3 == 1 and f6 == 0b010011:
            vs1 = r.choice(FUNARY1)
        if f3 == 1 and f6 == 0b010000:
            vs1 = 0
            vd = r.randrange(32)
        if f3 == 5 and f6 == 0b010000:
            vs2 = 0
        if f6 == 0b010111 and vm == 1:
            vs2 = 0                                 # vmv.v.*
        if f3 == 3 and f6 == 0b100111:
            vs1 = r.choice([0, 1, 3, 7, 2])         # vmv<nr>r
            vm = 1
        # Where sail (and so the reference model, and the core) and Spike
        # part ways, stay out: a masked instruction reading v0 as a source
        # (sail: illegal), and a mask result over part of a wider source
        # group (Spike: illegal).
        if vm == 0:
            if vs2 == 0:
                vs2 = 8
            if vs1 == 0 and f3 in (0, 1, 2):
                vs1 = 16
        wred = (f3 == 0 and f6 in (0b110000, 0b110001)) or (f3 == 1 and f6 in (0b110001, 0b110011))
        gei16 = f3 == 0 and f6 == 0b001110
        while ((f3 == 2 and f6 == 0b010111) or wred or gei16) and \
                (vs1 // 8 == vs2 // 8 or (vm == 0 and vs1 == 0)):
            vs1 = (vs1 + 8) % 32                    # vcompress, widening reductions, vrgatherei16: sources of two EEWs apart
        maskdest = (f3 in (0, 3, 4) and f6 in (0b010001, 0b010011) or f6 >> 3 == 0b011) \
            and not (f3 in (2, 6)) or (f3 == 1 and f6 >> 3 == 0b011)
        if maskdest and vd != vs2:
            vd = (vs2 + 8 + r.randrange(8)) % 32
            if f3 in (0, 1) and vd // 8 == vs1 // 8:
                vd = (vd + 8) % 32
                if vd // 8 == vs2 // 8:
                    vd = (vd + 8) % 32
        self.word(opv(f6, vm, vs2, vs1, f3, vd))

    def mem(self):
        r = self.r
        store = r.random() < 0.4
        width = r.choice([0, 5, 6, 7])
        mop = r.choice([0, 0, 1, 2, 3])
        vm = 1 if r.random() < 0.6 else 0
        nf = r.choice([1, 1, 1, 2, 3, 4, 8])
        vd = self.reg()
        rs2 = 0
        mew = 1 if r.random() < 0.02 else 0
        if mop == 0:
            rs2 = r.choice([0, 0, 0, 0b01000, 0b01011, 0b10000, 0b00001])
            if rs2 == 0b01000:
                nf = r.choice([1, 2, 4, 8, 3])
                vm = 1
        if mop in (1, 3):
            self.emit('    vl8re64.v v24, (s4)')
            rs2 = r.randrange(24, 32)
        if mop == 2:
            rs2 = 18                                # s2: the stride
            self.emit(f'    li    s2, {r.choice([0, 1, 3, 8, 24, -8, -1, 16])}')
        if r.random() < 0.1:
            # 1 only: VLMAX is never below 2, and past it Spike and sail
            # part ways (sail: illegal; Spike: nothing to do).
            self.emit('    csrwi vstart, 1')
        if store and mop in (1, 3) and vd >= 16:
            vd -= 16                                # (sail: data and index of two EEWs apart)
        if vm == 0 and vd == 0:
            vd = 8                                  # (sail: a masked store of v0 is illegal)
        self.word(vmem(store, nf, mop, vm, rs2, 8, width, vd, mew))   # s0

    def misc(self):
        r = self.r
        k = r.randrange(6)
        if k == 0:
            self.emit(f'    csrwi frm, {r.choice([0, 1, 2, 3, 4, 4, 0, 5, 7])}')
        elif k == 1:
            self.emit(f'    csrwi vxrm, {r.randrange(4)}')
        elif k == 2:
            n = r.randrange(32)
            self.emit(f'    fld   f{n}, {8 * r.randrange(64)}(s5)')
        elif k == 3:
            n = r.randrange(32)
            self.emit(f'    flw   f{n}, {4 * r.randrange(128)}(s5)')
        elif k == 4:
            self.emit(f'    vl8re64.v v{r.choice([0, 8, 16])}, (s{r.choice([5, 6])})')
        else:
            self.emit(f'    csrr  a6, vcsr')
            self.emit(f'    csrwi vcsr, {r.randrange(8)}')

    def body(self, count):
        r = self.r
        for i in range(count):
            p = r.random()
            if p < 0.12:
                self.vset()
            elif p < 0.25:
                self.mem()
            elif p < 0.32:
                self.misc()
            else:
                self.arith()

    def tables(self):
        r = self.r
        self.emit('    .data')
        self.emit('    .align 6')
        self.emit('fptab:')
        for _ in range(128):
            self.emit(f'    .dword 0x{self.lane():016x}')
        self.emit('fptab2:')
        for _ in range(128):
            self.emit(f'    .dword 0x{self.lane():016x}')
        self.emit('idxtab:')
        for _ in range(128):
            self.emit(f'    .dword {r.randrange(0, 200)}')
        self.emit('    .align 12')
        self.emit('buf:')
        for _ in range(2048):
            self.emit(f'    .dword 0x{r.getrandbits(64):016x}')


PROLOGUE = """    .option norelax
    .option norvc
    .section .text.init
    .globl _start
_start:
    la    t0, handler
    csrw  mtvec, t0
    # PMP: U may use memory up to `limit` (code, tables, the buffer's
    # first page); everything else is M's alone.
    la    t0, limit
    srli  t0, t0, 2
    csrw  pmpaddr0, t0
    li    t0, 0x0f              # TOR, RWX
    csrw  pmpcfg0, t0

    # VS Off out of reset: every vector instruction and CSR is illegal.
    .word 0x0c0076d7            # vsetvli x13, x0, e8, m1
    vadd.vv v1, v2, v3
    vle8.v  v1, (sp)
    csrr  t1, vl
    csrr  t1, vtype
    csrr  t1, vlenb
    csrw  vstart, zero
    csrwi vxrm, 1
    csrr  t1, vcsr

    li    t0, (1 << 13) | (1 << 9)    # FS, VS Initial
    csrs  mstatus, t0
    csrr  t1, vtype             # vill, out of reset
    vadd.vv v1, v2, v3          # vill: illegal
    la    s0, buf + 4096
    la    s4, idxtab
    la    s5, fptab
    la    s6, fptab2
    vl8re64.v v0, (s5)
    vl8re64.v v8, (s6)
    vl8re64.v v16, (s5)
    vl8re64.v v24, (s4)
"""
for n in range(32):
    PROLOGUE += f'    fld   f{n}, {8 * n}(s5)\n'
for n, v in zip(range(10, 18), [0, 1, -1, 0x7F, 0x80000000, -2 ** 63, 3, 0x123456789ABCDEF]):
    PROLOGUE += f'    li    x{n}, {v}\n'

EPILOGUE = """
    # U-mode: accesses that run into memory it may not touch, at `limit`.
    csrw  vstart, zero
    la    s0, limit
    la    t0, 1f
    csrw  mepc, t0
    li    t0, 3 << 11
    csrc  mstatus, t0           # MPP = U
    la    s1, 2f
    mret
1:  vsetivli t0, 16, e8, m1, tu, mu
    addi  a0, s0, -16
    vle8ff.v v4, (a0)           # all 16 in reach
    csrr  t1, vl
    addi  a0, s0, -5
    vle8ff.v v5, (a0)           # element 5 faults: vl = 5
    csrr  t1, vl
    vsetivli t0, 16, e8, m1, tu, mu
    vle8ff.v v6, (s0)           # element 0 faults: traps
    addi  a0, s0, -6
    vle8.v v7, (a0)             # element 6 faults: vstart 6
    csrr  t1, vstart
    vse8.v v7, (a0)             # the store resumes there, and faults again
    csrr  t1, vstart
    csrw  vstart, zero
    vsetivli t0, 4, e64, m1, tu, mu
    addi  a0, s0, -12
    vle64ff.v v8, (a0)          # element 1 straddles the limit: vl = 1
    csrr  t1, vl
    vsetivli t0, 8, e32, m2, tu, mu
    addi  a0, s0, -16
    vlseg2e32ff.v v10, (a0)     # segment 2 faults: vl = 2
    csrr  t1, vl
    li    t2, 8
    vlse32.v v12, (a0), t2      # strided, element 2 faults
    csrr  t1, vstart
    csrw  vstart, zero
    vsetivli t0, 8, e8, m1, tu, mu
    vid.v v20
    li    t2, 12
    vadd.vx v20, v20, t2
    vluxei8.v v13, (a0), v20    # indexed, offsets 12 up: element 4 faults
    csrr  t1, vstart
    csrw  vstart, zero
    ecall
2:
    # VS Off again, with V's state in hand: all illegal, and the state kept.
    li    t0, 3 << 9
    csrc  mstatus, t0
    vadd.vv v1, v2, v3
    csrr  t1, vl
    vsetvli t0, zero, e8, m1, ta, ma
    li    t0, 1 << 9
    csrs  mstatus, t0
    csrr  t1, vl

    li    a0, 1
    la    t0, tohost
    sw    a0, 0(t0)
    sw    zero, 4(t0)
3:  j     3b

handler:
    csrr  t5, mcause
    li    t6, 8
    beq   t5, t6, from_user
    csrr  t5, mepc              # step over it
    addi  t5, t5, 4
    csrw  mepc, t5
    mret
from_user:
    csrw  mepc, s1
    li    t5, 3 << 11           # return to M
    csrs  mstatus, t5
    mret
"""

TAIL = """
    .align 12
    .dword 0
limit:
    .dword 0x1122334455667788
    .dword 0x99AABBCCDDEEFF00

    .section .tohost, "aw", @progbits
    .align 6
    .globl tohost
tohost: .dword 0
    .align 6
    .globl fromhost
fromhost: .dword 0
"""


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument('--seed', type=int, default=1)
    ap.add_argument('--count', type=int, default=3000)
    a = ap.parse_args()
    g = Gen(a.seed)
    print(f'# randvec.py --seed {a.seed} --count {a.count}')
    print(PROLOGUE)
    g.body(a.count)
    print('\n'.join(g.out))
    print(EPILOGUE)
    g.out = []
    g.tables()
    print('\n'.join(g.out))
    print(TAIL)


if __name__ == '__main__':
    main()
