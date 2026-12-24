# Runs the integer instructions of Zkt that the core has, on operands of all kinds, and
# leaves in s2 a bit for any difference in cycles. The first 8 rounds warm the caches up.
.option norelax
_start:
  la s0, table
  li s2, 0
  li s3, 16         # rounds
round:
  ld a0, 0(s0)
  ld a1, 8(s0)
  addi s0, s0, 16
  fence
  csrr s4, mcycle
.macro each ops:vararg
  .irp op, \ops
  \op a2, a0, a1
  \op a2, a1, a2
  .endr
.endm
  each add, sub, sll, srl, sra, slt, sltu, xor, or, and
  each addw, subw, sllw, srlw, sraw
  each mul, mulh, mulhsu, mulhu, mulw
  each andn, orn, xnor, rol, ror, rolw, rorw
  each czero.eqz, czero.nez, min, max, bset, bext, sh1add
  rev8 a2, a0
  cpop a2, a0
  clz a2, a1
  addi a2, a0, 1
  slti a2, a0, 1
  sltiu a2, a0, 1
  srai a2, a0, 3
  rori a2, a0, 3
  c.not a1
  c.mul a1, a0
  csrr s5, mcycle
  sub s5, s5, s4
  li t0, 8
  bgtu s3, t0, 2f
  beq s3, t0, 1f
  sub s6, s5, s7
  or s2, s2, s6     # any that differs from the first
1:
  mv s7, s5
2:
  addi s3, s3, -1
  bnez s3, round
  j .
.balign 8
table:
.rept 2
  .dword 0, 0
  .dword -1, -1
  .dword 0x8000000000000000, 63
  .dword 1, -1
  .dword 0x7fffffff, 0x80000000
  .dword 3, 32
  .dword 0x123456789abcdef0, 0xfedcba9876543210
  .dword -1, 0
.endr
