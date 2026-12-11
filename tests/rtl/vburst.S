# Directed test: unit-stride vector loads and stores that the vector unit
# runs as bursts, a doubleword per access (rtl/vpu.sv), in the shapes that
# leave the fast path: bases at every misalignment, runs that cross a page
# (each crossing doubleword goes back to the vector unit, element by
# element), vstart partway into a doubleword, masks with doublewords of no
# active element, whole registers and masks, and a device, which a burst
# never touches as RAM. Runs in lockstep with Spike, which checks every
# register and store; the test itself checks only that it gets to the end.
#include "audit.h"

#define UART 0x10000000

    audit_start
    li    t0, MSTATUS_VS
    csrs  mstatus, t0

    # Fill both pages with a pattern.
    la    a0, pagea
    li    a1, 8192
    li    a2, 3
1:  sb    a2, 0(a0)
    addi  a2, a2, 13
    addi  a0, a0, 1
    addi  a1, a1, -1
    bnez  a1, 1b

    # Every misalignment, at every SEW, across the page boundary: loads,
    # then stores of what was loaded back across it, shifted by one.
    la    s0, pageb
    li    s1, 0                         # misalignment
2:  sub   a0, s0, s1
    addi  a0, a0, -40
    li    t0, 128
    vsetvli t1, t0, e8, m8, ta, ma
    vle8.v  v8, (a0)
    addi  a1, a0, 1
    vse8.v  v8, (a1)
    li    t0, 37
    vsetvli t1, t0, e16, m8, ta, ma
    vle16.v v16, (a0)
    vse16.v v16, (a1)
    li    t0, 13
    vsetvli t1, t0, e32, m4, ta, ma
    vle32.v v8, (a0)
    vse32.v v8, (a1)
    li    t0, 7
    vsetvli t1, t0, e64, m2, ta, ma
    vle64.v v4, (a0)
    vse64.v v4, (a1)
    addi  s1, s1, 1
    li    t0, 9
    bne   s1, t0, 2b

    # vstart partway into a doubleword (the start of a load or store
    # resumed after a trap).
    la    a0, pagea
    addi  a0, a0, 100
    li    t0, 64
    vsetvli t1, t0, e8, m4, tu, mu
    csrwi vstart, 3
    vle8.v  v12, (a0)
    csrwi vstart, 13
    vse8.v  v12, (a0)
    li    t0, 20
    vsetvli t1, t0, e32, m8, tu, mu
    csrwi vstart, 5
    vle32.v v16, (a0)

    # Masked loads: v0 with whole doublewords off, and odd bits.
    li    t0, 0x00ff00000000a5c3
    li    t1, 0xf0f0f0f000000000
    la    a1, scratch
    sd    t0, 0(a1)
    sd    t1, 8(a1)
    li    t0, 128
    vsetvli t1, t0, e8, m1, tu, mu
    vle8.v  v0, (a1)
    vsetvli t1, t0, e8, m8, tu, mu
    vle8.v  v8, (a0), v0.t
    li    t0, 32
    vsetvli t1, t0, e16, m4, tu, mu
    vle16.v v20, (a0), v0.t
    li    t0, 16
    vsetvli t1, t0, e64, m8, tu, mu
    addi  a2, s0, -20
    vle64.v v16, (a2), v0.t             # across the page boundary
    vle64ff.v v24, (a2), v0.t

    # A masked store is not a burst; an unmasked one after it is.
    vse64.v v16, (a2), v0.t
    vse64.v v24, (a2)

    # Whole registers and masks, misaligned and across the page.
    addi  a2, s0, -77
    vl8re8.v  v8, (a2)
    vs8r.v    v8, (a0)
    vl2re32.v v2, (a2)
    vs2r.v    v2, (a2)
    li    t0, 100
    vsetvli t1, t0, e8, m8, ta, ma
    vlm.v     v1, (a2)
    vsm.v     v1, (a0)

    # A device: the UART's line and modem status registers, read as one
    # run; a burst goes element by element there.
    li    a2, UART + 5
    li    t0, 2
    vsetvli t1, t0, e8, m1, ta, ma
    vle8.v  v3, (a2)

    # vl = 0 and vstart past vl do nothing.
    vsetivli t1, 0, e8, m1, ta, ma
    vle8.v  v3, (a0)
    vse8.v  v3, (a0)
    li    t0, 4
    vsetvli t1, t0, e8, m1, ta, ma
    csrwi vstart, 6
    vle8.v  v3, (a0)
    csrwi vstart, 0

    pass

irq_hook:
    mret

    audit_tail

    .data
    .align 3
scratch: .zero 16
    .align 12
pagea:  .zero 4096
pageb:  .zero 4096
