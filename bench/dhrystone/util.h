// Stands in for riscv-tests' benchmarks/common/util.h: what Dhrystone uses.
#ifndef __UTIL_H
#define __UTIL_H
extern void setStats(int enable);
#define read_csr(reg) ({ unsigned long __tmp; \
  asm volatile ("csrr %0, " #reg : "=r"(__tmp)); __tmp; })
#endif
