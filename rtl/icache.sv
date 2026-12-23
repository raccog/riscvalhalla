// A core's instruction cache. It answers a hit in the cycle after the request,
// takes the next request in that same cycle, and does nothing else during a miss.
//
// It is not coherent. `flush`, for FENCE.I, empties it, and what it reads after
// that is as new as the data caches of all cores.
module icache
  import riscv_pkg::*;
#(
    parameter int WAYS = 4
) (
    input logic clk,
    input logic rst,
    input logic flush,

    // The core's instruction bus; see core.sv.
    input  logic        req_valid,
    output logic        req_ready,
    input  logic [63:3] req_addr,
    output logic        resp_valid,
    output logic [63:0] resp_rdata,
    output logic        resp_err,

    // As in dcache.sv.
    output logic        bus_valid,
    output bus_req_t    bus_req,
    input  logic        bus_grant,
    input  logic        fill_valid,
    input  logic [2:0]  fill_word,
    input  logic [63:0] fill_data,
    input  logic        done,
    input  logic        done_err
);
  localparam int WAY_BITS = $clog2(WAYS);

  typedef enum logic [1:0] {
    LOOKUP,
    REQUEST,
    WAIT
  } state_t;

  state_t              state_q;
  logic                valid_q;
  logic [63:3]         addr_q;
  logic                data_ready_q;  // the RAMs' outputs are of its address
  logic                flushed_q;     // since the line on its way was asked for
  logic [WAY_BITS-1:0] next_victim_q;
  logic [WAYS-1:0]     match, present, victim, fill_way_q;
  logic                cacheable, accept, install, answer_hit, reread;
  logic [8:0]          raddr;
  logic [63:0]         way_rdata[WAYS];

  assign cacheable = addr_q[63:31] == CACHEABLE;
  assign install   = done && cacheable && !done_err && !flush && !flushed_q;

  for (genvar w = 0; w < WAYS; w++) begin : g_way
    logic [30:12]          tag_q[CACHE_SETS];
    logic [CACHE_SETS-1:0] present_q;

    assign present[w] = present_q[addr_q[11:6]];
    assign match[w]   = present[w] && tag_q[addr_q[11:6]] == addr_q[30:12];

    always_ff @(posedge clk) begin
      if (rst || flush) present_q <= '0;
      else if (bus_grant && cacheable && victim[w]) present_q[addr_q[11:6]] <= 1'b0;
      else if (install && fill_way_q[w]) present_q[addr_q[11:6]] <= 1'b1;
      if (install && fill_way_q[w]) tag_q[addr_q[11:6]] <= addr_q[30:12];
    end

    cache_ram ram (
        .clk,
        .raddr,
        .rdata(way_rdata[w]),
        .we({8{fill_valid && fill_way_q[w]}}),
        .waddr({addr_q[11:6], fill_word}),
        .wdata(fill_data)
    );
  end

  assign answer_hit = state_q == LOOKUP && valid_q && cacheable && match != '0 && data_ready_q;
  assign resp_valid = answer_hit || (state_q == WAIT && done && (!cacheable || done_err));
  assign resp_err   = state_q == WAIT && done_err;

  always_comb begin
    resp_rdata = cacheable ? '0 : fill_data;
    for (int w = 0; w < WAYS; w++)
      resp_rdata = resp_rdata | (way_rdata[w] & {64{match[w] && cacheable}});
  end

  always_comb begin
    if (present != '1) victim = ~present & (present + 1'b1);
    else victim = WAYS'(1) << next_victim_q;
  end

  assign bus_valid = state_q == REQUEST;
  assign bus_req   = '{
      op: cacheable ? BUS_FETCH : BUS_IO,
      addr: addr_q,
      we: 1'b0,
      be: '1,
      wdata: '0,
      evict: 1'b0,
      victim: '0
  };

  assign reread    = valid_q && !data_ready_q;
  assign raddr     = reread ? addr_q[11:3] : req_addr[11:3];
  assign req_ready = state_q == LOOKUP && (!valid_q || answer_hit);
  assign accept    = req_valid && req_ready;

  always_ff @(posedge clk) begin
    if (rst) begin
      state_q       <= LOOKUP;
      valid_q       <= 1'b0;
      next_victim_q <= '0;
    end else begin
      if (accept) valid_q <= 1'b1;
      else if (resp_valid) valid_q <= 1'b0;

      unique case (state_q)
        LOOKUP:  if (valid_q && !(cacheable && match != '0)) state_q <= REQUEST;
        REQUEST: if (bus_grant) state_q <= WAIT;
        default: if (done) state_q <= LOOKUP;
      endcase

      if (bus_grant && present == '1) next_victim_q <= next_victim_q + 1'b1;
    end

    if (accept) addr_q <= req_addr;
    data_ready_q <= accept || (reread && state_q == LOOKUP);
    if (bus_grant) begin
      fill_way_q <= victim;
      flushed_q  <= flush;
    end else if (flush) flushed_q <= 1'b1;
  end
endmodule
