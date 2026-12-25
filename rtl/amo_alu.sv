// What is written to memory: what an AMO makes of the value there, or for anything else `rs2`,
// of which the upper half does not count if `word` is set.
module amo_alu (
    input  logic        amo,
    input  logic [4:0]  funct5,
    input  logic        word,
    input  logic [63:0] old,   // sign-extended if `word`
    input  logic [63:0] rs2,
    output logic [63:0] result
);
  // With both sides sign-extended, 64-bit comparisons order words correctly,
  // unsigned ones included. They are made by the adder.
  logic        compares, carry, less;
  logic [63:0] operand, sum;

  assign operand      = word ? {{32{rs2[31]}}, rs2[31:0]} : rs2;
  assign compares     = funct5[4];
  assign {carry, sum} = {1'b0, old} + {1'b0, operand ^ {64{compares}}} + 65'(compares);
  assign less         = old[63] == operand[63] ? !carry : funct5[3] ? operand[63] : old[63];

  typedef enum logic [2:0] {
    OPERAND,
    OLD,
    ADD,
    XOR,
    AND,
    OR
  } choice_t;
  choice_t choice;

  always_comb begin
    unique case (amo ? funct5 : 5'b00001)
      5'b00000:           choice = ADD;
      5'b00100:           choice = XOR;
      5'b01100:           choice = AND;
      5'b01000:           choice = OR;
      5'b10000, 5'b11000: choice = less ? OLD : OPERAND;
      5'b10100, 5'b11100: choice = less ? OPERAND : OLD;
      default:            choice = OPERAND;  // AMOSWAP
    endcase
    unique case (choice)
      ADD:     result = sum;
      XOR:     result = old ^ operand;
      AND:     result = old & operand;
      OR:      result = old | operand;
      OLD:     result = old;
      default: result = operand;
    endcase
  end
endmodule
