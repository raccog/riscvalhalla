// Restoring division of magnitudes, one quotient bit per cycle. The quotient has no more
// bits than the dividend has over the divisor. The bytes of it that are zero for that reason,
// going by the bytes that the two take up, are left out: four of them, or one, in a cycle. So
// a division takes two cycles, up to four for what is left out, and one for each bit of the
// rest, of which there are 8, 16 or so on up to 64. A new `start` abandons a division under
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
  logic [63:0] a_ext, b_ext, a_abs, b_abs;
  assign is_signed = !funct3[0];
  assign a_ext = word ? {{32{is_signed && a[31]}}, a[31:0]} : a;
  assign b_ext = word ? {{32{is_signed && b[31]}}, b[31:0]} : b;
  assign a_neg = is_signed && a_ext[63];
  assign b_neg = is_signed && b_ext[63];
  assign a_abs = (a_ext ^ {64{a_neg}}) + 64'(a_neg);
  assign b_abs = (b_ext ^ {64{b_neg}}) + 64'(b_neg);

  // The dividend shifts out of `quotient_q` as the quotient shifts in.
  logic [63:0] quotient_q, remainder_q, divisor_q;
  logic        negate_quotient_q, negate_remainder_q;
  logic [6:0]  count_q;
  logic [64:0] shifted, difference;

  // The bytes above the highest that is not zero, of 7 at most.
  function automatic logic [2:0] zero_bytes(logic [63:0] value);
    zero_bytes = 3'd7;
    for (int i = 1; i < 8; i++) if (value[8*i+:8] != '0) zero_bytes = 3'(7 - i);
  endfunction

  // How many bytes of the quotient are known to be zero. With a divisor that has `n` bytes
  // the first 8 * (n - 1) steps cannot reach it, nor can the dividend's zeros. Dividing by zero
  // needs every step, to make the ones of its quotient.
  logic       first_q;  // the cycle after `start`
  logic [3:0] known, skip_q;
  logic       skip_four, skip_one;

  assign known     = 4'd7 - 4'(zero_bytes(divisor_q)) + 4'(zero_bytes(quotient_q));
  assign skip_four = !first_q && skip_q[3:2] != '0;
  assign skip_one  = !first_q && skip_q != '0;

  assign shifted    = {remainder_q, quotient_q[63]};
  assign difference = shifted - {1'b0, divisor_q};

  always_ff @(posedge clk) begin
    first_q <= !rst && start;
    if (rst || (first_q && divisor_q == '0)) skip_q <= '0;
    else if (first_q) skip_q <= known[3] ? 4'd8 : known;
    else if (skip_four) skip_q <= skip_q - 4'd4;
    else if (skip_one) skip_q <= skip_q - 4'd1;

    if (rst) count_q <= '0;
    else if (start) count_q <= 7'd64;
    else if (skip_four) count_q <= count_q - 7'd32;
    else if (skip_one) count_q <= count_q - 7'd8;
    else if (count_q != '0 && !first_q) count_q <= count_q - 7'd1;

    if (start) begin
      quotient_q  <= a_abs;
      divisor_q   <= b_abs;
      remainder_q <= '0;
      // Dividing by zero leaves an all-ones quotient, whatever the signs.
      negate_quotient_q  <= (a_neg ^ b_neg) && b_ext != '0;
      negate_remainder_q <= a_neg;
    end else if (skip_four) begin
      {remainder_q, quotient_q} <= {remainder_q[31:0], quotient_q, 32'b0};
    end else if (skip_one) begin
      {remainder_q, quotient_q} <= {remainder_q[55:0], quotient_q, 8'b0};
    end else if (count_q != '0 && !first_q) begin
      quotient_q  <= {quotient_q[62:0], !difference[64]};
      remainder_q <= difference[64] ? shifted[63:0] : difference[63:0];
    end
  end

  logic [63:0] chosen, full;
  logic        negate;

  always_comb begin
    chosen = funct3[1] ? remainder_q : quotient_q;
    negate = funct3[1] ? negate_remainder_q : negate_quotient_q;
    full   = (chosen ^ {64{negate}}) + 64'(negate);
    result = word ? {{32{full[31]}}, full[31:0]} : full;
  end

  assign done = count_q == '0;
endmodule
