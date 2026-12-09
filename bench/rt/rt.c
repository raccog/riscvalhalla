// Bare-metal runtime for the board and the RTL testbench: a 16550 at
// 0x10000000 (115200 at 48 MHz: divisor 26), the SiFive test finisher at
// 0x100000, HTIF tohost for the testbench.
#include <stdarg.h>
#include <stddef.h>

// No <stdint.h>: the Homebrew toolchain has no libc headers to back it.
typedef unsigned char uint8_t;
typedef unsigned int uint32_t;
typedef unsigned long uint64_t;
typedef unsigned long uintptr_t;

#define UART ((volatile uint8_t *)0x10000000)
#define THR 0
#define IER 1
#define FCR 2
#define LCR 3
#define LSR 5
#define FINISHER ((volatile uint32_t *)0x100000)
extern volatile uint64_t tohost;

void uart_init(void)
{
    static int done;
    if (done) return;
    done = 1;
    UART[IER] = 0;
    UART[LCR] = 0x80;
    UART[0] = 26;
    UART[1] = 0;
    UART[LCR] = 0x03;
    UART[FCR] = 0x07;
}

void putch(char c)
{
    uart_init();
    if (c == '\n') putch('\r');
    while (!(UART[LSR] & 0x20)) {}
    UART[THR] = c;
}

static void putstr(const char *s) { while (*s) putch(*s++); }

static void putnum(unsigned long v, int base, int width, char pad, int neg)
{
    char buf[24];
    int n = 0;
    do { buf[n++] = "0123456789abcdef"[v % base]; v /= base; } while (v);
    if (neg) buf[n++] = '-';
    while (n < width) buf[n++] = pad;
    while (n) putch(buf[--n]);
}

void vfmt(const char *f, va_list ap)
{
    for (; *f; f++) {
        if (*f != '%') { putch(*f); continue; }
        f++;
        char pad = ' ';
        int width = 0, lng = 0;
        if (*f == '0') { pad = '0'; f++; }
        while (*f >= '0' && *f <= '9') width = width * 10 + (*f++ - '0');
        while (*f == 'l') { lng = 1; f++; }
        switch (*f) {
        case 'd': {
            long v = lng ? va_arg(ap, long) : va_arg(ap, int);
            putnum(v < 0 ? -(unsigned long)v : (unsigned long)v, 10, width, pad, v < 0);
            break;
        }
        case 'u': putnum(lng ? va_arg(ap, unsigned long) : va_arg(ap, unsigned), 10, width, pad, 0); break;
        case 'x': putnum(lng ? va_arg(ap, unsigned long) : va_arg(ap, unsigned), 16, width, pad, 0); break;
        case 's': putstr(va_arg(ap, const char *)); break;
        case 'c': putch((char)va_arg(ap, int)); break;
        case '%': putch('%'); break;
        default: putch('%'); putch(*f); break;
        }
    }
}

int bench_printf(const char *f, ...) { va_list ap; va_start(ap, f); vfmt(f, ap); va_end(ap); return 0; }

static void drain(void)
{
    while (!(UART[LSR] & 0x40)) {}
    // the serializer may still hold a byte: about 87 us a byte at 115200
    for (volatile int i = 0; i < 20000; i++) {}
}

void bench_exit(void)
{
    putstr("BENCH done\n");
    drain();
    tohost = 1;                       // the testbench ends here
    for (volatile int i = 0; i < 100000; i++) {}
    *FINISHER = 0x7777;               // the board: reset into the boot ROM
    for (;;) {}
}

void bench_trap(unsigned long cause, unsigned long epc, unsigned long tval)
{
    bench_printf("BENCH trap mcause=%lx mepc=%lx mtval=%lx\n", cause, epc, tval);
    drain();
    tohost = 3;
    for (volatile int i = 0; i < 100000; i++) {}
    *FINISHER = 0x7777;
    for (;;) {}
}

// riscv-tests' versions (benchmarks/common/syscalls.c), as the earlier runs used.
void *memcpy(void *dest, const void *src, size_t len)
{
    if ((((uintptr_t)dest | (uintptr_t)src | len) & (sizeof(uintptr_t) - 1)) == 0) {
        const uintptr_t *s = src;
        uintptr_t *d = dest;
        uintptr_t *end = (uintptr_t *)((char *)dest + len);
        while (d + 8 < end) {
            uintptr_t reg[8] = {s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7]};
            d[0] = reg[0]; d[1] = reg[1]; d[2] = reg[2]; d[3] = reg[3];
            d[4] = reg[4]; d[5] = reg[5]; d[6] = reg[6]; d[7] = reg[7];
            d += 8; s += 8;
        }
        while (d < end) *d++ = *s++;
    } else {
        const char *s = src;
        char *d = dest;
        while (d < (char *)dest + len) *d++ = *s++;
    }
    return dest;
}

void *memset(void *dest, int byte, size_t len)
{
    if ((((uintptr_t)dest | len) & (sizeof(uintptr_t) - 1)) == 0) {
        uintptr_t word = byte & 0xFF;
        word |= word << 8; word |= word << 16; word |= word << 16 << 16;
        uintptr_t *d = dest;
        while (d < (uintptr_t *)((char *)dest + len)) *d++ = word;
    } else {
        char *d = dest;
        while (d < (char *)dest + len) *d++ = byte;
    }
    return dest;
}

int strcmp(const char *s1, const char *s2)
{
    unsigned char c1, c2;
    do { c1 = *s1++; c2 = *s2++; } while (c1 != 0 && c1 == c2);
    return c1 - c2;
}

char *strcpy(char *dest, const char *src)
{
    char *d = dest;
    while ((*d++ = *src++)) {}
    return dest;
}
