// Stands in for riscv-tests' env/encoding.h when its benchmarks are built
// for the Zimt runtime (bmark.c): they run in U-mode there, where mcycle
// and minstret are cycle and instret.
#pragma once

#define read_csr(reg) bmark_csr_##reg()

static inline unsigned long bmark_csr_mcycle(void) {
    unsigned long v;
    asm volatile("rdcycle %0" : "=r"(v));
    return v;
}
static inline unsigned long bmark_csr_minstret(void) {
    unsigned long v;
    asm volatile("rdinstret %0" : "=r"(v));
    return v;
}
