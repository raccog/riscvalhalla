// Checks rtl/fpu.sv alone against Berkeley SoftFloat, as Spike builds it: every
// operation, format and rounding mode, on operands near what is hard: zeros, NaNs,
// subnormal numbers, the ends of the range, sums that cancel, and results that are about
// to be subnormal or infinite. Operations follow each other through the pipeline as in
// the core, and wait at random where they can there.
//
//   fpu_test [CASES [SEED]]
#include <cmath>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <optional>
#include <random>

#include "Vfpu.h"
#include "verilated.h"

extern "C" {
#include "softfloat.h"
}

double sc_time_stamp() { return 0; }

namespace {

// As in riscv_pkg.sv.
enum Op { ADD, MUL, FMA, DIV, SQRT, CONVERT, FROM_INT, TO_INT, SIGN, MINMAX, COMPARE, CLASS,
          TO_X, FROM_X, LOAD_IMM, ROUND, TO_HALF, FROM_HALF, MOD_INT, OPS };
const char *const NAMES[] = {"add", "mul", "fma", "div", "sqrt", "convert", "from_int", "to_int",
                             "sign", "minmax", "compare", "class", "to_x", "from_x",
                             "load_imm", "round", "to_half", "from_half", "mod_int"};

// The stage whose result it is.
enum Stage { EXECUTE, COMMIT, WRITE };
Stage stage_of(Op op) { return op >= SIGN ? EXECUTE : op == TO_INT ? COMMIT : WRITE; }

struct Case {
  Op op;
  bool dbl;
  unsigned variant, rm;
  uint64_t a, b, c, x;
  unsigned imm;
};

struct Answer {
  uint64_t value;
  unsigned flags;
};

struct Single {
  using F = float32_t;
  static constexpr uint64_t SIGN = 1ull << 31, INF = 0x7f800000, QUIET = 1 << 22;
  static constexpr int FRACTION = 23, BIAS = 127, MAX = 255;
  static F in(uint64_t v) { return {v >> 32 == 0xffffffff ? uint32_t(v) : 0x7fc00000u}; }
  static uint64_t out(F f) { return 0xffffffff00000000ull | f.v; }
  static F add(F a, F b) { return f32_add(a, b); }
  static F sub(F a, F b) { return f32_sub(a, b); }
  static F mul(F a, F b) { return f32_mul(a, b); }
  static F div(F a, F b) { return f32_div(a, b); }
  static F sqrt(F a) { return f32_sqrt(a); }
  static F fma(F a, F b, F c) { return f32_mulAdd(a, b, c); }
  static bool eq(F a, F b) { return f32_eq(a, b); }
  static bool lt(F a, F b) { return f32_lt(a, b); }
  static bool le(F a, F b) { return f32_le(a, b); }
  static bool lt_quiet(F a, F b) { return f32_lt_quiet(a, b); }
  static bool le_quiet(F a, F b) { return f32_le_quiet(a, b); }
  static uint64_t classify(F a) { return f32_classify(a); }
  static F from_int(unsigned type, uint64_t v) {
    switch (type) {
      case 0: return i32_to_f32(int32_t(v));
      case 1: return ui32_to_f32(uint32_t(v));
      case 2: return i64_to_f32(int64_t(v));
      default: return ui64_to_f32(v);
    }
  }
  static uint64_t to_int(unsigned type, F a, unsigned rm) {
    switch (type) {
      case 0: return int64_t(int32_t(f32_to_i32(a, rm, true)));
      case 1: return int64_t(int32_t(f32_to_ui32(a, rm, true)));
      case 2: return f32_to_i64(a, rm, true);
      default: return f32_to_ui64(a, rm, true);
    }
  }
  static F convert(uint64_t v) { return f64_to_f32(float64_t{v}); }
  static F round(F a, unsigned rm, bool exact) { return f32_roundToInt(a, rm, exact); }
  static float16_t to_half(F a) { return f32_to_f16(a); }
  static F from_half(float16_t a) { return f16_to_f32(a); }
  static F constant(float32_t f) { return f; }
};

struct Double {
  using F = float64_t;
  static constexpr uint64_t SIGN = 1ull << 63, INF = 0x7ffull << 52, QUIET = 1ull << 51;
  static constexpr int FRACTION = 52, BIAS = 1023, MAX = 2047;
  static F in(uint64_t v) { return {v}; }
  static uint64_t out(F f) { return f.v; }
  static F add(F a, F b) { return f64_add(a, b); }
  static F sub(F a, F b) { return f64_sub(a, b); }
  static F mul(F a, F b) { return f64_mul(a, b); }
  static F div(F a, F b) { return f64_div(a, b); }
  static F sqrt(F a) { return f64_sqrt(a); }
  static F fma(F a, F b, F c) { return f64_mulAdd(a, b, c); }
  static bool eq(F a, F b) { return f64_eq(a, b); }
  static bool lt(F a, F b) { return f64_lt(a, b); }
  static bool le(F a, F b) { return f64_le(a, b); }
  static bool lt_quiet(F a, F b) { return f64_lt_quiet(a, b); }
  static bool le_quiet(F a, F b) { return f64_le_quiet(a, b); }
  static uint64_t classify(F a) { return f64_classify(a); }
  static F from_int(unsigned type, uint64_t v) {
    switch (type) {
      case 0: return i32_to_f64(int32_t(v));
      case 1: return ui32_to_f64(uint32_t(v));
      case 2: return i64_to_f64(int64_t(v));
      default: return ui64_to_f64(v);
    }
  }
  static uint64_t to_int(unsigned type, F a, unsigned rm) {
    switch (type) {
      case 0: return int64_t(int32_t(f64_to_i32(a, rm, true)));
      case 1: return int64_t(int32_t(f64_to_ui32(a, rm, true)));
      case 2: return f64_to_i64(a, rm, true);
      default: return f64_to_ui64(a, rm, true);
    }
  }
  static F convert(uint64_t v) { return f32_to_f64(Single::in(v)); }
  static F round(F a, unsigned rm, bool exact) { return f64_roundToInt(a, rm, exact); }
  static float16_t to_half(F a) { return f64_to_f16(a); }
  static F from_half(float16_t a) { return f16_to_f64(a); }
  static F constant(float32_t f) { return f32_to_f64(f); }
};

uint64_t box_half(uint64_t v) { return ~0xffffull | v; }

// FLI's, but for the least normal number.
const float CONSTANTS[] = {-1, 0, 0x1p-16, 0x1p-15, 0x1p-8, 0x1p-7, 0.0625, 0.125,
                           0.25, 0.3125, 0.375, 0.4375, 0.5, 0.625, 0.75, 0.875,
                           1, 1.25, 1.5, 1.75, 2, 2.5, 3, 4,
                           8, 16, 128, 256, 32768, 65536, INFINITY, NAN};

// FCVTMOD.W.D by the definition: the integer modulo 2^32, and FCVT.W.D's flags.
uint64_t mod_int(uint64_t v) {
  f64_to_i32(float64_t{v}, softfloat_round_minMag, true);
  const int exp = int(v >> 52 & 2047) - 1075;
  const uint64_t mant = (v & ((1ull << 52) - 1)) | 1ull << 52;
  if (exp == 2047 - 1075) return 0;
  const uint64_t integer = exp <= -64 || exp >= 64 ? 0 : exp < 0 ? mant >> -exp : mant << exp;
  return int64_t(int32_t(v >> 63 ? -integer : integer));
}

template <class T>
Answer reference(const Case &k) {
  using F = typename T::F;
  softfloat_roundingMode = k.rm;
  softfloat_exceptionFlags = 0;
  const F a = T::in(k.a), b = T::in(k.b), c = T::in(k.c);
  const auto is_nan = [](F f) { return (f.v & ~T::SIGN) > T::INF; };
  const auto negate = [](F f, bool yes) { return F{decltype(f.v)(f.v ^ (yes ? T::SIGN : 0))}; };
  uint64_t r = 0;
  switch (k.op) {
    case ADD: r = T::out(k.variant ? T::sub(a, b) : T::add(a, b)); break;
    case MUL: r = T::out(T::mul(a, b)); break;
    case FMA: r = T::out(T::fma(negate(a, k.variant & 2), b, negate(c, k.variant & 1))); break;
    case DIV: r = T::out(T::div(a, b)); break;
    case SQRT: r = T::out(T::sqrt(a)); break;
    case CONVERT: r = T::out(T::convert(k.a)); break;
    case FROM_INT: r = T::out(T::from_int(k.variant, k.x)); break;
    case TO_INT: r = T::to_int(k.variant, a, k.rm); break;
    case SIGN: {
      const uint64_t sign = k.variant == 0 ? b.v : k.variant == 1 ? ~b.v : a.v ^ b.v;
      r = T::out(F{decltype(a.v)((a.v & ~T::SIGN) | (sign & T::SIGN))});
      break;
    }
    case MINMAX: {
      const F low = k.variant & 1 ? b : a, high = k.variant & 1 ? a : b;
      F f = T::lt_quiet(low, high) || (T::eq(low, high) && (low.v & T::SIGN)) ? a : b;
      if (is_nan(a)) f = b;
      if (is_nan(b)) f = a;
      const bool nan = k.variant & 2 ? is_nan(a) || is_nan(b) : is_nan(a) && is_nan(b);
      if (nan) f = F{decltype(a.v)(T::INF | T::QUIET)};
      r = T::out(f);
      break;
    }
    case COMPARE:
      if (k.rm & 4) r = k.variant ? T::lt_quiet(a, b) : T::le_quiet(a, b);
      else r = k.variant == 2 ? T::eq(a, b) : k.variant ? T::lt(a, b) : T::le(a, b);
      break;
    case CLASS: r = T::classify(a); break;
    case TO_X:
      r = k.variant ? int64_t(int16_t(k.a)) : k.dbl ? k.a : int64_t(int32_t(k.a));
      break;
    case FROM_X:
      r = k.variant ? box_half(k.x & 0xffff) : k.dbl ? k.x : 0xffffffff00000000ull | uint32_t(k.x);
      break;
    case LOAD_IMM: {
      union { float f; uint32_t v; } u{CONSTANTS[k.imm]};
      F f = T::constant(float32_t{u.v});
      if (k.imm == 1) f = F{decltype(a.v)(1ull << T::FRACTION)};
      if (k.imm == 31) f = F{decltype(a.v)(T::INF | T::QUIET)};
      r = T::out(f);
      break;
    }
    case ROUND: r = T::out(T::round(a, k.rm, k.variant & 1)); break;
    case TO_HALF: r = box_half(T::to_half(a).v); break;
    case FROM_HALF:
      r = T::out(T::from_half({uint16_t(k.a >> 16 == 0xffffffffffff ? k.a : 0x7e00)}));
      break;
    default: r = mod_int(k.a);
  }
  return {r, softfloat_exceptionFlags};
}

struct Generator {
  std::mt19937_64 rng;
  uint64_t below(uint64_t n) { return rng() % n; }

  template <class T>
  uint64_t number() {
    const uint64_t fractions = (1ull << T::FRACTION) - 1, sign = rng() & T::SIGN;
    uint64_t fraction = rng() & fractions, exp = below(T::MAX);
    // Runs of ones and zeros.
    if (below(3) == 0) fraction = (fraction >> below(T::FRACTION)) ^ (below(2) ? fractions : 0);
    if (below(4) == 0) fraction &= ~0ull << below(T::FRACTION);
    switch (below(12)) {
      case 0: exp = 0; break;
      case 1: exp = 0, fraction = 0; break;
      case 2: exp = T::MAX, fraction = below(2) ? 0 : fraction; break;
      case 3: exp = 1 + below(3); break;
      case 4: exp = T::MAX - 1 - below(3); break;
      case 5: exp = below(2 * T::FRACTION); break;
      case 6: break;
      default: exp = T::BIAS + below(140) - 70; break;
    }
    const uint64_t v = sign | exp << T::FRACTION | fraction;
    return T::MAX == 2047 || below(50) == 0 ? v : 0xffffffff00000000ull | v;
  }

  uint64_t integer() {
    const uint64_t v = rng() >> below(64);
    switch (below(4)) {
      case 0: return -v;
      case 1: return (1ull << below(64)) + below(5) - 2;
      case 2: return (rng() & ~0ull << below(64)) >> below(64);
      default: return v;
    }
  }

  // Changes the last operand of a case so that its result is somewhere of interest.
  template <class T>
  void aim(Case &k) {
    using F = typename T::F;
    softfloat_roundingMode = softfloat_round_near_even;
    const F a = T::in(k.a), b = T::in(k.b);
    const auto nudged = [&](F f) { return T::out(F{decltype(f.v)(f.v + below(5) - 2)}); };
    // The least normal number, a subnormal one, or the greatest.
    const uint64_t least = 1ull << T::FRACTION;
    const uint64_t targets[] = {least, least, rng() & (least - 1), T::INF - 1};
    const F target{decltype(a.v)(targets[below(4)])};
    switch (k.op) {
      case ADD: k.b = nudged(F{decltype(a.v)(a.v ^ (k.variant ? 0 : T::SIGN))}); break;
      case MUL: k.b = nudged(T::div(target, a)); break;
      case DIV: k.b = nudged(T::div(a, target)); break;
      case FMA:
        if (below(2)) {
          const bool same = (k.variant >> 1 ^ k.variant) & 1;
          k.c = nudged(F{decltype(a.v)(T::mul(a, b).v ^ (same ? 0 : T::SIGN))});
        } else {
          k.b = nudged(T::div(target, a));
          if (below(2)) k.c = T::out(F{decltype(a.v)((rng() & T::SIGN) | (rng() & (least - 1)) >> below(T::FRACTION))});
        }
        break;
      case SQRT: k.a = nudged(T::mul(b, b)); break;
      case TO_INT: k.a = nudged(T::from_int(k.variant & 2, integer())); break;
      case COMPARE:
      case MINMAX: k.b = nudged(a); break;
      case ROUND: case MOD_INT: k.a = nudged(T::from_int(2, integer())); break;
      case TO_HALF: {
        // Halfway between two of its numbers, or near that.
        const uint64_t v = T::from_half({uint16_t(rng())}).v;
        k.a = nudged(F{decltype(a.v)(v | (rng() & 15) << (T::FRACTION - 13))});
        break;
      }
      default: break;
    }
  }

  Case next() {
    Case k{};
    k.op = Op(below(OPS));
    // These are the hardest.
    if (below(3) == 0) k.op = Op(below(5));
    k.dbl = below(2);
    k.rm = below(5);
    switch (k.op) {
      case ADD: case TO_X: case FROM_X: case ROUND: k.variant = below(2); break;
      case FMA: case FROM_INT: case TO_INT: case MINMAX: k.variant = below(4); break;
      case SIGN: k.variant = below(3); break;
      case COMPARE:
        k.variant = below(3);
        k.rm = k.variant < 2 && below(2) ? 4 : 0;
        break;
      case LOAD_IMM: k.imm = below(32); break;
      case MOD_INT: k.dbl = true; k.rm = softfloat_round_minMag; break;
      default: break;
    }
    const auto operand = [&](bool dbl) { return dbl ? number<Double>() : number<Single>(); };
    k.a = operand(k.dbl ^ (k.op == CONVERT));
    k.b = operand(k.dbl);
    k.c = operand(k.dbl);
    k.x = integer();
    if (k.op == FROM_HALF) {
      k.a = (below(50) ? ~0xffffull : rng() & ~0xffffull) | (rng() & 0xffff);
      if (below(4) == 0) k.a &= ~0x7c00ull;
    }
    if (k.op == TO_HALF && below(2)) {
      // With an exponent that a half can have, or nearly.
      const uint64_t exp = 14 + below(38);
      if (k.dbl) k.a = (k.a & ~Double::INF) | (exp + 1023 - 40) << 52;
      else k.a = (k.a & ~Single::INF) | (exp + 127 - 40) << 23;
    }
    if (k.op == CONVERT && !k.dbl && below(2)) {
      // A double with the exponent of a single, or near the ends of those.
      const uint64_t exps[] = {0x381 - below(30), 0x380 + below(3), 0x47d + below(4)};
      k.a = (k.a & ~Double::INF) | exps[below(3)] << 52;
    }
    if (below(3) == 0) k.dbl ? aim<Double>(k) : aim<Single>(k);
    return k;
  }
};

struct Slot {
  Case k;
  Answer want;
  uint64_t early;  // the result, if there is one before the last stage
};

uint64_t failures = 0;

void compare(const Slot &slot, uint64_t value, unsigned flags) {
  if (value == slot.want.value && flags == slot.want.flags) return;
  if (++failures > 20) return;
  const Case &k = slot.k;
  printf("%s.%c variant %u rm %u a %016llx b %016llx c %016llx x %016llx:\n"
         "    %016llx flags %02x, but SoftFloat %016llx flags %02x\n",
         NAMES[k.op], k.dbl ? 'd' : 's', k.variant, k.rm, (unsigned long long)k.a,
         (unsigned long long)k.b, (unsigned long long)k.c, (unsigned long long)k.x,
         (unsigned long long)value, flags, (unsigned long long)slot.want.value, slot.want.flags);
}

}  // namespace

int main(int argc, char **argv) {
  const uint64_t cases = argc > 1 ? strtoull(argv[1], nullptr, 0) : 10'000'000;
  Generator gen{std::mt19937_64(argc > 2 ? strtoull(argv[2], nullptr, 0) : 1)};

  VerilatedContext context;
  Vfpu top(&context);
  const auto settle = [&](bool clk) {
    top.clk = clk;
    top.eval();
  };
  top.rst = 1;
  settle(false);
  settle(true);
  top.rst = 0;

  std::optional<Slot> x, m, c, w;
  bool first = false;
  uint64_t started = 0, finished = 0, waited = 0;
  while (finished < cases) {
    if (!x && started < cases && gen.below(8) != 0) {
      Slot slot{gen.next(), {}, 0};
      slot.want = slot.k.dbl ? reference<Double>(slot.k) : reference<Single>(slot.k);
      x = slot;
      first = true;
      waited = 0;
      started++;
      const Case &k = slot.k;
      top.x_ctrl = k.op << 6 | k.dbl << 5 | k.variant << 3 | k.rm;
      top.x_imm = k.imm;
      top.x_a = k.a;
      top.x_b = k.b;
      top.x_c = k.c;
      top.x_int = k.x;
    }
    top.x_start = x && first;
    settle(false);
    const bool c_go = c.has_value();
    const bool m_go = m && gen.below(8) != 0;
    const bool x_go = x && top.x_done && (!m || m_go);
    top.x_go = x_go;
    settle(false);

    if (w) {
      compare(*w, stage_of(w->k.op) == WRITE ? top.w_result : w->early, top.w_flags);
      finished++;
    }
    if (c_go && stage_of(c->k.op) == COMMIT) c->early = top.c_int_result;
    if (x_go) x->early = top.x_result;
    if (x && ++waited > 200) {
      printf("%s hangs\n", NAMES[x->k.op]);
      return 1;
    }
    settle(true);

    first = false;
    w.reset();
    if (c_go) w = c, c.reset();
    if (m_go) c = m, m.reset();
    if (x_go) m = x, x.reset();
  }
  printf("%llu cases, %llu wrong\n", (unsigned long long)cases, (unsigned long long)failures);
  return failures != 0;
}
