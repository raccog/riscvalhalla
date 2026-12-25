# A small driver for the virtio disk. It reads each sector of the first half, inverts it and
# writes that to the second half, one request at a time, and sleeps until the interrupt for
# each. Then it checks that a sector past the end is refused, and powers off. If something is
# wrong, the exit code is the number of the check that failed.
.option norelax
.equ DISK, 0x10001000
.equ PLIC, 0x0c000000
.equ SYSCON, 0x00100000
.equ DISK_IRQ, 1
.equ SEI, 1 << 9
.equ QUEUE, 4           # few, so that the rings wrap many times
.equ DESC, 0x80010000
.equ AVAIL, 0x80011000
.equ USED, 0x80012000
.equ HEADER, 0x80013000
.equ STATUS, 0x80013010
.equ LOW, 0x80014000    # the data is in two parts, not next to each other
.equ HIGH, 0x80015000

.macro check number, a, b
  li a7, \number
  bne \a, \b, fail
.endm

_start:
  li t0, SEI
  csrw mideleg, t0
  csrw medeleg, zero
  la t0, fail_trap
  csrw mtvec, t0
  la t0, interrupt
  csrw stvec, t0
  li t0, 3 << 11
  csrc mstatus, t0
  li t0, 1 << 11
  csrs mstatus, t0
  la t0, supervisor
  csrw mepc, t0
  mret

supervisor:
  li s0, DISK
  li s1, 0              # requests made
  li s2, 0              # interrupts taken
  li s3, USED

  # The disk's interrupt, for supervisor mode of hart 0.
  li t0, PLIC
  li t1, 1
  sw t1, 4 * DISK_IRQ(t0)
  li t0, PLIC + 0x2080
  li t1, 1 << DISK_IRQ
  sw t1, 0(t0)
  li s4, PLIC + 0x201000
  sw zero, 0(s4)
  li t0, SEI
  csrw sie, t0

  lw t0, 0x000(s0)      # magic
  li t1, 0x74726976
  check 1, t0, t1
  lw t0, 0x004(s0)      # version
  li t1, 2
  check 2, t0, t1
  lw t0, 0x008(s0)      # a block device
  check 3, t0, t1

  sw zero, 0x070(s0)    # reset, then acknowledge and driver
  li t0, 3
  sw t0, 0x070(s0)
  li t0, 1              # VIRTIO_F_VERSION_1 is bit 32
  sw t0, 0x014(s0)
  lw t1, 0x010(s0)
  andi t1, t1, 1
  check 4, t1, t0
  sw t0, 0x024(s0)
  sw t0, 0x020(s0)
  li t0, 11             # features ok
  sw t0, 0x070(s0)
  lw t1, 0x070(s0)
  check 5, t1, t0

  sw zero, 0x030(s0)    # queue 0
  li t0, QUEUE
  lw t1, 0x034(s0)
  li a7, 6
  bltu t1, t0, fail
  sw t0, 0x038(s0)
  li t0, DESC
  sw t0, 0x080(s0)
  sw zero, 0x084(s0)
  li t0, AVAIL
  sw t0, 0x090(s0)
  sw zero, 0x094(s0)
  li t0, USED
  sw t0, 0x0a0(s0)
  sw zero, 0x0a4(s0)
  li t0, 1
  sw t0, 0x044(s0)
  li t0, 15             # driver ok
  sw t0, 0x070(s0)

  # The descriptors: the header, two parts of data and the status. Their flags for the
  # data change with the direction.
  li t0, DESC
  li t1, HEADER
  sd t1, 0(t0)
  li t1, 16 | 1 << 32 | 1 << 48
  sd t1, 8(t0)
  li t1, LOW
  sd t1, 16(t0)
  li t1, HIGH
  sd t1, 32(t0)
  li t1, STATUS
  sd t1, 48(t0)
  li t1, 1 | 2 << 32
  sd t1, 56(t0)

  # A device that does not wrap reads these heads, which there is no descriptor for.
  li t0, AVAIL + 4 + 2 * QUEUE
  li t1, AVAIL + 0x1000
  li t2, -1
1:
  sh t2, 0(t0)
  addi t0, t0, 2
  bne t0, t1, 1b

  lw s5, 0x100(s0)      # capacity in sectors
  li a7, 7
  beqz s5, fail
  srli s5, s5, 1
  li s6, 0              # sector
copy:
  li a0, 0
  mv a1, s6
  call request
  check 8, a0, zero
  li t0, 513            # what the device wrote: the data and the status
  check 9, a1, t0

  li t0, LOW
  li t1, HIGH
  li t2, 32
1:
  ld t3, 0(t0)
  not t3, t3
  sd t3, 0(t0)
  ld t3, 0(t1)
  not t3, t3
  sd t3, 0(t1)
  addi t0, t0, 8
  addi t1, t1, 8
  addi t2, t2, -1
  bnez t2, 1b

  li a0, 1
  add a1, s6, s5
  call request
  check 10, a0, zero
  li t0, 1
  check 11, a1, t0
  addi s6, s6, 1
  bne s6, s5, copy

  li a0, 0              # one past the end
  slli a1, s5, 1
  call request
  li t0, 1              # an I/O error
  check 12, a0, t0
  check 13, s1, s2

  li t0, SYSCON
  li t1, 0x5555
  sw t1, 0(t0)
  j .

# Reads (a0 = 0) or writes (a0 = 1) sector a1. Returns the status in a0 and the length in
# the used ring in a1.
request:
  li t0, HEADER
  sd a0, 0(t0)
  sd a1, 8(t0)
  li t0, STATUS
  li t1, 0xff
  sb t1, 0(t0)

  li t1, 256 | 1 << 32  # the device reads the data, or writes it
  bnez a0, 1f
  li t1, 256 | 3 << 32
1:
  li t0, DESC
  li t2, 2 << 48
  or t2, t1, t2
  sd t2, 24(t0)
  li t2, 3 << 48
  or t2, t1, t2
  sd t2, 40(t0)

  li t0, AVAIL
  andi t1, s1, QUEUE - 1
  slli t1, t1, 1
  add t1, t0, t1
  sh zero, 4(t1)
  andi t1, s1, QUEUE - 1        # nothing left of the last time round
  slli t1, t1, 3
  add t1, s3, t1
  li t2, -1
  sd t2, 4(t1)
  addi s1, s1, 1
  fence
  sh s1, 2(t0)
  fence
  sw zero, 0x050(s0)

  # Interrupts are off but for the moment after the WFI, so none can come before it.
2:
  beq s2, s1, 3f
  wfi
  csrsi sstatus, 2
  csrci sstatus, 2
  j 2b
3:
  lhu t0, 2(s3)
  check 14, t0, s1
  addi t0, s1, -1
  andi t0, t0, QUEUE - 1
  slli t0, t0, 3
  add t0, s3, t0
  lw t1, 4(t0)
  check 15, t1, zero
  lw a1, 8(t0)
  li t0, STATUS
  lbu a0, 0(t0)
  ret

.balign 4
interrupt:
  csrr t3, scause
  li t4, 1 << 63 | 9
  check 16, t3, t4
  lw t3, 4(s4)          # claim
  li t4, DISK_IRQ
  check 17, t3, t4
  lw t4, 0x060(s0)
  sw t4, 0x064(s0)
  sw t3, 4(s4)          # complete
  addi s2, s2, 1
  sret

.balign 4
fail_trap:
  li a7, 18
fail:
  li t0, SYSCON
  slli t1, a7, 16
  li t2, 0x3333
  or t1, t1, t2
  sw t1, 0(t0)
  j .
