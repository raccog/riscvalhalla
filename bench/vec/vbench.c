// vbench: the vector unit against scalar code, kernel by kernel.
//
// Each kernel has a scalar version and an RVV one (intrinsics, LMUL 8 where
// it fits). For each size the two are run on the same data, their results
// compared, and each timed: one untimed call to warm the caches, then the
// best of REPS timed calls, in cycles and instructions retired. A line per
// kernel and size:
//
//   VBENCH memcpy 4096 scalar=C1/I1 vector=C2/I2 speedup=S.SS ok
//
// The same source builds two ways:
//   - bare metal on bench/rt (make vbench, make vbench-board): mcycle and
//     minstret, M-mode, no OS in the way;
//   - for Linux on the board, against the kernel's nolibc (linux/build.sh puts
//     it in the initramfs as /vbench; `run /vbench`): rdcycle and rdinstret
//     when the kernel lets user space read them, otherwise rdtime scaled to
//     the core clock (VBENCH_MHZ over the 12 MHz timebase), and instret is
//     then not reported.
//
// The scalar code is built with -fno-tree-vectorize (and, bare metal,
// -march without V), so it stays scalar; it is written the way a reasonable
// C library would (memcpy and strlen a word at a time), not as a strawman
// byte loop, except strcmp, which is the byte loop libraries fall back to.

#ifdef __linux__
#include <nolibc.h>
#else
#include <stddef.h>
int bench_printf(const char *fmt, ...);
#endif
#include <riscv_vector.h>

typedef unsigned char u8;
typedef unsigned int u32;
typedef int i32;
typedef unsigned long u64;
typedef long i64;

#ifndef REPS
#define REPS 3
#endif
#ifndef VBENCH_MHZ
#define VBENCH_MHZ 48
#endif
#define TIMEBASE_HZ 12000000

#define MAXB (64 * 1024)
#define NOINLINE __attribute__((noipa))

static u8 src[MAXB + 64] __attribute__((aligned(64)));
static u8 dst_s[MAXB + 64] __attribute__((aligned(64)));
static u8 dst_v[MAXB + 64] __attribute__((aligned(64)));
static u8 src2[MAXB + 64] __attribute__((aligned(64)));

// ---- counters ----------------------------------------------------------

static int use_time;                 // Linux without user rdcycle: rdtime instead

static inline u64 rd_cycle(void) {
    u64 v;
#ifdef __linux__
    if (use_time) { __asm__ volatile("rdtime %0" : "=r"(v) : : "memory"); return v; }
    __asm__ volatile("rdcycle %0" : "=r"(v) : : "memory");
#else
    __asm__ volatile("csrr %0, mcycle" : "=r"(v) : : "memory");
#endif
    return v;
}

static inline u64 rd_instret(void) {
    u64 v;
#ifdef __linux__
    if (use_time) return 0;
    __asm__ volatile("rdinstret %0" : "=r"(v) : : "memory");
#else
    __asm__ volatile("csrr %0, minstret" : "=r"(v) : : "memory");
#endif
    return v;
}

#ifdef __linux__
// rdcycle traps (SIGILL) when the kernel leaves scounteren.CY clear: probe it
// in a child process so the parent never takes the signal.
static int cycle_readable(void) {
    pid_t pid = fork();
    if (pid == 0) {
        u64 v;
        __asm__ volatile("rdcycle %0" : "=r"(v));
        __asm__ volatile("rdinstret %0" : "=r"(v));
        exit(0);
    }
    int st = 0;
    waitpid(pid, &st, 0);
    return WIFEXITED(st) && WEXITSTATUS(st) == 0;
}
#endif

// ---- data --------------------------------------------------------------

static u64 rng = 0x9e3779b97f4a7c15ull;
static u64 rnd(void) {
    rng ^= rng << 13;
    rng ^= rng >> 7;
    rng ^= rng << 17;
    return rng;
}

// ---- kernels: scalar ---------------------------------------------------

// A word at a time when both pointers share alignment, unrolled by 4 words;
// bytes for the ends.
NOINLINE __attribute__((optimize("no-tree-loop-distribute-patterns")))
static void memcpy_s(u8 *d, const u8 *s, size_t n) {
    while (n && ((u64)d & 7)) { *d++ = *s++; n--; }
    if (!((u64)s & 7)) {
        u64 *dw = (u64 *)d;
        const u64 *sw = (const u64 *)s;
        while (n >= 32) {
            u64 a = sw[0], b = sw[1], c = sw[2], e = sw[3];
            dw[0] = a; dw[1] = b; dw[2] = c; dw[3] = e;
            dw += 4; sw += 4; n -= 32;
        }
        while (n >= 8) { *dw++ = *sw++; n -= 8; }
        d = (u8 *)dw; s = (const u8 *)sw;
    }
    while (n--) *d++ = *s++;
}

#define ONES 0x0101010101010101ull
#define HIGHS 0x8080808080808080ull
NOINLINE static size_t strlen_s(const char *str) {
    const char *p = str;
    while ((u64)p & 7) { if (!*p) return p - str; p++; }
    const u64 *w = (const u64 *)p;
    for (;;) {
        u64 x = *w;
        if ((x - ONES) & ~x & HIGHS) break;
        w++;
    }
    p = (const char *)w;
    while (*p) p++;
    return p - str;
}

NOINLINE static int strcmp_s(const char *a, const char *b) {
    u8 c1, c2;
    do { c1 = *a++; c2 = *b++; } while (c1 && c1 == c2);
    return c1 - c2;
}

NOINLINE static void saxpy_s(i32 *y, const i32 *x, i32 a, size_t n) {
    for (size_t i = 0; i < n; i++) y[i] += a * x[i];
}

NOINLINE static i64 dot_s(const i32 *x, const i32 *y, size_t n) {
    i64 sum = 0;
    for (size_t i = 0; i < n; i++) sum += (i64)x[i] * y[i];
    return sum;
}

// Byte-wise saturating add of two images (u8 + u8, clamped at 255): a word
// at a time with the SWAR trick would be fairer still, but compilers emit
// the byte loop, and that is what this measures.
NOINLINE static void addsat_u8_s(u8 *d, const u8 *a, const u8 *b, size_t n) {
    for (size_t i = 0; i < n; i++) {
        unsigned s = a[i] + b[i];
        d[i] = s > 255 ? 255 : s;
    }
}

// ---- kernels: vector ---------------------------------------------------

NOINLINE static void memcpy_v(u8 *d, const u8 *s, size_t n) {
    while (n) {
        size_t vl = __riscv_vsetvl_e8m8(n);
        __riscv_vse8_v_u8m8(d, __riscv_vle8_v_u8m8(s, vl), vl);
        d += vl; s += vl; n -= vl;
    }
}

// Fault-only-first: a load may run past the terminator into memory that is
// not mapped, and then shortens vl rather than faulting.
NOINLINE static size_t strlen_v(const char *str) {
    const u8 *p = (const u8 *)str;
    for (;;) {
        size_t vl;
        vuint8m8_t v = __riscv_vle8ff_v_u8m8(p, &vl, __riscv_vsetvlmax_e8m8());
        long z = __riscv_vfirst_m_b1(__riscv_vmseq_vx_u8m8_b1(v, 0, vl), vl);
        if (z >= 0) return (const char *)p + z - str;
        p += vl;
    }
}

NOINLINE static int strcmp_v(const char *a, const char *b) {
    const u8 *p = (const u8 *)a, *q = (const u8 *)b;
    for (;;) {
        size_t vl = __riscv_vsetvlmax_e8m8(), vl2;
        vuint8m8_t va = __riscv_vle8ff_v_u8m8(p, &vl, vl);
        vuint8m8_t vb = __riscv_vle8ff_v_u8m8(q, &vl2, vl);
        if (vl2 < vl) vl = vl2;
        vbool1_t stop = __riscv_vmor_mm_b1(__riscv_vmsne_vv_u8m8_b1(va, vb, vl),
                                           __riscv_vmseq_vx_u8m8_b1(va, 0, vl), vl);
        long i = __riscv_vfirst_m_b1(stop, vl);
        if (i >= 0) return p[i] - q[i];
        p += vl; q += vl;
    }
}

NOINLINE static void saxpy_v(i32 *y, const i32 *x, i32 a, size_t n) {
    while (n) {
        size_t vl = __riscv_vsetvl_e32m8(n);
        vint32m8_t vy = __riscv_vle32_v_i32m8(y, vl);
        vy = __riscv_vmacc_vx_i32m8(vy, a, __riscv_vle32_v_i32m8(x, vl), vl);
        __riscv_vse32_v_i32m8(y, vy, vl);
        x += vl; y += vl; n -= vl;
    }
}

// Widening multiply-accumulate into 64-bit lanes (m4 sources, m8 sums),
// reduced once at the end.
NOINLINE static i64 dot_v(const i32 *x, const i32 *y, size_t n) {
    size_t vlmax = __riscv_vsetvlmax_e32m4();
    vint64m8_t acc = __riscv_vmv_v_x_i64m8(0, vlmax);
    while (n) {
        size_t vl = __riscv_vsetvl_e32m4(n);
        acc = __riscv_vwmacc_vv_i64m8_tu(acc, __riscv_vle32_v_i32m4(x, vl),
                                         __riscv_vle32_v_i32m4(y, vl), vl);
        x += vl; y += vl; n -= vl;
    }
    vint64m1_t s = __riscv_vredsum_vs_i64m8_i64m1(acc, __riscv_vmv_s_x_i64m1(0, 1), vlmax);
    return __riscv_vmv_x_s_i64m1_i64(s);
}

NOINLINE static void addsat_u8_v(u8 *d, const u8 *a, const u8 *b, size_t n) {
    while (n) {
        size_t vl = __riscv_vsetvl_e8m8(n);
        vuint8m8_t s = __riscv_vsaddu_vv_u8m8(__riscv_vle8_v_u8m8(a, vl),
                                              __riscv_vle8_v_u8m8(b, vl), vl);
        __riscv_vse8_v_u8m8(d, s, vl);
        a += vl; b += vl; d += vl; n -= vl;
    }
}

// ---- harness -----------------------------------------------------------

struct timing { u64 cycles, instret; };
static volatile i64 sink;
static unsigned failures;

// TIME(body): the best of REPS runs of body, after one warm-up run.
#define TIME(t, body) do {                                                   \
        body;                                                                \
        (t).cycles = ~0ull;                                                  \
        for (int _r = 0; _r < REPS; _r++) {                                  \
            u64 _i0 = rd_instret(), _c0 = rd_cycle();                        \
            body;                                                            \
            u64 _c1 = rd_cycle(), _i1 = rd_instret();                        \
            if (_c1 - _c0 < (t).cycles) {                                    \
                (t).cycles = _c1 - _c0; (t).instret = _i1 - _i0;             \
            }                                                                \
        }                                                                    \
        if (use_time)                                                        \
            (t).cycles = (t).cycles * (VBENCH_MHZ * 1000000ull) / TIMEBASE_HZ; \
    } while (0)

static void report(const char *name, size_t bytes, struct timing s, struct timing v, int ok) {
    u64 x100 = v.cycles ? s.cycles * 100 / v.cycles : 0;
    printf("VBENCH %s %lu scalar=%lu/%lu vector=%lu/%lu speedup=%lu.%lu%lu %s\n",
           name, (unsigned long)bytes, (unsigned long)s.cycles, (unsigned long)s.instret,
           (unsigned long)v.cycles, (unsigned long)v.instret,
           (unsigned long)(x100 / 100), (unsigned long)(x100 / 10 % 10), (unsigned long)(x100 % 10), ok ? "ok" : "MISMATCH");
    if (!ok) failures++;
}

static int same(const u8 *a, const u8 *b, size_t n) {
    for (size_t i = 0; i < n; i++)
        if (a[i] != b[i]) return 0;
    return 1;
}

static void fill(u8 *p, size_t n) {
    for (size_t i = 0; i < n; i++) p[i] = (u8)rnd();
}

static void run_size(size_t n) {
    struct timing ts, tv;
    int ok;

    // memcpy, to an offset of 0 from aligned buffers
    fill(src, n);
    for (size_t i = 0; i < n; i++) dst_s[i] = dst_v[i] = 0;
    TIME(ts, memcpy_s(dst_s, src, n));
    TIME(tv, memcpy_v(dst_v, src, n));
    report("memcpy", n, ts, tv, same(dst_s, src, n) && same(dst_v, src, n));

    // strlen: n - 1 non-zero bytes and the terminator
    for (size_t i = 0; i + 1 < n; i++) src[i] = 1 + rnd() % 255;
    src[n - 1] = 0;
    size_t ls = 0, lv = 0;
    TIME(ts, ls = strlen_s((const char *)src));
    TIME(tv, lv = strlen_v((const char *)src));
    report("strlen", n, ts, tv, ls == n - 1 && lv == n - 1);

    // strcmp: equal up to the last character before the terminator (the
    // whole string is scanned), then one each way
    for (size_t i = 0; i < n; i++) src2[i] = src[i];
    src2[n - 2] = src[n - 2] == 255 ? 1 : src[n - 2] + 1;
    int cs = 0, cv = 0;
    TIME(ts, cs = strcmp_s((const char *)src, (const char *)src2));
    TIME(tv, cv = strcmp_v((const char *)src, (const char *)src2));
    ok = cs == cv && cs == (int)src[n - 2] - (int)src2[n - 2];
    ok &= strcmp_s((const char *)src, (const char *)src) == 0 &&
          strcmp_v((const char *)src, (const char *)src) == 0 &&
          strcmp_v((const char *)src2, (const char *)src) == -cv;
    report("strcmp", n, ts, tv, ok);

    // saxpy on n / 4 int32s: y += a * x, from the same starting y
    size_t m = n / 4;
    i32 *x = (i32 *)src, *ys = (i32 *)dst_s, *yv = (i32 *)dst_v;
    fill(src, n);
    fill(src2, n);
    for (size_t i = 0; i < n; i++) dst_s[i] = dst_v[i] = src2[i];
    // REPS + 1 runs each: both sides accumulate the same number of times
    TIME(ts, saxpy_s(ys, x, 12345, m));
    TIME(tv, saxpy_v(yv, x, 12345, m));
    report("saxpy_i32", n, ts, tv, same(dst_s, dst_v, n));

    // dot product of n / 4 int32 pairs, 64-bit sum
    i64 ds = 0, dv = 0;
    TIME(ts, ds = dot_s(x, (const i32 *)src2, m));
    TIME(tv, dv = dot_v(x, (const i32 *)src2, m));
    sink = ds + dv;
    report("dot_i32", n, ts, tv, ds == dv);

    // saturating add of n bytes
    TIME(ts, addsat_u8_s(dst_s, src, src2, n));
    TIME(tv, addsat_u8_v(dst_v, src, src2, n));
    report("addsat_u8", n, ts, tv, same(dst_s, dst_v, n));
}

#ifndef __linux__
void bench_report(void) {}
#endif

int main(int argc, char **argv) {
    static const size_t sizes[] = {64, 4096, MAXB};
    size_t vlenb;
#ifdef __linux__
    use_time = !cycle_readable();
#else
    __asm__ volatile("csrs mstatus, %0" : : "r"(1ul << 9));   // VS = Initial
#endif
    __asm__ volatile("csrr %0, vlenb" : "=r"(vlenb));
    printf("VBENCH start VLEN=%lu counters=%s reps=%d\n", (unsigned long)vlenb * 8,
           use_time ? "rdtime" : "cycle", REPS);
    int first = 0, last = 3;
#ifdef __linux__
    // `run /vbench SIZE` runs one size alone
    if (argc > 1) {
        long want = atol(argv[1]);
        for (int i = 0; i < 3; i++)
            if ((long)sizes[i] == want) { first = i; last = i + 1; }
    }
#else
    (void)argc; (void)argv;
#endif
    for (int i = first; i < last; i++) run_size(sizes[i]);
    printf("VBENCH end failures=%u\n", failures);
    return failures != 0;
}
