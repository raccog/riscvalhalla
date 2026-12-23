# Page-table walks for speculative fetches, in the middle of contended AMOs. The
# program goes round more pages than the TLB holds, with an AMO on each, and keeps
# writing to the page tables so that the other harts' walks miss in their caches.
# tests/coherence.rs has the assembled words, and makes the tables.
#
#   riscv64-elf-gcc -march=rv64ima_zicsr_zifencei -mabi=lp64 -nostdlib -Ttext=0x80000000 \
#       walks.S -o w.elf && riscv64-elf-objcopy -O binary w.elf w.bin
.globl _start
_start:
    csrr s0, mhartid
    lui  s1, 0x80010
    slli s1, s1, 32
    srli s1, s1, 32         # shared data
    li   s3, 1
    li   s2, 500            # pages to visit
    li   s5, 0              # the page now
    lui  s6, 0x4
    add  s6, s6, s1         # the last-level table
    slli s4, s0, 6
    li   t0, 1
    slli t0, t0, 63
    lui  t1, 0x80012        # the root table
    slli t1, t1, 32
    srli t1, t1, 44
    or   t0, t0, t1
    csrw satp, t0
    sfence.vma
    lui  t0, 0x1
    addi t0, t0, -2048
    csrs mstatus, t0        # MPP = S
    lui  t0, 0x40000        # where the pages are
    csrw mepc, t0
    mret

    .balign 128
page:                       # copied to each
    add  t1, s6, s4
    ld   t2, (t1)
    sd   t2, (t1)           # no change, but the line is taken from the others
    addi s4, s4, 64
    andi s4, s4, 0x1ff
    addi s2, s2, -1
    # Near enough to the jump for the next page to be fetched meanwhile.
    amoadd.d zero, s3, (s1)
    beqz s2, 1f
    addi s5, s5, 1
    andi s5, s5, 63
    beqz s5, 2f
    j    page + 0x1000      # the next page
2:  lui  t0, 0x40000
    jr   t0
1:  addi t0, s1, 64
    amoadd.d zero, s3, (t0)
3:  j 3b
