// The C runtime riscv-hyp-tests needs, for the Nexys A7 (make board-tests):
// printf (the conversions the suite uses: %s, %d, %u, %x, %c, %p, with l and
// ll, a width, '-' and a '.*' precision for strings) on the board's 16550 at
// 115200 baud, the string functions the compiler may call, and exit, which
// prints the result: the board has no HTIF. _init, which the suite's boot.S
// calls first, sets the baud and then waits for the loader on the host to
// switch its port from 3 Mbaud.
#include <stdarg.h>
#include <stddef.h>
#include <stdint.h>

#define UART ((volatile uint8_t *)0x10000000)

#ifndef DELAY
#define DELAY 20000000
#endif

static void out(char c) {
    if (c == '\n') out('\r');
    while (!(UART[5] & 0x20)) ;
    UART[0] = c;
}

void _init(void) {
    UART[3] = 0x80;             // DLAB
    UART[0] = 26;               // 48 MHz / (16 * 26) = 115200
    UART[1] = 0;
    UART[3] = 3;                // 8N1
    for (volatile long i = 0; i < DELAY; i++) ;
}

// GCC would turn these loops into calls to memcpy and memset themselves.
#define NO_LIBCALL __attribute__((optimize("no-tree-loop-distribute-patterns")))

NO_LIBCALL size_t strlen(const char *s) {
    size_t n = 0;
    while (s[n]) n++;
    return n;
}

NO_LIBCALL void *memcpy(void *d, const void *s, size_t n) {
    char *dp = d;
    const char *sp = s;
    while (n--) *dp++ = *sp++;
    return d;
}

NO_LIBCALL void *memset(void *d, int c, size_t n) {
    char *dp = d;
    while (n--) *dp++ = c;
    return d;
}

static void pad(int n) { while (n-- > 0) out(' '); }

static void str(const char *s, int width, int left, int prec) {
    int n = 0;
    while (s[n] && (prec < 0 || n < prec)) n++;
    if (!left) pad(width - n);
    for (int i = 0; i < n; i++) out(s[i]);
    if (left) pad(width - n);
}

int printf(const char *fmt, ...) {
    va_list ap;
    va_start(ap, fmt);
    for (; *fmt; fmt++) {
        if (*fmt != '%') { out(*fmt); continue; }
        int left = 0, width = 0, prec = -1, lng = 0;
        fmt++;
        if (*fmt == '-') { left = 1; fmt++; }
        while (*fmt >= '0' && *fmt <= '9') width = width * 10 + *fmt++ - '0';
        if (*fmt == '.') {
            fmt++;
            if (*fmt == '*') { prec = va_arg(ap, int); fmt++; }
            else for (prec = 0; *fmt >= '0' && *fmt <= '9'; fmt++) prec = prec * 10 + *fmt - '0';
        }
        while (*fmt == 'l') { lng++; fmt++; }
        char buf[24], *p = buf + sizeof buf;
        *--p = 0;
        unsigned long long v;
        int base = 10, neg = 0;
        switch (*fmt) {
        case 's': str(va_arg(ap, const char *), width, left, prec); continue;
        case 'c': buf[0] = va_arg(ap, int); buf[1] = 0; str(buf, width, left, -1); continue;
        case '%': out('%'); continue;
        case 'd': {
            long long s = lng ? va_arg(ap, long long) : va_arg(ap, int);
            neg = s < 0;
            v = neg ? -(unsigned long long)s : (unsigned long long)s;
            break;
        }
        case 'p': v = (uintptr_t)va_arg(ap, void *); base = 16; break;
        case 'x': base = 16; /* fall through */
        default:  v = lng ? va_arg(ap, unsigned long long) : va_arg(ap, unsigned); break;
        }
        do { *--p = "0123456789abcdef"[v % base]; v /= base; } while (v);
        if (neg) *--p = '-';
        str(p, width, left, -1);
    }
    va_end(ap);
    return 0;
}

int putchar(int c) { out(c); return c; }

int puts(const char *s) { while (*s) out(*s++); out('\n'); return 0; }

void exit(int code) {
    printf(code ? "\nEXIT FAIL %d\n" : "\nEXIT OK\n", code);
    for (;;) __asm__ volatile("wfi");
}

void abort(void) { exit(134); }
