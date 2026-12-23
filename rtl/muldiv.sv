// Multiplies in 3 cycles and divides in 66. Neither latency depends on the
// operands, which Zkt requires of the multiplies.
module muldiv (
    input  logic        clk,
    input  logic        rst,
    input  logic        start,   // one cycle; the operands are taken then
    input  logic [2:0]  funct3,
    input  logic        word,
    input  logic [63:0] a,
    input  logic [63:0] b,
    output logic        done,    // one cycle, with the result
    output logic [63:0] result
);
  logic is_div, is_rem, a_signed, b_signed;
  assign is_div   = funct3[2];
  assign is_rem   = funct3[1];
  assign a_signed = is_div ? !funct3[0] : funct3[1:0] != 2'b11;  // not MULHU, DIVU, REMU
  assign b_signed = is_div ? !funct3[0] : !funct3[1];            // nor MULHSU

  // A W operation is a 64-bit one on extended operands: the low 32 bits of the
  // product and quotient come out the same.
  logic [63:0] a_ext, b_ext;
  assign a_ext = word ? {{32{a_signed && a[31]}}, a[31:0]} : a;
  assign b_ext = word ? {{32{b_signed && b[31]}}, b[31:0]} : b;

  logic a_neg, b_neg;
  assign a_neg = a_signed && a_ext[63];
  assign b_neg = b_signed && b_ext[63];

  // ------------------------------------------------------------- multiply

  // Registers on both sides of the product let an FPGA absorb them into its
  // multiplier blocks.
  logic signed [64:0]  mul_a_q, mul_b_q;
  logic signed [127:0] product_q;

  always_ff @(posedge clk) begin
    if (start) begin
      mul_a_q <= {a_neg, a_ext};
      mul_b_q <= {b_neg, b_ext};
    end
    product_q <= 128'(mul_a_q * mul_b_q);
  end

  // --------------------------------------------------------------- divide

  // Restoring division of magnitudes, one quotient bit per cycle. The dividend
  // shifts out of `quotient_q` as the quotient shifts in.
  logic [63:0] quotient_q, remainder_q, divisor_q;
  logic        negate_quotient_q, negate_remainder_q;
  logic [64:0] shifted, difference;

  assign shifted    = {remainder_q, quotient_q[63]};
  assign difference = shifted - {1'b0, divisor_q};

  // ------------------------------------------------------------- sequence

  logic       busy_q;
  logic [6:0] count_q;

  always_ff @(posedge clk) begin
    if (rst) begin
      busy_q <= 1'b0;
    end else if (start) begin
      busy_q  <= 1'b1;
      count_q <= is_div ? 7'd64 : 7'd1;
    end else if (busy_q) begin
      count_q <= count_q - 7'd1;
      if (count_q == 7'd0) busy_q <= 1'b0;
    end

    if (start) begin
      quotient_q  <= a_neg ? -a_ext : a_ext;
      divisor_q   <= b_neg ? -b_ext : b_ext;
      remainder_q <= '0;
      // Dividing by zero leaves an all-ones quotient, whatever the signs.
      negate_quotient_q  <= (a_neg ^ b_neg) && b_ext != '0;
      negate_remainder_q <= a_neg;
    end else if (busy_q && count_q != 7'd0) begin
      quotient_q  <= {quotient_q[62:0], !difference[64]};
      remainder_q <= difference[64] ? shifted[63:0] : difference[63:0];
    end
  end

  logic [63:0] full;

  always_comb begin
    if (!is_div) full = funct3[1:0] == 2'b00 ? product_q[63:0] : product_q[127:64];
    else if (is_rem) full = negate_remainder_q ? -remainder_q : remainder_q;
    else full = negate_quotient_q ? -quotient_q : quotient_q;
    result = word ? {{32{full[31]}}, full[31:0]} : full;
  end

  assign done = busy_q && count_q == 7'd0;
endmodule
