// The little of libc riscv-tests' benchmarks use, for a toolchain without
// one (bmark.c defines it).
#pragma once
int printf(const char *fmt, ...);
