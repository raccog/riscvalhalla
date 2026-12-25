// Floating point for F and D, with Zfa and Zfhmin. An operation goes through the core's stages with its
// instruction, and one can start in every cycle:
//
//   execute  unpack; all that needs no rounding (moves, signs, compares, minimum and
//            maximum, classes); division and square roots, which take their time here,
//            and what is in fpu_misc.sv
//   memory   multiply the significands, and line the addend up with the product
//   commit   add them; or round to an integer
//   write    normalize, round and pack
//
// Everything that rounds to a floating-point number is an exact sum of a product and an
// addend, rounded once. An addition multiplies by 1, a multiplication adds 0, and
// conversions, quotients and roots are addends to a product of 0.
//
// The sum is made in a frame of 164 bits. The addend's units are at bit 163 or, if the
// product is greater, further right, and those of the product at 106. That is far enough
// apart that an addend at 163 cannot be changed by the product but in the bits that
// only say that the result is inexact. The exponent of bit 163 is never less than the
// format's least. So a subnormal result comes from normalizing no further
// than to that, and subnormal operands need nothing done to them.
//
// Single precision uses the upper bits of the significands of double precision. NaNs
// that come out are canonical, and tininess is detected after rounding.
module fpu
  import riscv_pkg::*;
(
    input logic clk,
    input logic rst,

    // Execute. The operation stays here until `x_go`, which must wait for `x_done`.
    input  logic        x_start,   // its first cycle here
    input  fpu_ctrl_t   x_ctrl,
    input  logic [63:0] x_a,
    input  logic [63:0] x_b,
    input  logic [63:0] x_c,
    input  logic [63:0] x_int,     // the operand from an integer register
    input  logic [4:0]  x_imm,     // which constant to load
    output logic        x_done,
    output logic [63:0] x_result,  // of the operations that need no rounding
    input  logic        x_go,

    // Memory. The operation may wait here too. From here on it takes one cycle for each
    // stage, so the registers of those need no enables, which would come late.

    // Commit.
    output logic [63:0] c_int_result,  // of FP_TO_INT

    // Write.
    output logic [63:0] w_result,      // of the operations that round, but for FP_TO_INT
    output logic [4:0]  w_flags        // of all operations
);
  localparam logic [4:0] NV = 5'b10000, DZ = 5'b01000, OF = 5'b00100, UF = 5'b00010, NX = 5'b00001;

  typedef logic signed [12:0] exp_t;

  // The value of a finite number is mant * 2^(exp - 52).
  typedef struct packed {
    logic        sign;
    logic        zero;
    logic        subnormal;
    logic        inf;
    logic        nan;
    logic        snan;
    exp_t        exp;
    logic [52:0] mant;
  } number_t;

  // A result that is not the rounded sum.
  typedef enum logic [1:0] {
    SUM,
    INFINITY,
    NAN
  } special_t;

  // Moves a single to the upper half. One that is not NaN-boxed is a NaN.
  function automatic logic [63:0] align_left(logic dbl, logic [63:0] v);
    if (dbl) return v;
    return {v[63:32] == '1 ? v[31:0] : 32'h7fc0_0000, 32'b0};
  endfunction

  function automatic number_t unpack(logic dbl, logic [63:0] v);
    number_t     n;
    logic [10:0] e;
    logic [51:0] f;
    logic        e_ones, e_zero;
    e           = dbl ? v[62:52] : {3'b0, v[62:55]};
    f           = dbl ? v[51:0] : {v[54:32], 29'b0};
    e_ones      = v[62:55] == '1 && (!dbl || v[54:52] == '1);
    e_zero      = e == '0;
    n.sign      = v[63];
    n.zero      = e_zero && f == '0;
    n.subnormal = e_zero && f != '0;
    n.inf       = e_ones && f == '0;
    n.nan       = e_ones && f != '0;
    n.snan      = n.nan && !f[51];
    n.exp       = exp_t'({2'b0, e[10:1], e[0] | e_zero}) - (dbl ? 13'sd1023 : 13'sd127);
    n.mant      = {!e_zero, f};
    return n;
  endfunction

  // -------------------------------------------------------------- execute

  logic        x_dbl, x_from_dbl;  // the formats of the result and of `a`
  logic [1:0]  x_variant;
  logic [63:0] a_bits, b_bits, c_bits;
  number_t     a, b, c;

  assign x_dbl      = x_ctrl.dbl;
  assign x_from_dbl = x_dbl ^ (x_ctrl.op == FP_CONVERT);
  assign x_variant  = x_ctrl.variant;
  assign a_bits     = align_left(x_from_dbl, x_a);
  assign b_bits     = align_left(x_dbl, x_b);
  assign c_bits     = align_left(x_dbl, x_c);
  assign a          = unpack(x_from_dbl, a_bits);
  assign b          = unpack(x_dbl, b_bits);
  assign c          = unpack(x_dbl, c_bits);

  // Numbers compare as integers with sign and magnitude, but for zeros. For FMIN and
  // FMAX -0 is less than +0.
  logic both_zero, any_nan, any_snan, a_less, a_equal, a_less_or_minus;
  assign both_zero = a.zero && b.zero;
  assign any_nan   = a.nan || b.nan;
  assign any_snan  = a.snan || b.snan;
  assign a_equal   = both_zero || a_bits == b_bits;
  assign a_less_or_minus = a.sign != b.sign ? a.sign
      : (a_bits[62:0] < b_bits[62:0]) ^ (a.sign && a_bits != b_bits);
  assign a_less    = !both_zero && a_less_or_minus;

  logic [4:0] x_flags;  // but for those of rounding
  logic       sign_injected;

  // FLI's constants, in double precision but for all bits that are zero in each. The
  // middle ones are 1/4 to 2 in quarters of their powers of two. The least normal
  // number depends on the format.
  logic        const_sign;
  logic [10:0] const_exp;
  logic [1:0]  const_frac;
  logic [63:0] constant;

  always_comb begin
    const_sign = x_imm == 5'd0;
    const_frac = x_imm inside {[5'd8 : 5'd22]} ? x_imm[1:0] : 2'b0;
    unique case (x_imm)
      5'd0:    const_exp = 11'd1023;
      5'd1:    const_exp = x_dbl ? 11'd1 : 11'd897;  // 2^-126
      5'd2:    const_exp = 11'd1007;
      5'd3:    const_exp = 11'd1008;
      5'd4:    const_exp = 11'd1015;
      5'd5:    const_exp = 11'd1016;
      5'd6:    const_exp = 11'd1019;
      5'd7:    const_exp = 11'd1020;
      5'd23:   const_exp = 11'd1025;
      5'd24:   const_exp = 11'd1026;
      5'd25:   const_exp = 11'd1027;
      5'd26:   const_exp = 11'd1030;
      5'd27:   const_exp = 11'd1031;
      5'd28:   const_exp = 11'd1038;
      5'd29:   const_exp = 11'd1039;
      5'd30:   const_exp = 11'd2047;
      5'd31:   {const_exp, const_frac} = {11'd2047, 2'b10};
      default: const_exp = 11'd1021 + 11'(x_imm[4:2]) - 11'd2;
    endcase
    // A single has the top bit of the exponent and the lowest seven.
    constant = x_dbl ? {const_sign, const_exp, const_frac, 50'b0}
        : {32'hffff_ffff, const_sign, const_exp[10], const_exp[6:0], const_frac, 21'b0};
  end

  logic        x_misc, misc_done;
  logic [63:0] misc_result;
  logic [4:0]  misc_flags;
  assign x_misc = x_ctrl.op inside {FP_ROUND, FP_TO_HALF, FP_FROM_HALF, FP_MOD_INT};

  fpu_misc misc (
      .clk,
      .start(x_start),
      .op(x_ctrl.op),
      .dbl(x_dbl),
      .tell(x_variant[0]),
      .rm(x_ctrl.rm),
      .sign(a.sign),
      .zero(a.zero),
      .inf(a.inf),
      .nan(a.nan),
      .snan(a.snan),
      .exp(a.exp),
      .mant(a.mant),
      .half(x_a),
      .done(misc_done),
      .result(misc_result),
      .flags(misc_flags)
  );

  always_comb begin
    unique case (x_variant)
      2'b00:   sign_injected = b.sign;
      2'b01:   sign_injected = !b.sign;
      default: sign_injected = a.sign ^ b.sign;
    endcase

  end

  // The result is one of the operands as they came, or what fpu_misc.sv made of one, but for
  // what is put in place of some of its bits. In that order every bit takes two of an FPGA's
  // LUTs.
  typedef enum logic [1:0] {
    PICK_A,
    PICK_B,
    PICK_INT,
    PICK_MISC
  } pick_t;

  pick_t       pick;
  logic [63:0] picked, instead;
  logic        a_lost;  // it is a single that is not NaN-boxed
  logic        use_instead;
  logic        fill_high, fill_middle, fill;  // bits 63:32 and 31:16

  assign a_lost = !x_from_dbl && x_a[63:32] != '1;

  always_comb begin
    pick        = PICK_A;
    use_instead = 1'b0;
    instead     = '0;
    fill_high   = !x_dbl;
    fill_middle = 1'b0;
    fill        = 1'b1;

    unique case (x_ctrl.op)
      FP_SIGN: use_instead = a_lost;
      FP_MINMAX: begin  // one that is not NaN-boxed counts as a NaN, so it is not picked
        use_instead = (a.nan && b.nan) || (x_variant[1] && any_nan);
        if (!(b.nan || (!a.nan && a_less_or_minus != x_variant[0]))) pick = PICK_B;
      end
      FP_COMPARE, FP_CLASS, FP_LOAD_IMM: use_instead = 1'b1;
      FP_TO_X: begin
        fill        = x_variant[0] ? x_a[15] : x_a[31];
        fill_middle = x_variant[0];
        fill_high   = x_variant[0] || !x_dbl;
      end
      FP_FROM_X: begin
        pick        = PICK_INT;
        fill_middle = x_variant[0];
        fill_high   = x_variant[0] || !x_dbl;
      end
      default: begin
        pick      = PICK_MISC;
        fill_high = 1'b0;
      end
    endcase

    unique case (x_ctrl.op)
      FP_COMPARE:
      unique case (x_variant)
        2'b10:   instead[0] = !any_nan && a_equal;
        2'b01:   instead[0] = !any_nan && a_less;
        default: instead[0] = !any_nan && (a_less || a_equal);
      endcase
      FP_CLASS: begin
        instead[0] = a.sign && a.inf;
        instead[1] = a.sign && !a.inf && !a.nan && !a.zero && !a.subnormal;
        instead[2] = a.sign && a.subnormal;
        instead[3] = a.sign && a.zero;
        instead[4] = !a.sign && a.zero;
        instead[5] = !a.sign && a.subnormal;
        instead[6] = !a.sign && !a.inf && !a.nan && !a.zero && !a.subnormal;
        instead[7] = !a.sign && a.inf;
        instead[8] = a.snan;
        instead[9] = a.nan && !a.snan;
      end
      FP_LOAD_IMM: instead = constant;
      // A NaN, which FP_SIGN gives a sign below.
      default:     instead = x_dbl ? 64'h7ff8_0000_0000_0000 : 64'hffff_ffff_7fc0_0000;
    endcase

    unique case (pick)
      PICK_A:   picked = x_a;
      PICK_B:   picked = x_b;
      PICK_INT: picked = x_int;
      default:  picked = misc_result;
    endcase
    if (fill_high) picked[63:32] = {32{fill}};
    if (fill_middle) picked[31:16] = {16{fill}};
    x_result = use_instead ? instead : picked;
    if (x_ctrl.op == FP_SIGN) begin
      if (x_dbl) x_result[63] = sign_injected;
      else x_result[31] = sign_injected;
    end
  end

  // The sum: a * times, or 0 if `alone`, and the addend.
  /* verilator lint_off UNUSEDSIGNAL */  // some of what is known about them
  number_t     times, plus;
  /* verilator lint_on UNUSEDSIGNAL */
  logic        alone, product_sign, plus_sign, product_zero, product_inf;
  special_t    x_special;
  logic        x_special_sign;

  always_comb begin
    alone     = 1'b0;
    times     = b;
    plus      = c;
    product_sign = a.sign ^ b.sign;
    plus_sign = c.sign;
    unique case (x_ctrl.op)
      FP_ADD: begin
        times      = '0;
        times.mant = {1'b1, 52'b0};
        plus       = b;
        product_sign = a.sign;
        plus_sign  = b.sign ^ x_variant[0];
      end
      FP_FMA: begin
        product_sign = a.sign ^ b.sign ^ x_variant[1];
        plus_sign    = c.sign ^ x_variant[0];
      end
      FP_MUL: begin
        plus      = '0;
        plus.exp  = x_dbl ? -13'sd1022 : -13'sd126;
        plus_sign = product_sign;
      end
      default: begin
        alone     = 1'b1;
        plus      = a;
        plus_sign = a.sign;
      end
    endcase
    product_zero = a.zero || times.zero;
    product_inf  = a.inf || times.inf;
  end

  logic quotient_special;

  always_comb begin
    x_special        = SUM;
    x_special_sign   = plus_sign;
    x_flags          = '0;
    quotient_special = 1'b1;
    unique case (x_ctrl.op)
      FP_ADD, FP_MUL, FP_FMA: begin
        if (a.nan || times.nan || plus.nan || (product_zero && product_inf)
            || (product_inf && plus.inf && product_sign != plus_sign)) begin
          x_special = NAN;
          if (a.snan || times.snan || plus.snan || (product_zero && product_inf)
              || !(a.nan || times.nan || plus.nan)) x_flags = NV;
        end else if (product_inf || plus.inf) begin
          x_special = INFINITY;
          if (product_inf) x_special_sign = product_sign;
        end
      end
      FP_DIV: begin
        x_special_sign = a.sign ^ b.sign;
        if (any_nan || (a.inf && b.inf) || (a.zero && b.zero)) begin
          x_special = NAN;
          if (any_snan || !any_nan) x_flags = NV;
        end else if (a.inf || b.zero) begin
          x_special = INFINITY;
          if (!a.inf) x_flags = DZ;
        end else quotient_special = a.zero || b.inf;
      end
      FP_SQRT:
      if (a.nan || (a.sign && !a.zero)) begin
        x_special = NAN;
        if (a.snan || !a.nan) x_flags = NV;
      end else if (a.inf) x_special = INFINITY;
      else quotient_special = a.zero;
      FP_CONVERT:
      if (a.nan) begin
        x_special = NAN;
        if (a.snan) x_flags = NV;
      end else if (a.inf) x_special = INFINITY;
      FP_COMPARE:       if (x_variant[1] || x_ctrl.rm[2] ? any_snan : any_nan) x_flags = NV;
      FP_MINMAX:        if (any_snan) x_flags = NV;
      FP_ROUND, FP_TO_HALF, FP_FROM_HALF, FP_MOD_INT: x_flags = misc_flags;
      default: ;
    endcase
  end

  logic        x_divides, div_done;
  logic [63:0] quotient;
  exp_t        quotient_exp;

  assign x_divides = x_ctrl.op inside {FP_DIV, FP_SQRT};

  // The pipeline waits for `x_done`, so it comes from registers, even where there is
  // nothing to divide.
  logic quotient_special_q;
  always_ff @(posedge clk) quotient_special_q <= quotient_special;
  always_comb begin
    x_done = 1'b1;
    if (x_divides) x_done = !x_start && (quotient_special_q || div_done);
    if (x_misc) x_done = misc_done;
  end

  fpu_divider divider (
      .clk,
      .rst,
      .start(x_start && x_divides && !quotient_special),
      .root(x_ctrl.op == FP_SQRT),
      .dbl(x_dbl),
      .a(a.mant),
      .a_exp(a.exp),
      .b(b.mant),
      .b_exp(b.exp),
      .done(div_done),
      .result(quotient),
      .result_exp(quotient_exp)
  );

  // A negative integer is negated by inverting it here and adding a one with the product.
  localparam logic [52:0] HALF_OF_ONE = 53'd1 << 49;
  logic [63:0] int_value, addend;
  logic        int_sign, addend_sign, x_to_int, negates;
  exp_t        addend_exp, addend_room, product_room, fixed_ahead, product_ahead, exp_ahead;
  exp_t        least_exp;
  logic        x_product;
  logic [12:0] headroom;

  assign x_to_int  = x_ctrl.op == FP_TO_INT;
  assign negates   = x_ctrl.op == FP_FROM_INT && int_sign;
  assign least_exp = x_dbl ? -13'sd1022 : -13'sd126;

  always_comb begin
    int_value = x_variant[1] ? x_int : {{32{x_int[31] && !x_variant[0]}}, x_int[31:0]};
    int_sign  = int_value[63] && !x_variant[0];

    addend      = {plus.mant, 11'b0};
    addend_exp  = plus.exp;
    addend_sign = plus_sign;
    if (x_ctrl.op == FP_FROM_INT) begin
      addend      = int_value ^ {64{int_sign}};
      addend_exp  = 13'sd63;
      addend_sign = int_sign;
    end else if (x_divides) begin
      addend      = quotient_special ? '0 : quotient;
      addend_exp  = quotient_special ? least_exp : quotient_exp;
      addend_sign = x_ctrl.op == FP_DIV ? a.sign ^ b.sign : a.sign;
    end

    // The exponent at the top is the addend's or, if greater, what the product needs.
    // Without a product it is the format's least, or for an integer 63, which makes the
    // top 64 bits the units and up. `_room` is the distance from the least exponent, and
    // `exp_ahead` how much further up the top is than the addend. Whether there is a
    // product is known late, and so chooses last.
    x_product     = !alone && !product_zero;
    addend_room   = addend_exp - least_exp;
    product_room  = a.exp + times.exp + (x_dbl ? 13'sd1079 : 13'sd183);
    fixed_ahead   = (x_to_int ? 13'sd63 : least_exp) - addend_exp;
    product_ahead = product_room - addend_room;
    exp_ahead     = x_product ? product_ahead : fixed_ahead;
    if (exp_ahead < 0) headroom = addend_room;
    else headroom = x_product ? product_room : '0;
  end

  // What goes along to the end.
  typedef struct packed {
    logic [2:0]  rm;
    logic        dbl;
    logic        rounds;    // to a floating-point number
    logic [4:0]  flags;
    special_t    special;
    logic        special_sign;
    logic        subtract;
    logic        product_sign;
    logic        addend_sign;
    logic [12:0] headroom;  // from the format's least exponent up to the one at the top
  } common_t;

  // Only for conversions to integers.
  typedef struct packed {
    logic       active;
    logic [1:0] kind;     // W, WU, L or LU
    logic       too_big;
    logic       nan;
  } to_int_t;

  common_t     m_q, c_q;
  to_int_t     m_int_q, c_int_q;
  logic [52:0] m_a_q, m_b_q;
  logic [63:0] m_addend_q;
  logic [7:0]  m_shift_q;

  always_ff @(posedge clk)
    if (x_go) begin
      m_q <= '{
          rm: x_ctrl.rm,
          dbl: x_dbl,
          rounds: x_ctrl.op inside {FP_ADD, FP_MUL, FP_FMA, FP_DIV, FP_SQRT, FP_CONVERT, FP_FROM_INT},
          flags: x_flags,
          special: x_special,
          special_sign: x_special_sign,
          subtract: !alone && product_sign != plus_sign,
          product_sign: product_sign,
          addend_sign: addend_sign,
          headroom: headroom
      };
      m_int_q    <= '{active: x_to_int, kind: x_variant, too_big: a.inf || exp_ahead < 0, nan: a.nan};
      m_a_q      <= negates ? HALF_OF_ONE : alone || product_zero ? '0 : a.mant;
      m_b_q      <= negates ? HALF_OF_ONE : times.mant;
      m_addend_q <= addend;
      if (exp_ahead < 0) m_shift_q <= '0;
      else m_shift_q <= exp_ahead[11:8] != '0 ? 8'hff : exp_ahead[7:0];
    end

  // --------------------------------------------------------------- memory

  logic [66:0]  m_by_3;  // the addend, moved by up to that, and with room for it
  logic [78:0]  m_by_15;
  logic [126:0] m_by_63;
  logic [163:0] m_aligned, c_aligned_q;
  logic         m_lost, c_lost_q;
  logic [105:0] c_product_q;

  // The small steps come first, while there are few bits to move.
  always_comb begin
    m_by_3  = {m_addend_q, 3'b0} >> m_shift_q[1:0];
    m_by_15 = {m_by_3, 12'b0} >> {m_shift_q[3:2], 2'b0};
    m_by_63 = {m_by_15, 48'b0} >> {m_shift_q[5:4], 4'b0};
    unique case (m_shift_q[7:6])
      2'd0:    {m_aligned, m_lost} = {m_by_63, 37'b0, 1'b0};
      2'd1:    {m_aligned, m_lost} = {64'b0, m_by_63[126:27], m_by_63[26:0] != '0};
      2'd2:    {m_aligned, m_lost} = {128'b0, m_by_63[126:91], m_by_63[90:0] != '0};
      default: {m_aligned, m_lost} = {164'b0, m_by_63 != '0};
    endcase
  end

  always_ff @(posedge clk) begin
    c_q         <= m_q;
    c_int_q     <= m_int_q;
    c_product_q <= m_a_q * m_b_q;
    c_aligned_q <= m_aligned;
    c_lost_q    <= m_lost;
  end

  // --------------------------------------------------------------- commit

  // If the addend has lost bits, it is less than the product, or there is none.
  logic [163:0] c_sum;
  logic [108:0] addend_first;
  logic [107:0] product_first;
  logic [55:0]  upper, upper_next;
  logic         c_sign, c_zero, c_negative;
  logic [7:0]   c_shift;

  // The product reaches only the lower 108 bits; the others change by one or not at all.
  assign addend_first = c_q.subtract
      ? {1'b0, c_aligned_q[107:0]} - {1'b0, c_product_q, 2'b0}
      : {1'b0, c_aligned_q[107:0]} + {1'b0, c_product_q, 2'b0};
  assign product_first = {c_product_q, 2'b0} - c_aligned_q[107:0] - 108'(c_lost_q);
  assign upper         = c_aligned_q[163:108];
  assign upper_next    = c_q.subtract ? upper - 56'd1 : upper + 56'd1;
  assign c_negative    = c_q.subtract && addend_first[108] && upper == '0;

  always_comb begin
    c_sum  = {addend_first[108] ? upper_next : upper, addend_first[107:0]};
    c_sign = c_q.addend_sign;
    if (c_negative) begin
      c_sum  = {56'b0, product_first};
      c_sign = c_q.product_sign;
    end
    c_zero = c_sum == '0 && !c_lost_q;
    if (c_q.subtract && c_zero) c_sign = c_q.rm == RM_RDN;
  end

  // A tree: neighbouring blocks join into one, whose count is that of the upper one,
  // or if that is all zeros its width and the count of the lower one.
  function automatic logic [7:0] leading_zeros(logic [163:0] v);
    logic [255:0]      padded;
    logic [255:0]      zero;
    logic [255:0][7:0] count;
    padded = {v, {92{1'b1}}};
    for (int i = 0; i < 256; i++) begin
      zero[i]  = !padded[255-i];
      count[i] = '0;
    end
    for (int width = 1; width < 256; width = width * 2)
      for (int i = 0; i < 256; i = i + 2 * width) begin
        count[i] = zero[i] ? count[i+width] | 8'(width) : count[i];
        zero[i]  = zero[i] && zero[i+width];
      end
    return count[0];
  endfunction

  // Normalizing stops at the format's least exponent as if there were a one.
  logic [163:0] c_stop;
  logic [15:0]  c_stop_block, c_stop_bit;

  always_comb begin
    c_stop_block = c_q.headroom[12:8] == '0 ? 16'd1 << c_q.headroom[7:4] : '0;
    c_stop_bit   = 16'd1 << c_q.headroom[3:0];
    for (int i = 0; i < 164; i++) c_stop[163-i] = c_stop_block[i/16] && c_stop_bit[i%16];
  end

  assign c_shift = leading_zeros(c_sum | c_stop);

  // To an integer: the upper 64 bits of the addend, rounded, and negated in the same
  // addition: -(n + 1) is ~n.
  logic               int_up, int_inexact, int_invalid;
  logic [4:0]         c_flags;  // but for those of rounding to a floating-point number
  logic signed [65:0] int_rounded;

  always_comb begin
    int_inexact = c_aligned_q[99:0] != '0 || c_lost_q;
    int_up      = rounds_up(c_q.rm, c_q.addend_sign, c_aligned_q[100], c_aligned_q[99],
                       c_aligned_q[98:0] != '0 || c_lost_q);
    int_rounded = $signed({2'b0, c_aligned_q[163:100]} ^ {66{c_q.addend_sign}})
        + $signed({65'b0, int_up ^ c_q.addend_sign});
    unique case (c_int_q.kind)
      2'd0:    int_invalid = !(int_rounded[65:31] inside {'0, '1});
      2'd1:    int_invalid = int_rounded[65:32] != '0;
      2'd2:    int_invalid = !(int_rounded[65:63] inside {'0, '1});
      default: int_invalid = int_rounded[65:64] != '0;
    endcase
    int_invalid = int_invalid || c_int_q.too_big || c_int_q.nan;

    c_int_result = int_rounded[63:0];
    if (!c_int_q.kind[1]) c_int_result = {{32{int_rounded[31]}}, int_rounded[31:0]};
    if (int_invalid) begin
      // The greatest of the type, or the least.
      unique case (c_int_q.kind)
        2'd0:    c_int_result = 64'h0000_0000_7fff_ffff;
        2'd2:    c_int_result = 64'h7fff_ffff_ffff_ffff;
        default: c_int_result = '1;
      endcase
      if (c_q.addend_sign && !c_int_q.nan) c_int_result = ~c_int_result;
    end

    c_flags = c_q.flags;
    if (c_int_q.active) c_flags = int_invalid ? NV : int_inexact ? NX : '0;
  end

  // ---------------------------------------------------------------- write

  logic [2:0]   w_rm_q;
  logic         w_dbl_q, w_rounds_q, w_sign_q, w_lost_q;
  logic [4:0]   w_flags_q;
  special_t     w_special_q;
  logic [163:0] w_sum_q;
  logic [7:0]   w_shift_q;
  logic [12:0]  w_headroom_q;

  always_ff @(posedge clk) begin
    w_rm_q       <= c_q.rm;
    w_dbl_q      <= c_q.dbl;
    w_rounds_q   <= c_q.rounds;
    w_flags_q    <= c_flags;
    w_special_q  <= c_q.special;
    w_sign_q     <= c_q.special == SUM ? c_sign : c_q.special_sign;
    w_lost_q     <= c_lost_q;
    w_sum_q      <= c_sum;
    w_shift_q    <= c_shift;
    w_headroom_q <= c_q.headroom;
  end

  // Whether to round up is known only after all bits have been looked at, and the addition
  // has the longest carry of this stage. So neither waits for the other: the sum with one
  // more is always made, and `up` chooses. For the same reason the bits that only make a
  // result inexact are found without normalizing, which would come first.

  // Whether normal[108:0] will have a one. Those are the bits of the sum up to 108 less
  // the shift. With three zeros below it that is a border between blocks of 16 bits, less
  // the shift, so the upper half of the shift counts blocks and the lower one bits.
  logic [111:0] w_low;
  logic [15:0]  low_part;
  logic         low_sticky;

  always_comb begin
    w_low      = {w_sum_q[108:0], 3'b0};
    low_part   = 16'hffff >> w_shift_q[3:0];
    low_sticky = w_lost_q;
    for (int i = 0; i < 7; i++) begin
      if (w_shift_q[7:4] < 4'(6 - i)) low_sticky |= w_low[16*i+:16] != '0;
      if (w_shift_q[7:4] == 4'(6 - i)) low_sticky |= (w_low[16*i+:16] & low_part) != '0;
    end
  end

  logic [163:109] normal;
  logic           last, guard, next, sticky, up, inexact, tiny, overflow, to_infinity;
  logic [12:0]    exp_normal, exp_max;
  logic [10:0]    exp_before, exp_after;
  logic [51:0]    frac_before, frac_after;
  logic [62:0]    one_more;

  always_comb begin
    normal = 55'((w_sum_q << w_shift_q) >> 109);

    // The bits of a double below those of a single are set, to pass a carry on.
    if (w_dbl_q) begin
      frac_before           = normal[162:111];
      {last, guard, next}   = normal[111:109];
      sticky                = low_sticky;
    end else begin
      frac_before           = {normal[162:140], 29'h1fff_ffff};
      {last, guard, next}   = normal[140:138];
      sticky                = normal[137:109] != '0 || low_sticky;
    end
    inexact = guard || next || sticky;
    up      = rounds_up(w_rm_q, w_sign_q, last, guard, next || sticky);

    // A carry out of the fraction makes the next exponent, also from subnormal to
    // normal and from the greatest to infinity.
    exp_normal              = w_headroom_q - {5'b0, w_shift_q} + 13'd1;
    exp_before              = normal[163] ? exp_normal[10:0] : '0;
    one_more                = {exp_before, frac_before} + 63'd1;
    {exp_after, frac_after} = up ? one_more : {exp_before, frac_before};
    exp_max                 = w_dbl_q ? 13'd2046 : 13'd254;
    overflow                = normal[163]
        && (exp_normal > exp_max || (exp_normal == exp_max && up && frac_before == '1));

    // A subnormal that was rounded up to a normal number is still tiny, unless that
    // happens too when it is rounded to one more bit, as it would be if exponents had no
    // limit.
    tiny = !normal[163]
        && !(exp_after[0] && guard && rounds_up(w_rm_q, w_sign_q, 1'b1, next, sticky));
    to_infinity = w_rm_q inside {RM_RNE, RM_RMM} || w_rm_q == (w_sign_q ? RM_RDN : RM_RUP);

    w_flags = w_flags_q;
    if (w_special_q == NAN) begin
      w_result = w_dbl_q ? 64'h7ff8_0000_0000_0000 : 64'hffff_ffff_7fc0_0000;
    end else if (w_special_q == INFINITY || overflow) begin
      if (w_rounds_q && w_special_q != INFINITY) w_flags = OF | NX;
      if (w_special_q == INFINITY || to_infinity)
        w_result = w_dbl_q ? {w_sign_q, 11'h7ff, 52'b0} : {32'hffff_ffff, w_sign_q, 8'hff, 23'b0};
      else
        w_result = w_dbl_q ? {w_sign_q, 11'h7fe, {52{1'b1}}}
            : {32'hffff_ffff, w_sign_q, 8'hfe, {23{1'b1}}};
    end else begin
      w_result = w_dbl_q ? {w_sign_q, exp_after, frac_after}
          : {32'hffff_ffff, w_sign_q, exp_after[7:0], frac_after[51:29]};
      if (w_rounds_q && inexact) w_flags = tiny ? UF | NX : NX;
    end
  end
endmodule
