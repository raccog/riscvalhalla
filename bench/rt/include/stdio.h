// The benchmarks' libc is bench/rt/rt.c; these headers come first, so no
// newlib is needed (the Homebrew toolchain has none).
#pragma once
int printf(const char *fmt, ...);
