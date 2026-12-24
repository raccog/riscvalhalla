// What Zfa and Zfhmin add that would be in the way of the main path through the FPU:
// FROUND and FROUNDNX, FCVTMOD.W.D, and the conversions to and from half precision. Each
// takes four cycles, and none starts before the last is done with.
module fpu_misc
  import riscv_pkg::*;
(
    input logic clk,

    input  logic       start,
    input  fpu_op_t    op,          // stays, as do all the operands
    input  logic       dbl,         // of the two formats that are not half precision
    input  logic       tell,        // FROUNDNX, which reports inexact results
    input  logic [2:0] rm,
    // An operand in single or double precision, whose value is mant * 2^(exp - 52).
    input  logic        sign,
    input  logic        zero,
    input  logic        inf,
    input  logic        nan,
    input  logic        snan,
    input  logic signed [12:0] exp,
    input  logic [52:0] mant,
    // Or one in half precision, NaN-boxed.
    input  logic [63:0] half,

    output logic        done,       // comes from registers, as do the results
    output logic [63:0] result,
    output logic [4:0]  flags
);
  localparam logic [4:0] NV = 5'b10000, OF = 5'b00100, UF = 5'b00010, NX = 5'b00001;

  logic [2:0] steps_q;
  always_ff @(posedge clk) steps_q <= start ? 3'b001 : {steps_q[1:0], 1'b1};
  assign done = !start && steps_q[2];

  // ------------------------------------------------ first: where to round

  // The bits of the fraction that go, as a mask from the lowest up. All 52 go if the
  // last bit to stay is the one before the point, and more than that if the number is
  // less than what it is rounded to a multiple of. That is 1, or for half precision
  // what its last bit is worth, never less than 2^-24.
  logic signed [12:0] drop;
  logic [51:0]        mask_q;
  logic               less_q, half_of_least_q;

  always_comb begin
    drop = 13'sd52 - exp;
    if (op == FP_TO_HALF) drop = exp < -13'sd14 ? 13'sd28 - exp : 13'sd42;
  end

  always_ff @(posedge clk) begin
    for (int i = 0; i < 52; i++) mask_q[i] <= drop > 13'(i);
    less_q          <= drop > 13'sd52;
    half_of_least_q <= drop == 13'sd53;
  end

  // FCVTMOD.W.D takes the lower 32 bits of the integer, of any that a double can hold.
  logic [6:0]  int_shift;
  logic [31:0] magnitude_q;
  assign int_shift = 7'(13'sd84 - exp);
  always_ff @(posedge clk)
    magnitude_q <= exp < 0 || exp > 13'sd84 ? '0 : 32'({mant, 32'b0} >> int_shift);

  // ------------------------------------------------- second: round

  logic               guard, last, sticky, up;
  logic signed [12:0] exp_rounded;
  logic [51:0]        frac_rounded;

  // For the third.
  logic               guard_q, inexact, vanishes;
  logic signed [12:0] exp_after;
  logic [51:0]        frac_after;

  always_comb begin
    guard  = (mant[51:0] & mask_q & ~{1'b0, mask_q[51:1]}) != '0;
    last   = ({mant[52], mant[51:0]} & {mask_q, 1'b1} & ~{1'b0, mask_q}) != '0;
    sticky = (mant[51:0] & {1'b0, mask_q[51:1]}) != '0;
    if (less_q) begin
      guard  = half_of_least_q;
      last   = 1'b0;
      sticky = half_of_least_q ? mant[51:0] != '0 : !zero;
    end
    up = rounds_up(rm, sign, last, guard, sticky);

    // The bits that go are set, to pass a carry on. It may go as far as the exponent.
    for (int i = 0; i < 52; i++) frac_rounded[i] = mask_q[i] ? up : mant[i];
    {exp_rounded, frac_rounded} = {exp, frac_rounded} + 65'(up);
    // It is then 0 or the least.
    if (less_q) {exp_rounded, frac_rounded} = {op == FP_TO_HALF ? -13'sd24 : 13'sd0, 52'b0};
  end

  always_ff @(posedge clk) begin
    guard_q    <= guard;
    inexact    <= guard || sticky;
    vanishes   <= less_q && !up;
    exp_after  <= exp_rounded;
    frac_after <= frac_rounded;
  end

  // ---------------------------------------------------------- third: pack

  /* verilator lint_off UNUSEDSIGNAL */  // the exponent is known to fit
  function automatic logic [63:0] pack(logic d, logic s, logic signed [12:0] e, logic [51:0] f);
    logic [12:0] biased;
    biased = e + (d ? 13'sd1023 : 13'sd127);
    return d ? {s, biased[10:0], f} : {32'hffff_ffff, s, biased[7:0], f[51:29]};
  endfunction
  /* verilator lint_on UNUSEDSIGNAL */

  function automatic logic [63:0] canonical_nan(logic d);
    return d ? 64'h7ff8_0000_0000_0000 : 64'hffff_ffff_7fc0_0000;
  endfunction

  // To half precision. A subnormal result has been rounded to a multiple of 2^-24, and
  // only has to be moved into place.
  logic               too_big, to_infinity, tiny;
  logic signed [12:0] half_exp;
  logic [9:0]         half_frac;
  logic [15:0]        to_half;

  always_comb begin
    too_big     = exp_after > 13'sd15;
    to_infinity = rm inside {RM_RNE, RM_RMM} || rm == (sign ? RM_RDN : RM_RUP);
    half_exp    = exp_after + 13'sd15;
    half_frac   = frac_after[51:42];
    if (half_exp <= 0) begin
      half_frac = 10'({1'b1, half_frac} >> 4'(13'sd1 - half_exp));
      half_exp  = '0;
    end
    to_half = {sign, half_exp[4:0], half_frac};
    if (vanishes) to_half = {sign, 15'b0};
    if (inf || (too_big && to_infinity)) to_half = {sign, 15'h7c00};
    else if (too_big) to_half = {sign, 15'h7bff};
    if (nan) to_half = 16'h7e00;

    // One that was rounded up to a normal number is tiny all the same, unless that
    // happens too when it is rounded to one more bit.
    tiny = vanishes || exp_after < -13'sd14
        || (exp < -13'sd14 && !(guard_q && rounds_up(rm, sign, 1'b1, mant[41], mant[40:0] != '0)));
  end

  // From half precision, which is always exact.
  logic               h_boxed, h_nan, h_inf, h_zero;
  logic signed [12:0] h_exp;
  logic [51:0]        h_frac;

  always_comb begin
    h_boxed = half[63:16] == '1;
    h_nan   = !h_boxed || (half[14:10] == '1 && half[9:0] != '0);
    h_inf   = half[14:10] == '1;
    h_zero  = half[14:0] == '0;
    h_exp   = 13'({8'b0, half[14:10]}) - 13'sd15;
    h_frac  = {half[9:0], 42'b0};
    if (h_inf) h_exp = dbl ? 13'sd1024 : 13'sd128;
    if (half[14:10] == '0)
      for (int i = 0; i < 10; i++)
        if (half[i]) begin
          h_exp  = 13'(i) - 13'sd24;
          h_frac = 52'({half[9:0], 42'b0} << (10 - i));
        end
  end

  // Infinities and NaNs have an exponent that leaves nothing of them.
  logic        int_invalid;
  logic [31:0] integer_part;
  assign integer_part = sign ? -magnitude_q : magnitude_q;
  assign int_invalid = nan || inf || exp > 13'sd31
      || (exp == 13'sd31 && !(sign && mant[51:21] == '0));

  always_ff @(posedge clk) begin
    flags <= '0;
    unique case (op)
      FP_ROUND: begin
        result <= vanishes ? pack(dbl, sign, dbl ? -13'sd1023 : -13'sd127, '0)
            : pack(dbl, sign, exp_after, frac_after);
        if (nan) result <= canonical_nan(dbl);
        if (snan) flags <= NV;
        else if (tell && inexact && !nan) flags <= NX;
      end
      FP_TO_HALF: begin
        result <= {48'hffff_ffff_ffff, to_half};
        if (snan) flags <= NV;
        else if (nan || inf) flags <= '0;
        else if (too_big) flags <= OF | NX;
        else if (inexact) flags <= tiny ? UF | NX : NX;
      end
      FP_FROM_HALF: begin
        result <= h_zero ? pack(dbl, half[15], dbl ? -13'sd1023 : -13'sd127, '0)
            : pack(dbl, half[15], h_exp, h_frac);
        if (h_nan) result <= canonical_nan(dbl);
        if (h_nan && h_boxed && !half[9]) flags <= NV;
      end
      default: begin  // FP_MOD_INT
        result <= {{32{integer_part[31]}}, integer_part};
        if (int_invalid) flags <= NV;
        else if (inexact) flags <= NX;
      end
    endcase
  end
endmodule
