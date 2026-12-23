// On-chip memory with a port that reads and a port that also writes. Both answer in
// the next cycle.
module bram #(
    parameter int    WORDS = 512,  // of 64 bits
    parameter string INIT  = ""    // a $readmemh file
) (
    input logic clk,

    input  logic                     a_en,
    input  logic [$clog2(WORDS)-1:0] a_addr,
    output logic [63:0]              a_rdata,

    input  logic                     b_en,
    input  logic [7:0]               b_we,
    input  logic [$clog2(WORDS)-1:0] b_addr,
    input  logic [63:0]              b_wdata,
    output logic [63:0]              b_rdata
);
  (* ram_style = "block" *) logic [63:0] mem[WORDS];

  initial if (INIT != "") $readmemh(INIT, mem);

  always_ff @(posedge clk) if (a_en) a_rdata <= mem[a_addr];

  // This port reads even as it writes. That makes Vivado choose READ_FIRST, the only
  // mode in which port A may read the same word in the same cycle: in the others it
  // gets garbage, and the core does fetch from doublewords it is storing to.
  always_ff @(posedge clk)
    if (b_en) begin
      for (int i = 0; i < 8; i++) if (b_we[i]) mem[b_addr][8*i+:8] <= b_wdata[8*i+:8];
      b_rdata <= mem[b_addr];
    end
endmodule
