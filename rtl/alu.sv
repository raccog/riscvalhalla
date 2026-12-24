// The operations whose result another instruction can use in the next cycle. The rest of
// the bit manipulation is in bitmanip.sv. How long either takes depends on nothing but
// the instruction, as Zkt requires.
module alu
  import riscv_pkg::*;
(
    input  alu_op_t     op,
    input  logic        word,
    input  logic        a_word,    // only the lower half of `a` counts
    input  logic [1:0]  a_shift,   // for an addition, how far to shift `a` first
    input  logic        b_invert,  // for a logical operation
    input  logic [63:0] a,
    input  logic [63:0] b,
    output logic [63:0] result
);
  logic [63:0] a_ext, addend, b_logic;
  logic [63:0] full;

  assign a_ext   = {a_word ? 32'b0 : a[63:32], a[31:0]};
  assign b_logic = b ^ {64{b_invert}};

  always_comb begin
    unique case (a_shift)
      2'd1:    addend = {a_ext[62:0], 1'b0};
      2'd2:    addend = {a_ext[61:0], 2'b0};
      2'd3:    addend = {a_ext[60:0], 3'b0};
      default: addend = a_ext;
    endcase
  end

  // One shifter does all the shifts and rotations. It goes right over the operand and
  // what comes in from the left; going left by n is going right by 64 - n, which is one
  // more than the inverse of n.
  logic         left, rotate;
  logic [5:0]   shamt;
  logic [63:0]  shift_in, shifted;
  logic [126:0] shift_over;

  assign left   = op inside {ALU_SLL, ALU_ROL};
  assign rotate = op inside {ALU_ROL, ALU_ROR};

  always_comb begin
    // The W shifts use only five bits of the amount and must not see the upper
    // half of rs1. For a rotation that is another copy of the lower half.
    shamt    = word ? {1'b0, b[4:0]} : b[5:0];
    shift_in = a_ext;
    if (word) shift_in[63:32] = rotate ? a[31:0] : {32{op == ALU_SRA && a[31]}};

    if (left) shift_over = {shift_in, rotate ? shift_in[63:1] : 63'b0};
    else shift_over = {rotate ? shift_in[62:0] : {63{op == ALU_SRA && shift_in[63]}}, shift_in};
    shifted = 64'(shift_over >> (left ? ~shamt : shamt));
  end

  always_comb begin
    unique case (op)
      ALU_ADD:  full = addend + b;
      ALU_SUB:  full = a - b;
      ALU_SLT:  full = {63'b0, $signed(a) < $signed(b)};
      ALU_SLTU: full = {63'b0, a < b};
      ALU_XOR:  full = a ^ b_logic;
      ALU_OR:   full = a | b_logic;
      ALU_AND:  full = a & b_logic;
      default:  full = shifted;
    endcase

    result = word ? {{32{full[31]}}, full[31:0]} : full;
  end
endmodule
