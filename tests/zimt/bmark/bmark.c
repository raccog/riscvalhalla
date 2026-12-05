// riscv-tests' benchmarks (riscv-tests/benchmarks) on the Zimt runtime:
// each is built with its main renamed bench_main and run BMARK_REPS times
// in U-mode, where with --zimt (satp Bare) every access not based on sp is
// tag-checked against untagged memory. They use no tags themselves, so
// what they show is the cost of the checks alone: tag-table reads per
// access, and the simulator's speed. setStats brackets each run's timed
// region; its instructions are summed and printed.
#include <stdarg.h>

#include "../rt.h"
#include "string.h"

#ifndef BMARK_REPS
#define BMARK_REPS 1
#endif

int bench_main(int argc, char **argv);

static uint64_t region_start, region_instrs;

void setStats(int enable) {
    if (enable) region_start = rdinstret();
    else region_instrs += rdinstret() - region_start;
}

// The benchmarks' printf goes nowhere: their reports are in mcycle terms
// that mean nothing here.
int printf(const char *fmt, ...) {
    (void)fmt;
    return 0;
}

int strcmp(const char *a, const char *b) {
    while (*a && *a == *b) ++a, ++b;
    return (unsigned char)*a - (unsigned char)*b;
}

char *strcpy(char *d, const char *s) {
    char *r = d;
    while ((*d++ = *s++)) {}
    return r;
}

int main(void) {
    put_str(GENTAG() ? BMARK_NAME ": tagging on\n" : BMARK_NAME ": tagging off\n");
    // Only the first run's answer counts: some sort their input in place.
    int failed = bench_main(0, 0);
    for (int i = 1; i < BMARK_REPS; ++i) bench_main(0, 0);
    put_str(BMARK_NAME ": ");
    put_dec(BMARK_REPS);
    put_str(" runs, ");
    put_dec(region_instrs);
    put_str(" instructions timed, ");
    put_str(failed ? "verify FAILED\n" : "verified\n");
    return failed;
}
