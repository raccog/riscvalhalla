#include "softfp.h"

#include <stdexcept>

namespace softfp {
namespace {

using u128 = unsigned __int128;

// A binary interchange format. Written generically so that D can reuse the
// same rounding and arithmetic: every intermediate below stays exact in 128
// bits for significands up to binary64's 53.
template <typename T, unsigned EXP_BITS, unsigned FRAC_BITS>
struct Format {
    using Bits = T;
    static constexpr unsigned fracBits = FRAC_BITS;
    static constexpr unsigned width = 1 + EXP_BITS + FRAC_BITS;
    static constexpr int bias = (1 << (EXP_BITS - 1)) - 1;
    static constexpr int emax = bias;
    static constexpr int emin = 1 - bias;
    static constexpr T expMask = (T(1) << EXP_BITS) - 1;
    static constexpr T fracMask = (T(1) << FRAC_BITS) - 1;
    static constexpr T signBit = T(1) << (width - 1);
    static constexpr T inf = expMask << FRAC_BITS;
    static constexpr T maxFinite = ((expMask - 1) << FRAC_BITS) | fracMask;
    static constexpr T canonicalNaN = inf | (T(1) << (FRAC_BITS - 1));
};

using F16 = Format<u16, 5, 10>;
using F32 = Format<u32, 8, 23>;
using F64 = Format<u64, 11, 52>;
static_assert(F16::canonicalNaN == F16_CANONICAL_NAN);
static_assert(F32::canonicalNaN == F32_CANONICAL_NAN);
static_assert(F64::canonicalNaN == F64_CANONICAL_NAN);

enum class Kind { Zero, Finite, Inf, QNaN, SNaN };

// A finite value is sig * 2^exp exactly.
struct Unpacked {
    bool sign;
    Kind kind;
    u128 sig;
    int exp;

    bool isNaN() const { return kind == Kind::QNaN || kind == Kind::SNaN; }
};

template <typename F>
Unpacked unpack(typename F::Bits x) {
    const bool sign = (x & F::signBit) != 0;
    const typename F::Bits e = (x >> F::fracBits) & F::expMask;
    const typename F::Bits frac = x & F::fracMask;
    if (e == F::expMask) {
        if (frac == 0) return {sign, Kind::Inf, 0, 0};
        // The quiet bit is the fraction's top bit (IEEE 754-2008's
        // recommendation, which RISC-V adopts).
        const bool quiet = (frac >> (F::fracBits - 1)) & 1;
        return {sign, quiet ? Kind::QNaN : Kind::SNaN, 0, 0};
    }
    if (e == 0) {
        if (frac == 0) return {sign, Kind::Zero, 0, 0};
        return {sign, Kind::Finite, frac, F::emin - static_cast<int>(F::fracBits)};
    }
    return {sign, Kind::Finite, u128(frac) | (u128(1) << F::fracBits),
            static_cast<int>(e) - F::bias - static_cast<int>(F::fracBits)};
}

int bitLength(u128 x) {
    const u64 hi = static_cast<u64>(x >> 64);
    const u64 lo = static_cast<u64>(x);
    if (hi) return 128 - __builtin_clzll(hi);
    if (lo) return 64 - __builtin_clzll(lo);
    return 0;
}

// sig split at bit `shift`: the bits that survive, the first bit dropped (worth
// half an ulp of what survives), and whether anything below that is set.
struct Split {
    u128 kept;
    bool half;
    bool sticky;
};

Split split(u128 sig, int shift) {
    if (shift <= 0) return {sig << -shift, false, false};
    if (shift > 128) return {0, false, sig != 0};
    const u128 halfBit = u128(1) << (shift - 1);
    return {shift == 128 ? u128(0) : sig >> shift, (sig & halfBit) != 0,
            (sig & (halfBit - 1)) != 0};
}

bool roundsUp(bool sign, const Split &s, unsigned rm) {
    switch (rm) {
    case RM_RNE: return s.half && (s.sticky || (s.kept & 1));
    case RM_RTZ: return false;
    case RM_RDN: return sign && (s.half || s.sticky);
    case RM_RUP: return !sign && (s.half || s.sticky);
    case RM_RMM: return s.half;
    }
    return false;
}

template <typename F>
typename F::Bits zero(bool sign) {
    return sign ? F::signBit : 0;
}

template <typename F>
typename F::Bits infinity(bool sign) {
    return zero<F>(sign) | F::inf;
}

// An exact sum or difference that cancels to zero is +0, except under RDN,
// where it is -0; so is a sum of zeros of opposite sign.
template <typename F>
typename F::Bits cancelledZero(unsigned rm) {
    return zero<F>(rm == RM_RDN);
}

// Rounds sig * 2^exp (sig nonzero) into the format. Callers pass either an
// exact value or one whose inexactness has been jammed into sig's low bit,
// which is sound so long as that bit sits at least two places below the
// rounding position -- every caller leaves dozens.
template <typename F>
typename F::Bits roundPack(bool sign, u128 sig, int exp, unsigned rm, unsigned &flags) {
    using T = typename F::Bits;
    constexpr int fracBits = static_cast<int>(F::fracBits);

    // The value lies in [2^e, 2^(e+1)). A normal result keeps fracBits bits
    // below its leading one; a subnormal one cannot resolve below the
    // smallest subnormal's weight, 2^(emin - fracBits).
    const int e = bitLength(sig) - 1 + exp;
    const int lsbExp = std::max(e - fracBits, F::emin - fracBits);
    const Split s = split(sig, lsbExp - exp);
    const bool inexact = s.half || s.sticky;

    // RISC-V detects tininess after rounding: a result is tiny when, rounded
    // to full precision as though the exponent range were unbounded, it would
    // still fall below 2^emin. Only a value just under 2^emin can round up
    // out of the tiny range, and only by carrying into a new leading bit.
    bool tiny = e < F::emin;
    if (e == F::emin - 1) {
        Split full = split(sig, lsbExp - 1 - exp);
        if (roundsUp(sign, full, rm)) full.kept++;
        if (full.kept >> (fracBits + 1)) tiny = false;
    }

    u128 kept = s.kept;
    if (roundsUp(sign, s, rm)) kept++;
    if (inexact) {
        flags |= FLAG_NX;
        if (tiny) flags |= FLAG_UF;
    }
    // Only a value far below the smallest subnormal, rounded toward zero, or
    // away from the direction of its sign, can come out as nothing at all.
    if (kept == 0) return zero<F>(sign);

    int resultExp = lsbExp + bitLength(kept) - 1;
    // Rounding up a normal significand of all ones carries out into a new
    // leading bit; the bit it leaves behind is zero, so dropping it is exact.
    if (kept >> (fracBits + 1)) kept >>= 1;

    if (resultExp > F::emax) {
        flags |= FLAG_OF | FLAG_NX;
        // Overflow goes to infinity only when rounding goes away from zero in
        // the result's direction; otherwise it stops at the largest finite.
        const bool toInf = rm == RM_RNE || rm == RM_RMM
                        || (rm == RM_RUP && !sign) || (rm == RM_RDN && sign);
        return zero<F>(sign) | (toInf ? F::inf : F::maxFinite);
    }

    const bool normal = (kept >> fracBits) & 1;
    const T biased = normal ? static_cast<T>(resultExp + F::bias) : 0;
    return zero<F>(sign) | (biased << fracBits) | (static_cast<T>(kept) & F::fracMask);
}

// The sum of two nonzero finite values, as a significand and exponent fit for
// roundPack, or false when they cancel exactly. Both significands start at
// most 106 bits wide (binary64's product), so normalizing them to bit 125
// leaves their low bits zero: when the exponents differ by at most one
// nothing is shifted out, and when they differ by more, the smaller operand
// sits below bit 124, so even a subtraction leaves at least 124 bits and the
// jammed sticky bit far below any rounding position.
bool addSignificands(bool sa, u128 ma, int ea, bool sb, u128 mb, int eb,
                     bool &sign, u128 &sig, int &exp) {
    constexpr int TOP = 125;
    const int na = TOP - (bitLength(ma) - 1);
    ma <<= na;
    ea -= na;
    const int nb = TOP - (bitLength(mb) - 1);
    mb <<= nb;
    eb -= nb;
    if (ea < eb) {
        std::swap(sa, sb);
        std::swap(ma, mb);
        std::swap(ea, eb);
    }

    const int d = ea - eb;
    if (d >= 127) {
        mb = 1;
    } else if (d > 0) {
        const bool lost = (mb & ((u128(1) << d) - 1)) != 0;
        mb = (mb >> d) | (lost ? 1 : 0);
    }

    exp = ea;
    if (sa == sb) {
        sign = sa;
        sig = ma + mb;
    } else if (ma >= mb) {
        sign = sa;
        sig = ma - mb;
    } else {
        sign = sb;
        sig = mb - ma;
    }
    return sig != 0;
}

// The integer square root of x, and whether it was exact.
u128 isqrt(u128 x, bool &exact) {
    u128 root = 0;
    u128 bit = u128(1) << 126;
    while (bit > x) bit >>= 2;
    while (bit) {
        if (x >= root + bit) {
            x -= root + bit;
            root = (root >> 1) + bit;
        } else {
            root >>= 1;
        }
        bit >>= 2;
    }
    exact = x == 0;
    return root;
}

// An invalid operation, or a NaN operand: the canonical NaN, with NV raised
// for the invalid operation or for any signaling NaN among the operands.
template <typename F>
typename F::Bits nanResult(bool invalid, unsigned &flags,
                           std::initializer_list<Unpacked> operands) {
    for (const Unpacked &u : operands) invalid |= u.kind == Kind::SNaN;
    if (invalid) flags |= FLAG_NV;
    return F::canonicalNaN;
}

template <typename F>
typename F::Bits add(typename F::Bits a, typename F::Bits b, bool negateB,
                     unsigned rm, unsigned &flags) {
    Unpacked ua = unpack<F>(a);
    Unpacked ub = unpack<F>(b);
    ub.sign ^= negateB;
    if (ua.isNaN() || ub.isNaN()) return nanResult<F>(false, flags, {ua, ub});
    if (ua.kind == Kind::Inf) {
        if (ub.kind == Kind::Inf && ua.sign != ub.sign)
            return nanResult<F>(true, flags, {});
        return infinity<F>(ua.sign);
    }
    if (ub.kind == Kind::Inf) return infinity<F>(ub.sign);
    if (ua.kind == Kind::Zero && ub.kind == Kind::Zero)
        return ua.sign == ub.sign ? zero<F>(ua.sign) : cancelledZero<F>(rm);
    // Adding zero to a finite value is exact and returns that value as is.
    if (ua.kind == Kind::Zero) return b ^ (negateB ? F::signBit : 0);
    if (ub.kind == Kind::Zero) return a;

    bool sign;
    u128 sig;
    int exp;
    if (!addSignificands(ua.sign, ua.sig, ua.exp, ub.sign, ub.sig, ub.exp, sign, sig, exp))
        return cancelledZero<F>(rm);
    return roundPack<F>(sign, sig, exp, rm, flags);
}

template <typename F>
typename F::Bits mul(typename F::Bits a, typename F::Bits b, unsigned rm, unsigned &flags) {
    const Unpacked ua = unpack<F>(a);
    const Unpacked ub = unpack<F>(b);
    const bool sign = ua.sign != ub.sign;
    if (ua.isNaN() || ub.isNaN()) return nanResult<F>(false, flags, {ua, ub});
    if (ua.kind == Kind::Inf || ub.kind == Kind::Inf) {
        if (ua.kind == Kind::Zero || ub.kind == Kind::Zero)
            return nanResult<F>(true, flags, {});
        return infinity<F>(sign);
    }
    if (ua.kind == Kind::Zero || ub.kind == Kind::Zero) return zero<F>(sign);
    return roundPack<F>(sign, ua.sig * ub.sig, ua.exp + ub.exp, rm, flags);
}

template <typename F>
typename F::Bits div(typename F::Bits a, typename F::Bits b, unsigned rm, unsigned &flags) {
    const Unpacked ua = unpack<F>(a);
    const Unpacked ub = unpack<F>(b);
    const bool sign = ua.sign != ub.sign;
    if (ua.isNaN() || ub.isNaN()) return nanResult<F>(false, flags, {ua, ub});
    if (ua.kind == Kind::Inf) {
        if (ub.kind == Kind::Inf) return nanResult<F>(true, flags, {});
        return infinity<F>(sign);
    }
    if (ub.kind == Kind::Inf) return zero<F>(sign);
    if (ub.kind == Kind::Zero) {
        if (ua.kind == Kind::Zero) return nanResult<F>(true, flags, {});
        flags |= FLAG_DZ;
        return infinity<F>(sign);
    }
    if (ua.kind == Kind::Zero) return zero<F>(sign);

    // Widening the dividend to bit 125 leaves a quotient of at least 125 - 53
    // bits, so the remainder's sticky bit lands far below the rounding point.
    const int shift = 125 - (bitLength(ua.sig) - 1);
    const u128 num = ua.sig << shift;
    u128 q = num / ub.sig;
    if (num % ub.sig) q |= 1;
    return roundPack<F>(sign, q, ua.exp - shift - ub.exp, rm, flags);
}

template <typename F>
typename F::Bits sqrt(typename F::Bits a, unsigned rm, unsigned &flags) {
    const Unpacked ua = unpack<F>(a);
    if (ua.isNaN()) return nanResult<F>(false, flags, {ua});
    // sqrt(-0) is -0, the one negative operand that is not invalid.
    if (ua.kind == Kind::Zero) return a;
    if (ua.sign) return nanResult<F>(true, flags, {});
    if (ua.kind == Kind::Inf) return a;

    // Widen to bit 124 or 125, whichever leaves an even exponent to halve:
    // the root then carries 62 bits.
    int shift = 125 - (bitLength(ua.sig) - 1);
    if ((ua.exp - shift) & 1) shift--;
    bool exact;
    u128 root = isqrt(ua.sig << shift, exact);
    if (!exact) root |= 1;
    return roundPack<F>(false, root, (ua.exp - shift) / 2, rm, flags);
}

template <typename F>
typename F::Bits mulAdd(typename F::Bits a, typename F::Bits b, typename F::Bits c,
                        bool negProduct, bool negAddend, unsigned rm, unsigned &flags) {
    const Unpacked ua = unpack<F>(a);
    const Unpacked ub = unpack<F>(b);
    const Unpacked uc = unpack<F>(c);
    // inf * 0 is invalid even when the addend is a quiet NaN: the spec
    // requires NV there, where IEEE 754 leaves it to the implementation.
    const bool infTimesZero =
        (ua.kind == Kind::Inf && ub.kind == Kind::Zero)
        || (ua.kind == Kind::Zero && ub.kind == Kind::Inf);
    if (ua.isNaN() || ub.isNaN() || uc.isNaN() || infTimesZero)
        return nanResult<F>(infTimesZero, flags, {ua, ub, uc});

    const bool ps = ua.sign != ub.sign ? !negProduct : negProduct;
    const bool cs = uc.sign != negAddend;
    if (ua.kind == Kind::Inf || ub.kind == Kind::Inf) {
        if (uc.kind == Kind::Inf && cs != ps) return nanResult<F>(true, flags, {});
        return infinity<F>(ps);
    }
    if (uc.kind == Kind::Inf) return infinity<F>(cs);

    if (ua.kind == Kind::Zero || ub.kind == Kind::Zero) {
        if (uc.kind == Kind::Zero) return ps == cs ? zero<F>(ps) : cancelledZero<F>(rm);
        return c ^ (negAddend ? F::signBit : 0);
    }
    // The product is exact in 128 bits; with no addend to meet, it is rounded
    // once, on its own.
    const u128 product = ua.sig * ub.sig;
    const int productExp = ua.exp + ub.exp;
    if (uc.kind == Kind::Zero) return roundPack<F>(ps, product, productExp, rm, flags);

    bool sign;
    u128 sig;
    int exp;
    if (!addSignificands(ps, product, productExp, cs, uc.sig, uc.exp, sign, sig, exp))
        return cancelledZero<F>(rm);
    return roundPack<F>(sign, sig, exp, rm, flags);
}

// Maps a non-NaN encoding onto an unsigned key whose order is the values'
// order, with -0 just below +0 -- what FMIN/FMAX need, and what the
// comparisons need once they have dealt with zeros of either sign.
template <typename F>
typename F::Bits orderKey(typename F::Bits x) {
    return (x & F::signBit) ? static_cast<typename F::Bits>(~x) : (x | F::signBit);
}

// FMIN/FMAX as version 2.2 of the F spec defines them (IEEE 754-2019's
// minimumNumber/maximumNumber): a NaN operand yields the other operand,
// two NaNs the canonical NaN, and -0 orders below +0. Only a signaling NaN
// raises NV.
// Zfa's FMINM/FMAXM (minimum/maximum) differ only in letting any NaN win.
template <typename F>
typename F::Bits minMax(typename F::Bits a, typename F::Bits b, bool max, bool nanWins,
                        unsigned &flags) {
    const Unpacked ua = unpack<F>(a);
    const Unpacked ub = unpack<F>(b);
    if (ua.kind == Kind::SNaN || ub.kind == Kind::SNaN) flags |= FLAG_NV;
    if (ua.isNaN() && ub.isNaN()) return F::canonicalNaN;
    if (nanWins && (ua.isNaN() || ub.isNaN())) return F::canonicalNaN;
    if (ua.isNaN()) return b;
    if (ub.isNaN()) return a;
    const bool aLess = orderKey<F>(a) < orderKey<F>(b);
    return aLess != max ? a : b;
}

// FEQ is a quiet comparison, raising NV only for a signaling NaN; FLT and FLE
// are signaling ones, raising it for any NaN, and Zfa's FLTQ and FLEQ are
// their quiet twins. A NaN compares false either way.
enum class Compare { Eq, Lt, Le };

template <typename F>
bool compare(typename F::Bits a, typename F::Bits b, Compare op, bool quiet, unsigned &flags) {
    const Unpacked ua = unpack<F>(a);
    const Unpacked ub = unpack<F>(b);
    if (ua.isNaN() || ub.isNaN()) {
        if (!quiet || ua.kind == Kind::SNaN || ub.kind == Kind::SNaN)
            flags |= FLAG_NV;
        return false;
    }
    // +0 and -0 are equal, so neither is less than the other.
    if (ua.kind == Kind::Zero && ub.kind == Kind::Zero) return op != Compare::Lt;
    switch (op) {
    case Compare::Eq: return a == b;
    case Compare::Lt: return orderKey<F>(a) < orderKey<F>(b);
    case Compare::Le: return orderKey<F>(a) <= orderKey<F>(b);
    }
    return false;
}

template <typename F>
u32 classify(typename F::Bits x) {
    const Unpacked u = unpack<F>(x);
    switch (u.kind) {
    case Kind::Inf: return u.sign ? 1u << 0 : 1u << 7;
    case Kind::Zero: return u.sign ? 1u << 3 : 1u << 4;
    case Kind::SNaN: return 1u << 8;
    case Kind::QNaN: return 1u << 9;
    case Kind::Finite: {
        const bool subnormal = ((x >> F::fracBits) & F::expMask) == 0;
        if (u.sign) return subnormal ? 1u << 2 : 1u << 1;
        return subnormal ? 1u << 5 : 1u << 6;
    }
    }
    return 0;
}

// The spec fixes what an invalid conversion returns, rather than leaving it to
// the encoding of the destination: the largest value for NaN and for anything
// too big, the smallest for anything too negative (zero, when unsigned).
// A result that is invalid raises NV alone, never NX as well.
template <typename F>
u64 toInt(typename F::Bits a, unsigned width, bool isSigned, unsigned rm, unsigned &flags) {
    const u64 umax = width == 64 ? ~0ull : (1ull << width) - 1;
    const u64 maxValue = isSigned ? umax >> 1 : umax;
    const u64 minValue = isSigned ? ~(umax >> 1) : 0;
    auto finish = [width](u64 v) {
        return width == 32 ? static_cast<u64>(static_cast<i64>(static_cast<i32>(v))) : v;
    };

    const Unpacked u = unpack<F>(a);
    if (u.isNaN()) {
        flags |= FLAG_NV;
        return finish(maxValue);
    }
    if (u.kind == Kind::Inf) {
        flags |= FLAG_NV;
        return finish(u.sign ? minValue : maxValue);
    }
    if (u.kind == Kind::Zero) return 0;

    // At 2^65 or beyond nothing fits, and shifting further would overflow the
    // 128 bits the magnitude is computed in.
    bool inRange = bitLength(u.sig) - 1 + u.exp < 65;
    bool inexact = false;
    u128 magnitude = 0;
    if (inRange) {
        Split s = split(u.sig, -u.exp);
        inexact = s.half || s.sticky;
        if (roundsUp(u.sign, s, rm)) s.kept++;
        magnitude = s.kept;
        // A negative value that rounds to zero is a valid unsigned result.
        if (u.sign)
            inRange = isSigned ? magnitude <= u128(maxValue) + 1 : magnitude == 0;
        else
            inRange = magnitude <= maxValue;
    }
    if (!inRange) {
        flags |= FLAG_NV;
        return finish(u.sign ? minValue : maxValue);
    }
    if (inexact) flags |= FLAG_NX;
    const u64 m = static_cast<u64>(magnitude);
    return finish(u.sign ? 0 - m : m);
}

template <typename F>
typename F::Bits fromInt(u64 x, unsigned width, bool isSigned, unsigned rm, unsigned &flags) {
    if (width == 32)
        x = isSigned ? static_cast<u64>(static_cast<i64>(static_cast<i32>(x)))
                     : static_cast<u32>(x);
    const bool sign = isSigned && static_cast<i64>(x) < 0;
    // Negating as unsigned is right for INT64_MIN too.
    const u64 magnitude = sign ? 0 - x : x;
    if (magnitude == 0) return zero<F>(false);
    return roundPack<F>(sign, magnitude, 0, rm, flags);
}

// FROUND/FROUNDNX. A NaN comes out canonical, NV if signaling; zeros,
// infinities and anything already integral (every value at or above
// 2^fracBits) pass through unchanged. A fraction that rounds to nothing keeps
// its sign, so -0.25 rounds to -0.
template <typename F>
typename F::Bits roundToIntegral(typename F::Bits a, unsigned rm, bool inexact, unsigned &flags) {
    const Unpacked u = unpack<F>(a);
    if (u.isNaN()) return nanResult<F>(false, flags, {u});
    if (u.kind != Kind::Finite || u.exp >= 0) return a;
    Split s = split(u.sig, -u.exp);
    if (inexact && (s.half || s.sticky)) flags |= FLAG_NX;
    if (roundsUp(u.sign, s, rm)) s.kept++;
    if (s.kept == 0) return zero<F>(u.sign);
    // An integer below 2^(fracBits+1) is exact in the format, so this packs
    // without rounding and raises nothing.
    unsigned none = 0;
    return roundPack<F>(u.sign, s.kept, 0, rm, none);
}

// FCVTMOD.W.D gives the low 32 bits of the truncated value, where FCVT.W.D
// saturates, but raises the flags FCVT.W.D would with RTZ: NV for a NaN, an
// infinity or a value outside int32 (and then not NX), NX for a dropped
// fraction otherwise. A NaN or infinity has no integer part and yields 0.
u64 int32Modular(u64 a, unsigned &flags) {
    const Unpacked u = unpack<F64>(a);
    if (u.isNaN() || u.kind == Kind::Inf) {
        flags |= FLAG_NV;
        return 0;
    }
    if (u.kind == Kind::Zero) return 0;

    u32 low;
    bool fraction = false;
    if (u.exp >= 32) {
        low = 0;
    } else if (u.exp >= 0) {
        low = static_cast<u32>(u.sig << u.exp);
    } else {
        const Split s = split(u.sig, -u.exp);
        low = static_cast<u32>(s.kept);
        fraction = s.half || s.sticky;
    }
    // |truncated| >= 2^31 is out of range, but for -2^31 itself.
    const int intBits = bitLength(u.sig) - 1 + u.exp;
    const bool inRange = intBits < 31 || (intBits == 31 && u.sign && low == 0x80000000u);
    if (!inRange) flags |= FLAG_NV;
    else if (fraction) flags |= FLAG_NX;
    if (u.sign) low = 0 - low;
    return static_cast<u64>(static_cast<i64>(static_cast<i32>(low)));
}

// The FLI table, as singles. Entry 1 is the format's smallest normal, which
// is the one value that does not carry over from single to double.
constexpr u32 FLI_SINGLE[32] = {
    0xbf800000,  // -1.0
    0x00800000,  // minimum positive normal
    0x37800000, 0x38000000,  // 2^-16, 2^-15
    0x3b800000, 0x3c000000,  // 2^-8, 2^-7
    0x3d800000, 0x3e000000,  // 0.0625, 0.125
    0x3e800000, 0x3ea00000, 0x3ec00000, 0x3ee00000,  // 0.25, 0.3125, 0.375, 0.4375
    0x3f000000, 0x3f200000, 0x3f400000, 0x3f600000,  // 0.5, 0.625, 0.75, 0.875
    0x3f800000, 0x3fa00000, 0x3fc00000, 0x3fe00000,  // 1.0, 1.25, 1.5, 1.75
    0x40000000, 0x40200000, 0x40400000,  // 2.0, 2.5, 3.0
    0x40800000, 0x41000000, 0x41800000,  // 4, 8, 16
    0x43000000, 0x43800000,  // 128, 256
    0x47000000, 0x47800000,  // 2^15, 2^16
    0x7f800000,  // +inf
    0x7fc00000,  // canonical NaN
};

// Between formats the value is carried over exactly and rounded once into the
// destination, which for a widening conversion never loses anything. A NaN
// comes out canonical, NV if it was signaling, like any other operation.
template <typename To, typename From>
typename To::Bits convert(typename From::Bits a, unsigned rm, unsigned &flags) {
    const Unpacked u = unpack<From>(a);
    if (u.isNaN()) return nanResult<To>(false, flags, {u});
    if (u.kind == Kind::Inf) return infinity<To>(u.sign);
    if (u.kind == Kind::Zero) return zero<To>(u.sign);
    return roundPack<To>(u.sign, u.sig, u.exp, rm, flags);
}

}  // namespace

// Each entry point picks the format's instantiation. A single arrives in the
// low half of its u64 and leaves zero-extended. Only convert() knows H (see
// Fmt::H); anything else handed it is a decoder bug, and computing it as a
// double would hide that until Zfh made it a wrong answer.
[[noreturn]] static void unsupportedFormat() {
    throw std::logic_error("softfp: half precision reached an S/D-only operation");
}
#define SOFTFP_DISPATCH(fmt, call)                                         \
    ((fmt) == Fmt::S ? static_cast<u64>(call(F32, u32))                    \
     : (fmt) == Fmt::D ? static_cast<u64>(call(F64, u64))                  \
     : (unsupportedFormat(), u64{0}))

u64 add(Fmt fmt, u64 a, u64 b, unsigned rm, unsigned &flags) {
#define CALL(F, T) add<F>(static_cast<T>(a), static_cast<T>(b), false, rm, flags)
    return SOFTFP_DISPATCH(fmt, CALL);
#undef CALL
}

u64 sub(Fmt fmt, u64 a, u64 b, unsigned rm, unsigned &flags) {
#define CALL(F, T) add<F>(static_cast<T>(a), static_cast<T>(b), true, rm, flags)
    return SOFTFP_DISPATCH(fmt, CALL);
#undef CALL
}

u64 mul(Fmt fmt, u64 a, u64 b, unsigned rm, unsigned &flags) {
#define CALL(F, T) mul<F>(static_cast<T>(a), static_cast<T>(b), rm, flags)
    return SOFTFP_DISPATCH(fmt, CALL);
#undef CALL
}

u64 div(Fmt fmt, u64 a, u64 b, unsigned rm, unsigned &flags) {
#define CALL(F, T) div<F>(static_cast<T>(a), static_cast<T>(b), rm, flags)
    return SOFTFP_DISPATCH(fmt, CALL);
#undef CALL
}

u64 sqrt(Fmt fmt, u64 a, unsigned rm, unsigned &flags) {
#define CALL(F, T) sqrt<F>(static_cast<T>(a), rm, flags)
    return SOFTFP_DISPATCH(fmt, CALL);
#undef CALL
}

u64 mulAdd(Fmt fmt, u64 a, u64 b, u64 c, bool negProduct, bool negAddend,
           unsigned rm, unsigned &flags) {
#define CALL(F, T) mulAdd<F>(static_cast<T>(a), static_cast<T>(b), static_cast<T>(c), \
                             negProduct, negAddend, rm, flags)
    return SOFTFP_DISPATCH(fmt, CALL);
#undef CALL
}

u64 min(Fmt fmt, u64 a, u64 b, unsigned &flags) {
#define CALL(F, T) minMax<F>(static_cast<T>(a), static_cast<T>(b), false, false, flags)
    return SOFTFP_DISPATCH(fmt, CALL);
#undef CALL
}

u64 minimum(Fmt fmt, u64 a, u64 b, unsigned &flags) {
#define CALL(F, T) minMax<F>(static_cast<T>(a), static_cast<T>(b), false, true, flags)
    return SOFTFP_DISPATCH(fmt, CALL);
#undef CALL
}

u64 maximum(Fmt fmt, u64 a, u64 b, unsigned &flags) {
#define CALL(F, T) minMax<F>(static_cast<T>(a), static_cast<T>(b), true, true, flags)
    return SOFTFP_DISPATCH(fmt, CALL);
#undef CALL
}

u64 max(Fmt fmt, u64 a, u64 b, unsigned &flags) {
#define CALL(F, T) minMax<F>(static_cast<T>(a), static_cast<T>(b), true, false, flags)
    return SOFTFP_DISPATCH(fmt, CALL);
#undef CALL
}

bool eq(Fmt fmt, u64 a, u64 b, unsigned &flags) {
#define CALL(F, T) compare<F>(static_cast<T>(a), static_cast<T>(b), Compare::Eq, true, flags)
    return SOFTFP_DISPATCH(fmt, CALL);
#undef CALL
}

bool lt(Fmt fmt, u64 a, u64 b, unsigned &flags) {
#define CALL(F, T) compare<F>(static_cast<T>(a), static_cast<T>(b), Compare::Lt, false, flags)
    return SOFTFP_DISPATCH(fmt, CALL);
#undef CALL
}

bool le(Fmt fmt, u64 a, u64 b, unsigned &flags) {
#define CALL(F, T) compare<F>(static_cast<T>(a), static_cast<T>(b), Compare::Le, false, flags)
    return SOFTFP_DISPATCH(fmt, CALL);
#undef CALL
}

bool ltQuiet(Fmt fmt, u64 a, u64 b, unsigned &flags) {
#define CALL(F, T) compare<F>(static_cast<T>(a), static_cast<T>(b), Compare::Lt, true, flags)
    return SOFTFP_DISPATCH(fmt, CALL);
#undef CALL
}

bool leQuiet(Fmt fmt, u64 a, u64 b, unsigned &flags) {
#define CALL(F, T) compare<F>(static_cast<T>(a), static_cast<T>(b), Compare::Le, true, flags)
    return SOFTFP_DISPATCH(fmt, CALL);
#undef CALL
}

u32 classify(Fmt fmt, u64 a) {
#define CALL(F, T) classify<F>(static_cast<T>(a))
    return static_cast<u32>(SOFTFP_DISPATCH(fmt, CALL));
#undef CALL
}

u64 toInt(Fmt fmt, u64 a, unsigned width, bool isSigned, unsigned rm, unsigned &flags) {
#define CALL(F, T) toInt<F>(static_cast<T>(a), width, isSigned, rm, flags)
    return SOFTFP_DISPATCH(fmt, CALL);
#undef CALL
}

u64 fromInt(Fmt fmt, u64 x, unsigned width, bool isSigned, unsigned rm, unsigned &flags) {
#define CALL(F, T) fromInt<F>(x, width, isSigned, rm, flags)
    return SOFTFP_DISPATCH(fmt, CALL);
#undef CALL
}

u64 roundToIntegral(Fmt fmt, u64 a, unsigned rm, bool inexact, unsigned &flags) {
#define CALL(F, T) roundToIntegral<F>(static_cast<T>(a), rm, inexact, flags)
    return SOFTFP_DISPATCH(fmt, CALL);
#undef CALL
}

u64 toInt32Modular(u64 a, unsigned &flags) {
    return int32Modular(a, flags);
}

u64 fliConstant(Fmt fmt, unsigned index) {
    const u32 single = FLI_SINGLE[index & 31];
    if (fmt == Fmt::S) return single;
    if (index == 1) return 0x0010000000000000ull;
    unsigned none = 0;
    return convert<F64, F32>(single, RM_RNE, none);
}

template <typename To>
static u64 convertTo(Fmt from, u64 a, unsigned rm, unsigned &flags) {
    switch (from) {
    case Fmt::H: return convert<To, F16>(static_cast<u16>(a), rm, flags);
    case Fmt::S: return convert<To, F32>(static_cast<u32>(a), rm, flags);
    case Fmt::D: return convert<To, F64>(a, rm, flags);
    }
    return 0;
}

u64 convert(Fmt to, Fmt from, u64 a, unsigned rm, unsigned &flags) {
    switch (to) {
    case Fmt::H: return convertTo<F16>(from, a, rm, flags);
    case Fmt::S: return convertTo<F32>(from, a, rm, flags);
    case Fmt::D: return convertTo<F64>(from, a, rm, flags);
    }
    return 0;
}

#undef SOFTFP_DISPATCH

}  // namespace softfp
