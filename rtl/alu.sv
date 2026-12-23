module alu
  import riscv_pkg::*;
(
    input  alu_op_t     op,
    input  logic        word,
    input  logic [63:0] a,
    input  logic [63:0] b,
    output logic [63:0] result
);
  logic [5:0]  shamt;
  logic [63:0] shift_in;
  logic [63:0] full;

  always_comb begin
    // The W shifts use only five bits of the amount and must not see the upper
    // half of rs1, so the operand is extended to match the shift's signedness.
    shamt = word ? {1'b0, b[4:0]} : b[5:0];
    shift_in = a;
    if (word) shift_in = {{32{op == ALU_SRA && a[31]}}, a[31:0]};

    unique case (op)
      ALU_ADD:  full = a + b;
      ALU_SUB:  full = a - b;
      ALU_SLL:  full = a << shamt;
      ALU_SLT:  full = {63'b0, $signed(a) < $signed(b)};
      ALU_SLTU: full = {63'b0, a < b};
      ALU_XOR:  full = a ^ b;
      ALU_SRL:  full = shift_in >> shamt;
      ALU_SRA:  full = $unsigned($signed(shift_in) >>> shamt);
      ALU_OR:   full = a | b;
      ALU_AND:  full = a & b;
      default:  full = '0;
    endcase

    result = word ? {{32{full[31]}}, full[31:0]} : full;
  end
endmodule
