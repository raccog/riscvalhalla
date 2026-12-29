// Stands in for l2cache.sv, with memory behind it, when the coherent caches are checked:
// anything that keeps to the rules in coherent_bus.sv, as slow as it likes. Of all memory it
// remembers one bit, the one that caches_check.sv watches. The rest of what is read is
// arbitrary, and so is whether there is memory at any other line.
module l2cache
  import riscv_pkg::*;
#(
    parameter int SETS = 1024
) (
    /* verilator lint_off UNUSEDSIGNAL */
    /* verilator lint_off UNDRIVEN */
    input logic clk,
    input logic rst,

    input  logic        up_req_valid,
    output logic        up_req_ready,
    input  logic        up_req_we,
    input  logic [30:3] up_req_addr,
    output logic        up_rvalid,
    output logic [63:0] up_rdata,
    output logic        up_rerr,
    input  logic        up_wvalid,
    output logic        up_wready,
    input  logic [63:0] up_wdata,

    output logic        mem_req_valid,
    input  logic        mem_req_ready,
    output logic [30:3] mem_req_addr,
    input  logic        mem_rvalid,
    input  logic [63:0] mem_rdata,
    input  logic        mem_rerr,
    output logic        mem_wvalid,
    input  logic        mem_wready,
    output logic [30:6] mem_wline,
    output logic [63:0] mem_wdata,

    output logic quiet
);
  // Set by caches_check.sv.
  logic        free_ready, free_rvalid, free_wready, free_rerr;
  logic [63:0] free_data;
  logic [30:3] watch;
  logic [5:0]  watch_bit;
  logic        watch_exists, watch_initial;

  logic        reading_q, writing_q, bit_q;
  logic [30:3] addr_q;
  logic [2:0]  count_q;
  logic        here;

  assign here         = addr_q == watch;
  assign up_req_ready = !reading_q && !writing_q && free_ready;
  assign up_rvalid    = reading_q && free_rvalid;
  assign up_rerr      = addr_q[30:6] == watch[30:6] ? !watch_exists : free_rerr;
  assign up_wready    = writing_q && free_wready;

  always_comb begin
    up_rdata = free_data;
    if (here) up_rdata[watch_bit] = bit_q;
  end

  always_ff @(posedge clk) begin
    if (up_req_valid && up_req_ready) begin
      reading_q <= !up_req_we;
      writing_q <= up_req_we;
      addr_q    <= up_req_we ? {up_req_addr[30:6], 3'b0} : up_req_addr;
      count_q   <= '0;
    end else if (up_rvalid || (up_wvalid && up_wready)) begin
      addr_q[5:3] <= addr_q[5:3] + 3'd1;
      count_q     <= count_q + 3'd1;
      if (count_q == '1) begin
        reading_q <= 1'b0;
        writing_q <= 1'b0;
      end
      if (writing_q && here) bit_q <= up_wdata[watch_bit];
    end
    if (rst) begin
      reading_q <= 1'b0;
      writing_q <= 1'b0;
      bit_q     <= watch_initial;
    end
  end

  assign mem_req_valid = 1'b0;
  assign mem_req_addr  = '0;
  assign mem_wvalid    = 1'b0;
  assign mem_wline     = '0;
  assign mem_wdata     = '0;
  assign quiet         = 1'b1;
endmodule
