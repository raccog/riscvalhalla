# Goes round more pages than the first-level TLBs hold and changes their PTEs, with every
# kind of SFENCE.VMA, and with none where a PTE only comes to allow more. The second-level
# TLB must not bring back what was there before. In lockstep, every load is checked; at the
# end s11 is 1.
.option norelax
.equ PAGES, 64
.equ POINTER, 0x1
.equ RX, 0xcb           # D, A, X, R, V
.equ RWX, 0xcf
.equ G, 0x20

_start:
  la t0, trap
  csrw mtvec, t0
  li s0, 0x80100000     # what is mapped
  li s1, 0x80012000     # the last-level table of address space 1
  li s2, 0x80022000     # and of 2
  li s3, 0x40000000     # where it is mapped

  # Each page has its number, and a function that returns.
  li t0, 0
  mv t1, s0
  li t2, 0x8082
1:
  sd t0, 0(t1)
  sd t2, 8(t1)
  li t3, 0x1000
  add t1, t1, t3
  addi t0, t0, 1
  li t3, PAGES
  bne t0, t3, 1b
  fence.i

.macro tables root, id
  li t0, \root
  li t1, (\root + 0x1000) >> 2 | POINTER
  sd t1, 8(t0)
  li t1, 0x80000000 >> 2 | RWX | G
  sd t1, 16(t0)
  li t0, \root + 0x1000
  li t1, (\root + 0x2000) >> 2 | POINTER
  sd t1, 0(t0)
  li s\id, 8 << 60 | (\id - 4) << 44 | \root >> 12
.endm
  tables 0x80010000, 5
  tables 0x80020000, 6
  li s7, 8 << 60 | 3 << 44 | 0x80010000 >> 12   # the tables of 1 again
  li s10, 2             # rounds

  li t0, 0x1000         # MPP = S
  csrc mstatus, t0
  li t0, 0x0800
  csrs mstatus, t0
  la t0, round
  csrw mepc, t0
  mret

# Maps all pages of the table at a0, with the flags in a1, to page number i ^ a2.
map:
  li t0, 0
1:
  xor t1, t0, a2
  slli t1, t1, 12
  add t1, t1, s0
  srli t1, t1, 2
  or t1, t1, a1
  slli t2, t0, 3
  add t2, t2, a0
  sd t1, 0(t2)
  addi t0, t0, 1
  li t1, PAGES
  bne t0, t1, 1b
  ret

# Loads from every page, and calls into it.
touch:
  mv s8, ra
  li s9, PAGES
  mv t3, s3
1:
  ld a3, 0(t3)
  addi t4, t3, 8
  jalr t4
  li t4, 0x1000
  add t3, t3, t4
  addi s9, s9, -1
  bnez s9, 1b
  mv ra, s8
  ret

.macro remap table, flags, change
  mv a0, \table
  li a1, \flags
  li a2, \change
  call map
.endm

# One fence for each page.
.macro fence_pages id
  li t0, PAGES
  mv t1, s3
  li t2, 0x1000
1:
  sfence.vma t1, \id
  add t1, t1, t2
  addi t0, t0, -1
  bnez t0, 1b
.endm

round:
  li a4, 1
  li a5, 2
  remap s1, RWX, 0
  remap s2, RWX, 63
  csrw satp, s5
  sfence.vma
  call touch
  call touch
  csrw satp, s6         # with entries of 1 still there
  call touch
  csrw satp, s5
  call touch

  remap s1, RWX, 5
  fence_pages zero
  call touch
  call touch
  remap s1, RWX, 9
  fence_pages a4
  call touch
  csrw satp, s6
  call touch
  remap s2, RWX, 17
  sfence.vma zero, a5
  call touch
  call touch
  remap s2, RWX, 33
  sfence.vma
  call touch
  csrw satp, s5
  call touch

  # Fewer rights, with a fence, and more without.
  remap s1, RX, 9
  sfence.vma
  call touch
  call touch
  remap s1, RWX, 9
  li t0, PAGES
  mv t1, s3
  li t2, 0x1000
1:
  ld t3, 0(t1)
  sd t3, 0(t1)
  add t1, t1, t2
  addi t0, t0, -1
  bnez t0, 1b
  call touch

  # Global pages stay from one address space to another.
  remap s1, RWX | G, 3
  sfence.vma
  call touch
  csrw satp, s7
  call touch
  remap s1, RWX | G, 12
  fence_pages zero
  call touch
  csrw satp, s5
  call touch

  # One page of 2 MiB in place of all of them, and back.
  li t0, 0x80011000
  li t1, 0x80000000 >> 2 | RWX
  sd t1, 0(t0)
  sfence.vma
  li t1, 0x40100000
  ld a3, 0(t1)
  ld a3, 0(s3)
  li t1, 0x80012000 >> 2 | POINTER
  sd t1, 0(t0)
  sfence.vma
  call touch

  addi s10, s10, -1
  bnez s10, round
  li s11, 1
  j .

.balign 4
trap:
  li s11, 2
  j .
