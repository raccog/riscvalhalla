// A block RAM with one port to read and one to write. Reading what is being written
// gives the old data.
//
// Keep the words plain: Vivado makes flip-flops of an array of structs.
module block_ram #(
    parameter int WIDTH = 64,
    parameter int DEPTH = 1024
) (
    input  logic                     clk,
    input  logic [$clog2(DEPTH)-1:0] raddr,
    output logic [WIDTH-1:0]         rdata,  // in the next cycle
    input  logic                     we,
    input  logic [$clog2(DEPTH)-1:0] waddr,
    input  logic [WIDTH-1:0]         wdata
);
  (* ram_style = "block" *)logic [WIDTH-1:0] mem_q[DEPTH];

  always_ff @(posedge clk) begin
    rdata <= mem_q[raddr];
    if (we) mem_q[waddr] <= wdata;
  end
endmodule
