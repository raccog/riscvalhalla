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

  // One rotation to the right does all the shifts and rotations. Going left by n is going right
  // by 64 - n. For a W shift both halves are the lower one, which makes it a rotation of
  // that. A shift then replaces what has come round by zeros or the sign: with the bits
  // numbered from 0, those from `limit` up for a shift to the right, or below it for one to
  // the left.
  logic        left, rotate, sign;
  logic [5:0]  shamt, turn;
  logic [6:0]  limit;
  logic [63:0] turned, keep;
  logic [7:0]  keep_all, keep_some, keep_in_byte;

  assign left   = op inside {ALU_SLL, ALU_ROL};
  assign rotate = op inside {ALU_ROL, ALU_ROR};
  assign shamt  = {b[5] && !word, b[4:0]};
  assign turn   = left ? -shamt : shamt;
  assign sign   = op == ALU_SRA && (word ? a[31] : a[63]);

  always_comb begin
    // SLLI.UW shifts all 64 bits, of which the upper ones are zero. For a W shift those of the
    // result do not count.
    turned = {word ? a[31:0] : a_ext[63:32], a[31:0]};
    turned = 64'({turned[47:0], turned, turned} >> {turn[5:4], 4'b0});
    turned = 64'({turned[11:0], turned} >> {turn[3:2], 2'b0});
    turned = 64'({turned[2:0], turned} >> turn[1:0]);

    limit = left ? {1'b0, shamt} : (word ? 7'd32 : 7'd64) - {1'b0, shamt};
    for (int i = 0; i < 8; i++) begin
      keep_in_byte[i] = (3'(i) < limit[2:0]) ^ left;
      keep_all[i]     = rotate || (left ? 4'(i) > limit[6:3] : 4'(i) < limit[6:3]);
      keep_some[i]    = 4'(i) == limit[6:3];
    end
    for (int i = 0; i < 64; i++) keep[i] = keep_all[i/8] || (keep_some[i/8] && keep_in_byte[i%8]);
  end

  // One adder adds, subtracts and compares. `a` is as it came for the last two.
  logic        subtract, carry, less;
  logic [63:0] sum, logical;

  assign subtract     = op != ALU_ADD;
  assign {carry, sum} = {1'b0, addend} + {1'b0, b ^ {64{subtract}}} + 65'(subtract);
  assign less         = a[63] == b[63] ? !carry : op == ALU_SLT ? a[63] : b[63];

  // A bit comes from the rotation, the adder or the rest.
  logic use_sum, use_turned;
  assign use_sum    = op inside {ALU_ADD, ALU_SUB};
  assign use_turned = op inside {ALU_SLL, ALU_SRL, ALU_SRA, ALU_ROL, ALU_ROR};

  always_comb begin
    unique case (op)
      ALU_XOR:           logical = a ^ b_logic;
      ALU_OR:            logical = a | b_logic;
      ALU_AND:           logical = a & b_logic;
      ALU_SLT, ALU_SLTU: logical = {63'b0, less};
      default:           logical = {64{sign}};
    endcase

    for (int i = 0; i < 64; i++)
      full[i] = use_sum ? sum[i] : use_turned && keep[i] ? turned[i] : logical[i];

    result = word ? {{32{full[31]}}, full[31:0]} : full;
  end
endmodule
