// riscv-hyp-tests' platform.h for the Nexys A7 (make board-tests): its
// 128 MiB of DDR2. The suite asks for 256 MiB and keeps its test pages in
// the top half, so here they start at 64 MiB; the build relaxes its
// 256 MiB check to match.
#ifndef PLATFORM_H
#define PLATFORM_H
#define MEM_BASE    (0x80000000)
#define MEM_SIZE    (0x08000000)
#endif
