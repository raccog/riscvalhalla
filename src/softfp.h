#pragma once

#include "common.h"

// IEEE 754 binary arithmetic done in integers, for the F and D extensions.
// The host FPU cannot stand in for it: RISC-V detects tininess after rounding
// where some hosts (AArch64 among them) detect it before, it returns one
// canonical NaN where hosts propagate payloads, and it names its own results
// for out-of-range float-to-integer conversions. Every operation here is exact
// up to a single rounding, as the spec requires, and reports the fflags it
// raises by OR-ing them into `flags`.
//
// Operands and results travel as raw encodings in a u64: a single in the low
// 32 bits (any upper bits are ignored on the way in, and zero on the way out),
// a double in all 64. NaN-boxing is the register file's business, not this.
namespace softfp {

enum class Fmt { S, D };

// Numbered as frm and an instruction's rm field number them. 5 and 6 are
// reserved, and DYN means "use frm"; resolving either is the caller's job.
constexpr unsigned RM_RNE = 0;
constexpr unsigned RM_RTZ = 1;
constexpr unsigned RM_RDN = 2;
constexpr unsigned RM_RUP = 3;
constexpr unsigned RM_RMM = 4;
constexpr unsigned RM_DYN = 7;

// fflags, in fcsr's bit order.
constexpr unsigned FLAG_NX = 1 << 0;
constexpr unsigned FLAG_UF = 1 << 1;
constexpr unsigned FLAG_OF = 1 << 2;
constexpr unsigned FLAG_DZ = 1 << 3;
constexpr unsigned FLAG_NV = 1 << 4;

// The one NaN any arithmetic F or D instruction produces in each format.
constexpr u32 F32_CANONICAL_NAN = 0x7fc00000;
constexpr u64 F64_CANONICAL_NAN = 0x7ff8000000000000ull;

u64 add(Fmt fmt, u64 a, u64 b, unsigned rm, unsigned &flags);
u64 sub(Fmt fmt, u64 a, u64 b, unsigned rm, unsigned &flags);
u64 mul(Fmt fmt, u64 a, u64 b, unsigned rm, unsigned &flags);
u64 div(Fmt fmt, u64 a, u64 b, unsigned rm, unsigned &flags);
u64 sqrt(Fmt fmt, u64 a, unsigned rm, unsigned &flags);
// (a * b) + c rounded once, with the product and the addend negated on
// request: FMSUB negates the addend, FNMSUB the product, FNMADD both.
u64 mulAdd(Fmt fmt, u64 a, u64 b, u64 c, bool negProduct, bool negAddend,
           unsigned rm, unsigned &flags);

u64 min(Fmt fmt, u64 a, u64 b, unsigned &flags);
u64 max(Fmt fmt, u64 a, u64 b, unsigned &flags);
bool eq(Fmt fmt, u64 a, u64 b, unsigned &flags);
bool lt(Fmt fmt, u64 a, u64 b, unsigned &flags);
bool le(Fmt fmt, u64 a, u64 b, unsigned &flags);
// FCLASS's one-hot mask.
u32 classify(Fmt fmt, u64 a);

// To a `width`-bit (32 or 64) integer, returned as rd receives it: a 32-bit
// result is sign-extended to 64 bits even when unsigned.
u64 toInt(Fmt fmt, u64 a, unsigned width, bool isSigned, unsigned rm, unsigned &flags);
// From the low `width` bits of x, read as signed or unsigned.
u64 fromInt(Fmt fmt, u64 x, unsigned width, bool isSigned, unsigned rm, unsigned &flags);
// Between formats: FCVT.S.D rounds, FCVT.D.S is exact.
u64 convert(Fmt to, Fmt from, u64 a, unsigned rm, unsigned &flags);

}  // namespace softfp
