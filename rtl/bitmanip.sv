// The rest of Zbb and Zbs, and Zicond. Another instruction can use the result a cycle
// later than one of the ALU's, which keeps all this off the path from there back to
// decode.
module bitmanip
  import riscv_pkg::*;
(
    input  bits_op_t    op,
    input  logic        word,
    input  logic [63:0] a,
    input  logic [63:0] b,
    output logic [63:0] result
);
  // Zeros at either end are counted as the ones of a mask that covers them. In the lower
  // half alone, the upper one stops the count of trailing zeros, and for leading zeros
  // the halves change places.
  logic [63:0] reversed, from_low, trailing, counted;
  logic [6:0]  count;

  for (genvar i = 0; i < 64; i++) begin : g_reverse
    assign reversed[i] = a[63-i];
  end

  always_comb begin
    from_low = op == BITS_CLZ ? (word ? {32'b0, reversed[63:32]} : reversed) : a;
    if (word) from_low[32] = 1'b1;
    trailing = ~from_low & (from_low - 64'd1);
    counted  = op == BITS_CPOP ? {word ? 32'b0 : a[63:32], a[31:0]} : trailing;
  end

  assign count = 7'($countones(counted));

  logic        less;
  logic [63:0] bit_mask;

  assign less     = op inside {BITS_MINU, BITS_MAXU} ? a < b : $signed(a) < $signed(b);
  assign bit_mask = 64'd1 << b[5:0];

  always_comb begin
    result = '0;
    unique case (op)
      BITS_CLZ, BITS_CTZ, BITS_CPOP: result = {57'b0, count};
      BITS_MIN, BITS_MINU:           result = less ? a : b;
      BITS_MAX, BITS_MAXU:           result = less ? b : a;
      BITS_ORC_B: for (int i = 0; i < 64; i += 8) result[i+:8] = {8{a[i+:8] != 8'b0}};
      BITS_REV8:  for (int i = 0; i < 64; i += 8) result[i+:8] = a[56-i+:8];
      BITS_SEXT_B:                   result = {{56{a[7]}}, a[7:0]};
      BITS_SEXT_H:                   result = {{48{a[15]}}, a[15:0]};
      BITS_SET:                      result = a | bit_mask;
      BITS_CLR:                      result = a & ~bit_mask;
      BITS_INV:                      result = a ^ bit_mask;
      BITS_EXT:                      result = {63'b0, (a & bit_mask) != '0};
      BITS_ZERO_EQZ:                 result = b == '0 ? '0 : a;
      BITS_ZERO_NEZ:                 result = b != '0 ? '0 : a;
      default: ;
    endcase
  end
endmodule
