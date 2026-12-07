// rtl/fpu.sv on its own, against Berkeley softfloat as Spike builds it
// (RISC-V's specialization: canonical NaNs, tininess after rounding): every
// operation, both formats, every rounding mode, on random operands weighted
// toward the hard cases -- zeros, infinities, NaNs, subnormals, the edges of
// the exponent range, and operands close enough to cancel. Each result and
// its flags must match softfloat's bit for bit. Spike's instructions wrap
// softfloat the same way (riscv/insns/f*.h), so this is the check the
// lockstep runs make, a million times faster.
//
//   fpu_test [--count N] [--seed N] [--op NAME]

#include "Vfpu.h"
#include "verilated.h"

extern "C" {
#include "softfloat.h"
}

#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <random>
#include <string>

double sc_time_stamp() { return 0; }

namespace {

using u32 = uint32_t;
using u64 = uint64_t;

// As rtl/core_pkg.sv's fpu_op_t.
enum Op { FMA, ADD, MUL, DIV, SQRT, SGNJ, MINMAX, CMP, F2I, I2F, F2F, MV_XF, MV_FX, CLASS, NUM_OPS };
const char *OP_NAMES[] = {"fma", "add", "mul", "div", "sqrt", "sgnj", "minmax", "cmp",
                          "f2i", "i2f", "f2f", "mv_xf", "mv_fx", "class"};

struct Case {
    Op op;
    bool dbl;
    unsigned rm, funct3, neg, ity;
    u64 a, b, c;
};

struct Out {
    u64 value;
    unsigned flags;
};

constexpr u64 BOX = 0xffffffff00000000ull;
constexpr u32 F32_SIGN = 0x80000000u;
constexpr u64 F64_SIGN = 0x8000000000000000ull;

// Single precision as the core reads an f register: unboxed, or the
// canonical NaN when not properly boxed.
float32_t unbox32(u64 v) { return {(v & BOX) == BOX ? static_cast<u32>(v) : 0x7fc00000u}; }
u64 box32(float32_t f) { return BOX | f.v; }
u64 sext32(u64 v) { return static_cast<u64>(static_cast<int64_t>(static_cast<int32_t>(v))); }

bool isNan32(float32_t f) { return (f.v & 0x7f800000u) == 0x7f800000u && (f.v & 0x7fffffu); }
bool isNan64(float64_t f) { return (f.v & 0x7ff0000000000000ull) == 0x7ff0000000000000ull && (f.v & 0xfffffffffffffull); }

// What Spike's instruction does with the case (riscv/insns/*.h).
Out reference(const Case &k) {
    softfloat_roundingMode = static_cast<uint_fast8_t>(k.rm);
    softfloat_exceptionFlags = 0;
    u64 r = 0;
    if (k.dbl) {
        const float64_t a{k.a}, b{k.b};
        float64_t c{k.c};
        switch (k.op) {
        case FMA: {
            float64_t x = a;
            if (k.neg & 2) x.v ^= F64_SIGN;
            if (k.neg & 1) c.v ^= F64_SIGN;
            r = f64_mulAdd(x, b, c).v;
            break;
        }
        case ADD: r = (k.neg & 1 ? f64_sub(a, b) : f64_add(a, b)).v; break;
        case MUL: r = f64_mul(a, b).v; break;
        case DIV: r = f64_div(a, b).v; break;
        case SQRT: r = f64_sqrt(a).v; break;
        case SGNJ: {
            const u64 s = k.funct3 == 0 ? b.v & F64_SIGN : k.funct3 == 1 ? ~b.v & F64_SIGN : (a.v ^ b.v) & F64_SIGN;
            r = (a.v & ~F64_SIGN) | s;
            break;
        }
        case MINMAX: {
            if (k.funct3 == 0) {
                const bool less = f64_lt_quiet(a, b) || (f64_eq(a, b) && (a.v & F64_SIGN));
                r = isNan64(a) && isNan64(b) ? 0x7ff8000000000000ull : (less || isNan64(b) ? a.v : b.v);
            } else {
                const bool greater = f64_lt_quiet(b, a) || (f64_eq(b, a) && (b.v & F64_SIGN));
                r = isNan64(a) && isNan64(b) ? 0x7ff8000000000000ull : (greater || isNan64(b) ? a.v : b.v);
            }
            break;
        }
        case CMP: r = k.funct3 == 2 ? f64_eq(a, b) : k.funct3 == 1 ? f64_lt(a, b) : f64_le(a, b); break;
        case F2I:
            switch (k.ity) {
            case 0: r = sext32(static_cast<u32>(f64_to_i32(a, k.rm, true))); break;
            case 1: r = sext32(f64_to_ui32(a, k.rm, true)); break;
            case 2: r = static_cast<u64>(f64_to_i64(a, k.rm, true)); break;
            default: r = f64_to_ui64(a, k.rm, true); break;
            }
            break;
        case I2F:
            switch (k.ity) {
            case 0: r = i32_to_f64(static_cast<int32_t>(k.a)).v; break;
            case 1: r = ui32_to_f64(static_cast<u32>(k.a)).v; break;
            case 2: r = i64_to_f64(static_cast<int64_t>(k.a)).v; break;
            default: r = ui64_to_f64(k.a).v; break;
            }
            break;
        case F2F: r = f32_to_f64(unbox32(k.a)).v; break;   // FCVT.D.S
        case MV_XF: r = k.a; break;
        case MV_FX: r = k.a; break;
        case CLASS: r = f64_classify(a); break;
        default: break;
        }
    } else {
        const float32_t a = unbox32(k.a), b = unbox32(k.b);
        float32_t c = unbox32(k.c);
        bool fres = true;
        switch (k.op) {
        case FMA: {
            float32_t x = a;
            if (k.neg & 2) x.v ^= F32_SIGN;
            if (k.neg & 1) c.v ^= F32_SIGN;
            r = f32_mulAdd(x, b, c).v;
            break;
        }
        case ADD: r = (k.neg & 1 ? f32_sub(a, b) : f32_add(a, b)).v; break;
        case MUL: r = f32_mul(a, b).v; break;
        case DIV: r = f32_div(a, b).v; break;
        case SQRT: r = f32_sqrt(a).v; break;
        case SGNJ: {
            const u32 s = k.funct3 == 0 ? b.v & F32_SIGN : k.funct3 == 1 ? ~b.v & F32_SIGN : (a.v ^ b.v) & F32_SIGN;
            r = (a.v & ~F32_SIGN) | s;
            break;
        }
        case MINMAX: {
            if (k.funct3 == 0) {
                const bool less = f32_lt_quiet(a, b) || (f32_eq(a, b) && (a.v & F32_SIGN));
                r = isNan32(a) && isNan32(b) ? 0x7fc00000u : (less || isNan32(b) ? a.v : b.v);
            } else {
                const bool greater = f32_lt_quiet(b, a) || (f32_eq(b, a) && (b.v & F32_SIGN));
                r = isNan32(a) && isNan32(b) ? 0x7fc00000u : (greater || isNan32(b) ? a.v : b.v);
            }
            break;
        }
        case CMP:
            fres = false;
            r = k.funct3 == 2 ? f32_eq(a, b) : k.funct3 == 1 ? f32_lt(a, b) : f32_le(a, b);
            break;
        case F2I:
            fres = false;
            switch (k.ity) {
            case 0: r = sext32(static_cast<u32>(f32_to_i32(a, k.rm, true))); break;
            case 1: r = sext32(f32_to_ui32(a, k.rm, true)); break;
            case 2: r = static_cast<u64>(f32_to_i64(a, k.rm, true)); break;
            default: r = f32_to_ui64(a, k.rm, true); break;
            }
            break;
        case I2F:
            switch (k.ity) {
            case 0: r = i32_to_f32(static_cast<int32_t>(k.a)).v; break;
            case 1: r = ui32_to_f32(static_cast<u32>(k.a)).v; break;
            case 2: r = i64_to_f32(static_cast<int64_t>(k.a)).v; break;
            default: r = ui64_to_f32(k.a).v; break;
            }
            break;
        case F2F: r = f64_to_f32(float64_t{k.a}).v; break;  // FCVT.S.D
        case MV_XF: fres = false; r = sext32(k.a); break;
        case MV_FX: r = static_cast<u32>(k.a); break;
        case CLASS: fres = false; r = f32_classify(a); break;
        default: break;
        }
        if (fres) r = box32(float32_t{static_cast<u32>(r)});
    }
    return {r, softfloat_exceptionFlags};
}

// Operands: mostly the awkward ones.
struct Gen {
    std::mt19937_64 rng;
    explicit Gen(u64 seed) : rng(seed) {}
    u64 bits() { return rng(); }
    unsigned below(unsigned n) { return static_cast<unsigned>(rng() % n); }

    u64 f64() {
        const u64 sign = (rng() & 1) ? F64_SIGN : 0;
        u64 frac = rng() & 0xfffffffffffffull;
        switch (below(16)) {
        case 0: return sign;                                            // zero
        case 1: return sign | 0x7ff0000000000000ull;                    // infinity
        case 2: return 0x7ff8000000000000ull | (rng() & 0x7ffffffffffffull);  // quiet NaN
        case 3: return 0x7ff0000000000000ull | (frac & 0x7ffffffffffffull ? frac & 0x7ffffffffffffull : 1);  // signaling
        case 4: return sign | (frac >> below(52));                      // subnormal
        case 5: return sign | (static_cast<u64>(1 + below(3)) << 52) | frac;     // near the bottom
        case 6: return sign | (static_cast<u64>(0x7fe - below(3)) << 52) | frac; // near the top
        case 7: return sign | 0x3ff0000000000000ull | (below(2) ? 0 : (below(2) ? frac & 0xff : ~frac & 0xfffffffffffffull));
        case 8: return sign | (static_cast<u64>(0x3ff + below(64) - 32) << 52) | (frac & ~((1ull << below(52)) - 1));
        default: return sign | (static_cast<u64>(0x3ff + static_cast<int>(below(200)) - 100) << 52) | frac;
        }
    }
    u32 f32raw() {
        const u32 sign = (rng() & 1) ? F32_SIGN : 0;
        u32 frac = static_cast<u32>(rng()) & 0x7fffffu;
        switch (below(16)) {
        case 0: return sign;
        case 1: return sign | 0x7f800000u;
        case 2: return 0x7fc00000u | (static_cast<u32>(rng()) & 0x3fffffu);
        case 3: return 0x7f800000u | ((frac & 0x3fffffu) ? frac & 0x3fffffu : 1);
        case 4: return sign | (frac >> below(23));
        case 5: return sign | ((1 + below(3)) << 23) | frac;
        case 6: return sign | ((0xfe - below(3)) << 23) | frac;
        case 7: return sign | 0x3f800000u | (below(2) ? 0 : (below(2) ? frac & 0xff : ~frac & 0x7fffffu));
        case 8: return sign | ((0x7f + below(32) - 16) << 23) | (frac & ~((1u << below(23)) - 1));
        default: return sign | ((0x7f + below(80) - 40) << 23) | frac;
        }
    }
    u64 f32() {
        // Now and then not NaN-boxed, which reads as the canonical NaN.
        return below(40) == 0 ? (rng() & ~BOX) | f32raw() : BOX | f32raw();
    }
    u64 integer() {
        switch (below(6)) {
        case 0: return rng() >> below(64);
        case 1: return -(rng() >> below(64));
        case 2: return sext32(rng());
        case 3: return static_cast<u64>(static_cast<int64_t>(below(2000)) - 1000);
        default: return rng();
        }
    }
    // Operands whose product or quotient lands at the edge of the normal
    // range (or of overflow), where tininess after rounding and the
    // overflow threshold are decided.
    void edge(Case &k) {
        softfloat_roundingMode = softfloat_round_near_even;
        const bool top = below(4) == 0;
        if (k.dbl) {
            const u64 t = top ? 0x7fefffffffffffffull - below(3) : 0x0010000000000000ull - below(3) + below(2) * 2;
            const float64_t x{(gen64sign()) | 0x3ff0000000000000ull | (rng() & 0xfffffffffffffull)};
            k.a = x.v;
            k.b = (k.op == DIV ? f64_div(x, float64_t{t}) : f64_div(float64_t{t}, x)).v;
            if (k.op == FMA && below(2)) k.c = (rng() & F64_SIGN) | (rng() & 0x000fffffffffffffull) >> below(52);
        } else {
            const u32 t = top ? 0x7f7fffffu - below(3) : 0x00800000u - below(3) + below(2) * 2;
            const float32_t x{static_cast<u32>(gen64sign() >> 32) | 0x3f800000u | (static_cast<u32>(rng()) & 0x7fffffu)};
            k.a = box32(x);
            k.b = box32(k.op == DIV ? f32_div(x, float32_t{t}) : f32_div(float32_t{t}, x));
            if (k.op == FMA && below(2)) k.c = box32(float32_t{(static_cast<u32>(rng()) & F32_SIGN) | ((static_cast<u32>(rng()) & 0x7fffffu) >> below(23))});
        }
        softfloat_exceptionFlags = 0;
    }
    u64 gen64sign() { return rng() & F64_SIGN; }

    // An FMA whose addend nearly cancels the product: c = -(a*b) give or
    // take, so the sum loses most of its bits.
    void cancel(Case &k) {
        softfloat_roundingMode = softfloat_round_near_even;
        if (k.dbl) {
            float64_t p = f64_mul(float64_t{k.a}, float64_t{k.b});
            k.c = (p.v ^ F64_SIGN) + (below(5) - 2);
        } else {
            float32_t p = f32_mul(unbox32(k.a), unbox32(k.b));
            k.c = box32(float32_t{(p.v ^ F32_SIGN) + (below(5) - 2)});
        }
        softfloat_exceptionFlags = 0;
    }
};

}  // namespace

int main(int argc, char **argv) {
    u64 count = 200000, seed = 1;
    int only = -1;
    for (int i = 1; i < argc; ++i) {
        const std::string a = argv[i];
        if (a == "--count" && i + 1 < argc) count = std::strtoull(argv[++i], nullptr, 0);
        else if (a == "--seed" && i + 1 < argc) seed = std::strtoull(argv[++i], nullptr, 0);
        else if (a == "--op" && i + 1 < argc) {
            const std::string name = argv[++i];
            for (int o = 0; o < NUM_OPS; ++o) if (name == OP_NAMES[o]) only = o;
            if (only < 0) { std::fprintf(stderr, "fpu_test: no op %s\n", name.c_str()); return 2; }
        } else {
            std::fprintf(stderr, "usage: fpu_test [--count N] [--seed N] [--op NAME]\n");
            return 2;
        }
    }

    VerilatedContext ctx;
    Vfpu top(&ctx);
    auto clock = [&] {
        top.clk = 0;
        top.eval();
        top.clk = 1;
        top.eval();
    };
    top.rst = 1;
    top.start = 0;
    clock();
    clock();
    top.rst = 0;

    Gen gen(seed);
    u64 failures = 0, perOp[NUM_OPS] = {};
    for (u64 n = 0; n < count; ++n) {
        Case k{};
        k.op = static_cast<Op>(only >= 0 ? only : static_cast<int>(gen.below(NUM_OPS)));
        k.dbl = gen.below(2);
        k.rm = gen.below(5);
        // The core sets neg for the FMAs, and for ADD only FSUB's bit.
        k.neg = k.op == FMA ? gen.below(4) : k.op == ADD ? gen.below(2) : 0;
        k.ity = gen.below(4);
        switch (k.op) {
        case SGNJ: k.funct3 = gen.below(3); break;
        case MINMAX: k.funct3 = gen.below(2); break;
        case CMP: k.funct3 = gen.below(3); break;
        default: k.funct3 = 0; break;
        }
        auto fl = [&] { return k.dbl ? gen.f64() : gen.f32(); };
        k.a = fl();
        k.b = fl();
        k.c = fl();
        if (k.op == ADD && gen.below(3) == 0) {     // near-cancelling sums
            k.b = k.a ^ (k.dbl ? F64_SIGN : F32_SIGN);
            k.b += gen.below(5) - 2;
            k.neg = 0;
        }
        if (k.op == FMA && gen.below(3) == 0) gen.cancel(k);
        if ((k.op == MUL || k.op == DIV || k.op == FMA) && gen.below(3) == 0) gen.edge(k);
        if (k.op == F2F && !k.dbl && gen.below(2) == 0) {
            // Doubles at single precision's underflow and overflow edges.
            const u64 e = gen.below(2) ? 0x381 - gen.below(3) : 0x47e + gen.below(2);
            k.a = (gen.bits() & F64_SIGN) | (e << 52)
                | (gen.below(2) ? 0xfffffffffffffull - (gen.bits() & 0x3fffffffull) : gen.bits() & 0xfffffffffffffull);
        }
        if (k.op == I2F || k.op == MV_FX) k.a = gen.integer();
        if (k.op == MV_XF && !k.dbl) k.a = gen.bits();
        if (k.op == F2F) k.a = k.dbl ? gen.f32() : gen.f64();      // from the other format
        if (k.op == F2I && gen.below(3) == 0) {
            // Near the integer ranges' edges.
            const double edges[] = {2147483647.0, 2147483648.0, -2147483648.0, -2147483649.0,
                                    4294967295.0, 4294967296.0, 9223372036854775807.0,
                                    -9223372036854775808.0, 18446744073709551615.0, -0.5, 0.5, -1.0};
            double e = edges[gen.below(12)];
            u64 bits;
            std::memcpy(&bits, &e, 8);
            if (k.dbl) k.a = bits + gen.below(5) - 2;
            else {
                float f = static_cast<float>(e);
                u32 fb;
                std::memcpy(&fb, &f, 4);
                k.a = BOX | (fb + gen.below(5) - 2);
            }
        }

        top.op = k.op;
        top.dbl = k.dbl;
        top.rm = k.rm;
        top.funct3 = k.funct3;
        top.neg = k.neg;
        top.ity = k.ity;
        top.a = k.a;
        top.b = k.b;
        top.c = k.c;
        top.start = 1;
        clock();
        top.start = 0;
        unsigned cycles = 0;
        while (!top.done && cycles < 200) { clock(); ++cycles; }
        const Out want = reference(k);
        const u64 got = top.result;
        const unsigned gotFlags = top.flags;
        clock();    // back to idle
        ++perOp[k.op];
        if (!top.done && cycles >= 200) {
            std::printf("TIMEOUT op %s\n", OP_NAMES[k.op]);
            return 1;
        }
        if (got != want.value || gotFlags != want.flags) {
            if (++failures <= 20)
                std::printf("MISMATCH %s.%c rm %u f3 %u neg %u ity %u a %016llx b %016llx c %016llx: "
                            "fpu %016llx flags %02x, softfloat %016llx flags %02x\n",
                            OP_NAMES[k.op], k.dbl ? 'd' : 's', k.rm, k.funct3, k.neg, k.ity,
                            (unsigned long long)k.a, (unsigned long long)k.b, (unsigned long long)k.c,
                            (unsigned long long)got, gotFlags, (unsigned long long)want.value, want.flags);
        }
    }
    std::printf("fpu_test: %llu cases, %llu mismatches (seed %llu)\n", (unsigned long long)count,
                (unsigned long long)failures, (unsigned long long)seed);
    return failures ? 1 : 0;
}
