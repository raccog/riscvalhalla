// Integer registers. There is no reset: the ISA leaves x1..x31 undefined at
// reset, and a reset would keep an FPGA from mapping them to LUT RAM.
module regfile (
    input  logic        clk,
    input  logic        we,
    input  logic [4:0]  rd,
    input  logic [63:0] rd_data,
    input  logic [4:0]  rs1,
    input  logic [4:0]  rs2,
    output logic [63:0] rs1_data,
    output logic [63:0] rs2_data
);
  logic [63:0] regs[32];

  initial for (int i = 0; i < 32; i++) regs[i] = '0;

  always_ff @(posedge clk) if (we && rd != 5'd0) regs[rd] <= rd_data;

  assign rs1_data = regs[rs1];
  assign rs2_data = regs[rs2];
endmodule
