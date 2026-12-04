#include "rt.h"

// The HTIF words simulate watches: tohost, and fromhost 64 bytes on.
volatile uint64_t tohost __attribute__((section(".tohost"), aligned(64)));
volatile uint64_t fromhost __attribute__((section(".tohost"), aligned(64)));

volatile uint64_t tag_faults;
volatile uint64_t last_fault_pc;

#define CSR_READ(csr) ({ uint64_t _v; asm volatile("csrr %0, " #csr : "=r"(_v)); _v; })
#define CSR_WRITE(csr, v) asm volatile("csrw " #csr ", %0" :: "r"((uint64_t)(v)))

enum { SYS_WRITE = 64, SYS_EXIT = 93, SYS_PUT_DEC = 1000, SYS_PUT_HEX = 1001 };

static void htif_write(const char *buf, uint64_t len) {
    static volatile uint64_t magic[8] __attribute__((aligned(64)));
    magic[0] = SYS_WRITE;
    magic[1] = 1;
    magic[2] = (uintptr_t)buf;
    magic[3] = len;
    __sync_synchronize();
    tohost = (uintptr_t)magic;
    while (fromhost == 0) {}
    fromhost = 0;
}

static void m_put_num(uint64_t n, unsigned base) {
    char buf[24];
    int i = sizeof buf;
    do {
        buf[--i] = "0123456789abcdef"[n % base];
        n /= base;
    } while (n);
    htif_write(buf + i, sizeof buf - i);
}

static _Noreturn void m_exit(uint64_t code) {
    tohost = (code << 1) | 1;
    for (;;) {}
}

void m_setup(void) {
    // PMP: everything to U.
    CSR_WRITE(pmpaddr0, -1);
    CSR_WRITE(pmpcfg0, 0x1f);
    CSR_WRITE(mcounteren, 7);
    CSR_WRITE(scounteren, 7);
    // mstateen0: SE0, ENVCFG and C (Zimt's CSRs). Then senvcfg: PMLEN 7
    // (bits 33:32 = 0b10) and MT_MODE 4-bit tags (bits 35:34 = 0b10).
    CSR_WRITE(0x30c, (1ul << 63) | (1ul << 62) | 1);
    CSR_WRITE(senvcfg, (2ul << 32) | (2ul << 34));
    // svittu, and the exclusion mask keeping gentag off tag 0, which is
    // what untagged memory (and freed memory) holds. Without Zimt these
    // CSRs do not exist; m_trap skips the illegal-instruction traps.
    CSR_WRITE(0x5c0, SVITTU_VALUE);
    CSR_WRITE(0x5c1, 1);
}

void m_trap(uint64_t *regs) {
    const uint64_t cause = CSR_READ(mcause);
    const uint64_t epc = CSR_READ(mepc);
    const uint16_t half = *(volatile uint16_t *)epc;
    const uint64_t len = (half & 3) == 3 ? 4 : 2;
    const uint64_t mpp = (CSR_READ(mstatus) >> 11) & 3;
    if (cause == 8) {  // ECALL from U
        switch (regs[17]) {
        case SYS_WRITE: htif_write((const char *)regs[10], regs[11]); break;
        case SYS_EXIT: m_exit(regs[10]);
        case SYS_PUT_DEC: m_put_num(regs[10], 10); break;
        case SYS_PUT_HEX: m_put_num(regs[10], 16); break;
        }
    } else if (cause == 18 && CSR_READ(mtval) == 4) {
        ++tag_faults;
        last_fault_pc = epc;
    } else if (cause == 2 && mpp == 3) {
        // m_setup probing for Zimt's CSRs.
    } else {
        static const char msg[] = "unexpected trap: cause ";
        htif_write(msg, sizeof msg - 1);
        m_put_num(cause, 10);
        htif_write(" pc 0x", 6);
        m_put_num(epc, 16);
        htif_write(" tval 0x", 8);
        m_put_num(CSR_READ(mtval), 16);
        htif_write("\n", 1);
        m_exit(0x100 | cause);
    }
    CSR_WRITE(mepc, epc + len);
}

static void ecall(uint64_t which, uint64_t a0, uint64_t a1) {
    register uint64_t r_a0 asm("a0") = a0;
    register uint64_t r_a1 asm("a1") = a1;
    register uint64_t r_a7 asm("a7") = which;
    asm volatile("ecall" : "+r"(r_a0) : "r"(r_a1), "r"(r_a7) : "memory");
}

void put_str(const char *s) {
    size_t n = 0;
    while (s[n]) ++n;
    ecall(SYS_WRITE, (uintptr_t)s, n);
}
void put_dec(uint64_t n) { ecall(SYS_PUT_DEC, n, 0); }
void put_hex(uint64_t n) { ecall(SYS_PUT_HEX, n, 0); }
_Noreturn void exit_with(int code) {
    ecall(SYS_EXIT, (uint64_t)code, 0);
    for (;;) {}
}

void settag_range(void *p, size_t len) {
    char *at = p;
    for (; len >= 256; len -= 256, at += 256) SETTAG(at, 15);
    for (; len >= 16; len -= 16, at += 16) SETTAG(at, 0);
}

void *memset(void *d, int c, size_t n) {
    unsigned char *p = d;
    while (n--) *p++ = (unsigned char)c;
    return d;
}
void *memcpy(void *d, const void *s, size_t n) {
    unsigned char *p = d;
    const unsigned char *q = s;
    while (n--) *p++ = *q++;
    return d;
}
