// Restoring division of magnitudes, one quotient bit per cycle, in 65 cycles for
// any operands. A new `start` abandons a division under way.
module divider (
    input  logic        clk,
    input  logic        rst,
    input  logic        start,   // one cycle; the operands are taken then
    input  logic [1:0]  funct3,  // the lower bits; held, like `word`, for the result
    input  logic        word,
    input  logic [63:0] a,
    input  logic [63:0] b,
    output logic        done,    // stays high until the next start
    output logic [63:0] result
);
  // A W operation is a 64-bit one on extended operands.
  logic is_signed, a_neg, b_neg;
  logic [63:0] a_ext, b_ext;
  assign is_signed = !funct3[0];
  assign a_ext = word ? {{32{is_signed && a[31]}}, a[31:0]} : a;
  assign b_ext = word ? {{32{is_signed && b[31]}}, b[31:0]} : b;
  assign a_neg = is_signed && a_ext[63];
  assign b_neg = is_signed && b_ext[63];

  // The dividend shifts out of `quotient_q` as the quotient shifts in.
  logic [63:0] quotient_q, remainder_q, divisor_q;
  logic        negate_quotient_q, negate_remainder_q;
  logic [6:0]  count_q;
  logic [64:0] shifted, difference;

  assign shifted    = {remainder_q, quotient_q[63]};
  assign difference = shifted - {1'b0, divisor_q};

  always_ff @(posedge clk) begin
    if (rst) count_q <= '0;
    else if (start) count_q <= 7'd64;
    else if (count_q != '0) count_q <= count_q - 7'd1;

    if (start) begin
      quotient_q  <= a_neg ? -a_ext : a_ext;
      divisor_q   <= b_neg ? -b_ext : b_ext;
      remainder_q <= '0;
      // Dividing by zero leaves an all-ones quotient, whatever the signs.
      negate_quotient_q  <= (a_neg ^ b_neg) && b_ext != '0;
      negate_remainder_q <= a_neg;
    end else if (count_q != '0) begin
      quotient_q  <= {quotient_q[62:0], !difference[64]};
      remainder_q <= difference[64] ? shifted[63:0] : difference[63:0];
    end
  end

  logic [63:0] full;

  always_comb begin
    if (funct3[1]) full = negate_remainder_q ? -remainder_q : remainder_q;
    else full = negate_quotient_q ? -quotient_q : quotient_q;
    result = word ? {{32{full[31]}}, full[31:0]} : full;
  end

  assign done = count_q == '0;
endmodule
