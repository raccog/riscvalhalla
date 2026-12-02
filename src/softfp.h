#pragma once

#include "common.h"

// IEEE 754 binary arithmetic done in integers, for the F extension. The host
// FPU cannot stand in for it: RISC-V detects tininess after rounding where
// some hosts (AArch64 among them) detect it before, it returns one canonical
// NaN where hosts propagate payloads, and it names its own results for
// out-of-range float-to-integer conversions. Every operation here is exact up
// to a single rounding, as the spec requires, and reports the fflags it raises
// by OR-ing them into `flags`.
namespace softfp {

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

// The one NaN any arithmetic F instruction produces.
constexpr u32 F32_CANONICAL_NAN = 0x7fc00000;

u32 f32Add(u32 a, u32 b, unsigned rm, unsigned &flags);
u32 f32Sub(u32 a, u32 b, unsigned rm, unsigned &flags);
u32 f32Mul(u32 a, u32 b, unsigned rm, unsigned &flags);
u32 f32Div(u32 a, u32 b, unsigned rm, unsigned &flags);
u32 f32Sqrt(u32 a, unsigned rm, unsigned &flags);
// (a * b) + c rounded once, with the product and the addend negated on
// request: FMSUB negates the addend, FNMSUB the product, FNMADD both.
u32 f32MulAdd(u32 a, u32 b, u32 c, bool negProduct, bool negAddend,
              unsigned rm, unsigned &flags);

u32 f32Min(u32 a, u32 b, unsigned &flags);
u32 f32Max(u32 a, u32 b, unsigned &flags);
bool f32Eq(u32 a, u32 b, unsigned &flags);
bool f32Lt(u32 a, u32 b, unsigned &flags);
bool f32Le(u32 a, u32 b, unsigned &flags);
// FCLASS's one-hot mask.
u32 f32Classify(u32 a);

// To a `width`-bit (32 or 64) integer, returned as rd receives it: a 32-bit
// result is sign-extended to 64 bits even when unsigned.
u64 f32ToInt(u32 a, unsigned width, bool isSigned, unsigned rm, unsigned &flags);
// From the low `width` bits of x, read as signed or unsigned.
u32 f32FromInt(u64 x, unsigned width, bool isSigned, unsigned rm, unsigned &flags);

}  // namespace softfp
