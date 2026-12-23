// The value an AMO writes back.
module amo_alu (
    input  logic [4:0]  funct5,
    input  logic        word,
    input  logic [63:0] old,   // sign-extended if `word`
    input  logic [63:0] rs2,
    output logic [63:0] result
);
  logic [63:0] operand;
  logic        less;

  // With both sides sign-extended, 64-bit comparisons order words correctly,
  // unsigned ones included.
  assign operand = word ? {{32{rs2[31]}}, rs2[31:0]} : rs2;
  assign less    = funct5[3] ? old < operand : $signed(old) < $signed(operand);

  always_comb begin
    unique case (funct5)
      5'b00000:           result = old + operand;
      5'b00100:           result = old ^ operand;
      5'b01100:           result = old & operand;
      5'b01000:           result = old | operand;
      5'b10000, 5'b11000: result = less ? old : operand;
      5'b10100, 5'b11100: result = less ? operand : old;
      default:            result = operand;  // AMOSWAP
    endcase
  end
endmodule
