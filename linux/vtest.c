// vtest: the vector unit under Linux, checked against scalar code.
//
// Built by linux/build.sh into the initramfs as /vtest (run it with
// `run /vtest`, or `run /vtest 5` for five rounds). Each check computes a
// result twice, once with RVV intrinsics (or GCC's own vectorizer) and once
// with plain scalar code, over pseudo-random data and lengths, and compares
// them bit for bit. Besides the arithmetic it exercises what only an OS
// brings: demand paging under vector loads and stores (a fault mid-instruction
// leaves vstart set, and the kernel resumes it), fault-only-first loads that
// stop at an unmapped page, the kernel saving v0-v31 across context switches
// (several processes, each holding its own pattern in all 32 registers), and
// the kernel's own vectorized copies to and from user space (pipes moving
// more than 768 bytes at a time).
//
// It is built against the kernel's nolibc, like /init, for lp64 (nolibc
// passes nothing in f registers); -fno-tree-vectorize keeps the scalar
// references scalar, and only autovec_* opt back into GCC's vectorizer.
// -ffp-contract=off keeps a scalar a * b + c from fusing where the vector
// code rounds twice (__builtin_fma asks for the fused one explicitly).

#include <nolibc.h>
#include <riscv_vector.h>
#include <linux/prctl.h>
#include <linux/resource.h>

// nolibc's i64 is long long; the intrinsics want long.
typedef long i64;
typedef unsigned long u64;

#ifndef PR_RISCV_V_GET_CONTROL
#define PR_RISCV_V_GET_CONTROL 70
#endif

#define N 4096
#define HWCAP_V (1UL << ('V' - 'A'))

static unsigned long failures, checks;
static u64 rng = 0x9e3779b97f4a7c15ull;

static u64 rnd(void) {
    rng ^= rng << 13;
    rng ^= rng >> 7;
    rng ^= rng << 17;
    return rng;
}

static void fail(const char *what, long i, u64 got, u64 want) {
    if (failures < 40)
        printf("  FAIL %s [%ld]: got 0x%lx, want 0x%lx\n", what, i,
               (unsigned long)got, (unsigned long)want);
    failures++;
}

#define CHECK_ARR(what, got, want, n) do {                                   \
        checks++;                                                            \
        for (long _i = 0; _i < (long)(n); _i++)                              \
            if ((got)[_i] != (want)[_i]) {                                   \
                fail(what, _i, (u64)(got)[_i], (u64)(want)[_i]);   \
                break;                                                       \
            }                                                                \
    } while (0)

static uint32_t f2u(float f) { union { float f; uint32_t u; } x = { .f = f }; return x.u; }
static float u2f(uint32_t u) { union { float f; uint32_t u; } x = { .u = u }; return x.f; }
static double u2d(u64 u) { union { double d; u64 u; } x = { .u = u }; return x.d; }

static int32_t ia[N], ib[N], ic[N], iv[N], is[N];
static i64 la[N], lv[N], ls[N];
static float fa[N], fb[N], fc[N], fv[N], fs[N];
static double da[N], db[N], dc[N], dv[N], ds[N];
static uint8_t ba[3 * N], bv[3 * N], bs[3 * N];
static uint32_t ua[N], uv[N], us[N];
static uint16_t ha[N], hv[N], hs[N];

static void fill(void) {
    for (int i = 0; i < N; i++) {
        ia[i] = (int32_t)rnd();
        ib[i] = (int32_t)rnd();
        ic[i] = (int32_t)rnd() >> 8;
        la[i] = (i64)rnd();
        // Finite floats over a wide range of exponents, both signs.
        fa[i] = u2f((uint32_t)(rnd() & 0x80000000u) | (uint32_t)((rnd() % 200 + 28) << 23) | (uint32_t)(rnd() & 0x7fffff));
        fb[i] = u2f((uint32_t)(rnd() & 0x80000000u) | (uint32_t)((rnd() % 60 + 98) << 23) | (uint32_t)(rnd() & 0x7fffff));
        fc[i] = u2f((uint32_t)(rnd() & 0x80000000u) | (uint32_t)((rnd() % 200 + 28) << 23) | (uint32_t)(rnd() & 0x7fffff));
        da[i] = u2d((rnd() & 0x8000000000000000ull) | ((rnd() % 1600 + 200) << 52) | (rnd() & 0xfffffffffffffull));
        db[i] = u2d(((rnd() % 400 + 820) << 52) | (rnd() & 0xfffffffffffffull));
        dc[i] = u2d((rnd() & 0x8000000000000000ull) | ((rnd() % 1600 + 200) << 52) | (rnd() & 0xfffffffffffffull));
        ua[i] = (uint32_t)rnd();
        ha[i] = (uint16_t)rnd();
    }
    for (int i = 0; i < 3 * N; i++) ba[i] = (uint8_t)rnd();
}

// A length that is often not a multiple of VLMAX, sometimes zero or tiny.
static long rlen(void) {
    switch (rnd() % 4) {
    case 0: return (long)(rnd() % 9);
    case 1: return (long)(rnd() % 100);
    default: return (long)(rnd() % N);
    }
}

// ---- integer arithmetic at every LMUL ----

#define VMACC_LMUL(L)                                                        \
    static void vmacc_m##L(long n) {                                         \
        for (long i = 0; i < n;) {                                           \
            size_t vl = __riscv_vsetvl_e32m##L(n - i);                       \
            vint32m##L##_t a = __riscv_vle32_v_i32m##L(ia + i, vl);          \
            vint32m##L##_t b = __riscv_vle32_v_i32m##L(ib + i, vl);          \
            vint32m##L##_t c = __riscv_vle32_v_i32m##L(ic + i, vl);          \
            c = __riscv_vmacc_vv_i32m##L(c, a, b, vl);                       \
            c = __riscv_vsub_vv_i32m##L(c, __riscv_vsra_vx_i32m##L(a, 3, vl), vl); \
            c = __riscv_vxor_vv_i32m##L(c, __riscv_vmulh_vv_i32m##L(a, b, vl), vl); \
            __riscv_vse32_v_i32m##L(iv + i, c, vl);                          \
            i += vl;                                                         \
        }                                                                    \
    }
VMACC_LMUL(1)
VMACC_LMUL(2)
VMACC_LMUL(4)
VMACC_LMUL(8)

static void test_int(void) {
    void (*fn[4])(long) = { vmacc_m1, vmacc_m2, vmacc_m4, vmacc_m8 };
    for (int l = 0; l < 4; l++) {
        long n = rlen();
        for (long i = 0; i < n; i++) {
            int32_t mh = (int32_t)(((i64)ia[i] * ib[i]) >> 32);
            is[i] = (int32_t)((uint32_t)ic[i] + (uint32_t)ia[i] * (uint32_t)ib[i]
                              - (uint32_t)(ia[i] >> 3)) ^ mh;
        }
        fn[l](n);
        CHECK_ARR("vmacc/vmulh e32 at LMUL 1,2,4,8", iv, is, n);
    }

    // Division and remainder, e64, including the special cases.
    long n = rlen();
    for (long i = 0; i < n; i++) {
        i64 d = (i % 17 == 0) ? 0 : (i % 19 == 0) ? -1 : (i64)rnd() >> (rnd() % 60);
        ls[i] = d;
        lv[i] = (i % 23 == 0) ? (-0x7fffffffffffffffL - 1) : la[i];
    }
    static i64 q[N], r[N], qs[N], rs[N];
    for (long i = 0; i < n;) {
        size_t vl = __riscv_vsetvl_e64m2(n - i);
        vint64m2_t a = __riscv_vle64_v_i64m2(lv + i, vl), b = __riscv_vle64_v_i64m2(ls + i, vl);
        __riscv_vse64_v_i64m2(q + i, __riscv_vdiv_vv_i64m2(a, b, vl), vl);
        __riscv_vse64_v_i64m2(r + i, __riscv_vrem_vv_i64m2(a, b, vl), vl);
        i += vl;
    }
    for (long i = 0; i < n; i++) {
        i64 a = lv[i], b = ls[i];
        if (b == 0) { qs[i] = -1; rs[i] = a; }
        else if (b == -1 && a == (-0x7fffffffffffffffL - 1)) { qs[i] = a; rs[i] = 0; }
        else { qs[i] = a / b; rs[i] = a % b; }
    }
    CHECK_ARR("vdiv e64", q, qs, n);
    CHECK_ARR("vrem e64", r, rs, n);

    // Widening multiply-accumulate and a widening reduction: an int32 dot product
    // into int64.
    n = rlen();
    i64 dot = 0;
    for (long i = 0; i < n; i++) dot += (i64)ia[i] * ib[i];
    vint64m1_t acc = __riscv_vmv_v_x_i64m1(0, 1);
    for (long i = 0; i < n;) {
        size_t vl = __riscv_vsetvl_e32m2(n - i);
        vint64m4_t p = __riscv_vwmul_vv_i64m4(__riscv_vle32_v_i32m2(ia + i, vl),
                                              __riscv_vle32_v_i32m2(ib + i, vl), vl);
        acc = __riscv_vredsum_vs_i64m4_i64m1(p, acc, vl);
        i += vl;
    }
    i64 vdot = __riscv_vmv_x_s_i64m1_i64(acc);
    i64 wsum = 0;
    vint64m1_t wacc = __riscv_vmv_v_x_i64m1(0, 1);
    for (long i = 0; i < n;) {
        size_t vl = __riscv_vsetvl_e32m4(n - i);
        wacc = __riscv_vwredsum_vs_i32m4_i64m1(__riscv_vle32_v_i32m4(ia + i, vl), wacc, vl);
        i += vl;
    }
    for (long i = 0; i < n; i++) wsum += ia[i];
    checks += 2;
    if (vdot != dot) fail("vwmul+vredsum dot product", n, vdot, dot);
    if (__riscv_vmv_x_s_i64m1_i64(wacc) != wsum)
        fail("vwredsum", n, __riscv_vmv_x_s_i64m1_i64(wacc), wsum);
}

// ---- floating point: fused multiply-add, divide, square root, ordered sums ----

static void test_fp(void) {
    long n = rlen();
    for (long i = 0; i < n;) {
        size_t vl = __riscv_vsetvl_e32m4(n - i);
        vfloat32m4_t a = __riscv_vle32_v_f32m4(fa + i, vl), b = __riscv_vle32_v_f32m4(fb + i, vl);
        vfloat32m4_t c = __riscv_vle32_v_f32m4(fc + i, vl);
        __riscv_vse32_v_f32m4(fv + i, __riscv_vfmacc_vv_f32m4(c, a, b, vl), vl);
        i += vl;
    }
    for (long i = 0; i < n; i++) fs[i] = __builtin_fmaf(fa[i], fb[i], fc[i]);
    {
        uint32_t *g = (uint32_t *)fv, *w = (uint32_t *)fs;
        CHECK_ARR("vfmacc f32", g, w, n);
    }

    n = rlen();
    for (long i = 0; i < n;) {
        size_t vl = __riscv_vsetvl_e64m2(n - i);
        vfloat64m2_t a = __riscv_vle64_v_f64m2(da + i, vl), b = __riscv_vle64_v_f64m2(db + i, vl);
        vfloat64m2_t c = __riscv_vle64_v_f64m2(dc + i, vl);
        vfloat64m2_t r = __riscv_vfnmsac_vv_f64m2(c, a, b, vl);
        r = __riscv_vfdiv_vv_f64m2(r, b, vl);
        r = __riscv_vfsqrt_v_f64m2(__riscv_vfabs_v_f64m2(r, vl), vl);
        __riscv_vse64_v_f64m2(dv + i, r, vl);
        i += vl;
    }
    for (long i = 0; i < n; i++) {
        double r = __builtin_fma(-da[i], db[i], dc[i]) / db[i];
        ds[i] = __builtin_sqrt(__builtin_fabs(r));
    }
    {
        u64 *g = (u64 *)dv, *w = (u64 *)ds;
        CHECK_ARR("vfnmsac/vfdiv/vfsqrt f64", g, w, n);
    }

    // Ordered sum (vfredosum) is bit-exact against a sequential scalar loop.
    n = rlen();
    float sum = 0.0f;
    for (long i = 0; i < n; i++) sum += fa[i] * 1e-20f;
    vfloat32m1_t acc = __riscv_vfmv_v_f_f32m1(0.0f, 1);
    for (long i = 0; i < n;) {
        size_t vl = __riscv_vsetvl_e32m8(n - i);
        vfloat32m8_t a = __riscv_vfmul_vf_f32m8(__riscv_vle32_v_f32m8(fa + i, vl), 1e-20f, vl);
        acc = __riscv_vfredosum_vs_f32m8_f32m1(a, acc, vl);
        i += vl;
    }
    checks++;
    if (f2u(__riscv_vfmv_f_s_f32m1_f32(acc)) != f2u(sum))
        fail("vfredosum f32", n, f2u(__riscv_vfmv_f_s_f32m1_f32(acc)), f2u(sum));

    // int <-> float conversions and the widening/narrowing ones.
    n = rlen();
    for (long i = 0; i < n;) {
        size_t vl = __riscv_vsetvl_e32m2(n - i);
        vfloat64m4_t w = __riscv_vfwcvt_f_x_v_f64m4(__riscv_vle32_v_i32m2(ia + i, vl), vl);
        w = __riscv_vfmul_vv_f64m4(w, __riscv_vfwcvt_f_f_v_f64m4(__riscv_vle32_v_f32m2(fb + i, vl), vl), vl);
        __riscv_vse32_v_f32m2(fv + i, __riscv_vfncvt_f_f_w_f32m2(w, vl), vl);
        __riscv_vse32_v_i32m2(iv + i, __riscv_vfcvt_rtz_x_f_v_i32m2(__riscv_vle32_v_f32m2(fc + i, vl), vl), vl);
        i += vl;
    }
    for (long i = 0; i < n; i++) {
        fs[i] = (float)((double)ia[i] * (double)fb[i]);
        float c = fc[i];
        is[i] = c != c ? INT32_MAX : c >= 2147483648.0f ? INT32_MAX : c < -2147483648.0f ? INT32_MIN : (int32_t)c;
    }
    {
        uint32_t *g = (uint32_t *)fv, *w = (uint32_t *)fs;
        CHECK_ARR("vfwcvt/vfwmul/vfncvt", g, w, n);
    }
    CHECK_ARR("vfcvt.rtz.x.f", iv, is, n);

    // Zvfhmin: f32 -> f16 -> f32 against the scalar Zfhmin conversions.
    n = rlen();
    for (long i = 0; i < n;) {
        size_t vl = __riscv_vsetvl_e16m1(n - i);
        vfloat16m1_t h = __riscv_vfncvt_f_f_w_f16m1(__riscv_vle32_v_f32m2(fa + i, vl), vl);
        __riscv_vse16_v_f16m1((_Float16 *)(hv + i), h, vl);
        __riscv_vse32_v_f32m2(fv + i, __riscv_vfwcvt_f_f_v_f32m2(h, vl), vl);
        i += vl;
    }
    for (long i = 0; i < n; i++) {
        _Float16 h = (_Float16)fa[i];
        __builtin_memcpy(&hs[i], &h, 2);
        fs[i] = (float)h;
    }
    CHECK_ARR("vfncvt f32->f16 (Zvfhmin)", hv, hs, n);
    {
        uint32_t *g = (uint32_t *)fv, *w = (uint32_t *)fs;
        CHECK_ARR("vfwcvt f16->f32 (Zvfhmin)", g, w, n);
    }
}

// ---- memory: strided, indexed, segment, masked and fault-only-first ----

static void test_mem(void) {
    // Strided: one column of a row-major matrix of int32, 37 wide.
    long rows = rlen() / 37;
    for (long i = 0; i < rows;) {
        size_t vl = __riscv_vsetvl_e32m1(rows - i);
        __riscv_vse32_v_i32m1(iv + i, __riscv_vlse32_v_i32m1(ia + i * 37 + 5, 37 * 4, vl), vl);
        i += vl;
    }
    for (long i = 0; i < rows; i++) is[i] = ia[i * 37 + 5];
    CHECK_ARR("vlse32 (strided)", iv, is, rows);

    // Indexed gather and scatter with random byte offsets.
    long n = rlen();
    for (long i = 0; i < n; i++) ua[i] = (uint32_t)(rnd() % N) * 4;
    for (long i = 0; i < n;) {
        size_t vl = __riscv_vsetvl_e32m4(n - i);
        vuint32m4_t off = __riscv_vle32_v_u32m4(ua + i, vl);
        __riscv_vse32_v_i32m4(iv + i, __riscv_vluxei32_v_i32m4(ib, off, vl), vl);
        i += vl;
    }
    for (long i = 0; i < n; i++) is[i] = ib[ua[i] / 4];
    CHECK_ARR("vluxei32 (gather)", iv, is, n);
    // Scatter to distinct places: a permutation (reverse) of 0..n-1.
    for (long i = 0; i < n; i++) ua[i] = (uint32_t)(n - 1 - i) * 4;
    for (long i = 0; i < n;) {
        size_t vl = __riscv_vsetvl_e32m2(n - i);
        __riscv_vsoxei32_v_i32m2(iv, __riscv_vle32_v_u32m2(ua + i, vl), __riscv_vle32_v_i32m2(ia + i, vl), vl);
        i += vl;
    }
    for (long i = 0; i < n; i++) is[n - 1 - i] = ia[i];
    CHECK_ARR("vsoxei32 (scatter)", iv, is, n);

    // Segments: deinterleave RGB bytes, mix the channels, interleave again.
    n = rlen();
    for (long i = 0; i < n;) {
        size_t vl = __riscv_vsetvl_e8m2(n - i);
        vuint8m2x3_t rgb = __riscv_vlseg3e8_v_u8m2x3(ba + 3 * i, vl);
        vuint8m2_t r = __riscv_vget_v_u8m2x3_u8m2(rgb, 0);
        vuint8m2_t g = __riscv_vget_v_u8m2x3_u8m2(rgb, 1);
        vuint8m2_t b = __riscv_vget_v_u8m2x3_u8m2(rgb, 2);
        vuint8m2_t y = __riscv_vaaddu_vv_u8m2(r, b, __RISCV_VXRM_RNU, vl);
        rgb = __riscv_vset_v_u8m2_u8m2x3(rgb, 0, b);
        rgb = __riscv_vset_v_u8m2_u8m2x3(rgb, 1, y);
        rgb = __riscv_vset_v_u8m2_u8m2x3(rgb, 2, __riscv_vsaddu_vv_u8m2(g, r, vl));
        __riscv_vsseg3e8_v_u8m2x3(bv + 3 * i, rgb, vl);
        i += vl;
    }
    for (long i = 0; i < n; i++) {
        unsigned r = ba[3 * i], g = ba[3 * i + 1], b = ba[3 * i + 2];
        bs[3 * i] = (uint8_t)b;
        bs[3 * i + 1] = (uint8_t)((r + b + 1) >> 1);
        bs[3 * i + 2] = (uint8_t)(g + r > 255 ? 255 : g + r);
    }
    CHECK_ARR("vlseg3/vsseg3 + vaaddu/vsaddu", bv, bs, 3 * n);

    // Masked: add only where a < b, merge the rest from c; then compress the
    // elements where a is odd.
    n = rlen();
    long kept = 0, vkept = 0;
    for (long i = 0; i < n;) {
        size_t vl = __riscv_vsetvl_e32m1(n - i);
        vint32m1_t a = __riscv_vle32_v_i32m1(ia + i, vl), b = __riscv_vle32_v_i32m1(ib + i, vl);
        vint32m1_t c = __riscv_vle32_v_i32m1(ic + i, vl);
        vbool32_t lt = __riscv_vmslt_vv_i32m1_b32(a, b, vl);
        vint32m1_t r = __riscv_vadd_vv_i32m1_mu(lt, c, a, b, vl);
        __riscv_vse32_v_i32m1(iv + i, r, vl);
        vbool32_t odd = __riscv_vmsne_vx_i32m1_b32(__riscv_vand_vx_i32m1(a, 1, vl), 0, vl);
        size_t cnt = __riscv_vcpop_m_b32(odd, vl);
        __riscv_vse32_v_i32m1((int32_t *)uv + vkept, __riscv_vcompress_vm_i32m1(a, odd, vl), cnt);
        vkept += (long)cnt;
        i += vl;
    }
    for (long i = 0; i < n; i++) {
        is[i] = ia[i] < ib[i] ? (int32_t)((uint32_t)ia[i] + (uint32_t)ib[i]) : ic[i];
        if (ia[i] & 1) us[kept++] = (uint32_t)ia[i];
    }
    CHECK_ARR("vmslt + masked vadd (mask undisturbed)", iv, is, n);
    checks++;
    if (kept != vkept) fail("vcpop.m count", n, (u64)vkept, (u64)kept);
    else CHECK_ARR("vcompress", uv, us, kept);

    // vrgather: reverse each group of VLMAX e16 elements.
    n = rlen();
    size_t vlmax = __riscv_vsetvlmax_e16m2();
    for (long i = 0; i < n;) {
        size_t vl = __riscv_vsetvl_e16m2(n - i);
        vuint16m2_t idx = __riscv_vrsub_vx_u16m2(__riscv_vid_v_u16m2(vl), (uint16_t)(vl - 1), vl);
        __riscv_vse16_v_u16m2(hv + i, __riscv_vrgather_vv_u16m2(__riscv_vle16_v_u16m2(ha + i, vl), idx, vl), vl);
        i += vl;
    }
    for (long i = 0; i < n; i += (long)vlmax) {
        long vl = n - i < (long)vlmax ? n - i : (long)vlmax;
        for (long j = 0; j < vl; j++) hs[i + j] = ha[i + vl - 1 - j];
    }
    CHECK_ARR("vrgather.vv (reverse)", hv, hs, n);
}

// ---- fixed point, Zvbb and Zvkb ----

// GCC 16 has no intrinsic for Zvbb's vcpop.v. The vsetvli repeats the
// caller's vl and vtype, so the compiler's idea of them stays right.
static inline vuint32m4_t vcpopv_u32m4(vuint32m4_t a, size_t vl) {
    vuint32m4_t r;
    __asm__("vsetvli zero, %2, e32, m4, ta, ma\n vcpop.v %0, %1" : "=&vr"(r) : "vr"(a), "r"(vl));
    return r;
}

static void test_fixed_bits(void) {
    long n = rlen();
    for (long i = 0; i < n;) {
        size_t vl = __riscv_vsetvl_e16m2(n - i);
        vint16m2_t a = __riscv_vle16_v_i16m2((int16_t *)ha + i, vl);
        vint16m2_t b = __riscv_vle16_v_i16m2((int16_t *)ia + i, vl);
        vint16m2_t s = __riscv_vsmul_vv_i16m2(a, b, __RISCV_VXRM_RNU, vl);
        s = __riscv_vssub_vv_i16m2(s, b, vl);
        vint8m1_t nc = __riscv_vnclip_wx_i8m1(s, 4, __RISCV_VXRM_RDN, vl);
        __riscv_vse8_v_i8m1((int8_t *)bv + i, nc, vl);
        i += vl;
    }
    for (long i = 0; i < n; i++) {
        int32_t a = ((int16_t *)ha)[i], b = ((int16_t *)ia)[i];
        int32_t p = a * b;
        int32_t s = (a == -32768 && b == -32768) ? 32767 : (int32_t)((p + (1 << 14)) >> 15);
        if (s > 32767) s = 32767;
        s -= b;
        if (s > 32767) s = 32767;
        if (s < -32768) s = -32768;
        int32_t c = s >> 4;
        bs[i] = (uint8_t)(c > 127 ? 127 : c < -128 ? -128 : c);
    }
    CHECK_ARR("vsmul/vssub/vnclip (fixed point)", bv, bs, n);

    n = rlen();
    for (long i = 0; i < n;) {
        size_t vl = __riscv_vsetvl_e32m4(n - i);
        vuint32m4_t a = __riscv_vle32_v_u32m4((uint32_t *)ia + i, vl);
        vuint32m4_t b = __riscv_vle32_v_u32m4((uint32_t *)ib + i, vl);
        vuint32m4_t r = __riscv_vrev8_v_u32m4(a, vl);
        r = __riscv_vadd_vv_u32m4(r, __riscv_vbrev_v_u32m4(b, vl), vl);
        r = __riscv_vxor_vv_u32m4(r, __riscv_vclz_v_u32m4(a, vl), vl);
        r = __riscv_vadd_vv_u32m4(r, __riscv_vctz_v_u32m4(b, vl), vl);
        r = __riscv_vadd_vv_u32m4(r, vcpopv_u32m4(a, vl), vl);
        r = __riscv_vandn_vv_u32m4(r, b, vl);
        r = __riscv_vor_vv_u32m4(r, __riscv_vrol_vv_u32m4(a, b, vl), vl);
        r = __riscv_vxor_vv_u32m4(r, __riscv_vror_vx_u32m4(b, 7, vl), vl);
        __riscv_vse32_v_u32m4(uv + i, r, vl);
        i += vl;
    }
    for (long i = 0; i < n; i++) {
        uint32_t a = (uint32_t)ia[i], b = (uint32_t)ib[i], br = 0;
        for (int k = 0; k < 32; k++) br |= ((b >> k) & 1u) << (31 - k);
        uint32_t r = __builtin_bswap32(a) + br;
        r ^= a ? (uint32_t)__builtin_clz(a) : 32u;
        r += b ? (uint32_t)__builtin_ctz(b) : 32u;
        r += (uint32_t)__builtin_popcount(a);
        r &= ~b;
        unsigned sh = b & 31;
        r |= sh ? (a << sh) | (a >> (32 - sh)) : a;
        r ^= (b >> 7) | (b << 25);
        us[i] = r;
    }
    CHECK_ARR("Zvbb/Zvkb: vrev8 vbrev vclz vctz vcpop vandn vrol vror", uv, us, n);

    n = rlen() / 2;
    for (long i = 0; i < n;) {
        size_t vl = __riscv_vsetvl_e16m1(n - i);
        vuint32m2_t w = __riscv_vwsll_vx_u32m2(__riscv_vle16_v_u16m1(ha + i, vl), 9, vl);
        __riscv_vse32_v_u32m2(uv + i, w, vl);
        i += vl;
    }
    for (long i = 0; i < n; i++) us[i] = (uint32_t)ha[i] << 9;
    CHECK_ARR("vwsll (Zvbb)", uv, us, n);
}

// ---- GCC's own vectorizer ----

__attribute__((noipa, optimize("O3", "tree-vectorize")))
static void autovec_saxpy(float *y, const float *x, float a, long n) {
    for (long i = 0; i < n; i++) y[i] = a * x[i] + y[i];
}

__attribute__((noipa))
static void scalar_saxpy(float *y, const float *x, float a, long n) {
    for (long i = 0; i < n; i++) y[i] = a * x[i] + y[i];
}

__attribute__((noipa, optimize("O3", "tree-vectorize")))
static long autovec_hist(const uint8_t *p, long n, uint32_t *h) {
    long s = 0;
    for (long i = 0; i < n; i++) { s += p[i] * (long)(i & 7); h[i] = p[i] > 128 ? p[i] - 128u : 0u; }
    return s;
}

__attribute__((noipa))
static long scalar_hist(const uint8_t *p, long n, uint32_t *h) {
    long s = 0;
    for (long i = 0; i < n; i++) { s += p[i] * (long)(i & 7); h[i] = p[i] > 128 ? p[i] - 128u : 0u; }
    return s;
}

static void test_autovec(void) {
    long n = rlen();
    for (long i = 0; i < n; i++) { fv[i] = fc[i]; fs[i] = fc[i]; }
    autovec_saxpy(fv, fa, 1.5f, n);
    scalar_saxpy(fs, fa, 1.5f, n);
    {
        uint32_t *g = (uint32_t *)fv, *w = (uint32_t *)fs;
        CHECK_ARR("autovectorized saxpy", g, w, n);
    }
    n = rlen();
    long a = autovec_hist(ba, n, uv), b = scalar_hist(ba, n, us);
    checks++;
    if (a != b) fail("autovectorized weighted sum", n, (u64)a, (u64)b);
    CHECK_ARR("autovectorized clamp", uv, us, n);
}

// ---- what the OS adds: paging, fault-only-first, context switches, kernel copies ----

static void test_paging(void) {
    long pg = 4096, pages = 64;
    // Fresh anonymous memory: every page's first touch is a vector access, so
    // loads and stores fault partway through, LMUL 8 spanning pages.
    uint8_t *m = mmap(NULL, pages * pg, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    if (m == MAP_FAILED) { printf("  mmap failed\n"); failures++; return; }
    long n = pages * pg - 3;
    uint8_t *dst = m + 3;   // misaligned for e32 at the start
    // Store a pattern with vector stores into untouched pages.
    for (long i = 0; i < n;) {
        size_t vl = __riscv_vsetvl_e8m8(n - i);
        vuint8m8_t v = __riscv_vadd_vx_u8m8(__riscv_vid_v_u8m8(vl), (uint8_t)(i * 7), vl);
        __riscv_vse8_v_u8m8(dst + i, v, vl);
        i += vl;
    }
    checks++;
    for (long i = 0, done = 0; i < n && !done;) {
        size_t vl = __riscv_vsetvl_e8m8(n - i);
        for (size_t j = 0; j < vl; j++)
            if (dst[i + (long)j] != (uint8_t)(i * 7 + (long)j)) {
                fail("vse8 m8 into untouched pages", i + (long)j, dst[i + (long)j], (uint8_t)(i * 7 + (long)j));
                done = 1;
                break;
            }
        i += vl;
    }
    munmap(m, pages * pg);

    // Loads from untouched pages (read as zeros) through a strided e64 load
    // with one element per page: each element its own fault.
    m = mmap(NULL, pages * pg, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    m[5 * pg + 8] = 0x5a;
    u64 out[64];
    size_t vl = __riscv_vsetvl_e64m8((size_t)pages);
    __riscv_vse64_v_u64m8(out, __riscv_vlse64_v_u64m8((u64 *)(m + 8), pg, vl), vl);
    checks++;
    for (size_t i = 0; i < vl; i++) {
        u64 want = i == 5 ? 0x5a : 0;
        if (out[i] != want) { fail("vlse64 one fault per element", (long)i, out[i], want); break; }
    }

    // Fault-only-first: a string that runs to the end of a mapped page, with
    // the next page unmapped. vle8ff must stop at the boundary (vl trimmed),
    // not take a fault, and a strlen built on it must find the terminator.
    munmap(m + pg, pg);
    uint8_t *s = m + pg - 300;
    for (int i = 0; i < 299; i++) s[i] = (uint8_t)('a' + i % 26);
    s[299] = 0;
    long len = 0;
    for (;;) {
        size_t avl = __riscv_vsetvlmax_e8m8(), got;
        vuint8m8_t v = __riscv_vle8ff_v_u8m8(s + len, &got, avl);
        long z = __riscv_vfirst_m_b1(__riscv_vmseq_vx_u8m8_b1(v, 0, got), got);
        if (z >= 0) { len += z; break; }
        len += (long)got;
        if (got == 0 || len > 4096) break;
    }
    checks++;
    if (len != 299) fail("vle8ff strlen up to an unmapped page", 0, (u64)len, 299);
    munmap(m, pages * pg);
}

// All 32 vector registers set to a pattern from the seed, then read back with
// whole-register moves (VLEN up to 1024).
static u64 vregbuf[32 * 16];

#define VREGS_ASM(op, ...)                                                   \
    __asm__ volatile(                                                        \
        "csrr t2, vlenb\n slli t2, t2, 3\n mv t1, %0\n"                     \
        op "8r.v v0, (t1)\n add t1, t1, t2\n"                               \
        op "8r.v v8, (t1)\n add t1, t1, t2\n"                               \
        op "8r.v v16, (t1)\n add t1, t1, t2\n"                              \
        op "8r.v v24, (t1)\n"                                               \
        :: "r"(vregbuf) : "t1", "t2", "memory" __VA_ARGS__)
#define ALL_VREGS , "v0", "v1", "v2", "v3", "v4", "v5", "v6", "v7", "v8",     \
    "v9", "v10", "v11", "v12", "v13", "v14", "v15", "v16", "v17", "v18",     \
    "v19", "v20", "v21", "v22", "v23", "v24", "v25", "v26", "v27", "v28",    \
    "v29", "v30", "v31"

static void vregs_set(u64 seed) {
    for (int i = 0; i < 32 * 16; i++) vregbuf[i] = seed * 0x100000001b3ull + (u64)i;
    VREGS_ASM("vl", ALL_VREGS);
}

static int vregs_check(u64 seed) {
    // Nothing between vregs_set and here may touch a vector register: no
    // zeroing loop first, which GCC would turn into vector stores.
    VREGS_ASM("vs");
    long words = (long)__riscv_vsetvlmax_e8m1() * 32 / 8;
    for (long i = 0; i < words; i++)
        if (vregbuf[i] != seed * 0x100000001b3ull + (u64)i) return (int)i + 1;
    return 0;
}

// Spins on scalar code long enough for the timer to preempt it now and then.
__attribute__((noipa))
static u64 spin(u64 x, long n) {
    for (long i = 0; i < n; i++) x = x * 6364136223846793005ull + 1442695040888963407ull;
    return x;
}

static void test_context(int rounds) {
    // Several processes, each holding its own pattern in all 32 vector
    // registers while it spins, so that the kernel preempts them in turn and
    // has to save and restore each one's registers. No system call may come
    // between setting the registers and checking them: the syscall ABI
    // clobbers the vector registers (Linux discards their state on every
    // ecall). Between rounds, pipe I/O of 4 KiB, which the kernel copies to and
    // from user space with V (above RISCV_ISA_V_UCOPY_THRESHOLD).
    int procs = 4;
    for (int p = 0; p < procs; p++) {
        if (fork() == 0) {
            static uint8_t buf[8192], back[8192];
            int bad = 0, q[2];
            u64 x = (u64)p;
            if (pipe(q) < 0) exit(1);
            for (int r = 0; r < rounds * 30 && !bad; r++) {
                u64 seed = (u64)p * 1000003u + (u64)r;
                vregs_set(seed);
                x = spin(x, 300000);
                int w = vregs_check(seed);
                if (w) bad = w;
                for (int i = 0; i < 4096; i++) buf[i] = (uint8_t)(seed + (u64)i * 31 + x);
                if (write(q[1], buf, 4096) != 4096 || read(q[0], back, 4096) != 4096) bad = 1000000;
                for (int i = 0; i < 4096 && !bad; i++) if (back[i] != buf[i]) bad = 2000000 + i;
            }
            if (bad) printf("  FAIL child %d: %s (index %d)\n", p,
                            bad >= 2000000 ? "pipe data corrupted" : bad >= 1000000 ? "pipe I/O short" :
                            "vector registers changed while preempted", bad % 1000000 - (bad < 1000000));
            exit(bad ? 1 : 0);
        }
    }
    for (int p = 0; p < procs; p++) {
        int st = 0;
        wait(&st);
        checks++;
        if (!WIFEXITED(st) || WEXITSTATUS(st)) failures++;
    }
    // How often the children were preempted, to show the check meant something.
    struct rusage ru;
    if (my_syscall2(__NR_getrusage, RUSAGE_CHILDREN, &ru) == 0)
        printf("vtest: %d processes, %ld involuntary context switches among them\n",
               procs, (long)ru.ru_nivcsw);
}

int main(int argc, char **argv) {
    int rounds = argc > 1 ? atoi(argv[1]) : 1;
    if (rounds < 1) rounds = 1;
    unsigned long hw = getauxval(AT_HWCAP);
    long ctl = prctl(PR_RISCV_V_GET_CONTROL, 0, 0, 0, 0);
    printf("vtest: AT_HWCAP 0x%lx (V %s), PR_RISCV_V_GET_CONTROL 0x%lx\n",
           hw, (hw & HWCAP_V) ? "yes" : "NO", (unsigned long)ctl);
    if (!(hw & HWCAP_V)) {
        printf("vtest: the kernel does not offer V to user space; stopping\n");
        return 2;
    }
    printf("vtest: VLEN %lu\n", (unsigned long)__riscv_vsetvlmax_e8m1() * 8);
    for (int r = 0; r < rounds; r++) {
        fill();
        for (int k = 0; k < 20; k++) {
            test_int();
            test_fp();
            test_mem();
            test_fixed_bits();
            test_autovec();
        }
        test_paging();
        printf("vtest: round %d: %lu checks, %lu failures\n", r + 1, checks, failures);
    }
    test_context(rounds);
    printf("vtest: %s (%lu checks, %lu failures)\n", failures ? "FAILED" : "PASSED", checks, failures);
    return failures ? 1 : 0;
}
