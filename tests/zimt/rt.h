// A small runtime for bare-metal Zimt programs run by simulate (--zimt,
// --ram 8): M-mode turns on pointer masking (PMLEN 7) and Zimt's 4-bit tags
// for U-mode with satp Bare, so that every regular U-mode access not based
// on sp is tag-checked, puts the tag table at the top of RAM and runs main
// in U-mode. Without --zimt the same program runs untagged: gentag gives 0
// and settag stores nothing.
#pragma once

#include <stddef.h>
#include <stdint.h>

// RAM as simulate --ram 8 gives it, and Svatag's table for all of it at
// its top: svittu + (addr >> 5) is the byte holding addr's tag.
#define RAM_BASE 0x80000000ul
#define RAM_SIZE (8ul << 20)
#define TAG_TABLE (RAM_BASE + RAM_SIZE - (RAM_SIZE >> 5))
#define SVITTU_VALUE (TAG_TABLE - (RAM_BASE >> 5))
#define HEAP_END (TAG_TABLE - 0x10000)

// Zimt's instructions, as .insn: MOP.RR.0 and MOP.RR.1 (funct7 0x41 and
// 0x43) with the 4-bit immediate where rs2 goes.
#define ZIMT_STR(x) #x
#define GENTAG()                                                              \
    ({                                                                        \
        uint64_t _t;                                                          \
        asm volatile(".insn r 0x73, 4, 0x43, %0, x0, x0" : "=r"(_t));         \
        _t;                                                                   \
    })
#define ADDTAG(p, imm)                                                        \
    ({                                                                        \
        uint64_t _r;                                                          \
        asm volatile(".insn r 0x73, 4, 0x43, %0, %1, x" ZIMT_STR(imm)         \
                     : "=r"(_r) : "r"(p));                                    \
        _r;                                                                   \
    })
// Tags chunks 0..n (n + 1 of them) from p's chunk with p's tag.
#define SETTAG(p, n)                                                          \
    asm volatile(".insn r 0x73, 4, 0x41, x0, %0, x" ZIMT_STR(n) :: "r"(p) : "memory")
#define CHECKTAG(p, n)                                                        \
    asm volatile(".insn r 0x73, 4, 0x43, x0, %0, x" ZIMT_STR(n) :: "r"(p) : "memory")

static inline uint64_t pointer_tag(const void *p) { return (uintptr_t)p >> 60; }
static inline void *with_tag(const void *p, uint64_t tag) {
    return (void *)(((uintptr_t)p & ~(0xful << 60)) | (tag << 60));
}

// Tags [p, p + len) (p 16-byte aligned, len a multiple of 16) with p's tag.
void settag_range(void *p, size_t len);

// U-mode services (ECALLs to M-mode).
void put_str(const char *s);
void put_dec(uint64_t n);
void put_hex(uint64_t n);
_Noreturn void exit_with(int code);

// What M-mode saw of tag-check faults (software-check exceptions with
// tval 4): each one is counted and skipped, its destination left alone.
extern volatile uint64_t tag_faults;
extern volatile uint64_t last_fault_pc;

static inline uint64_t rdinstret(void) {
    uint64_t n;
    asm volatile("rdinstret %0" : "=r"(n));
    return n;
}

void *memset(void *d, int c, size_t n);
void *memcpy(void *d, const void *s, size_t n);
