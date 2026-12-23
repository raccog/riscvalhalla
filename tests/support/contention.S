# Three harts at once: every way that programs use to share memory, checked by the
# program where a wrong value could go unnoticed. tests/coherence.rs has the
# assembled words and checks the counters at the end.
#
#   riscv64-elf-gcc -march=rv64ima_zicsr_zifencei -mabi=lp64 -nostdlib -Ttext=0x80000000 \
#       contention.S -o c.elf && riscv64-elf-objcopy -O binary c.elf c.bin
.equ ROUNDS, 60
.globl _start
_start:
    csrr s0, mhartid
    lui  s1, 0x80010
    slli s1, s1, 32
    srli s1, s1, 32         # shared data
    li   s2, ROUNDS
    li   s3, 1
    li   s11, 3
1:
    # Two counters in one line, by AMO and by LR/SC.
    amoadd.d zero, s3, (s1)
    addi t0, s1, 8
2:  lr.w t1, (t0)
    addi t1, t1, 1
    sc.w t2, t1, (t0)
    bnez t2, 2b

    # A lock, and counters under it, one beside the lock and one elsewhere.
    addi t0, s1, 64
3:  amoswap.w.aq t1, s3, (t0)
    bnez t1, 3b
    ld   t1, 8(t0)
    ld   t2, 1024(t0)
    bne  t1, t2, fail
    addi t1, t1, 1
    sd   t1, 8(t0)
    sd   t1, 1024(t0)
    fence rw, w
    sw   zero, (t0)

    # A byte of its own in a line that all write to.
    addi t0, s1, 128
    add  t0, t0, s0
    lbu  t1, (t0)
    addi t1, t1, 1
    sb   t1, (t0)

    # Hart 0 changes the code of `patched`; then all run it.
    addi t0, s1, 192        # the round that `patched` is for
    addi t3, s1, 256        # how many have run it
    bnez s0, 5f
    slli t1, s2, 20
    lui  t2, 0x00000
    addi t2, t2, 0x513      # li a0, 0
    or   t1, t1, t2
    la   t2, patched
    sw   t1, (t2)
    fence w, w
    sw   s2, (t0)
5:  lw   t1, (t0)
    bne  t1, s2, 5b
    fence r, r
    fence.i
    jal  patched
    bne  a0, s2, fail
    amoadd.w zero, s3, (t3)
    # All must be done before the next change.
    sub  t4, s3, s2
    addi t4, t4, ROUNDS
    mul  t4, t4, s11
6:  lw   t1, (t3)
    bne  t1, t4, 6b

    addi s2, s2, -1
    bnez s2, 1b
    j    done
fail:
    addi t0, s1, 384
    amoadd.w zero, s3, (t0)
done:
    addi t0, s1, 320
    amoadd.w zero, s3, (t0)
7:  j 7b
    .balign 64
patched:
    li   a0, 0
    ret
