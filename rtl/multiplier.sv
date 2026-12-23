// Multiplies in the two stages after execute. The latency does not depend on the
// operands, as Zkt requires. Registers on both sides of the product let an FPGA
// absorb them into its multiplier blocks.
module multiplier (
    input  logic        clk,
    input  logic        operands_en,  // the operands leave execute
    input  logic [1:0]  funct3,       // the lower bits
    input  logic        word,
    input  logic [63:0] a,
    input  logic [63:0] b,
    input  logic        product_en,   // the instruction leaves the stage after
    input  logic [1:0]  result_funct3,
    input  logic        result_word,
    output logic [63:0] result
);
  // A W operation is a 64-bit one on any extension of the operands: the low 32
  // bits of the product come out the same.
  logic [63:0] a_ext, b_ext;
  assign a_ext = word ? {{32{a[31]}}, a[31:0]} : a;
  assign b_ext = word ? {{32{b[31]}}, b[31:0]} : b;

  logic signed [64:0]  a_q, b_q;
  logic signed [127:0] product_q;

  always_ff @(posedge clk) begin
    if (operands_en) begin
      a_q <= {funct3 != 2'b11 && a_ext[63], a_ext};  // not MULHU
      b_q <= {!funct3[1] && b_ext[63], b_ext};            // nor MULHSU
    end
    if (product_en) product_q <= 128'(a_q * b_q);
  end

  always_comb begin
    result = result_funct3 == 2'b00 ? product_q[63:0] : product_q[127:64];
    if (result_word) result = {{32{product_q[31]}}, product_q[31:0]};
  end
endmodule
