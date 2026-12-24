// Quotients and square roots of significands, two bits per cycle: 28 cycles for double
// precision and 14 for single, and one more for each place that a subnormal operand has
// to be shifted. A new `start` abandons what is under way.
//
// Both find the bits of the result from the top, and keep what is left over, doubled at
// each step. A quotient's bit is set if the divisor can be taken from that, and a root's
// if twice the root so far and the bit itself can. Bit 55 is the units.
module fpu_divider (
    input  logic               clk,
    input  logic               rst,
    input  logic               start,       // one cycle; the operands are taken then
    input  logic               root,        // held, as is `dbl`, until it is done
    input  logic               dbl,
    input  logic        [52:0] a,           // not 0, and nor is `b`
    input  logic signed [12:0] a_exp,
    input  logic        [52:0] b,
    input  logic signed [12:0] b_exp,
    output logic               done,        // stays high until the next start
    output logic        [63:0] result,      // units at bit 63; bit 0 is set if inexact
    output logic signed [12:0] result_exp
);
  typedef enum logic [1:0] {
    IDLE,
    NORMALIZE,
    DIVIDE
  } state_t;

  state_t             state_q;
  logic        [57:0] rest_q;     // while normalizing, `a`
  logic        [52:0] divisor_q;
  logic        [55:0] found_q;
  logic        [55:0] bit_q;      // the one to find next
  logic signed [12:0] exp_q;
  logic               a_normal, b_normal;

  assign a_normal = rest_q[52];
  assign b_normal = root || divisor_q[52];

  // Two steps.
  logic [57:0] rest[3];
  logic [55:0] found[3], position[3];
  assign rest[0]     = rest_q;
  assign found[0]    = found_q;
  assign position[0] = bit_q;

  for (genvar i = 0; i < 2; i++) begin : g_step
    logic [57:0] take;
    logic [58:0] left;
    assign take          = root ? {1'b0, found[i], 1'b0} | {2'b0, position[i]} : {2'b0, divisor_q, 3'b0};
    assign left          = {1'b0, rest[i][56:0], 1'b0} - {1'b0, take};
    assign rest[i+1]     = left[58] ? {rest[i][56:0], 1'b0} : left[57:0];
    assign found[i+1]    = left[58] ? found[i] : found[i] | position[i];
    assign position[i+1] = position[i] >> 1;
  end

  always_ff @(posedge clk) begin
    if (rst) state_q <= IDLE;
    else if (start) state_q <= NORMALIZE;
    else if (state_q == NORMALIZE && a_normal && b_normal) state_q <= DIVIDE;
    else if (state_q == DIVIDE && bit_q[dbl?1 : 29]) state_q <= IDLE;

    if (start) begin
      rest_q    <= {5'b0, a};
      divisor_q <= b;
      exp_q     <= root ? a_exp : a_exp - b_exp;
      found_q   <= '0;
      bit_q     <= {1'b1, 55'b0};
    end else if (state_q == NORMALIZE) begin
      if (a_normal && b_normal) begin
        // Half of it, since the first step doubles it. A root needs an even exponent.
        rest_q <= root && exp_q[0] ? {2'b0, rest_q[52:0], 3'b0} : {3'b0, rest_q[52:0], 2'b0};
        if (root) exp_q <= exp_q >>> 1;
      end else begin
        if (!a_normal) rest_q <= rest_q << 1;
        if (!b_normal) divisor_q <= divisor_q << 1;
        exp_q <= exp_q - 13'(!a_normal) + 13'(!b_normal);
      end
    end else if (state_q == DIVIDE) begin
      rest_q  <= rest[2];
      found_q <= found[2];
      bit_q   <= position[2];
    end
  end

  assign done       = state_q == IDLE;
  assign result     = {found_q, 7'b0, rest_q != '0};
  assign result_exp = exp_q;
endmodule
