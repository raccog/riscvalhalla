// Floating-point registers. As in regfile.sv there is no reset, but f0 is a register
// like the others.
module fregfile (
    input  logic        clk,
    input  logic        we,
    input  logic [4:0]  rd,
    input  logic [63:0] rd_data,
    input  logic [4:0]  rs1,
    input  logic [4:0]  rs2,
    input  logic [4:0]  rs3,
    output logic [63:0] rs1_data,
    output logic [63:0] rs2_data,
    output logic [63:0] rs3_data
);
  logic [63:0] regs[32];

  initial for (int i = 0; i < 32; i++) regs[i] = '0;

  always_ff @(posedge clk) if (we) regs[rd] <= rd_data;

  assign rs1_data = regs[rs1];
  assign rs2_data = regs[rs2];
  assign rs3_data = regs[rs3];
endmodule
