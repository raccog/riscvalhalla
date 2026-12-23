// The data of one way of a cache: a block RAM with one port to read and one to
// write. Reading what is being written gives the old data.
module cache_ram
  import riscv_pkg::*;
#(
    localparam int WORDS = CACHE_SETS * LINE_WORDS,
    localparam int ADDR_BITS = $clog2(WORDS)
) (
    input  logic                 clk,
    input  logic [ADDR_BITS-1:0] raddr,
    output logic [63:0]          rdata,  // in the next cycle
    input  logic [7:0]           we,
    input  logic [ADDR_BITS-1:0] waddr,
    input  logic [63:0]          wdata
);
  logic [63:0] mem_q[WORDS];

  always_ff @(posedge clk) begin
    rdata <= mem_q[raddr];
    for (int i = 0; i < 8; i++) if (we[i]) mem_q[waddr][8*i+:8] <= wdata[8*i+:8];
  end
endmodule
