// A queue between two clocks. The pointers cross in Gray code, each through two
// flip-flops, so that a pointer seen from the other side is always one that it had,
// if a late one. Reset both sides together, and hold it for a few cycles of each.
module afifo #(
    parameter int WIDTH = 64,
    parameter int DEPTH = 8     // a power of two, and at least 4
) (
    input  logic             wclk,
    input  logic             wrst,
    input  logic             wvalid,
    output logic             wready,
    input  logic [WIDTH-1:0] wdata,

    input  logic             rclk,
    input  logic             rrst,
    output logic             rvalid,
    input  logic             rready,
    output logic [WIDTH-1:0] rdata
);
  localparam int BITS = $clog2(DEPTH);

  // Pointers have a bit more than an index, to tell full from empty.
  logic [WIDTH-1:0] mem[DEPTH];
  logic [BITS:0] wbin_q, wgray_q, rbin_q, rgray_q, wbin_next, rbin_next;
  (* ASYNC_REG = "TRUE" *)logic [BITS:0] wgray_meta_q, wgray_sync_q;  // in rclk
  (* ASYNC_REG = "TRUE" *)logic [BITS:0] rgray_meta_q, rgray_sync_q;  // in wclk

  // Full is a lap ahead: in Gray code, the same but for the top two bits.
  assign wready    = wgray_q != {~rgray_sync_q[BITS-:2], rgray_sync_q[BITS-2:0]};
  assign wbin_next = wbin_q + (BITS + 1)'(wvalid && wready);

  always_ff @(posedge wclk) begin
    if (wvalid && wready) mem[wbin_q[BITS-1:0]] <= wdata;
    wbin_q  <= wrst ? '0 : wbin_next;
    wgray_q <= wrst ? '0 : wbin_next ^ (wbin_next >> 1);
    {rgray_sync_q, rgray_meta_q} <= wrst ? '0 : {rgray_meta_q, rgray_q};
  end

  assign rvalid    = rgray_q != wgray_sync_q;
  assign rdata     = mem[rbin_q[BITS-1:0]];
  assign rbin_next = rbin_q + (BITS + 1)'(rvalid && rready);

  always_ff @(posedge rclk) begin
    rbin_q  <= rrst ? '0 : rbin_next;
    rgray_q <= rrst ? '0 : rbin_next ^ (rbin_next >> 1);
    {wgray_sync_q, wgray_meta_q} <= rrst ? '0 : {wgray_meta_q, wgray_q};
  end
endmodule
