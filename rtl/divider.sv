// Restoring division of magnitudes, one quotient bit per cycle. The quotient has no more
// bits than the dividend has over the divisor, and one; the zeros before them are left
// out, eight at a time. So a division takes two cycles and one for each bit of the quotient,
// of which there are 0, 8, 16 or so on up to 64. A new `start` abandons a division under
// way.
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

  // How many quotient bits are known to be zero: all, if the divisor is the longer.
  // Dividing by zero needs every step, to make the ones of its quotient.
  function automatic logic [6:0] leading_zeros(logic [63:0] value);
    leading_zeros = 7'd64;
    for (int i = 0; i < 64; i++) if (value[i]) leading_zeros = 7'(63 - i);
  endfunction

  logic         skip_q;  // the cycle after `start`
  logic [6:0]   a_zeros, b_zeros, known;
  logic [3:0]   skipped;  // in eights
  logic [127:0] skipping;

  assign a_zeros  = leading_zeros(quotient_q);
  assign b_zeros  = leading_zeros(divisor_q);
  // The first 63 - b_zeros steps cannot reach the divisor, nor can the dividend's zeros.
  assign known    = 7'd63 - b_zeros + a_zeros;
  assign skipped  = b_zeros[6] ? 4'd0 : known >= 7'd64 ? 4'd8 : known[6:3];
  assign skipping = {64'b0, quotient_q} << {skipped, 3'b000};

  assign shifted    = {remainder_q, quotient_q[63]};
  assign difference = shifted - {1'b0, divisor_q};

  always_ff @(posedge clk) begin
    skip_q <= !rst && start;
    if (rst) count_q <= '0;
    else if (start) count_q <= 7'd64;
    else if (skip_q) count_q <= 7'd64 - {skipped, 3'b000};
    else if (count_q != '0) count_q <= count_q - 7'd1;

    if (start) begin
      quotient_q  <= a_neg ? -a_ext : a_ext;
      divisor_q   <= b_neg ? -b_ext : b_ext;
      remainder_q <= '0;
      // Dividing by zero leaves an all-ones quotient, whatever the signs.
      negate_quotient_q  <= (a_neg ^ b_neg) && b_ext != '0;
      negate_remainder_q <= a_neg;
    end else if (skip_q) begin
      {remainder_q, quotient_q} <= skipping;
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
